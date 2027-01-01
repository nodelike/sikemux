//! SSRF-hardened, DNS-pinned, size-bounded core `web.fetch` engine.

use std::collections::HashSet;
#[cfg(test)]
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt as _;
use reqwest::header::{ACCEPT, CONTENT_TYPE, LOCATION, USER_AGENT};
use serde_json::{json, Value};
use url::Url;

use crate::cli::protocol::HarnessRequest;
use crate::server::egress_proxy::{self, EgressCheckInput};
use crate::server::mail::sanitize::sanitize_plain_text;
use crate::server::parts::Parts;
use crate::server::Core;

use super::extract::{extract_title, html_to_markdown, html_to_text, truncate_chars_flag};
use super::{str_param, wrap_untrusted_web};

pub(crate) const MAX_WEB_BODY_BYTES: usize = 2 * 1024 * 1024; // 2 MiB hard streaming cap
const DEFAULT_MAX_CHARS: usize = 24_000;
const MAX_CHARS_LIMIT: usize = 100_000;
const MAX_URL_LEN: usize = 4096;
const MAX_REDIRECTS: usize = 5;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const WEB_USER_AGENT: &str = "SikemuxWebFetch/1.0 (+https://sikemux.com)";

#[derive(Clone, Debug)]
pub(crate) struct FetchedResponse {
    pub(crate) final_url: String,
    pub(crate) status: u16,
    pub(crate) content_type: String,
    pub(crate) body: Vec<u8>,
}

/// Validates raw URL syntax BEFORE `Url::parse` canonicalizes integer/hex/octal IPs, then
/// enforces HTTP(S) scheme, no embedded credentials, and SSRF/metadata/private-IP blocking.
pub(crate) fn validate_and_parse_web_url(raw: &str) -> Result<Url, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("`url` is required".to_owned());
    }
    if trimmed.len() > MAX_URL_LEN {
        return Err(format!(
            "URL exceeds maximum allowed length ({MAX_URL_LEN} chars)"
        ));
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return Err(
            "URL contains forbidden control, whitespace, or backslash characters".to_owned(),
        );
    }

    // Check raw host BEFORE `Url::parse` canonicalizes decimal/hex/octal IPv4 literals.
    if let Some((_, after_scheme)) = trimmed.split_once("://") {
        let authority = after_scheme
            .split(['/', '?', '#'])
            .next()
            .unwrap_or_default();
        if authority.contains('@') {
            return Err("URL must not embed credentials".to_owned());
        }
        if !authority.starts_with('[') {
            let raw_host = authority.split(':').next().unwrap_or_default();
            if egress_proxy::is_obfuscated_ip_literal(raw_host) {
                return Err(format!(
                    "403 Forbidden (Sikemux SSRF Guard): obfuscated IP literal `{raw_host}` rejected"
                ));
            }
        }
    }

    let url = Url::parse(trimmed).map_err(|err| format!("invalid URL `{trimmed}`: {err}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(format!(
            "unsupported URL scheme `{}`; only http:// and https:// are permitted",
            url.scheme()
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("URL must not embed credentials".to_owned());
    }
    let host = url
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| "URL must include a host".to_owned())?;
    let normalized = egress_proxy::validate_host_syntax(host)?;
    if let Ok(ip) = normalized.parse::<std::net::IpAddr>() {
        if let Some(reason) = egress_proxy::blocked_ip_reason(ip) {
            return Err(format!(
                "403 Forbidden (Sikemux SSRF Guard): blocked target {normalized} ({reason})"
            ));
        }
    }
    Ok(url)
}

