//! Typed HTTP client for `/v1/work-ledger` endpoints, strictly scoped to a single
//! `ServerContext` (zero Cloud fallbacks for org servers).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use serde::Serialize;
use sikemux_accounts::protocol::ApiError;
use sikemux_accounts::work_ledger::{
    find_forbidden_plaintext_fields, format_work_item_etag, work_ledger_item_events_path,
    work_ledger_item_path, work_ledger_items_path, work_ledger_scope_items_path,
    WorkLedgerConflictError, WorkLedgerEventAppendRequest, WorkLedgerEventAppendResponse,
    WorkLedgerEventListResponse, WorkLedgerItem, WorkLedgerItemCreateRequest,
    WorkLedgerItemListResponse, WorkLedgerItemUpdateRequest, WorkLedgerListQuery,
};

use crate::server::account::api::{host_send_any_on, Upload};
use crate::server::registry::ServerContext;

pub type WorkLedgerFuture<'a, T> =
    Pin<Box<dyn Future<Output = Result<T, WorkLedgerClientError>> + Send + 'a>>;

/// Structured errors returned by `/v1/work-ledger` operations, preserving HTTP 409 CAS details
/// so clients can deterministically fetch, merge, and retry without split-brain state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkLedgerClientError {
    /// HTTP 409 CAS conflict with authoritative server item snapshot.
    Conflict(Box<WorkLedgerConflictError>),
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

impl std::fmt::Display for WorkLedgerClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Conflict(conflict) => write!(
                f,
                "work {} CAS conflict: expected v{}, server at v{} ({})",
                conflict.conflict.work_id,
                conflict.conflict.expected_version,
                conflict.conflict.current_version,
                conflict.conflict.current_status.as_str()
            ),
            Self::NotFound(msg) => write!(f, "not found: {msg}"),
            Self::Forbidden(msg) => write!(f, "forbidden: {msg}"),
            Self::Unauthorized(msg) => write!(f, "unauthorized: {msg}"),
            Self::PendingApproval(msg) => write!(f, "pending approval: {msg}"),
            Self::NotSignedIn => write!(f, "this host is not signed in on the target server"),
            Self::InvalidInput(msg) => write!(f, "invalid work-ledger request: {msg}"),
            Self::Http { status, message } => write!(f, "HTTP {status}: {message}"),
            Self::Protocol(msg) => write!(f, "work-ledger protocol error: {msg}"),
            Self::Transport(msg) => write!(f, "work-ledger transport error: {msg}"),
        }
    }
}

impl std::error::Error for WorkLedgerClientError {}

/// Transport-agnostic interface to `/v1/work-ledger` implemented by both
/// [`HttpWorkLedgerClient`] and [`super::MockWorkLedgerClient`].
pub trait WorkLedgerApi: Send + Sync {
    fn create_item<'a>(
        &'a self,
        request: &'a WorkLedgerItemCreateRequest,
    ) -> WorkLedgerFuture<'a, WorkLedgerItem>;

    fn list_items<'a>(
        &'a self,
        scope_id: &'a str,
        query: &'a WorkLedgerListQuery,
    ) -> WorkLedgerFuture<'a, WorkLedgerItemListResponse>;

    fn get_item<'a>(&'a self, work_id: &'a str) -> WorkLedgerFuture<'a, WorkLedgerItem>;

    fn update_item<'a>(
        &'a self,
        work_id: &'a str,
        request: &'a WorkLedgerItemUpdateRequest,
    ) -> WorkLedgerFuture<'a, WorkLedgerItem>;

    fn append_event<'a>(
        &'a self,
        work_id: &'a str,
        request: &'a WorkLedgerEventAppendRequest,
    ) -> WorkLedgerFuture<'a, WorkLedgerEventAppendResponse>;

    fn list_events<'a>(
        &'a self,
        work_id: &'a str,
        after_seq: Option<u64>,
        limit: Option<u32>,
    ) -> WorkLedgerFuture<'a, WorkLedgerEventListResponse>;
}

/// Real HTTP client bound to a single [`ServerContext`].
#[derive(Clone)]
pub struct HttpWorkLedgerClient {
    server: Arc<ServerContext>,
}

impl HttpWorkLedgerClient {
    pub fn new(server: Arc<ServerContext>) -> Self {
        Self { server }
    }
}

impl WorkLedgerApi for HttpWorkLedgerClient {
    fn create_item<'a>(
        &'a self,
        request: &'a WorkLedgerItemCreateRequest,
    ) -> WorkLedgerFuture<'a, WorkLedgerItem> {
        Box::pin(create_item(&self.server, request))
    }

    fn list_items<'a>(
        &'a self,
        scope_id: &'a str,
        query: &'a WorkLedgerListQuery,
    ) -> WorkLedgerFuture<'a, WorkLedgerItemListResponse> {
        Box::pin(list_items(&self.server, scope_id, query))
    }

    fn get_item<'a>(&'a self, work_id: &'a str) -> WorkLedgerFuture<'a, WorkLedgerItem> {
        Box::pin(get_item(&self.server, work_id))
    }

    fn update_item<'a>(
        &'a self,
        work_id: &'a str,
        request: &'a WorkLedgerItemUpdateRequest,
    ) -> WorkLedgerFuture<'a, WorkLedgerItem> {
        Box::pin(update_item(&self.server, work_id, request))
    }

    fn append_event<'a>(
        &'a self,
        work_id: &'a str,
        request: &'a WorkLedgerEventAppendRequest,
    ) -> WorkLedgerFuture<'a, WorkLedgerEventAppendResponse> {
        Box::pin(append_event(&self.server, work_id, request))
    }

    fn list_events<'a>(
        &'a self,
        work_id: &'a str,
        after_seq: Option<u64>,
        limit: Option<u32>,
    ) -> WorkLedgerFuture<'a, WorkLedgerEventListResponse> {
        Box::pin(list_events(&self.server, work_id, after_seq, limit))
    }
}

