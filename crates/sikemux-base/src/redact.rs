//! Shared encoded-secret variant expansion for Vault & browser redaction.
//!
//! Single source of truth used by both `sikemux-core` (Vault blind-fill tokens) and
//! `sikemux-browser` (typed-password & response redaction) so encoded copies in URLs,
//! form bodies, JSON payloads, HTML, or Base64 never leak.

use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE_NO_PAD};
use base64::Engine as _;

const MIN_SECRET_CHARS: usize = 3;

/// Generates literal + URL/form/RFC 3986/JSON/HTML/Base64 variants for a single raw secret,
/// sorted longest-first and deduplicated.
pub fn expand_secret_variants(secret: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut add_one = |raw: &str| {
        if raw.chars().count() < MIN_SECRET_CHARS {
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
    sort_and_dedup(&mut out);
    out
}

/// Expands a list of raw secrets once into longest-first deduplicated replacement tokens.
pub fn expand_secret_list(secrets: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(secrets.len() * 4);
    for secret in secrets {
        if secret.is_empty() {
            continue;
        }
        out.push(secret.clone());
        if secret.chars().count() >= MIN_SECRET_CHARS {
            extend_encoded_variants(secret, &mut out);
        }
        let trimmed = secret.trim();
        if trimmed != secret && trimmed.chars().count() >= MIN_SECRET_CHARS {
            out.push(trimmed.to_owned());
            extend_encoded_variants(trimmed, &mut out);
        }
    }
    sort_and_dedup(&mut out);
    out
}

/// Appends encoded forms of `raw` (percent, form, RFC 3986, JSON, HTML, raw Base64) to `out`.
pub fn extend_encoded_variants(raw: &str, out: &mut Vec<String>) {
    if raw.chars().count() < MIN_SECRET_CHARS {
        return;
    }
    let mut push = |candidate: String| {
        if candidate != raw && candidate.chars().count() >= MIN_SECRET_CHARS {
            out.push(candidate);
        }
    };

    // JS encodeURIComponent (space -> %20)
    push(percent_encode(raw, false, PercentMode::UriComponent, true));
    push(percent_encode(raw, false, PercentMode::UriComponent, false));

    // application/x-www-form-urlencoded (URLSearchParams, space -> +, keeps `*`)
    push(percent_encode(raw, true, PercentMode::Form, true));
    push(percent_encode(raw, true, PercentMode::Form, false));

    // encodeURIComponent with '+' for space
    if raw.contains(' ') {
        push(percent_encode(raw, true, PercentMode::UriComponent, true));
        push(percent_encode(raw, true, PercentMode::UriComponent, false));
    }

    // Strict RFC 3986 unreserved set (encodes `*` -> `%2A`, `!`, `'`, `(`, `)`)
    push(percent_encode(raw, false, PercentMode::Rfc3986, true));
    push(percent_encode(raw, false, PercentMode::Rfc3986, false));
    if raw.contains(' ') {
        push(percent_encode(raw, true, PercentMode::Rfc3986, true));
        push(percent_encode(raw, true, PercentMode::Rfc3986, false));
    }

    // JSON-escaped variants
    if let Ok(json_quoted) = serde_json::to_string(raw) {
        if let Some(inner) = json_quoted
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
        {
            push(inner.to_owned());
            // Forward-slash escaping used by PHP/Ruby/Jackson/JSONP (`/` -> `\/`)
            let slash_escaped = if inner.contains('/') {
                let s = inner.replace('/', "\\/");
                push(s.clone());
                Some(s)
            } else {
                None
            };
            // HTML-safe JSON escapes used by Go/Rails/Next.js (\u0026, \u003c, \u003e, \u0027)
            if inner.contains(['&', '<', '>', '\'']) {
                let html_lower = inner
                    .replace('&', "\\u0026")
                    .replace('<', "\\u003c")
                    .replace('>', "\\u003e");
                let html_upper = inner
                    .replace('&', "\\u0026")
                    .replace('<', "\\u003C")
                    .replace('>', "\\u003E");
                push(html_lower.clone());
                push(html_upper.clone());
                if inner.contains('\'') {
                    push(html_lower.replace('\'', "\\u0027"));
                    push(html_upper.replace('\'', "\\u0027"));
                }
                if slash_escaped.is_some() {
                    push(html_lower.replace('/', "\\/"));
                    push(html_upper.replace('/', "\\/"));
                }
            }
            // Non-ASCII JSON \uXXXX escapes (e.g. Python json.dumps(ensure_ascii=True))
            if !raw.is_ascii() {
                push(json_escape_non_ascii(inner, false));
                push(json_escape_non_ascii(inner, true));
            }
        }
    }

    // HTML entity escaping (including `&apos;`, `&#39;`, `&#x27;`)
    if raw.contains(['&', '<', '>', '"', '\'']) {
        let base_html = raw
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;");
        push(base_html.replace('\'', "&#39;"));
        if raw.contains('\'') {
            push(base_html.replace('\'', "&#x27;"));
            push(base_html.replace('\'', "&apos;"));
        }
    }

    // Raw Base64 variants (avoid tiny 3-byte strings whose 4-char Base64 can collide with words)
    if raw.len() >= 4 {
        push(STANDARD.encode(raw.as_bytes()));
    }
    if raw.len() >= 6 {
        push(STANDARD_NO_PAD.encode(raw.as_bytes()));
        push(URL_SAFE_NO_PAD.encode(raw.as_bytes()));
    }
}

pub fn sort_and_dedup(tokens: &mut Vec<String>) {
    tokens.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    tokens.dedup();
}

#[derive(Clone, Copy)]
enum PercentMode {
    UriComponent,
    Form,
    Rfc3986,
}

fn percent_encode(input: &str, space_as_plus: bool, mode: PercentMode, uppercase: bool) -> String {
    const UPPER: &[u8; 16] = b"0123456789ABCDEF";
    const LOWER: &[u8; 16] = b"0123456789abcdef";
    let hex = if uppercase { UPPER } else { LOWER };
    let mut out = String::with_capacity(input.len() + 16);
    for &byte in input.as_bytes() {
        if space_as_plus && byte == b' ' {
            out.push('+');
            continue;
        }
        let unreserved = match mode {
            PercentMode::UriComponent => {
                byte.is_ascii_alphanumeric()
                    || matches!(
                        byte,
                        b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
                    )
            }
            PercentMode::Form => {
                byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'*')
            }
            PercentMode::Rfc3986 => {
                byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~')
            }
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

fn json_escape_non_ascii(inner: &str, uppercase: bool) -> String {
    let mut out = String::with_capacity(inner.len() + 16);
    let mut utf16 = [0u16; 2];
    for ch in inner.chars() {
        if ch.is_ascii() {
            out.push(ch);
        } else {
            for unit in ch.encode_utf16(&mut utf16) {
                if uppercase {
                    out.push_str(&format!("\\u{unit:04X}"));
                } else {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_rfc3986_json_slash_unicode_html_apos_and_base64() {
        let secret = "p*s/w'd&é1";
        let variants = expand_secret_variants(secret);

        assert!(variants.iter().any(|v| v.contains("%2A")));
        assert!(variants.iter().any(|v| v.contains("%2a")));
        assert!(variants.iter().any(|v| v.contains(r"p*s\/w'd&é1")));
        assert!(variants.iter().any(|v| v.contains(r"\u00e9")));
        assert!(variants.iter().any(|v| v.contains(r"\u00E9")));
        assert!(variants.iter().any(|v| v.contains("&apos;")));
        assert!(variants.iter().any(|v| v.contains("&#x27;")));
        assert!(variants.iter().any(|v| v.contains("&#39;")));
        let b64 = STANDARD.encode(secret.as_bytes());
        assert!(variants.contains(&b64));
    }
}
