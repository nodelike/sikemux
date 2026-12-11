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

pub fn redact_text(text: &str, secrets: &[String]) -> String {
    if secrets.is_empty() || text.is_empty() {
        return text.to_owned();
    }
    let mut out = text.to_owned();
    for secret in secrets {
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
