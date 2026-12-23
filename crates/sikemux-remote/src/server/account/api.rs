//! Calling the accounts API as this host, signed with its key.

use crate::server::remote_state::RemoteParts;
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

use super::super::{Core, CoreError, CoreResult};

/// How long a request may take, and the slowest it may send its body past that, in bytes a second.
const PATIENCE: Duration = Duration::from_secs(20);
const SLOWEST: u64 = 64 * 1024;

/// How long the accounts server remembers a signature, refusing it if it comes again.
const SIGNATURE_MEMORY_SECS: u64 = 60;

async fn as_host_value(
    core: &Core,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> CoreResult<Value> {
    let answer = host_request(core, method, path, body).await?;
    let body = answer.bytes().await.map_err(|error| {
        CoreError::unreachable(
            &format!("the accounts server's answer to {path} broke off"),
            &error,
        )
    })?;
    serde_json::from_slice(&body).map_err(|error| {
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
    let value = as_host_value(core, method, path, body).await?;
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

/// Calls the accounts API as this host, signed with its key, for an answer
/// with nothing to read.
pub async fn host_request(
    core: &Core,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> CoreResult<reqwest::Response> {
    let body = body
        .map(|body| serde_json::to_vec(&body))
        .transpose()?
        .map(|bytes| Upload {
            bytes,
            content_type: "application/json".into(),
            headers: Vec::new(),
        });
    host_send(core, method, path, body).await
}

/// A body sent as it is, such as a file's bytes, with what the server reads about it.
pub struct Upload {
    pub bytes: Vec<u8>,
    pub content_type: String,
    pub headers: Vec<(&'static str, String)>,
}

/// Calls the accounts API as this host, signed with its key over `body`, whose hash goes along
/// so the server can check it before reading the body.
pub async fn host_send(
    core: &Core,
    method: Method,
    path: &str,
    body: Option<Upload>,
) -> CoreResult<reqwest::Response> {
    let response = host_send_any(core, method, path, body).await?;
    if !response.status().is_success() {
        let status = response.status();
        let said = response.text().await.unwrap_or_default();
        if let Some(reason) =
            crate::accounts::auth_config::device_pending_approval_reason(status.as_u16(), &said)
        {
            core.account().set_pending_approval(Some(reason.clone()));
            super::show(core).await;
            return Err(CoreError::from(reason));
        }
        return Err(error_message(status, &said).into());
    }
    if core.account().pending_approval_reason().is_some() {
        core.account().clear_pending_approval();
        super::show(core).await;
    }
    Ok(response)
}

fn error_message(status: reqwest::StatusCode, body: &str) -> String {
    if let Ok(parsed) = serde_json::from_str::<crate::accounts::protocol::ApiError>(body) {
        let message = parsed.error.message.trim();
        if !message.is_empty() {
            return message.to_owned();
        }
    }
    let trimmed = body.trim();
    if trimmed.is_empty() {
        format!("the accounts server answered {status}")
    } else {
        format!("the accounts server answered {status}: {trimmed}")
    }
}

/// Signs a request to the accounts API as this host, returning
/// `(api_origin, authorization_header, body_sha256_hex)`.
pub fn sign_host_request(
    core: &Core,
    method: &str,
    path: &str,
    body: &[u8],
) -> CoreResult<(String, String, String)> {
    let base = core
        .remote()
        .signed_in_api()
        .ok_or_else(|| CoreError::from("this host is not signed in"))?;
    let body_sha256 = hex::encode(Sha256::digest(body));
    let time = unused_second(format!("{method} {path} {body_sha256}"));
    let request = HostRequest {
        method: method.to_owned(),
        path: path.to_owned(),
        time,
        body_sha256: body_sha256.clone(),
    };
    let (key, signature) = core.remote().sign_host_request(&request)?;
    Ok((
        base.trim_end_matches('/').to_owned(),
        format!("SikemuxHost {key}.{}.{signature}", request.time),
        body_sha256,
    ))
}

/// Like [`host_send`], answering with whatever the server answered.
pub async fn host_send_any(
    core: &Core,
    method: Method,
    path: &str,
    body: Option<Upload>,
) -> CoreResult<reqwest::Response> {
    let body_bytes = body
        .as_ref()
        .map(|body| body.bytes.as_slice())
        .unwrap_or_default();
    let (base, authorization, body_sha256) =
        sign_host_request(core, method.as_str(), path, body_bytes)?;
    let mut sent = crate::accounts::client()
        .map_err(CoreError::from)?
        .request(method, format!("{base}{path}"))
        .header("authorization", authorization);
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