/// Fetches a URL through Sikemux's trust kernel:
/// 1. Enforces `ExternalChatTaint`, org `EgressMode` (`Offline`/`AllowlistOnly`), credential/entropy
///    checks, exfil-sink checks, and Lethal-Trifecta via `egress_proxy::evaluate_egress_policy`.
/// 2. Resolves DNS once and checks EVERY returned IP (`resolve_and_validate_target`) to prevent
///    SSRF and DNS rebinding.
/// 3. Pins the validated `SocketAddr` directly into `reqwest::ClientBuilder::resolve` and follows
///    redirects manually (max 5 hops), re-running all checks on every hop and stripping sensitive
///    headers on cross-origin redirects.
/// 4. Streams response bytes with a strict `max_bytes` cap.
pub(crate) async fn fetch_pinned_checked(
    core: &Core,
    agent_id: Option<&str>,
    raw_url: &str,
    extra_headers: &[(&str, &str)],
    max_bytes: usize,
    #[cfg(test)] test_override: Option<SocketAddr>,
) -> Result<FetchedResponse, String> {
    if let Some(aid) = agent_id {
        core.space().taint().check_external_chat_tool_with_access(
            aid,
            "",
            "web.fetch",
            &Value::Null,
            crate::server::space::taint::ExternalChatToolAccess::default(),
        )?;
    }

    let taint = agent_id
        .map(|id| core.space().taint().state(id))
        .unwrap_or_default();
    let org_policy = agent_id
        .and_then(|id| crate::server::exec_policy::resolve_policy_for_agent(core, id))
        .unwrap_or_default();
    let approved_hosts = HashSet::new();

    let mut current_url = validate_and_parse_web_url(raw_url)?;
    let initial_origin = origin_tuple(&current_url);
    let mut keep_extra_headers = true;

    let mut hyper_headers = hyper::HeaderMap::new();
    for &(k, v) in extra_headers {
        if let (Ok(name), Ok(val)) = (
            hyper::header::HeaderName::from_bytes(k.as_bytes()),
            hyper::header::HeaderValue::from_str(v),
        ) {
            hyper_headers.insert(name, val);
        }
    }

    for _hop in 0..=MAX_REDIRECTS {
        let host = current_url
            .host_str()
            .ok_or_else(|| "URL missing host".to_owned())?
            .to_owned();
        let port = current_url.port_or_known_default().unwrap_or(443);
        let pq = match current_url.query() {
            Some(q) => format!("{}?{q}", current_url.path()),
            None => current_url.path().to_owned(),
        };

        let check_headers = if keep_extra_headers {
            &hyper_headers
        } else {
            &hyper::HeaderMap::new()
        };
        egress_proxy::evaluate_egress_policy(&EgressCheckInput {
            host: &host,
            port,
            method: &hyper::Method::GET,
            path_and_query: &pq,
            headers: check_headers,
            taint: &taint,
            org_policy: &org_policy,
            approved_hosts: &approved_hosts,
        })?;

        let pinned_addr = egress_proxy::resolve_and_validate_target(
            &host,
            port,
            #[cfg(test)]
            test_override,
        )
        .await?;

        let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .resolve(&host, pinned_addr)
            .build()
            .map_err(|err| format!("failed to build pinned HTTP client: {err}"))?;

        let mut req = client
            .get(current_url.clone())
            .header(USER_AGENT, WEB_USER_AGENT)
            .header(
                ACCEPT,
                "text/html,application/xhtml+xml,text/plain,application/json,application/xml;q=0.9,*/*;q=0.1",
            );
        if keep_extra_headers {
            for &(k, v) in extra_headers {
                req = req.header(k, v);
            }
        }

        let resp = req
            .send()
            .await
            .map_err(|err| format!("web fetch request to `{host}` failed: {err}"))?;
        let status = resp.status();
        if status.is_redirection() {
            let Some(loc) = resp.headers().get(LOCATION).and_then(|v| v.to_str().ok()) else {
                return Err(format!("HTTP {status} redirect missing Location header"));
            };
            let joined = current_url
                .join(loc)
                .map_err(|err| format!("invalid redirect URL: {err}"))?;
            let validated_next = validate_and_parse_web_url(joined.as_str())?;
            if origin_tuple(&validated_next) != initial_origin {
                keep_extra_headers = false;
            }
            current_url = validated_next;
            continue;
        }

        if let Some(cl) = resp.content_length() {
            if cl as usize > max_bytes {
                return Err(format!(
                    "response Content-Length ({cl} bytes) exceeds maximum allowed size ({max_bytes} bytes)"
                ));
            }
        }

        let content_type = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("application/octet-stream")
            .to_owned();

        let mut body = Vec::new();
        let mut stream = resp.bytes_stream();
        while let Some(chunk_res) = stream.next().await {
            let chunk = chunk_res.map_err(|err| format!("failed reading response body: {err}"))?;
            if body.len().saturating_add(chunk.len()) > max_bytes {
                return Err(format!(
                    "response body exceeded maximum allowed size ({max_bytes} bytes)"
                ));
            }
            body.extend_from_slice(&chunk);
        }

        return Ok(FetchedResponse {
            final_url: current_url.to_string(),
            status: status.as_u16(),
            content_type,
            body,
        });
    }

    Err(format!("too many redirects (>{MAX_REDIRECTS})"))
}

