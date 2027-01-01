//! Same-org v2 peer ticket minting and E2EE 72h dead-drop mailbox HTTP client.
//! The account server signals `dead_drop.ready` on `/v1/live`, and the host also pulls
//! pending dead-drops on every `Link::Live` reconnect.

use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use sikemux_accounts::peer::{DeadDropEnvelope, PeerTicketV2};

use super::api::{host_send_any_on, Upload};
use crate::accounts::protocol::ApiError;
use crate::server::registry::ServerContext;
use crate::server::remote_state::RemoteParts;
use crate::server::{Core, CoreError, CoreResult};

const TICKET_V2_PATH: &str = "/v1/account/peer-tickets/v2";
const DEAD_DROPS_PATH: &str = "/v1/account/dead-drops";

/// Typed classification for A2A control-plane HTTP failures so outbox flushers retain
/// transient/offline/rate-limit/key-refresh/pending-approval failures and only drop
/// genuinely permanent rejections.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum A2AHttpError {
    Retryable(String),
    Permanent(String),
}

impl A2AHttpError {
    pub fn is_retryable(&self) -> bool {
        matches!(self, Self::Retryable(_))
    }

    pub fn into_message(self) -> String {
        match self {
            Self::Retryable(msg) | Self::Permanent(msg) => msg,
        }
    }
}

