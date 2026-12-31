//! Microsoft Graph OneDrive & SharePoint Files REST API v1.0 backend (`m365.files.list`, `m365.files.read`).
//!
//! Enforces strict path/ID validation, bounded file size caps (metadata + Content-Length +
//! streaming), SSRF/DNS-pinning + `EgressMode` checks on every download redirect hop, cross-origin
//! `Authorization` stripping, HTML/invisible-Unicode sanitization, and nonce-bounded untrusted
//! envelopes.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt as _;
use reqwest::header::{AUTHORIZATION, LOCATION};
use reqwest::StatusCode;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use url::Url;

use crate::cli::protocol::HarnessRequest;
use crate::server::egress_proxy::{self, EgressCheckInput};
use crate::server::mail::outlook::{
    encode_graph_id_segment, escape_odata_string, validate_graph_id,
};
use crate::server::mail::sanitize::{
    sanitize_html_to_text, sanitize_plain_text, strip_invisible_unicode,
};
use crate::server::parts::Parts;
use crate::server::Core;

use super::auth::{
    force_refresh_token, is_unauthorized, resolve_account, resolve_bearer_token, M365Service,
};
use super::{mark_m365_read_taint, str_param, wrap_untrusted_m365};

const GRAPH_BASE: &str = "https://graph.microsoft.com/v1.0";
pub(crate) const MAX_FILE_BYTES: usize = 2 * 1024 * 1024; // 2 MiB hard cap
const DEFAULT_MAX_CHARS: usize = 32_000;
const MAX_CHARS_LIMIT: usize = 100_000;
const MAX_PATH_LEN: usize = 512;
const MAX_DOWNLOAD_REDIRECTS: usize = 3;

