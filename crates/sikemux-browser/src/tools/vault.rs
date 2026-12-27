//! Host-resolved Vault blind-fill types, browser profile types, and redaction helpers.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;

use base64::Engine as _;
use serde_json::{Map, Value};

/// Host-resolved Vault payload, strictly consumed inside the browser engine and never echoed
/// back to agents.
#[derive(Clone, Debug)]
pub enum VaultResolved {
    Text {
        value: String,
        masked_label: String,
        redaction_tokens: Vec<String>,
        sensitive: bool,
    },
    Credentials {
        username: String,
        password: String,
        masked_label: String,
        redaction_tokens: Vec<String>,
    },
    File {
        staged_path: PathBuf,
        display_name: String,
    },
}

/// Resolves a `vault:<id>.<field>` or `vault:<id>` reference inside the host for the given
/// `(reference, page_url_or_domain, tool, for_upload)`.
pub type ResolveVault = dyn Fn(
    String,
    String,
    String,
    bool,
) -> Pin<Box<dyn Future<Output = Result<VaultResolved, String>>>>;

#[derive(Clone, Debug)]
pub struct AgentProfileInfo {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub access: &'static str,
    pub is_default: bool,
}

#[derive(Clone, Debug)]
pub struct ResolvedAgentProfile {
    pub tab_profile: crate::TabProfile,
    pub slug: String,
    pub profiles: Vec<AgentProfileInfo>,
}

/// Resolves a browser profile in the core for `(explicit_profile, target_url)` and checks access.
pub type ResolveProfile =
    dyn Fn(
        Option<String>,
        String,
    ) -> Pin<Box<dyn Future<Output = Result<ResolvedAgentProfile, String>>>>;

pub fn is_vault_ref(raw: &str) -> bool {
    raw.trim().starts_with("vault:")
}

/// Generates literal + URL/form/JSON/HTML-encoded variants for a sensitive secret so network
/// request bodies, form payloads, and JSON strings never leak encoded copies.
pub fn expand_secret_variants(secret: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut add_one = |raw: &str| {
        if raw.chars().count() < 3 {
            return;
        }
        out.push(raw.to_owned());
        extend_encoded_variants(raw, &mut out);
    };
    add_one(secret);
    let trimmed = secret.trim();
    if trimmed != secret {
        add_one(trimmed);
    }
    out.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    out.dedup();
    out
}

fn extend_encoded_variants(raw: &str, out: &mut Vec<String>) {
    let mut push = |candidate: String| {
        if candidate != raw && candidate.chars().count() >= 3 {
            out.push(candidate);
        }
    };

    push(percent_encode(raw, false, false, true));
    push(percent_encode(raw, false, false, false));
    push(percent_encode(raw, true, true, true));
    push(percent_encode(raw, true, true, false));
    if raw.contains(' ') {
        push(percent_encode(raw, true, false, true));
        push(percent_encode(raw, true, false, false));
    }
    push(percent_encode(raw, false, true, true));
    push(percent_encode(raw, false, true, false));

    if let Ok(json_quoted) = serde_json::to_string(raw) {
        if let Some(inner) = json_quoted
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
        {
            push(inner.to_owned());
            if inner.contains(['&', '<', '>']) {
                push(
                    inner
                        .replace('&', "\\u0026")
                        .replace('<', "\\u003c")
                        .replace('>', "\\u003e"),
                );
                push(
                    inner
                        .replace('&', "\\u0026")
                        .replace('<', "\\u003C")
                        .replace('>', "\\u003E"),
                );
            }
        }
    }

    if raw.contains(['&', '<', '>', '"', '\'']) {
        push(
            raw.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
                .replace('"', "&quot;")
                .replace('\'', "&#39;"),
        );
        if raw.contains('\'') {
            push(
                raw.replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;")
                    .replace('"', "&quot;")
                    .replace('\'', "&#x27;"),
            );
        }
    }
}

fn percent_encode(input: &str, space_as_plus: bool, strict_form: bool, uppercase: bool) -> String {
    const UPPER: &[u8; 16] = b"0123456789ABCDEF";
    const LOWER: &[u8; 16] = b"0123456789abcdef";
    let hex = if uppercase { UPPER } else { LOWER };
    let mut out = String::with_capacity(input.len() + 16);
    for &byte in input.as_bytes() {
        if space_as_plus && byte == b' ' {
            out.push('+');
            continue;
        }
        let unreserved = if strict_form {
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'*')
        } else {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
                )
        };
        if unreserved {
            out.push(char::from(byte));
        } else {
            out.push('%');
            let hi = usize::from(byte >> 4);
            let lo = usize::from(byte & 0x0f);
            if let (Some(&h), Some(&l)) = (hex.get(hi), hex.get(lo)) {
                out.push(char::from(h));
                out.push(char::from(l));
            }
        }
    }
    out
}

pub fn redact_text(text: &str, secrets: &[String]) -> String {
    if secrets.is_empty() || text.is_empty() {
        return text.to_owned();
    }
    let mut expanded = Vec::with_capacity(secrets.len() * 2);
    for secret in secrets {
        if secret.is_empty() {
            continue;
        }
        expanded.push(secret.clone());
        if secret.chars().count() >= 3 {
            extend_encoded_variants(secret, &mut expanded);
        }
    }
    expanded.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    expanded.dedup();
    let mut out = text.to_owned();
    for secret in &expanded {
        if !secret.is_empty() && out.contains(secret.as_str()) {
            out = out.replace(secret.as_str(), "••••••••");
        }
    }
    out
}

pub fn redact_value(value: &mut Value, secrets: &[String]) {
    if secrets.is_empty() {
        return;
    }
    match value {
        Value::String(s) => {
            *s = redact_text(s, secrets);
        }
        Value::Array(items) => {
            for item in items {
                redact_value(item, secrets);
            }
        }
        Value::Object(map) => {
            let skip_image_data = is_encoded_image_payload(map);
            for (key, val) in map.iter_mut() {
                if skip_image_data && key == "data" {
                    continue;
                }
                redact_value(val, secrets);
            }
        }
        _ => {}
    }
}

fn is_encoded_image_payload(map: &Map<String, Value>) -> bool {
    let Some(mime) = map.get("mimeType").and_then(Value::as_str) else {
        return false;
    };
    let Some(data) = map.get("data").and_then(Value::as_str) else {
        return false;
    };
    is_valid_raster_image_base64(mime, data)
}

fn is_valid_raster_image_base64(mime: &str, data: &str) -> bool {
    if data.is_empty() {
        return false;
    }
    let media_type = mime
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) else {
        return false;
    };
    match media_type.as_str() {
        "image/jpeg" | "image/jpg" => bytes.starts_with(&[0xFF, 0xD8, 0xFF]),
        "image/png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "image/webp" => bytes.get(..4) == Some(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"),
        "image/gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        _ => false,
    }
}