impl std::fmt::Display for A2AHttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Retryable(msg) | Self::Permanent(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for A2AHttpError {}

impl From<A2AHttpError> for CoreError {
    fn from(value: A2AHttpError) -> Self {
        CoreError::from(value.into_message())
    }
}

pub fn is_retryable_http_status(status: StatusCode) -> bool {
    status.is_server_error()
        || matches!(
            status,
            StatusCode::REQUEST_TIMEOUT
                | StatusCode::TOO_EARLY
                | StatusCode::TOO_MANY_REQUESTS
                | StatusCode::UNAUTHORIZED
        )
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerTicketV2Request {
    pub from_org: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_org: Option<String>,
    pub to: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub caps: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_secs: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeadDropPostRequest {
    pub envelope: DeadDropEnvelope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket: Option<PeerTicketV2>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_org: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_org: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeadDropPostResponse {
    #[serde(default)]
    pub queued: bool,
    #[serde(default)]
    pub duplicate: bool,
    pub message_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeadDropPostOutcome {
    Queued(DeadDropPostResponse),
    Conflict(String),
    QuotaExceeded(String),
    Unsupported(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeadDropListResponse {
    #[serde(default)]
    pub envelopes: Vec<DeadDropEnvelope>,
    #[serde(default)]
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeadDropAckResponse {
    #[serde(default)]
    pub acknowledged: bool,
    #[serde(default)]
    pub deleted: bool,
    pub message_id: String,
}

fn parse_error_message(status: StatusCode, said: &str) -> String {
    if let Ok(parsed) = sikemux_base::json::from_str::<ApiError>(said) {
        let msg = parsed.error.message.trim();
        if !msg.is_empty() {
            return msg.to_owned();
        }
    }
    if let Ok(flat) = serde_json::from_str::<serde_json::Value>(said) {
        if let Some(msg) = flat
            .get("message")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|m| !m.is_empty())
        {
            return msg.to_owned();
        }
    }
    let trimmed = said.trim();
    if trimmed.is_empty() {
        format!("the accounts server answered {status}")
    } else {
        format!("the accounts server answered {status}: {trimmed}")
    }
}

fn flat_retryable_a2a_error(status: StatusCode, said: &str) -> Option<String> {
    if status != StatusCode::FORBIDDEN {
        return None;
    }
    let parsed: serde_json::Value = serde_json::from_str(said).ok()?;
    let code = parsed.get("error").and_then(serde_json::Value::as_str)?;
    if matches!(code, "device_pending_approval" | "revocation_epoch_stale") {
        return Some(parse_error_message(status, said));
    }
    None
}

async fn classify_refusal(
    core: Option<&Core>,
    server: &ServerContext,
    response: reqwest::Response,
) -> A2AHttpError {
    let status = response.status();
    let said = response.text().await.unwrap_or_default();
    if let Some(reason) =
        crate::accounts::auth_config::device_pending_approval_reason(status.as_u16(), &said)
    {
        server.account.set_pending_approval(Some(reason.clone()));
        server.set_reach(
            sikemux_view::device::ServerReach::PendingApproval,
            Some(reason.clone()),
        );
        if let Some(core) = core {
            super::show_on(core, server).await;
        }
        return A2AHttpError::Retryable(reason);
    }
    // EE host-routes return flat {"error":"device_pending_approval"|"revocation_epoch_stale"}
    // which may refer to the target host or a per-org standing check; retry without mutating
    // the sender's own ServerReach::PendingApproval state.
    if let Some(msg) = flat_retryable_a2a_error(status, &said) {
        return A2AHttpError::Retryable(msg);
    }
    let msg = parse_error_message(status, &said);
    if is_retryable_http_status(status) {
        A2AHttpError::Retryable(msg)
    } else {
        A2AHttpError::Permanent(msg)
    }
}

async fn clear_pending_approval_if_set(core: Option<&Core>, server: &ServerContext) {
    if server.account.pending_approval_reason().is_some() {
        server.account.clear_pending_approval();
        if let Some(core) = core {
            super::show_on(core, server).await;
        }
    }
}

/// Mints a same-org `PeerTicketV2` from `server` for a server-local `request`, returning a
/// typed retryable vs permanent error classification for outbox durability.
pub async fn ticket_v2_on_classified(
    core: &Core,
    server: &ServerContext,
    request: &PeerTicketV2Request,
) -> Result<PeerTicketV2, A2AHttpError> {
    if request
        .to_org
        .as_deref()
        .is_some_and(|to_org| to_org != request.from_org)
    {
        return Err(A2AHttpError::Permanent(
            "cross-org peer tickets are not supported".into(),
        ));
    }
    let bytes = serde_json::to_vec(request)
        .map_err(|err| A2AHttpError::Permanent(format!("invalid peer ticket request: {err}")))?;
    let body = Upload {
        bytes,
        content_type: "application/json".into(),
        headers: Vec::new(),
    };
    let response = host_send_any_on(server, Method::POST, TICKET_V2_PATH, Some(body))
        .await
        .map_err(|err| A2AHttpError::Retryable(err.to_string()))?;
    if !response.status().is_success() {
        return Err(classify_refusal(Some(core), server, response).await);
    }
    clear_pending_approval_if_set(Some(core), server).await;
    let resp_bytes = response.bytes().await.map_err(|error| {
        A2AHttpError::Retryable(format!(
            "the accounts server's answer to {TICKET_V2_PATH} broke off: {error}"
        ))
    })?;
    serde_json::from_slice::<serde_json::Value>(&resp_bytes)
        .and_then(serde_json::from_value::<PeerTicketV2>)
        .map_err(|error| {
            A2AHttpError::Retryable(format!(
                "the accounts server's answer to {TICKET_V2_PATH} is not what this build reads: {error}"
            ))
        })
}

/// Mints a same-org `PeerTicketV2` from `server` for a server-local `request`.
pub async fn ticket_v2_on(
    core: &Core,
    server: &ServerContext,
    request: &PeerTicketV2Request,
) -> CoreResult<PeerTicketV2> {
    ticket_v2_on_classified(core, server, request)
        .await
        .map_err(CoreError::from)
}

/// Mints a same-org `PeerTicketV2`, routing strictly to the server owning `request.from_org`.
pub async fn ticket_v2(core: &Core, request: &PeerTicketV2Request) -> CoreResult<PeerTicketV2> {
    if request
        .to_org
        .as_deref()
        .is_some_and(|to_org| to_org != request.from_org)
    {
        return Err(CoreError::from("cross-org peer tickets are not supported"));
    }
    let (server, raw_org) = core
        .servers()
        .for_org_str(&request.from_org)
        .ok_or_else(|| CoreError::from("no connected server owns that organization"))?;
    let raw_org = raw_org.into_inner();
    let outbound = PeerTicketV2Request {
        from_org: raw_org.clone(),
        to_org: Some(raw_org),
        to: request.to.clone(),
        project_scope: request.project_scope.clone(),
        project_id: request.project_id.clone(),
        caps: request.caps.clone(),
        ttl_secs: request.ttl_secs,
    };
    ticket_v2_on(core, &server, &outbound).await
}

/// Uploads an E2EE dead-drop envelope to `POST /v1/account/dead-drops` on `server` with typed
/// retryable vs permanent error classification.
pub async fn post_dead_drop_on_classified(
    core: Option<&Core>,
    server: &ServerContext,
    request: &DeadDropPostRequest,
) -> Result<DeadDropPostOutcome, A2AHttpError> {
    let bytes = serde_json::to_vec(request)
        .map_err(|err| A2AHttpError::Permanent(format!("invalid dead-drop request: {err}")))?;
    let body = Upload {
        bytes,
        content_type: "application/json".into(),
        headers: Vec::new(),
    };
    let response = host_send_any_on(server, Method::POST, DEAD_DROPS_PATH, Some(body))
        .await
        .map_err(|err| A2AHttpError::Retryable(err.to_string()))?;
    let status = response.status();
    if status.is_success() {
        clear_pending_approval_if_set(core, server).await;
        let bytes = response.bytes().await.map_err(|error| {
            A2AHttpError::Retryable(format!(
                "the accounts server's dead-drop response broke off: {error}"
            ))
        })?;
        let parsed = serde_json::from_slice::<serde_json::Value>(&bytes)
            .and_then(serde_json::from_value::<DeadDropPostResponse>)
            .map_err(|error| {
                A2AHttpError::Retryable(format!(
                    "the accounts server's dead-drop response could not be read: {error}"
                ))
            })?;
        return Ok(DeadDropPostOutcome::Queued(parsed));
    }
    if status == StatusCode::CONFLICT {
        let said = response.text().await.unwrap_or_default();
        return Ok(DeadDropPostOutcome::Conflict(parse_error_message(
            status, &said,
        )));
    }
    if status == StatusCode::TOO_MANY_REQUESTS {
        let said = response.text().await.unwrap_or_default();
        return Ok(DeadDropPostOutcome::QuotaExceeded(parse_error_message(
            status, &said,
        )));
    }
    if status == StatusCode::NOT_FOUND {
        let said = response.text().await.unwrap_or_default();
        return Ok(DeadDropPostOutcome::Unsupported(parse_error_message(
            status, &said,
        )));
    }
    Err(classify_refusal(core, server, response).await)
}

/// Uploads an E2EE dead-drop envelope to `POST /v1/account/dead-drops` on `server`.
pub async fn post_dead_drop_on(
    server: &ServerContext,
    request: &DeadDropPostRequest,
) -> CoreResult<DeadDropPostOutcome> {
    post_dead_drop_on_classified(None, server, request)
        .await
        .map_err(CoreError::from)
}

/// Lists pending dead-drop envelopes for this host from `GET /v1/account/dead-drops`.
/// Returns an empty list on `404` so hosts connected to MIT/non-EE servers stay quiet.
pub async fn list_dead_drops_on(
    core: Option<&Core>,
    server: &ServerContext,
    limit: usize,
    scope_id: Option<&str>,
    cursor: Option<&str>,
) -> CoreResult<DeadDropListResponse> {
    let clamped = limit.clamp(1, 100);
    let path = {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.append_pair("limit", &clamped.to_string());
        if let Some(scope) = scope_id.filter(|s| !s.is_empty()) {
            query.append_pair("scopeId", scope);
        }
        if let Some(cursor) = cursor.map(str::trim).filter(|c| !c.is_empty()) {
            query.append_pair("cursor", cursor);
        }
        format!("{DEAD_DROPS_PATH}?{}", query.finish())
    };
    let response = host_send_any_on(server, Method::GET, &path, None).await?;
    let status = response.status();
    if status == StatusCode::NOT_FOUND {
        return Ok(DeadDropListResponse::default());
    }
    if !status.is_success() {
        return Err(classify_refusal(core, server, response).await.into());
    }
    clear_pending_approval_if_set(core, server).await;
    let bytes = response.bytes().await.map_err(|error| {
        CoreError::unreachable("the accounts server's dead-drop list broke off", &error)
    })?;
    serde_json::from_slice::<serde_json::Value>(&bytes)
        .and_then(serde_json::from_value::<DeadDropListResponse>)
        .map_err(|error| {
            CoreError::from(format!(
                "the accounts server's dead-drop list could not be read: {error}"
            ))
        })
}

fn encode_path_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for byte in segment.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'_' | b'.' | b'~') {
            out.push(*byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "%{byte:02X}");
        }
    }
    out
}

/// Acknowledges and deletes a processed dead-drop message via `DELETE /v1/account/dead-drops/:id`.
pub async fn ack_dead_drop_on(
    core: Option<&Core>,
    server: &ServerContext,
    message_id: &str,
) -> CoreResult<DeadDropAckResponse> {
    let encoded = encode_path_segment(message_id);
    let path = format!("{DEAD_DROPS_PATH}/{encoded}");
    let response = host_send_any_on(server, Method::DELETE, &path, None).await?;
    let status = response.status();
    if status == StatusCode::NOT_FOUND {
        return Ok(DeadDropAckResponse {
            acknowledged: true,
            deleted: false,
            message_id: message_id.to_owned(),
        });
    }
    if !status.is_success() {
        return Err(classify_refusal(core, server, response).await.into());
    }
    clear_pending_approval_if_set(core, server).await;
    let bytes = response.bytes().await.map_err(|error| {
        CoreError::unreachable("the accounts server's dead-drop ack broke off", &error)
    })?;
    serde_json::from_slice::<serde_json::Value>(&bytes)
        .and_then(serde_json::from_value::<DeadDropAckResponse>)
        .map_err(|error| {
            CoreError::from(format!(
                "the accounts server's dead-drop ack could not be read: {error}"
            ))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::registry::{ServerContext, ServerEntry};
    use sikemux_view::device::ServerReach;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn mock_response_for(
        client: &reqwest::Client,
        status_line: &'static str,
        body: &'static str,
    ) -> reqwest::Response {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });
        client
            .get(format!("http://{addr}/test"))
            .send()
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn flat_device_pending_approval_and_stale_epoch_retry_without_marking_sender_pending() {
        let dir = tempfile::tempdir().unwrap();
        let entry = ServerEntry::from_origin("https://ee.acme.example", None, None, false).unwrap();
        let server = ServerContext::new(entry, Some(dir.path())).unwrap();
        let client = server.http_client().unwrap();

        let flat_pending = mock_response_for(
            &client,
            "403 Forbidden",
            r#"{"error":"device_pending_approval","message":"Target device awaiting admin approval"}"#,
        )
        .await;
        let err = classify_refusal(None, &server, flat_pending).await;
        assert_eq!(
            err,
            A2AHttpError::Retryable("Target device awaiting admin approval".into())
        );
        assert!(
            server.account.pending_approval_reason().is_none(),
            "flat host-routes device_pending_approval must NOT mark the sender's own account pending"
        );
        assert_ne!(
            server.reach().0,
            ServerReach::PendingApproval,
            "flat host-routes device_pending_approval must NOT put the sender's server in PendingApproval"
        );

        let flat_stale = mock_response_for(
            &client,
            "403 Forbidden",
            r#"{"error":"revocation_epoch_stale","message":"PeerTicketV2 has been superseded by an org revocation."}"#,
        )
        .await;
        let stale_err = classify_refusal(None, &server, flat_stale).await;
        assert_eq!(
            stale_err,
            A2AHttpError::Retryable(
                "PeerTicketV2 has been superseded by an org revocation.".into()
            )
        );
        assert!(server.account.pending_approval_reason().is_none());

        let nested_pending = mock_response_for(
            &client,
            "403 Forbidden",
            r#"{"error":{"code":"device_pending_approval","message":"This device is awaiting approval"}}"#,
        )
        .await;
        let nested_err = classify_refusal(None, &server, nested_pending).await;
        assert_eq!(
            nested_err,
            A2AHttpError::Retryable("This device is awaiting approval".into())
        );
        assert_eq!(
            server.account.pending_approval_reason().as_deref(),
            Some("This device is awaiting approval")
        );
        assert_eq!(server.reach().0, ServerReach::PendingApproval);
    }
}
