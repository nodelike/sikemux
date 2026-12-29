//! Connector-specific incremental SaaS ingestion adapters (Slack, Notion, HubSpot, Stripe,
//! Google Drive, Gmail).

pub(crate) mod gmail;
pub(crate) mod google_drive;
pub(crate) mod hubspot;
pub(crate) mod notion;
pub(crate) mod slack;
pub(crate) mod stripe;

use reqwest::StatusCode;
use serde::de::DeserializeOwned;
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use super::types::{AdapterError, SaasConnectorKind, SaasIngestionAdapter};

pub(crate) const MAX_API_JSON_BYTES: usize = 4 * 1024 * 1024;
pub(crate) const MAX_EXPORT_TEXT_BYTES: usize = 512 * 1024;
const MAX_ERROR_BODY_BYTES: usize = 4 * 1024;
const DEFAULT_RATE_LIMIT_MS: u64 = 60_000;

pub(crate) fn adapter_for(kind: SaasConnectorKind) -> Box<dyn SaasIngestionAdapter> {
    match kind {
        SaasConnectorKind::Slack => Box::new(slack::SlackAdapter),
        SaasConnectorKind::Notion => Box::new(notion::NotionAdapter),
        SaasConnectorKind::HubSpot => Box::new(hubspot::HubSpotAdapter),
        SaasConnectorKind::Stripe => Box::new(stripe::StripeAdapter),
        SaasConnectorKind::GoogleDrive => Box::new(google_drive::GoogleDriveAdapter),
        SaasConnectorKind::Gmail => Box::new(gmail::GmailAdapter),
    }
}

pub(crate) async fn check_http_status(
    resp: reqwest::Response,
    label: &str,
) -> Result<reqwest::Response, AdapterError> {
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    let retry_after_ms = resp
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map(|secs| secs.saturating_mul(1_000).max(1_000));
    let snippet = read_bounded_bytes(resp, MAX_ERROR_BODY_BYTES)
        .await
        .map(|b| String::from_utf8_lossy(&b).trim().to_owned())
        .unwrap_or_default();
    let msg = if snippet.is_empty() {
        format!("{label} returned HTTP {}", status.as_u16())
    } else {
        format!("{label} returned HTTP {}: {snippet}", status.as_u16())
    };
    if status == StatusCode::TOO_MANY_REQUESTS {
        return Err(AdapterError::RateLimited {
            retry_after_ms: retry_after_ms.unwrap_or(DEFAULT_RATE_LIMIT_MS),
            message: msg,
        });
    }
    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        return Err(AdapterError::Unauthorized(msg));
    }
    if status.is_server_error() || status == StatusCode::REQUEST_TIMEOUT {
        return Err(AdapterError::Transient(msg));
    }
    Err(AdapterError::Fatal(msg))
}

pub(crate) async fn read_bounded_bytes(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, AdapterError> {
    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| AdapterError::Transient(format!("failed reading response body: {e}")))?
    {
        let remaining = max_bytes.saturating_sub(buf.len());
        if remaining == 0 {
            break;
        }
        let take = chunk.len().min(remaining);
        if let Some(slice) = chunk.get(..take) {
            buf.extend_from_slice(slice);
        }
    }
    Ok(buf)
}

pub(crate) async fn read_bounded_json<T: DeserializeOwned>(
    resp: reqwest::Response,
    label: &str,
    max_bytes: usize,
) -> Result<T, AdapterError> {
    let bytes = read_bounded_bytes(resp, max_bytes).await?;
    sikemux_base::json::from_slice(&bytes)
        .map_err(|e| AdapterError::Fatal(format!("invalid JSON from {label}: {e}")))
}

pub(crate) fn parse_rfc3339_ms(raw: &str) -> Option<u64> {
    let dt = OffsetDateTime::parse(raw.trim(), &Rfc3339).ok()?;
    let ms = dt.unix_timestamp_nanos() / 1_000_000;
    u64::try_from(ms).ok()
}

pub(crate) fn first_line_clipped(text: &str, max_chars: usize) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let clipped: String = line.chars().take(max_chars).collect();
    if line.chars().count() > max_chars {
        format!("{clipped}…")
    } else {
        clipped
    }
}

pub(crate) fn slug_token(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_matches('-').chars().take(48).collect()
}
