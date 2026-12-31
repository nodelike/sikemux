//! Typed HTTP client for `/v1/ask-inbox` endpoints, strictly scoped to a single
//! `ServerContext` (zero Cloud fallbacks for EE orgs).

use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use serde::Serialize;
use sikemux_accounts::ask_inbox::{
    ask_inbox_item_path, ask_inbox_keys_path, find_forbidden_plaintext_fields, is_device_key,
    AskInboxCloseReason, AskInboxConflictError, AskInboxCreateRequest, AskInboxItem,
    AskInboxKeysUpsertRequest, AskInboxKeysUpsertResponse, AskInboxListQuery, AskInboxListResponse,
    AskInboxStatus, AskInboxTransitionRequest,
};
use sikemux_accounts::protocol::{ApiError, DeviceList};

use crate::server::account::api::{host_send_any_on, Upload};
use crate::server::registry::ServerContext;

/// Structured errors returned by `/v1/ask-inbox` operations, preserving HTTP 409 CAS details
/// so callers can converge cleanly without duplicate delivery or ghost re-opening.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AskInboxClientError {
    /// HTTP 409 CAS conflict with authoritative server state.
    Conflict(Box<AskInboxConflictError>),
    NotFound(String),
    Forbidden(String),
    Unauthorized(String),
    PendingApproval(String),
    NotSignedIn,
    InvalidInput(String),
    Http {
        status: u16,
        message: String,
    },
    Protocol(String),
    Transport(String),
}

impl std::fmt::Display for AskInboxClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Conflict(conflict) => write!(
                f,
                "ask {} CAS conflict: expected v{}, server at v{} ({})",
                conflict.conflict.ask_id,
                conflict.conflict.expected_version,
                conflict.conflict.current_version,
                conflict.conflict.current_status.as_str()
            ),
            Self::NotFound(msg) => write!(f, "not found: {msg}"),
            Self::Forbidden(msg) => write!(f, "forbidden: {msg}"),
            Self::Unauthorized(msg) => write!(f, "unauthorized: {msg}"),
            Self::PendingApproval(msg) => write!(f, "pending approval: {msg}"),
            Self::NotSignedIn => write!(f, "this host is not signed in on the target server"),
            Self::InvalidInput(msg) => write!(f, "invalid ask-inbox request: {msg}"),
            Self::Http { status, message } => write!(f, "HTTP {status}: {message}"),
            Self::Protocol(msg) => write!(f, "ask-inbox protocol error: {msg}"),
            Self::Transport(msg) => write!(f, "ask-inbox transport error: {msg}"),
        }
    }
}

impl std::error::Error for AskInboxClientError {}

/// Result of `POST /v1/ask-inbox`: `201 Created` on insert, `200 OK` on CAS upsert.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AskInboxCreateOutcome {
    Created(Box<AskInboxItem>),
    Updated(Box<AskInboxItem>),
}

impl AskInboxCreateOutcome {
    pub fn item(&self) -> &AskInboxItem {
        match self {
            Self::Created(item) | Self::Updated(item) => item,
        }
    }

    pub fn into_item(self) -> AskInboxItem {
        match self {
            Self::Created(item) | Self::Updated(item) => *item,
        }
    }
}

fn ensure_signed_in(server: &ServerContext) -> Result<(), AskInboxClientError> {
    if server.remote.signed_in_api().is_none() || server.remote.owner().is_none() {
        return Err(AskInboxClientError::NotSignedIn);
    }
    Ok(())
}

fn json_upload<T: Serialize>(
    body: &T,
    check_zero_plaintext: bool,
) -> Result<Upload, AskInboxClientError> {
    let value = serde_json::to_value(body)
        .map_err(|error| AskInboxClientError::InvalidInput(error.to_string()))?;
    if check_zero_plaintext {
        let forbidden = find_forbidden_plaintext_fields(&value);
        if !forbidden.is_empty() {
            return Err(AskInboxClientError::InvalidInput(format!(
                "refused request containing plaintext fields: {}",
                forbidden.join(", ")
            )));
        }
    }
    let bytes = serde_json::to_vec(&value)
        .map_err(|error| AskInboxClientError::InvalidInput(error.to_string()))?;
    Ok(Upload {
        bytes,
        content_type: "application/json".to_owned(),
        headers: Vec::new(),
    })
}

fn extract_error_message(status: StatusCode, body: &str) -> String {
    if let Ok(parsed) = sikemux_base::json::from_str::<ApiError>(body) {
        let message = parsed.error.message.trim();
        if !message.is_empty() {
            return message.to_owned();
        }
    }
    let trimmed = body.trim();
    if trimmed.is_empty() {
        format!("accounts server answered {status}")
    } else {
        trimmed.to_owned()
    }
}