fn ensure_signed_in(server: &ServerContext) -> Result<(), WorkLedgerClientError> {
    if server.remote.signed_in_api().is_none() || server.remote.owner().is_none() {
        return Err(WorkLedgerClientError::NotSignedIn);
    }
    Ok(())
}

fn json_upload<T: Serialize>(
    body: &T,
    headers: Vec<(&'static str, String)>,
) -> Result<Upload, WorkLedgerClientError> {
    let value = serde_json::to_value(body)
        .map_err(|error| WorkLedgerClientError::InvalidInput(error.to_string()))?;
    let forbidden = find_forbidden_plaintext_fields(&value);
    if !forbidden.is_empty() {
        return Err(WorkLedgerClientError::InvalidInput(format!(
            "refused work-ledger request containing plaintext fields: {}",
            forbidden.join(", ")
        )));
    }
    let bytes = serde_json::to_vec(&value)
        .map_err(|error| WorkLedgerClientError::InvalidInput(error.to_string()))?;
    Ok(Upload {
        bytes,
        content_type: "application/json".to_owned(),
        headers,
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

fn map_error_response(status: StatusCode, body: &str) -> WorkLedgerClientError {
    if let Some(reason) =
        crate::accounts::auth_config::device_pending_approval_reason(status.as_u16(), body)
    {
        return WorkLedgerClientError::PendingApproval(reason);
    }
    if status == StatusCode::CONFLICT {
        if let Ok(conflict) = sikemux_base::json::from_str::<WorkLedgerConflictError>(body) {
            return WorkLedgerClientError::Conflict(Box::new(conflict));
        }
    }
    let message = extract_error_message(status, body);
    match status {
        StatusCode::NOT_FOUND => WorkLedgerClientError::NotFound(message),
        StatusCode::FORBIDDEN => WorkLedgerClientError::Forbidden(message),
        StatusCode::UNAUTHORIZED => WorkLedgerClientError::Unauthorized(message),
        _ => WorkLedgerClientError::Http {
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
) -> Result<T, WorkLedgerClientError> {
    ensure_signed_in(server)?;
    let response = host_send_any_on(server, method, path, upload)
        .await
        .map_err(|error| WorkLedgerClientError::Transport(error.to_string()))?;
    let status = response.status();
    let text = response
        .text()
        .await
        .map_err(|error| WorkLedgerClientError::Transport(error.to_string()))?;
    if !status.is_success() {
        return Err(map_error_response(status, &text));
    }
    sikemux_base::json::from_str::<T>(&text)
        .map_err(|error| WorkLedgerClientError::Protocol(format!("{error}: {text}")))
}

pub async fn create_item(
    server: &ServerContext,
    request: &WorkLedgerItemCreateRequest,
) -> Result<WorkLedgerItem, WorkLedgerClientError> {
    let upload = json_upload(request, Vec::new())?;
    send_json(server, Method::POST, work_ledger_items_path(), Some(upload)).await
}

pub async fn list_items(
    server: &ServerContext,
    scope_id: &str,
    query: &WorkLedgerListQuery,
) -> Result<WorkLedgerItemListResponse, WorkLedgerClientError> {
    let path = work_ledger_scope_items_path(scope_id, query);
    send_json(server, Method::GET, &path, None).await
}

pub async fn get_item(
    server: &ServerContext,
    work_id: &str,
) -> Result<WorkLedgerItem, WorkLedgerClientError> {
    let path = work_ledger_item_path(work_id);
    send_json(server, Method::GET, &path, None).await
}

pub async fn update_item(
    server: &ServerContext,
    work_id: &str,
    request: &WorkLedgerItemUpdateRequest,
) -> Result<WorkLedgerItem, WorkLedgerClientError> {
    let etag = format_work_item_etag(work_id, request.expected_version);
    let upload = json_upload(request, vec![("If-Match", etag)])?;
    let path = work_ledger_item_path(work_id);
    send_json(server, Method::PATCH, &path, Some(upload)).await
}

pub async fn append_event(
    server: &ServerContext,
    work_id: &str,
    request: &WorkLedgerEventAppendRequest,
) -> Result<WorkLedgerEventAppendResponse, WorkLedgerClientError> {
    let headers = request
        .item_update
        .as_ref()
        .map(|upd| {
            vec![(
                "If-Match",
                format_work_item_etag(work_id, upd.expected_version),
            )]
        })
        .unwrap_or_default();
    let upload = json_upload(request, headers)?;
    let path = work_ledger_item_events_path(work_id, None, None);
    send_json(server, Method::POST, &path, Some(upload)).await
}

pub async fn list_events(
    server: &ServerContext,
    work_id: &str,
    after_seq: Option<u64>,
    limit: Option<u32>,
) -> Result<WorkLedgerEventListResponse, WorkLedgerClientError> {
    let path = work_ledger_item_events_path(work_id, after_seq, limit);
    send_json(server, Method::GET, &path, None).await
}
