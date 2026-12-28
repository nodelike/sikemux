//! Harness-independent core `web_search` and `web_fetch` tools routed through Sikemux's trust
//! kernel (`egress_proxy` SSRF/DNS-pinning/EgressMode/Lethal-Trifecta + `space::taint`).
//!
//! Security invariants:
//! - Hard-blocked during `ExternalChatTaint` turns.
//! - Every outbound request & redirect hop validates URL syntax, rejects obfuscated/private/
//!   loopback/IMDS/CGNAT/ULA/IPv4-mapped/NAT64 IPs, enforces org `EgressMode` (`Offline` /
//!   `AllowlistOnly`), enforces Lethal-Trifecta & exfil-sink checks, and DNS-pins the validated
//!   `SocketAddr` (zero DNS-rebinding TOCTOU).
//! - Response bodies are strictly streamed with a hard 2 MiB cap and bounded timeouts.
//! - Every `web.search` and `web.fetch` call marks the calling agent `Untrusted`
//!   (`mark_untrusted`) and wraps external text in a per-call nonce-bounded `<untrusted_web>`
//!   envelope.

pub(crate) mod extract;
pub(crate) mod fetch;
pub(crate) mod search;

use std::sync::Arc;

use serde_json::Value;
use uuid::Uuid;

use crate::cli::protocol::HarnessRequest;
use crate::server::mail::sanitize::{sanitize_plain_text, strip_invisible_unicode};
use crate::server::parts::Parts;
use crate::server::Core;

pub(crate) async fn dispatch_tool(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    if let Some(agent_id) = request.agent_id.as_deref() {
        core.space().taint().check_external_chat_tool_with_access(
            agent_id,
            &request.project,
            &request.method,
            &request.params,
            crate::server::space::taint::ExternalChatToolAccess::default(),
        )?;
    }
    match request.method.as_str() {
        "web.search" => search::tool_search(core, request).await,
        "web.fetch" => fetch::tool_fetch(core, request).await,
        other => Err(format!("unknown web tool method `{other}`")),
    }
}

/// Wraps untrusted web content in a per-call nonce-delimited `<untrusted_web>` envelope so
/// external page text cannot forge instructions or break out of the data boundary.
pub(crate) fn wrap_untrusted_web(kind: &str, url: &str, body: &str) -> String {
    let nonce_full = Uuid::new_v4().simple().to_string();
    let nonce = nonce_full.get(..16).unwrap_or(&nonce_full);
    let safe_kind = escape_attr(&strip_invisible_unicode(kind));
    let safe_url = escape_attr(&strip_invisible_unicode(url));
    let cleaned = sanitize_plain_text(body);
    let safe_body = neutralize_envelope_tokens(&cleaned);
    format!(
        "<untrusted_web nonce=\"{nonce}\" kind=\"{safe_kind}\" url=\"{safe_url}\" trust=\"untrusted_external\">\n{safe_body}\n</untrusted_web nonce=\"{nonce}\">"
    )
}

fn escape_attr(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '"' => out.push('\''),
            '\r' | '\n' | '\t' => out.push(' '),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
    out.trim().chars().take(300).collect()
}

fn neutralize_envelope_tokens(body: &str) -> String {
    let mut current = body.to_owned();
    for (needle, replacement) in [
        ("untrusted_web", "untrusted-web"),
        ("untrusted_mail", "untrusted-mail"),
        ("untrusted_m365", "untrusted-m365"),
        ("untrusted_webhook", "untrusted-webhook"),
    ] {
        current = replace_ascii_case_insensitive(&current, needle, replacement);
    }
    current
}

fn replace_ascii_case_insensitive(haystack: &str, needle: &str, replacement: &str) -> String {
    let n_bytes = needle.as_bytes();
    if n_bytes.is_empty() || haystack.len() < n_bytes.len() {
        return haystack.to_owned();
    }
    let mut out = String::with_capacity(haystack.len());
    let mut rest = haystack;
    while rest.len() >= n_bytes.len() {
        let h_bytes = rest.as_bytes();
        let found = (0..=(h_bytes.len() - n_bytes.len())).find(|&i| {
            h_bytes
                .get(i..i + n_bytes.len())
                .is_some_and(|slice| slice.eq_ignore_ascii_case(n_bytes))
        });
        let Some(idx) = found else {
            break;
        };
        out.push_str(rest.get(..idx).unwrap_or(""));
        out.push_str(replacement);
        rest = rest.get(idx + n_bytes.len()..).unwrap_or("");
    }
    out.push_str(rest);
    out
}

pub(crate) fn str_param<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests;