#[derive(Deserialize)]
struct DriveItemsResponse {
    #[serde(default)]
    value: Vec<RawDriveItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawDriveItem {
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    size: Option<u64>,
    #[serde(default)]
    web_url: Option<String>,
    #[serde(default)]
    last_modified_date_time: Option<String>,
    #[serde(default)]
    folder: Option<RawFolderFacet>,
    #[serde(default)]
    file: Option<RawFileFacet>,
    #[serde(default)]
    parent_reference: Option<RawParentRef>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawFolderFacet {
    #[serde(default)]
    child_count: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawFileFacet {
    #[serde(default)]
    mime_type: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawParentRef {
    #[serde(default)]
    drive_id: Option<String>,
    #[serde(default)]
    path: Option<String>,
}

/// Validates a OneDrive/SharePoint drive-relative path and returns a safely percent-encoded path
/// with no traversal (`..`, `.`), backslash, scheme, query/fragment, or control characters.
pub(crate) fn validate_and_encode_drive_path(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_matches('/');
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.len() > MAX_PATH_LEN {
        return Err(format!(
            "drive path exceeds maximum length ({MAX_PATH_LEN} chars)"
        ));
    }
    if trimmed.contains("://") {
        return Err("drive path must be a relative path, not a URL".to_owned());
    }
    if trimmed.chars().any(|c| {
        c.is_control() || matches!(c, '\\' | '?' | '#' | '%' | ':' | '<' | '>' | '"' | '\0')
    }) {
        return Err("drive path contains forbidden characters".to_owned());
    }
    let mut encoded_segments = Vec::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err("drive path contains forbidden traversal or empty segment".to_owned());
        }
        encoded_segments.push(percent_encode_segment(seg));
    }
    Ok(encoded_segments.join("/"))
}

fn percent_encode_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for &b in seg.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn drive_prefix(site_id: Option<&str>, drive_id: Option<&str>) -> Result<String, String> {
    if let Some(did) = drive_id {
        let safe = encode_graph_id_segment(&validate_graph_id(did, "driveId")?);
        return Ok(format!("{GRAPH_BASE}/drives/{safe}"));
    }
    if let Some(sid) = site_id {
        let safe = encode_graph_id_segment(&validate_graph_id(sid, "siteId")?);
        return Ok(format!("{GRAPH_BASE}/sites/{safe}/drive"));
    }
    Ok(format!("{GRAPH_BASE}/me/drive"))
}

pub(crate) async fn tool_list(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let account = resolve_account(
        core,
        M365Service::Files,
        str_param(&request.params, "account"),
    )?;
    let site_id = str_param(&request.params, "siteId");
    let drive_id = str_param(&request.params, "driveId");
    let folder_id = str_param(&request.params, "folderId")
        .map(|id| validate_graph_id(id, "folderId"))
        .transpose()?;
    let encoded_path = str_param(&request.params, "path")
        .map(validate_and_encode_drive_path)
        .transpose()?;
    let query = str_param(&request.params, "query");
    let limit = request
        .params
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(25)
        .clamp(1, 50) as usize;

    let prefix = drive_prefix(site_id, drive_id)?;
    let url = if let Some(q) = query {
        let safe_q = escape_odata_string(&q.chars().take(160).collect::<String>());
        let encoded_q = percent_encode_segment(&safe_q);
        format!("{prefix}/root/search(q='{encoded_q}')")
    } else if let Some(fid) = folder_id.as_deref() {
        format!("{prefix}/items/{}/children", encode_graph_id_segment(fid))
    } else if let Some(path) = encoded_path.as_deref().filter(|p| !p.is_empty()) {
        format!("{prefix}/root:/{path}:/children")
    } else {
        format!("{prefix}/root/children")
    };

    let token = resolve_bearer_token(core, &account).await?;
    let raw_items = match fetch_items(core.m365().http(), &token, &url, limit).await {
        Ok(items) => items,
        Err(err) if is_unauthorized(&err) => {
            if let Some(refreshed) = force_refresh_token(core, &account, &token).await {
                fetch_items(core.m365().http(), &refreshed, &url, limit).await?
            } else {
                return Err(err);
            }
        }
        Err(err) => return Err(err),
    };

    let count = raw_items.len();
    let lines: Vec<String> = raw_items.into_iter().map(format_item_line).collect();
    let envelope = wrap_untrusted_m365("files_list", &account.alias, "listing", &lines.join("\n"));
    mark_m365_read_taint(
        core,
        request.agent_id.as_deref(),
        &account,
        "m365.files.list",
    );

    Ok(json!({
        "account": account.alias,
        "count": count,
        "envelope": envelope,
    }))
}

pub(crate) async fn tool_read(core: &Arc<Core>, request: &HarnessRequest) -> Result<Value, String> {
    let account = resolve_account(
        core,
        M365Service::Files,
        str_param(&request.params, "account"),
    )?;
    let site_id = str_param(&request.params, "siteId");
    let drive_id = str_param(&request.params, "driveId");
    let item_id = str_param(&request.params, "itemId")
        .map(|id| validate_graph_id(id, "itemId"))
        .transpose()?;
    let encoded_path = str_param(&request.params, "path")
        .map(validate_and_encode_drive_path)
        .transpose()?;
    if item_id.is_none() && encoded_path.as_deref().unwrap_or("").is_empty() {
        return Err("m365_files_read requires either `itemId` or a non-empty `path`".to_owned());
    }
    let max_bytes = request
        .params
        .get("maxBytes")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(MAX_FILE_BYTES)
        .clamp(1024, MAX_FILE_BYTES);
    let max_chars = request
        .params
        .get("maxChars")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(DEFAULT_MAX_CHARS)
        .clamp(100, MAX_CHARS_LIMIT);

    let prefix = drive_prefix(site_id, drive_id)?;
    let (meta_url, content_url, resource_label) = if let Some(id) = item_id.as_deref() {
        let encoded_id = encode_graph_id_segment(id);
        (
            format!("{prefix}/items/{encoded_id}"),
            format!("{prefix}/items/{encoded_id}/content"),
            id.to_owned(),
        )
    } else {
        let path = encoded_path.as_deref().unwrap_or_default();
        (
            format!("{prefix}/root:/{path}"),
            format!("{prefix}/root:/{path}:/content"),
            path.to_owned(),
        )
    };

    let mut token = resolve_bearer_token(core, &account).await?;
    let meta = match fetch_item_meta(core.m365().http(), &token, &meta_url).await {
        Ok(m) => m,
        Err(err) if is_unauthorized(&err) => {
            if let Some(refreshed) = force_refresh_token(core, &account, &token).await {
                token = refreshed;
                fetch_item_meta(core.m365().http(), &token, &meta_url).await?
            } else {
                return Err(err);
            }
        }
        Err(err) => return Err(err),
    };

    if meta.folder.is_some() {
        return Err(
            "target is a folder; use `m365_files_list` to browse folder contents".to_owned(),
        );
    }
    if let Some(size) = meta.size {
        if size as usize > max_bytes {
            return Err(format!(
                "file size ({size} bytes) exceeds allowed limit ({max_bytes} bytes)"
            ));
        }
    }

    let (bytes, content_type_hdr) = download_bounded_pinned(
        core,
        request.agent_id.as_deref(),
        &content_url,
        &token,
        max_bytes,
    )
    .await?;

    let mime_type = meta
        .file
        .as_ref()
        .and_then(|f| f.mime_type.as_deref())
        .or(content_type_hdr.as_deref())
        .unwrap_or("application/octet-stream")
        .to_owned();
    let name = strip_invisible_unicode(meta.name.as_deref().unwrap_or(&resource_label));
    let sha256 = hex::encode(Sha256::digest(&bytes));

    mark_m365_read_taint(
        core,
        request.agent_id.as_deref(),
        &account,
        "m365.files.read",
    );

    let is_text = is_text_mime(&mime_type) || std::str::from_utf8(&bytes).is_ok();
    let byte_len = bytes.len();
    let web_url_note = meta
        .web_url
        .as_deref()
        .map(strip_invisible_unicode)
        .filter(|s| !s.is_empty());

    if is_text {
        let mime_for_blocking = mime_type.clone();
        let (bounded, truncated) = sikemux_base::runtime::spawn_blocking(move || {
            let raw_text = String::from_utf8_lossy(&bytes);
            let cleaned = if mime_for_blocking.to_ascii_lowercase().contains("html") {
                sanitize_html_to_text(&raw_text)
            } else {
                sanitize_plain_text(&raw_text)
            };
            let truncated = cleaned.chars().count() > max_chars;
            let bounded: String = cleaned.chars().take(max_chars).collect();
            (bounded, truncated)
        })
        .await
        .map_err(|err| format!("OneDrive file text extraction failed: {err}"))?;

        let mut content = format!("Name: {name}\n");
        if let Some(url) = web_url_note.as_deref() {
            content.push_str(&format!("WebUrl: {url}\n"));
        }
        content.push('\n');
        content.push_str(&bounded);
        let envelope = wrap_untrusted_m365("file", &account.alias, &meta.id, &content);
        Ok(json!({
            "account": account.alias,
            "id": meta.id,
            "mimeType": mime_type,
            "size": byte_len,
            "sha256": sha256,
            "truncated": truncated,
            "envelope": envelope,
        }))
    } else {
        let mut content = format!("Name: {name}\n");
        if let Some(url) = web_url_note.as_deref() {
            content.push_str(&format!("WebUrl: {url}\n"));
        }
        content.push_str("Binary file verified within size limit; inline text extraction skipped.");
        let envelope = wrap_untrusted_m365("file", &account.alias, &meta.id, &content);
        Ok(json!({
            "account": account.alias,
            "id": meta.id,
            "mimeType": mime_type,
            "size": byte_len,
            "sha256": sha256,
            "binary": true,
            "envelope": envelope,
        }))
    }
}

async fn fetch_items(
    client: &reqwest::Client,
    token: &str,
    url: &str,
    limit: usize,
) -> Result<Vec<RawDriveItem>, String> {
    let top = limit.clamp(1, 50).to_string();
    let select = "id,name,size,webUrl,lastModifiedDateTime,folder,file,parentReference";
    let resp = client
        .get(url)
        .bearer_auth(token)
        .header("Accept", "application/json")
        .query(&[("$top", top.as_str()), ("$select", select)])
        .send()
        .await
        .map_err(|error| format!("Microsoft Graph drive list failed: {error}"))?;
    let resp = check_status(resp, "Microsoft Graph drive list").await?;
    let text = resp
        .text()
        .await
        .map_err(|error| format!("failed to read Microsoft Graph drive list: {error}"))?;
    let parsed: DriveItemsResponse = sikemux_base::json::from_str(&text)
        .map_err(|error| format!("failed to parse Microsoft Graph drive list JSON: {error}"))?;
    Ok(parsed.value)
}

async fn fetch_item_meta(
    client: &reqwest::Client,
    token: &str,
    url: &str,
) -> Result<RawDriveItem, String> {
    let select = "id,name,size,webUrl,lastModifiedDateTime,folder,file,parentReference";
    let resp = client
        .get(url)
        .bearer_auth(token)
        .header("Accept", "application/json")
        .query(&[("$select", select)])
        .send()
        .await
        .map_err(|error| format!("Microsoft Graph item metadata failed: {error}"))?;
    let resp = check_status(resp, "Microsoft Graph item metadata").await?;
    let text = resp
        .text()
        .await
        .map_err(|error| format!("failed to read Microsoft Graph item metadata: {error}"))?;
    sikemux_base::json::from_str(&text)
        .map_err(|error| format!("failed to parse Microsoft Graph item metadata JSON: {error}"))
}

/// Downloads a OneDrive/SharePoint file with manual redirect handling, stripping `Authorization`
/// on cross-origin redirects, validating EVERY hop with `egress_proxy` policy + DNS pinning,
/// and enforcing `max_bytes` strictly during streaming.
async fn download_bounded_pinned(
    core: &Core,
    agent_id: Option<&str>,
    initial_url: &str,
    token: &str,
    max_bytes: usize,
) -> Result<(Vec<u8>, Option<String>), String> {
    let mut current_url =
        Url::parse(initial_url).map_err(|err| format!("invalid Graph download URL: {err}"))?;
    let initial_origin = origin_tuple(&current_url);
    let mut send_auth = true;

    let taint = agent_id
        .map(|id| core.space().taint().state(id))
        .unwrap_or_default();
    let org_policy = agent_id
        .and_then(|id| crate::server::exec_policy::resolve_policy_for_agent(core, id))
        .unwrap_or_default();
    let approved_hosts = HashSet::new();
    let empty_headers = hyper::HeaderMap::new();

    for _hop in 0..=MAX_DOWNLOAD_REDIRECTS {
        if current_url.scheme() != "https" {
            return Err("refusing non-HTTPS file download redirect".to_owned());
        }
        if !current_url.username().is_empty() || current_url.password().is_some() {
            return Err(
                "refusing OneDrive download redirect with embedded URL credentials".to_owned(),
            );
        }
        let host = current_url
            .host_str()
            .ok_or_else(|| "download URL missing host".to_owned())?
            .to_owned();
        let port = current_url.port_or_known_default().unwrap_or(443);
        let pq = match current_url.query() {
            Some(q) => format!("{}?{q}", current_url.path()),
            None => current_url.path().to_owned(),
        };

        egress_proxy::evaluate_egress_policy(&EgressCheckInput {
            host: &host,
            port,
            method: &hyper::Method::GET,
            path_and_query: &pq,
            headers: &empty_headers,
            taint: &taint,
            org_policy: &org_policy,
            approved_hosts: &approved_hosts,
        })?;

        let pinned_addr = egress_proxy::resolve_and_validate_target(
            &host,
            port,
            #[cfg(test)]
            None,
        )
        .await?;

        let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(25))
            .resolve(&host, pinned_addr)
            .build()
            .map_err(|err| format!("failed to build pinned download client: {err}"))?;

        let mut req = client.get(current_url.clone());
        if send_auth {
            req = req.header(AUTHORIZATION, format!("Bearer {token}"));
        }
        let resp = req
            .send()
            .await
            .map_err(|err| format!("OneDrive download request failed: {err}"))?;
        let status = resp.status();
        if status.is_redirection() {
            let Some(loc) = resp.headers().get(LOCATION).and_then(|v| v.to_str().ok()) else {
                return Err(format!(
                    "OneDrive download redirect {status} missing Location"
                ));
            };
            let next_url = current_url
                .join(loc)
                .map_err(|err| format!("invalid OneDrive redirect URL: {err}"))?;
            if origin_tuple(&next_url) != initial_origin {
                send_auth = false;
            }
            current_url = next_url;
            continue;
        }
        let resp = check_status(resp, "Microsoft Graph file download").await?;
        if let Some(cl) = resp.content_length() {
            if cl as usize > max_bytes {
                return Err(format!(
                    "download Content-Length ({cl} bytes) exceeds limit ({max_bytes} bytes)"
                ));
            }
        }
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let mut buf = Vec::new();
        let mut stream = resp.bytes_stream();
        while let Some(chunk_res) = stream.next().await {
            let chunk =
                chunk_res.map_err(|err| format!("failed reading OneDrive file stream: {err}"))?;
            if buf.len().saturating_add(chunk.len()) > max_bytes {
                return Err(format!(
                    "download exceeded maximum allowed size ({max_bytes} bytes)"
                ));
            }
            buf.extend_from_slice(&chunk);
        }
        return Ok((buf, content_type));
    }

    Err(format!(
        "too many redirects while downloading OneDrive file (>{MAX_DOWNLOAD_REDIRECTS})"
    ))
}

fn origin_tuple(url: &Url) -> (String, String, u16) {
    (
        url.scheme().to_ascii_lowercase(),
        url.host_str().unwrap_or_default().to_ascii_lowercase(),
        url.port_or_known_default().unwrap_or(443),
    )
}

fn is_text_mime(mime: &str) -> bool {
    let lower = mime.to_ascii_lowercase();
    lower.starts_with("text/")
        || lower.contains("json")
        || lower.contains("xml")
        || lower.contains("yaml")
        || lower.contains("csv")
        || lower.contains("javascript")
        || lower.contains("markdown")
}

fn format_item_line(item: RawDriveItem) -> String {
    let kind = if item.folder.is_some() {
        "folder"
    } else {
        "file"
    };
    let name = strip_invisible_unicode(item.name.as_deref().unwrap_or("(unnamed)"));
    let mut parts = vec![format!("[{kind}] id={} name={name}", item.id)];
    if let Some(size) = item.size {
        parts.push(format!("size={size}"));
    }
    if let Some(mime) = item.file.and_then(|f| f.mime_type) {
        parts.push(format!("mime={}", strip_invisible_unicode(&mime)));
    }
    if let Some(children) = item.folder.and_then(|f| f.child_count) {
        parts.push(format!("children={children}"));
    }
    if let Some(modified) = item.last_modified_date_time {
        parts.push(format!("modified={}", strip_invisible_unicode(&modified)));
    }
    if let Some(parent) = item.parent_reference {
        if let Some(did) = parent.drive_id {
            parts.push(format!("driveId={}", strip_invisible_unicode(&did)));
        }
        if let Some(path) = parent.path {
            parts.push(format!("parentPath={}", strip_invisible_unicode(&path)));
        }
    }
    if let Some(url) = item.web_url {
        parts.push(format!("webUrl={}", strip_invisible_unicode(&url)));
    }
    parts.join(" | ")
}

async fn check_status(resp: reqwest::Response, label: &str) -> Result<reqwest::Response, String> {
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    let body = resp.text().await.unwrap_or_default();
    let snippet: String = body.chars().take(280).collect();
    if status == StatusCode::UNAUTHORIZED {
        return Err(format!(
            "{label} returned HTTP 401 (unauthorized): {snippet}"
        ));
    }
    Err(format!("{label} returned HTTP {status}: {snippet}"))
}