fn map_error_response(status: StatusCode, body: &str) -> AskInboxClientError {
    if let Some(reason) =
        crate::accounts::auth_config::device_pending_approval_reason(status.as_u16(), body)
    {
        return AskInboxClientError::PendingApproval(reason);
    }
    if status == StatusCode::CONFLICT {
        if let Ok(conflict) = sikemux_base::json::from_str::<AskInboxConflictError>(body) {
            return AskInboxClientError::Conflict(Box::new(conflict));
        }
    }
    let message = extract_error_message(status, body);
    match status {
        StatusCode::NOT_FOUND => AskInboxClientError::NotFound(message),
        StatusCode::FORBIDDEN => AskInboxClientError::Forbidden(message),
        StatusCode::UNAUTHORIZED => AskInboxClientError::Unauthorized(message),
        _ => AskInboxClientError::Http {
            status: status.as_u16(),
            message,
        },
    }
}

async fn send_json<T: DeserializeOwned>(
    server: &ServerContext,
    method: Method,
    path: &str,
    upload: Option<Upload>,
) -> Result<(StatusCode, T), AskInboxClientError> {
    ensure_signed_in(server)?;
    let response = host_send_any_on(server, method, path, upload)
        .await
        .map_err(|error| AskInboxClientError::Transport(error.to_string()))?;
    let status = response.status();
    let bytes = response
        .bytes()
        .await
        .map_err(|error| AskInboxClientError::Transport(error.to_string()))?;
    if !status.is_success() {
        let text = String::from_utf8_lossy(&bytes);
        return Err(map_error_response(status, &text));
    }
    let parsed: T = sikemux_base::json::from_slice(&bytes).map_err(|error| {
        AskInboxClientError::Protocol(format!("invalid JSON in response to {path}: {error}"))
    })?;
    Ok((status, parsed))
}

/// `POST /v1/ask-inbox`: creates a new E2EE ask (`201`) or CAS-upserts an existing one (`200`).
pub async fn create_or_upsert(
    server: &ServerContext,
    request: &AskInboxCreateRequest,
) -> Result<AskInboxCreateOutcome, AskInboxClientError> {
    let upload = json_upload(request, true)?;
    let (status, item): (StatusCode, AskInboxItem) =
        send_json(server, Method::POST, "/v1/ask-inbox", Some(upload)).await?;
    if status == StatusCode::CREATED {
        Ok(AskInboxCreateOutcome::Created(Box::new(item)))
    } else {
        Ok(AskInboxCreateOutcome::Updated(Box::new(item)))
    }
}

/// `GET /v1/ask-inbox`: lists E2EE asks for the signed-in account on `server`.
pub async fn list(
    server: &ServerContext,
    query: &AskInboxListQuery,
) -> Result<AskInboxListResponse, AskInboxClientError> {
    let path = query.to_path().map_err(AskInboxClientError::InvalidInput)?;
    let (_, resp) = send_json(server, Method::GET, &path, None).await?;
    Ok(resp)
}

/// `GET /v1/ask-inbox/:id`: fetches a single E2EE ask envelope (optionally filtered to
/// `requested_device_id` via `?deviceId=...`).
pub async fn get(
    server: &ServerContext,
    ask_id: &str,
    requested_device_id: Option<&str>,
) -> Result<AskInboxItem, AskInboxClientError> {
    let path = ask_inbox_item_path(ask_id, requested_device_id)
        .map_err(AskInboxClientError::InvalidInput)?;
    let (_, item) = send_json(server, Method::GET, &path, None).await?;
    Ok(item)
}

/// `POST /v1/ask-inbox/:id/keys`: adds or rotates wrapped DEK slots for standing devices.
pub async fn upsert_keys(
    server: &ServerContext,
    ask_id: &str,
    request: &AskInboxKeysUpsertRequest,
) -> Result<AskInboxKeysUpsertResponse, AskInboxClientError> {
    let path = ask_inbox_keys_path(ask_id).map_err(AskInboxClientError::InvalidInput)?;
    let upload = json_upload(request, true)?;
    let (_, resp) = send_json(server, Method::POST, &path, Some(upload)).await?;
    Ok(resp)
}

/// `PATCH /v1/ask-inbox/:id`: atomic CAS state transition or ciphertext/slot edit.
pub async fn transition(
    server: &ServerContext,
    ask_id: &str,
    request: &AskInboxTransitionRequest,
) -> Result<AskInboxItem, AskInboxClientError> {
    let path = ask_inbox_item_path(ask_id, None).map_err(AskInboxClientError::InvalidInput)?;
    let upload = json_upload(request, true)?;
    let (_, item) = send_json(server, Method::PATCH, &path, Some(upload)).await?;
    Ok(item)
}