pub(crate) async fn tool_fetch(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    tool_fetch_inner(
        core,
        request,
        #[cfg(test)]
        None,
    )
    .await
}

pub(crate) async fn tool_fetch_inner(
    core: &Arc<Core>,
    request: &HarnessRequest,
    #[cfg(test)] test_override: Option<SocketAddr>,
) -> Result<Value, String> {
    let raw_url = str_param(&request.params, "url")
        .ok_or_else(|| "`url` is required for web_fetch".to_owned())?;
    let format = str_param(&request.params, "format").unwrap_or("markdown");
    if !matches!(format, "markdown" | "text") {
        return Err("`format` must be \"markdown\" or \"text\"".to_owned());
    }
    let max_chars = request
        .params
        .get("maxChars")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(DEFAULT_MAX_CHARS)
        .clamp(200, MAX_CHARS_LIMIT);

    let fetched = fetch_pinned_checked(
        core,
        request.agent_id.as_deref(),
        raw_url,
        &[],
        MAX_WEB_BODY_BYTES,
        #[cfg(test)]
        test_override,
    )
    .await?;

    let final_host = Url::parse(&fetched.final_url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_else(|| "web".to_owned());

    // ALWAYS mark the calling agent tainted whenever external web data is retrieved.
    if let Some(agent_id) = request.agent_id.as_deref() {
        core.space()
            .taint()
            .mark_untrusted(agent_id, &format!("web.fetch:{final_host}"));
    }

    if !is_supported_text_content_type(&fetched.content_type) {
        return Err(format!(
            "unsupported binary or non-text content type `{}` (HTTP {})",
            fetched.content_type, fetched.status
        ));
    }

    let ct_lower = fetched.content_type.to_ascii_lowercase();
    let is_html = ct_lower.contains("html") || ct_lower.contains("xhtml");
    let byte_len = fetched.body.len();
    let body_bytes = fetched.body;
    let format_owned = format.to_owned();

    let (title, extracted, truncated) = tokio::task::spawn_blocking(move || {
        let raw_text = String::from_utf8_lossy(&body_bytes);
        let title = if is_html {
            extract_title(&raw_text)
        } else {
            None
        };
        let (extracted, truncated) = if is_html {
            if format_owned == "text" {
                html_to_text(&raw_text, max_chars)
            } else {
                html_to_markdown(&raw_text, max_chars)
            }
        } else {
            let cleaned = sanitize_plain_text(&raw_text);
            truncate_chars_flag(&cleaned, max_chars)
        };
        (title, extracted, truncated)
    })
    .await
    .map_err(|err| format!("web fetch extraction failed: {err}"))?;

    let body_with_title = match title {
        Some(ref t) if !t.is_empty() => format!("Title: {t}\n\n{extracted}"),
        _ => extracted,
    };
    let envelope = wrap_untrusted_web("web_fetch", &fetched.final_url, &body_with_title);
    Ok(json!({
        "url": fetched.final_url,
        "status": fetched.status,
        "contentType": fetched.content_type,
        "format": format,
        "bytes": byte_len,
        "truncated": truncated,
        "envelope": envelope,
    }))
}

fn origin_tuple(url: &Url) -> (String, String, u16) {
    (
        url.scheme().to_ascii_lowercase(),
        url.host_str().unwrap_or_default().to_ascii_lowercase(),
        url.port_or_known_default().unwrap_or(443),
    )
}

fn is_supported_text_content_type(ct: &str) -> bool {
    let lower = ct.to_ascii_lowercase();
    lower.starts_with("text/")
        || lower.contains("html")
        || lower.contains("xhtml")
        || lower.contains("json")
        || lower.contains("xml")
        || lower.contains("yaml")
        || lower.contains("javascript")
        || lower.contains("rss")
        || lower.contains("atom")
}
