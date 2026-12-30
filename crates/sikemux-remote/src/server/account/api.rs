//! Calling the accounts API as this host, signed with its per-server Ed25519 key.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use reqwest::Method;
use serde::de::DeserializeOwned;
use serde_json::Value;
use sha2::{Digest, Sha256};
use sikemux_process::clock::epoch_secs;
use sikemux_process::sync::Locked;

use crate::accounts::HostRequest;
use crate::server::registry::ServerContext;
use crate::server::remote_state::RemoteParts;

use super::super::{Core, CoreError, CoreResult};

/// How long a request may take, and the slowest it may send its body past that, in bytes a second.
const PATIENCE: Duration = Duration::from_secs(20);
const SLOWEST: u64 = 64 * 1024;

/// How long the accounts server remembers a signature, refusing it if it comes again.
const SIGNATURE_MEMORY_SECS: u64 = 60;

async fn as_host_value_on(
    core: &Core,
    server: &ServerContext,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> CoreResult<Value> {
    let answer = host_request_on(core, server, method, path, body).await?;
    let body = answer.bytes().await.map_err(|error| {
        CoreError::unreachable(
            &format!("the accounts server's answer to {path} broke off"),
            &error,
        )
    })?;
    sikemux_base::json::from_slice(&body).map_err(|error| {
        CoreError::from(format!(
            "the accounts server's answer to {path} is not what this build reads: {error}"
        ))
    })
}

pub async fn as_host<T: DeserializeOwned>(
    core: &Core,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> CoreResult<T> {
    let primary = core.servers().primary();
    as_host_on(core, &primary, method, path, body).await
}

pub async fn as_host_on<T: DeserializeOwned>(
    core: &Core,
    server: &ServerContext,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> CoreResult<T> {
    let value = as_host_value_on(core, server, method, path, body).await?;
    serde_json::from_value(value).map_err(|error| {
        CoreError::from(format!(
            "the accounts server's answer to {path} is not what this build reads: {error}"
        ))
    })
}

/// The second to sign a request with. The same request signed twice in one second would carry
/// the same signature, which the accounts server refuses as a replay, so a repeat takes the
/// next second instead. A core taking over from another may make the request the old one made
/// in its last second, so its signatures start a second after its first.
fn unused_second(request: String) -> u64 {
    static SIGNED: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
    static FIRST_FREE: OnceLock<u64> = OnceLock::new();
    let now = epoch_secs();
    let first_free = *FIRST_FREE.get_or_init(|| now + 1);
    let mut signed = SIGNED.get_or_init(Default::default).locked();
    signed.retain(|_, second| *second + SIGNATURE_MEMORY_SECS > now);
    let second = signed
        .get(&request)
        .map_or(now, |last| now.max(last + 1))
        .max(first_free);
    signed.insert(request, second);
    second
}

/// Calls the accounts API on the primary server as this host, signed with its key.
pub async fn host_request(
    core: &Core,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> CoreResult<reqwest::Response> {
    let primary = core.servers().primary();
    host_request_on(core, &primary, method, path, body).await
}

/// Dual-actor audit headers parsed by `sikemux-ee` on verified `SikemuxHost` requests.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentAuditHeaders {
    pub agent_id: String,
    pub agent_name: Option<String>,
    pub agent_role: Option<String>,
    pub plan_id: Option<String>,
}

fn sanitize_audit_token(raw: &str, max_len: usize) -> Option<String> {
    let clean: String = raw
        .trim()
        .chars()
        .filter(|ch| {
            ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | ':' | '@' | '/' | '+' | '-')
        })
        .take(max_len)
        .collect();
    (!clean.is_empty()).then_some(clean)
}

fn sanitize_audit_label(raw: &str, max_len: usize) -> Option<String> {
    let mut out = String::new();
    let mut prev_space = false;
    for ch in raw.trim().chars() {
        if ch.is_control() {
            continue;
        }
        if ch.is_whitespace() {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
            continue;
        }
        prev_space = false;
        out.push(ch);
        if out.chars().count() >= max_len {
            break;
        }
    }
    let trimmed = out.trim().to_owned();
    (!trimmed.is_empty()).then_some(trimmed)
}

impl AgentAuditHeaders {
    pub fn to_http_headers(&self) -> Vec<(&'static str, String)> {
        let mut headers = Vec::with_capacity(4);
        if let Some(id) = sanitize_audit_token(&self.agent_id, 128) {
            headers.push(("x-sikemux-agent-id", id));
        }
        if let Some(name) = self
            .agent_name
            .as_deref()
            .and_then(|v| sanitize_audit_label(v, 64))
        {
            headers.push(("x-sikemux-agent-name", name));
        }
        if let Some(role) = self
            .agent_role
            .as_deref()
            .and_then(|v| sanitize_audit_label(v, 64))
        {
            headers.push(("x-sikemux-agent-role", role));
        }
        if let Some(plan_id) = self
            .plan_id
            .as_deref()
            .and_then(|v| sanitize_audit_token(v, 128))
        {
            headers.push(("x-sikemux-plan-id", plan_id));
        }
        headers
    }
}

/// Calls `server`'s accounts API as this host, signed with `server`'s isolated Ed25519 key.
pub async fn host_request_on(
    core: &Core,
    server: &ServerContext,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> CoreResult<reqwest::Response> {
    host_request_on_with_headers(core, server, method, path, body, &[]).await
}

/// Like [`host_request_on`], attaching extra headers (such as dual-actor agent audit headers)
/// even when `body` is `None`.
pub async fn host_request_on_with_headers(
    core: &Core,
    server: &ServerContext,
    method: Method,
    path: &str,
    body: Option<Value>,
    extra_headers: &[(&'static str, String)],
) -> CoreResult<reqwest::Response> {
    let body = body
        .map(|body| serde_json::to_vec(&body))
        .transpose()?
        .map(|bytes| Upload {
            bytes,
            content_type: "application/json".into(),
            headers: Vec::new(),
        });
    host_send_on_with_headers(core, server, method, path, body, extra_headers).await
}

/// A body sent as it is, such as a file's bytes, with what the server reads about it.
pub struct Upload {
    pub bytes: Vec<u8>,
    pub content_type: String,
    pub headers: Vec<(&'static str, String)>,
}

/// Calls the primary accounts API as this host, signed with its key over `body`.
pub async fn host_send(
    core: &Core,
    method: Method,
    path: &str,
    body: Option<Upload>,
) -> CoreResult<reqwest::Response> {
    let primary = core.servers().primary();
    host_send_on(core, &primary, method, path, body).await
}

/// Calls `server`'s accounts API as this host, signed with `server`'s key over `body`.
pub async fn host_send_on(
    core: &Core,
    server: &ServerContext,
    method: Method,
    path: &str,
    body: Option<Upload>,
) -> CoreResult<reqwest::Response> {
    host_send_on_with_headers(core, server, method, path, body, &[]).await
}

/// Like [`host_send_on`], attaching `extra_headers` regardless of whether `body` is present.
pub async fn host_send_on_with_headers(
    core: &Core,
    server: &ServerContext,
    method: Method,
    path: &str,
    body: Option<Upload>,
    extra_headers: &[(&'static str, String)],
) -> CoreResult<reqwest::Response> {
    let response = host_send_any_on_with_headers(server, method, path, body, extra_headers).await?;
    if !response.status().is_success() {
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
            super::show_on(core, server).await;
            return Err(CoreError::from(reason));
        }
        return Err(error_message(status, &said).into());
    }
    if server.account.pending_approval_reason().is_some() {
        server.account.clear_pending_approval();
        super::show_on(core, server).await;
    }
    Ok(response)
}

fn error_message(status: reqwest::StatusCode, body: &str) -> String {
    if let Ok(parsed) = sikemux_base::json::from_str::<crate::accounts::protocol::ApiError>(body) {
        let message = parsed.error.message.trim();
        if !message.is_empty() {
            return message.to_owned();
        }
    }
    let flat = serde_json::from_str::<Value>(body).ok();
    let said = flat.as_ref().and_then(|said| said.get("message")?.as_str());
    if let Some(message) = said.map(str::trim).filter(|message| !message.is_empty()) {
        return message.to_owned();
    }
    let trimmed = body.trim();
    if trimmed.is_empty() {
        format!("the accounts server answered {status}")
    } else {
        format!("the accounts server answered {status}: {trimmed}")
    }
}

/// Signs a request to the primary accounts API as this host, returning
/// `(api_origin, authorization_header, body_sha256_hex)`.
pub fn sign_host_request(
    core: &Core,
    method: &str,
    path: &str,
    body: &[u8],
) -> CoreResult<(String, String, String)> {
    let primary = core.servers().primary();
    sign_host_request_on(&primary, method, path, body)
}

/// Signs a request to `server`'s accounts API using `server`'s isolated Ed25519 host key.
pub fn sign_host_request_on(
    server: &ServerContext,
    method: &str,
    path: &str,
    body: &[u8],
) -> CoreResult<(String, String, String)> {
    let base = server
        .remote
        .signed_in_api()
        .ok_or_else(|| CoreError::from("this host is not signed in"))?;
    let body_sha256 = hex::encode(Sha256::digest(body));
    let time = unused_second(format!(
        "{} {method} {path} {body_sha256}",
        server.server_id
    ));
    let request = HostRequest {
        method: method.to_owned(),
        path: path.to_owned(),
        time,
        body_sha256: body_sha256.clone(),
    };
    let (key, signature) = server.remote.sign_host_request(&request)?;
    Ok((
        base.trim_end_matches('/').to_owned(),
        format!("SikemuxHost {key}.{}.{signature}", request.time),
        body_sha256,
    ))
}

/// Like [`host_send`], answering with whatever the primary server answered.
pub async fn host_send_any(
    core: &Core,
    method: Method,
    path: &str,
    body: Option<Upload>,
) -> CoreResult<reqwest::Response> {
    let primary = core.servers().primary();
    host_send_any_on(&primary, method, path, body).await
}

/// Like [`host_send_on`], answering with whatever `server` answered, using `server`'s isolated
/// HTTP client (with its own optional enterprise CA bundle).
pub async fn host_send_any_on(
    server: &ServerContext,
    method: Method,
    path: &str,
    body: Option<Upload>,
) -> CoreResult<reqwest::Response> {
    host_send_any_on_with_headers(server, method, path, body, &[]).await
}

/// Like [`host_send_any_on`], attaching `extra_headers` regardless of whether `body` is present.
pub async fn host_send_any_on_with_headers(
    server: &ServerContext,
    method: Method,
    path: &str,
    body: Option<Upload>,
    extra_headers: &[(&'static str, String)],
) -> CoreResult<reqwest::Response> {
    let body_bytes = body
        .as_ref()
        .map(|body| body.bytes.as_slice())
        .unwrap_or_default();
    let (base, authorization, body_sha256) =
        sign_host_request_on(server, method.as_str(), path, body_bytes)?;
    let mut sent = server
        .http_client()?
        .request(method, format!("{base}{path}"))
        .header("authorization", authorization);
    for (name, value) in extra_headers {
        sent = sent.header(*name, value);
    }
    if let Some(body) = body {
        sent = sent
            .header("content-type", body.content_type)
            .header("x-body-sha256", &body_sha256);
        for (name, value) in body.headers {
            sent = sent.header(name, value);
        }
        let sending = Duration::from_secs(body.bytes.len() as u64 / SLOWEST);
        sent = sent.timeout(PATIENCE + sending).body(body.bytes);
    }
    sent.send().await.map_err(|error| {
        CoreError::unreachable(
            &format!("the accounts server did not answer {path}"),
            &error,
        )
    })
}

/// How long a refusal asks to wait before asking again, from its Retry-After.
pub fn retry_after(response: &reqwest::Response) -> Option<Duration> {
    let seconds = response
        .headers()
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()?;
    Some(Duration::from_secs(seconds))
}

#[cfg(test)]
mod tests {
    use super::error_message;
    use reqwest::StatusCode;

    #[test]
    fn error_message_extracts_server_api_error_reason() {
        let json = r#"{"error":{"code":"bad_request","message":"A stashed prompt needs text or at least one file.","requestId":"req_123"}}"#;
        assert_eq!(
            error_message(StatusCode::BAD_REQUEST, json),
            "A stashed prompt needs text or at least one file."
        );
    }

    #[test]
    fn error_message_falls_back_for_non_json_and_empty_bodies() {
        assert_eq!(
            error_message(StatusCode::BAD_GATEWAY, "upstream unavailable"),
            "the accounts server answered 502 Bad Gateway: upstream unavailable"
        );
        assert_eq!(
            error_message(StatusCode::SERVICE_UNAVAILABLE, "  "),
            "the accounts server answered 503 Service Unavailable"
        );
    }
}