/// Convenience helper for an atomic CAS answer transition (`status: "answered"`).
pub async fn answer_cas(
    server: &ServerContext,
    ask_id: &str,
    expected_version: i64,
    answer_ciphertext: String,
    answer_nonce: String,
    answer_aad: String,
    answered_by_device_id: Option<String>,
) -> Result<AskInboxItem, AskInboxClientError> {
    let request = AskInboxTransitionRequest {
        expected_version,
        status: Some(AskInboxStatus::Answered),
        close_reason: Some(AskInboxCloseReason::UserAnswered),
        snoozed_until: None,
        expires_at: None,
        ciphertext: None,
        nonce: None,
        aad: None,
        answer_ciphertext: Some(answer_ciphertext),
        answer_nonce: Some(answer_nonce),
        answer_aad: Some(answer_aad),
        answered_by_device_id,
        key_slots: None,
    };
    transition(server, ask_id, &request).await
}

/// Convenience helper for an atomic CAS withdraw transition (`status: "withdrawn"`).
pub async fn withdraw_cas(
    server: &ServerContext,
    ask_id: &str,
    expected_version: i64,
) -> Result<AskInboxItem, AskInboxClientError> {
    let request = AskInboxTransitionRequest {
        expected_version,
        status: Some(AskInboxStatus::Withdrawn),
        close_reason: Some(AskInboxCloseReason::UserWithdrawn),
        snoozed_until: None,
        expires_at: None,
        ciphertext: None,
        nonce: None,
        aad: None,
        answer_ciphertext: None,
        answer_nonce: None,
        answer_aad: None,
        answered_by_device_id: None,
        key_slots: None,
    };
    transition(server, ask_id, &request).await
}

/// Convenience helper for an atomic CAS expire transition (`status: "expired"`).
pub async fn expire_cas(
    server: &ServerContext,
    ask_id: &str,
    expected_version: i64,
    close_reason: AskInboxCloseReason,
) -> Result<AskInboxItem, AskInboxClientError> {
    let request = AskInboxTransitionRequest {
        expected_version,
        status: Some(AskInboxStatus::Expired),
        close_reason: Some(close_reason),
        snoozed_until: None,
        expires_at: None,
        ciphertext: None,
        nonce: None,
        aad: None,
        answer_ciphertext: None,
        answer_nonce: None,
        answer_aad: None,
        answered_by_device_id: None,
        key_slots: None,
    };
    transition(server, ask_id, &request).await
}

/// Convenience helper for an atomic CAS snooze transition (`status: "snoozed"`).
pub async fn snooze_cas(
    server: &ServerContext,
    ask_id: &str,
    expected_version: i64,
    snoozed_until: String,
) -> Result<AskInboxItem, AskInboxClientError> {
    let request = AskInboxTransitionRequest {
        expected_version,
        status: Some(AskInboxStatus::Snoozed),
        close_reason: None,
        snoozed_until: Some(snoozed_until),
        expires_at: None,
        ciphertext: None,
        nonce: None,
        aad: None,
        answer_ciphertext: None,
        answer_nonce: None,
        answer_aad: None,
        answered_by_device_id: None,
        key_slots: None,
    };
    transition(server, ask_id, &request).await
}

/// Convenience helper for an atomic CAS unsnooze transition (`status: "open"`).
pub async fn unsnooze_cas(
    server: &ServerContext,
    ask_id: &str,
    expected_version: i64,
) -> Result<AskInboxItem, AskInboxClientError> {
    let request = AskInboxTransitionRequest {
        expected_version,
        status: Some(AskInboxStatus::Open),
        close_reason: None,
        snoozed_until: None,
        expires_at: None,
        ciphertext: None,
        nonce: None,
        aad: None,
        answer_ciphertext: None,
        answer_nonce: None,
        answer_aad: None,
        answered_by_device_id: None,
        key_slots: None,
    };
    transition(server, ask_id, &request).await
}

/// `GET /v1/devices`: lists all standing hosts and clients on `server`.
pub async fn list_devices(server: &ServerContext) -> Result<DeviceList, AskInboxClientError> {
    let (_, list) = send_json(server, Method::GET, "/v1/devices", None).await?;
    Ok(list)
}

/// `DELETE /v1/devices/:key`: revokes a ghost host on `server` (which also triggers server-side
/// Tier 1 ask expiration and DEK slot cleanup in one transaction).
pub async fn delete_device(
    server: &ServerContext,
    device_key: &str,
) -> Result<(), AskInboxClientError> {
    if !is_device_key(device_key) {
        return Err(AskInboxClientError::InvalidInput(
            "invalid device key for deletion".to_owned(),
        ));
    }
    ensure_signed_in(server)?;
    let path = format!("/v1/devices/{device_key}");
    let response = host_send_any_on(server, Method::DELETE, &path, None)
        .await
        .map_err(|error| AskInboxClientError::Transport(error.to_string()))?;
    let status = response.status();
    if status.is_success() || status == StatusCode::NOT_FOUND {
        return Ok(());
    }
    let body = response.text().await.unwrap_or_default();
    Err(map_error_response(status, &body))
}
