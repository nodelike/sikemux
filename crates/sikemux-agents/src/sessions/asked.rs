//! What the person typed in their saved sessions, for finding the rules they
//! keep repeating. Only their own messages are kept, never the agent's, and a
//! message that looks pasted, says too little, or may hold a secret is dropped
//! here, so it never leaves the core.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use rayon::prelude::*;

use super::recent::{provider_hits, Hit, PageScan, RecentProvider};
use super::search::{Hear, Scope, Speaker};
use crate::agent_catalog::AgentKind;
use crate::text::clipped;

/// The most sessions of one CLI looked at.
const MAX_CANDIDATES: usize = 4_000;
/// The newest sessions read.
const MAX_SESSIONS: usize = 300;
/// What all kept messages may hold together, and one session's.
const MAX_BYTES: usize = 120 * 1024;
const MAX_SESSION_BYTES: usize = 8 * 1024;
const MAX_MESSAGE_CHARS: usize = 600;
/// A message longer than this, or with more lines, was pasted rather than said.
const MAX_SAID_CHARS: usize = 1500;
const MAX_SAID_LINES: usize = 12;
/// Fewer words than this only say go ahead.
const MIN_WORDS: usize = 3;
/// Sessions read in parallel between checks of the time left.
const BATCH: usize = 48;

/// Words that, followed by `=` or `:`, give a secret's value.
const SECRET_NAMES: [&str; 11] = [
    "password",
    "passwd",
    "passphrase",
    "secret",
    "token",
    "api_key",
    "apikey",
    "api-key",
    "private_key",
    "access_key",
    "credential",
];
/// How kinds of keys and tokens begin.
const SECRET_STARTS: [&str; 15] = [
    "AKIA",
    "ASIA",
    "AIza",
    "sk-",
    "sk_live_",
    "rk_live_",
    "pk_live_",
    "ghp_",
    "gho_",
    "ghs_",
    "github_pat_",
    "glpat-",
    "xoxb-",
    "xoxp-",
    "eyJ",
];
/// A run of letters and digits this long is taken for a key.
const MIN_KEY_CHARS: usize = 32;

/// What the person typed in one session, oldest first.
#[derive(Default)]
struct Typed {
    messages: Vec<String>,
    bytes: usize,
}

impl Hear for Typed {
    fn push(&mut self, by: Speaker, text: &str) {
        if by != Speaker::Person || self.bytes >= MAX_SESSION_BYTES {
            return;
        }
        if let Some(said) = said(text) {
            self.bytes += said.len();
            self.messages.push(said);
        }
    }
}

/// `text` on one line, cut to what is kept, when the person said it rather
/// than pasted it and it holds nothing that may be a secret.
fn said(text: &str) -> Option<String> {
    let text = said_at_length(text)?;
    if may_hold_secret(text) {
        return None;
    }
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(clipped(&line, MAX_MESSAGE_CHARS))
}

/// `text`, trimmed, when the person said it rather than pasted it and it says more than go ahead.
fn said_at_length(text: &str) -> Option<&str> {
    let text = text.trim();
    let pasted = text.starts_with('<')
        || text.contains("```")
        || text.chars().count() > MAX_SAID_CHARS
        || text.lines().count() > MAX_SAID_LINES;
    (!pasted && text.split_whitespace().count() >= MIN_WORDS).then_some(text)
}

/// What the person said, as prose that is safe to pass on: nothing when they pasted it or it
/// hands over a secret, and with long runs of letters and digits cut down.
pub fn person_prose(text: &str) -> Option<String> {
    let text = said_at_length(text)?;
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let prose = prose_of(&line);
    (!prose.is_empty()).then_some(prose)
}

/// Category of secret-like pattern detected by [`detect_secret_category`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecretCategory {
    PrivateKeyHeader,
    UrlCredentials,
    EnvAssignment,
    SecretAssignment,
    KnownTokenPrefix,
    HighEntropyKey,
}

impl SecretCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PrivateKeyHeader => "private_key_header",
            Self::UrlCredentials => "url_credentials",
            Self::EnvAssignment => "env_assignment",
            Self::SecretAssignment => "secret_assignment",
            Self::KnownTokenPrefix => "known_token_prefix",
            Self::HighEntropyKey => "high_entropy_key",
        }
    }
}

/// Returns the first secret detector category matched by `text`, without exposing the matched
/// substring itself.
///
/// Only deterministic secret signatures (`PrivateKeyHeader`, `UrlCredentials`, `EnvAssignment`,
/// `SecretAssignment`, `KnownTokenPrefix`) are flagged — random high-entropy heuristics (`long_key`)
/// are deliberately omitted so commit SHAs, UUIDs, request IDs, and file paths never false-positive.
pub fn detect_secret_category(text: &str) -> Option<SecretCategory> {
    if let Some(category) = gives_secret_category(text) {
        return Some(category);
    }
    let scrubbed = strip_sikemux_uris(text);
    if tokens(&scrubbed).any(known_key) {
        return Some(SecretCategory::KnownTokenPrefix);
    }
    None
}

/// Whether `text` may hold a secret: a private key, a token of a known kind, a
/// value given to a name that says it is secret, a line of an environment
/// file, an address with a password in it, or a long run of letters and digits.
pub fn may_hold_secret(text: &str) -> bool {
    detect_secret_category(text).is_some()
}

/// Whether `text` may hold personal contact or location PII (email address, formatted phone
/// number, or street/postal address) that should stay masked in UI chips and Playbook rows.
pub fn may_hold_pii(text: &str) -> bool {
    gives_secret(text) || has_email(text) || has_phone(text) || has_street_address(text)
}

fn has_email(text: &str) -> bool {
    text.split(|c: char| c.is_whitespace() || "<>()[]{},;\"'`".contains(c))
        .any(|raw| {
            let word = raw.trim_matches(['.', ':', '!', '?']);
            let word = word.strip_prefix("mailto:").unwrap_or(word);
            let Some((local, domain)) = word.split_once('@') else {
                return false;
            };
            if local.is_empty()
                || domain.is_empty()
                || domain.contains('@')
                || !local
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "._%+-".contains(c))
            {
                return false;
            }
            let labels: Vec<&str> = domain.split('.').collect();
            let Some((tld, rest)) = labels.split_last() else {
                return false;
            };
            !rest.is_empty()
                && (2..=12).contains(&tld.len())
                && tld.chars().all(|c| c.is_ascii_alphabetic())
                && rest.iter().all(|label| {
                    !label.is_empty()
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                        && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                })
        })
}

fn has_phone(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while let Some(&start) = bytes.get(i) {
        if start == b'+' || start == b'(' || start.is_ascii_digit() {
            let preceded_by_word = i
                .checked_sub(1)
                .and_then(|prev| bytes.get(prev))
                .is_some_and(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'/');
            if !preceded_by_word {
                let mut end = i;
                let mut last_digit = i;
                let mut digits = 0usize;
                let mut has_sep = false;
                let mut has_plus = start == b'+';
                while let Some(&b) = bytes.get(end) {
                    if b.is_ascii_digit() {
                        digits += 1;
                        end += 1;
                        last_digit = end;
                    } else if matches!(b, b' ' | b'-' | b'(' | b')') || (b == b'+' && end == i) {
                        if b != b'+' {
                            has_sep = true;
                        }
                        if b == b'+' {
                            has_plus = true;
                        }
                        end += 1;
                    } else {
                        break;
                    }
                }
                let followed_by_word = bytes.get(last_digit).is_some_and(u8::is_ascii_alphabetic);
                let candidate = text.get(i..last_digit).unwrap_or("").trim();
                let looks_iso_date = candidate.len() == 10
                    && candidate.as_bytes().get(4) == Some(&b'-')
                    && candidate.as_bytes().get(7) == Some(&b'-');
                if !followed_by_word
                    && !looks_iso_date
                    && (10..=15).contains(&digits)
                    && (has_plus || has_sep)
                {
                    return true;
                }
                i = last_digit.max(i + 1);
                continue;
            }
        }
        i += 1;
    }
    false
}

fn has_street_address(text: &str) -> bool {
    const MARKERS: [&str; 9] = [
        "flat no",
        "apt ",
        "apartment ",
        "suite ",
        "street address",
        "residential address",
        "registered address",
        "business address",
        "postal code",
    ];
    let lower = text.to_lowercase();
    let has_digits = text.chars().filter(|c| c.is_ascii_digit()).count() >= 3;
    has_digits && MARKERS.iter().any(|marker| lower.contains(marker))
}

/// Whether `text` hands over a secret in a way that leaves no word of it safe to keep.
fn gives_secret(text: &str) -> bool {
    gives_secret_category(text).is_some()
}

fn gives_secret_category(text: &str) -> Option<SecretCategory> {
    if text.contains("-----BEGIN") {
        return Some(SecretCategory::PrivateKeyHeader);
    }
    if has_url_credentials(text) {
        return Some(SecretCategory::UrlCredentials);
    }
    if text.lines().any(sets_variable) {
        return Some(SecretCategory::EnvAssignment);
    }
    if SECRET_NAMES
        .iter()
        .any(|name| gives_secret_value(text, name))
    {
        return Some(SecretCategory::SecretAssignment);
    }
    None
}

fn has_url_credentials(text: &str) -> bool {
    let bytes = text.as_bytes();
    for (idx, _) in text.match_indices("://") {
        let mut scheme_start = idx;
        while let Some(&prev) = scheme_start.checked_sub(1).and_then(|p| bytes.get(p)) {
            if prev.is_ascii_alphanumeric() || matches!(prev, b'+' | b'-' | b'.') {
                scheme_start -= 1;
            } else {
                break;
            }
        }
        if scheme_start == idx || !bytes.get(scheme_start).is_some_and(u8::is_ascii_alphabetic) {
            continue;
        }
        let Some(after) = text.get(idx + 3..) else {
            continue;
        };
        let auth_end = after
            .find(|c: char| {
                c.is_whitespace()
                    || matches!(
                        c,
                        '/' | '?' | '#' | '"' | '\'' | '`' | ')' | '>' | ']' | '}' | ',' | ';'
                    )
            })
            .unwrap_or(after.len());
        let Some(authority) = after.get(..auth_end) else {
            continue;
        };
        if let Some((userinfo, host)) = authority.rsplit_once('@') {
            if !userinfo.is_empty() && !host.is_empty() {
                return true;
            }
        }
    }
    false
}

fn gives_secret_value(text: &str, name: &str) -> bool {
    let bytes = text.as_bytes();
    let name_bytes = name.as_bytes();
    if bytes.len() < name_bytes.len() {
        return false;
    }
    let mut i = 0;
    while i + name_bytes.len() <= bytes.len() {
        if bytes
            .get(i..i + name_bytes.len())
            .is_some_and(|slice| slice.eq_ignore_ascii_case(name_bytes))
        {
            let left_ok = i
                .checked_sub(1)
                .and_then(|prev| bytes.get(prev))
                .is_none_or(|b| !b.is_ascii_alphanumeric());
            if left_ok {
                if let Some(after_name) = text.get(i + name_bytes.len()..) {
                    let after_sep = after_name.trim_start_matches([' ', '"', '\'']);
                    if let Some(rest) = after_sep
                        .strip_prefix('=')
                        .or_else(|| after_sep.strip_prefix(':'))
                    {
                        let allow_css_token = name.eq_ignore_ascii_case("token");
                        if is_secret_shaped_after(rest, allow_css_token) {
                            return true;
                        }
                    }
                }
            }
        }
        i += 1;
    }
    false
}

fn is_secret_shaped_after(rest: &str, allow_css_token: bool) -> bool {
    let line = rest.split(['\n', '\r']).next().unwrap_or_default();
    let trimmed = line.trim_start_matches([' ', '\t']);
    if trimmed.is_empty() {
        return false;
    }
    let val = if let Some(quoted) = trimmed.strip_prefix('"') {
        quoted.split('"').next().unwrap_or_default()
    } else if let Some(quoted) = trimmed.strip_prefix('\'') {
        quoted.split('\'').next().unwrap_or_default()
    } else if let Some(quoted) = trimmed.strip_prefix('`') {
        quoted.split('`').next().unwrap_or_default()
    } else {
        trimmed
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .trim_end_matches([',', ';', '}', ']', ')', '.'])
    };
    is_secret_shaped_value(val, allow_css_token)
}

fn is_css_custom_property(val: &str) -> bool {
    let Some(name) = val.strip_prefix("--") else {
        return false;
    };
    !name.is_empty()
        && name.bytes().any(|b| b.is_ascii_lowercase())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}

fn is_css_hex_color(val: &str) -> bool {
    let Some(hex) = val.strip_prefix('#') else {
        return false;
    };
    matches!(hex.len(), 3 | 4 | 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_css_dimension(val: &str) -> bool {
    const UNITS: [&str; 15] = [
        "px", "rem", "em", "vh", "vw", "dvh", "svh", "ch", "ex", "ms", "s", "deg", "rad", "fr", "%",
    ];
    let lower = val.to_ascii_lowercase();
    for unit in UNITS {
        if let Some(num) = lower.strip_suffix(unit) {
            let num = num.strip_prefix('-').unwrap_or(num);
            if !num.is_empty()
                && num.bytes().any(|b| b.is_ascii_digit())
                && num.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                && num.bytes().filter(|&b| b == b'.').count() <= 1
            {
                return true;
            }
        }
    }
    false
}

fn is_css_color_math_function(val: &str) -> bool {
    const COLOR_MATH_FNS: [&str; 16] = [
        "rgb(",
        "rgba(",
        "hsl(",
        "hsla(",
        "oklch(",
        "oklab(",
        "lch(",
        "lab(",
        "color-mix(",
        "calc(",
        "clamp(",
        "min(",
        "max(",
        "cubic-bezier(",
        "linear-gradient(",
        "radial-gradient(",
    ];
    let lower = val.to_ascii_lowercase();
    for prefix in COLOR_MATH_FNS {
        if let Some(rest) = lower.strip_prefix(prefix) {
            // Preserve case-sensitive check so mixed-case random tokens inside parens stay blocked.
            let Some(raw_rest) = val.get(prefix.len()..) else {
                continue;
            };
            return !rest.is_empty()
                && raw_rest.bytes().all(|b| {
                    b.is_ascii_digit()
                        || b.is_ascii_lowercase()
                        || matches!(
                            b,
                            b' ' | b'.' | b',' | b'%' | b'-' | b'+' | b'/' | b'#' | b'(' | b')'
                        )
                });
        }
    }
    false
}

fn is_css_function_value(val: &str) -> bool {
    let lower = val.to_ascii_lowercase();
    if lower.starts_with("var(") {
        let Some(raw_rest) = val.get(4..).map(|rest| rest.trim_end_matches(')')) else {
            return false;
        };
        let mut parts = raw_rest.splitn(2, ',');
        let first_arg = parts.next().unwrap_or_default().trim();
        if !is_css_custom_property(first_arg) {
            return false;
        }
        return match parts.next().map(str::trim).filter(|s| !s.is_empty()) {
            None => true,
            Some(fallback) => {
                is_css_hex_color(fallback)
                    || is_css_custom_property(fallback)
                    || is_css_dimension(fallback)
                    || is_css_color_math_function(fallback)
            }
        };
    }
    is_css_color_math_function(val)
}

fn is_css_design_value(val: &str) -> bool {
    is_css_hex_color(val)
        || is_css_custom_property(val)
        || is_css_function_value(val)
        || is_css_dimension(val)
}

fn is_secret_shaped_value(val: &str, allow_css_token: bool) -> bool {
    if val.len() < 6 {
        return false;
    }
    if val.starts_with("vault:vlt_") || is_vault_ref(val) || val.starts_with('$') {
        return false;
    }
    if val.starts_with('<') && val.ends_with('>') {
        return false;
    }
    if val
        .chars()
        .all(|c| matches!(c, '*' | '•' | '.' | 'x' | 'X' | '-' | '_'))
    {
        return false;
    }
    if known_key(val) {
        return true;
    }
    if allow_css_token && is_css_design_value(val) {
        return false;
    }
    let lower = val.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "expired"
            | "invalid"
            | "missing"
            | "required"
            | "redacted"
            | "hidden"
            | "revoked"
            | "rotated"
            | "refreshed"
            | "pending"
            | "active"
            | "disabled"
            | "enabled"
            | "unknown"
            | "configured"
            | "present"
            | "absent"
            | "changed"
            | "updated"
            | "deleted"
            | "cleared"
            | "verified"
            | "failed"
    ) {
        return false;
    }
    let has_lower = val.bytes().any(|b| b.is_ascii_lowercase());
    let has_upper = val.bytes().any(|b| b.is_ascii_uppercase());
    let has_interior_upper = val.bytes().skip(1).any(|b| b.is_ascii_uppercase());
    let has_digit = val.bytes().any(|b| b.is_ascii_digit());
    let has_strong_symbol = val
        .bytes()
        .any(|b| !b.is_ascii_alphanumeric() && b != b'-' && !b.is_ascii_whitespace());

    if (has_lower || has_upper) && has_digit && val.len() >= 7 {
        return true;
    }
    if has_lower && has_interior_upper && val.len() >= 8 {
        return true;
    }
    if (has_lower || has_upper) && has_strong_symbol && val.len() >= 8 {
        return true;
    }
    false
}

pub fn is_secret_token_char(c: char) -> bool {
    is_token_char(c)
}

pub fn is_known_secret_key(token: &str) -> bool {
    known_key(token)
}

pub fn is_high_entropy_key(token: &str) -> bool {
    !known_key(token) && long_key(token)
}

fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "_-+=".contains(c)
}

fn tokens(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !is_token_char(c))
}

fn known_key(token: &str) -> bool {
    token.len() >= 16 && SECRET_STARTS.iter().any(|start| token.starts_with(start))
}

fn is_uuid(token: &str) -> bool {
    let bytes = token.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(i, &b)| match i {
        8 | 13 | 18 | 23 => b == b'-',
        _ => b.is_ascii_hexdigit(),
    })
}

fn is_git_sha_or_sha256(token: &str) -> bool {
    matches!(token.len(), 40 | 64) && token.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_vault_ref(token: &str) -> bool {
    let Some(rest) = token.strip_prefix("vlt_") else {
        return false;
    };
    let rest = rest.strip_prefix("once_").unwrap_or(rest);
    !rest.is_empty()
        && rest
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn is_lower_hex_32(token: &str) -> bool {
    token.len() == 32
        && token
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn is_sikemux_id(token: &str) -> bool {
    let Some((prefix, rest)) = token.split_once('-') else {
        return false;
    };
    matches!(
        prefix,
        "agent" | "page" | "artifact" | "work" | "ask" | "task" | "bstream" | "request" | "space"
    ) && (is_lower_hex_32(rest) || is_uuid(rest))
}

fn strip_sikemux_uris(text: &str) -> std::borrow::Cow<'_, str> {
    const PREFIXES: [&str; 2] = ["sikemux://artifact/", "sikemux://page/"];
    if !PREFIXES.iter().any(|prefix| text.contains(prefix)) {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let next = PREFIXES
            .iter()
            .filter_map(|prefix| rest.find(prefix).map(|pos| (pos, *prefix)))
            .min_by_key(|(pos, _)| *pos);
        let Some((pos, prefix)) = next else {
            out.push_str(rest);
            break;
        };
        let Some((head, tail)) = rest.split_at_checked(pos) else {
            out.push_str(rest);
            break;
        };
        let Some(after) = tail.strip_prefix(prefix) else {
            out.push_str(rest);
            break;
        };
        out.push_str(head);
        let id_len = after
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'-')
            .count();
        if let Some((id, remaining)) = after.split_at_checked(id_len) {
            if is_lower_hex_32(id) || is_uuid(id) {
                out.push_str("sikemux_internal_uri");
                rest = remaining;
                continue;
            }
        }
        out.push_str(prefix);
        rest = after;
    }
    std::borrow::Cow::Owned(out)
}

/// Strict slug check for `long_key`: allows readable hyphen/underscore/dot-separated identifiers
/// with short numeric or version tags while rejecting hyphenated high-entropy secrets.
fn is_word_slug(token: &str) -> bool {
    if token.contains('+') || token.contains('=') {
        return false;
    }
    let words: Vec<&str> = token
        .split(['-', '_', '.'])
        .filter(|word| !word.is_empty())
        .collect();
    if words.len() < 3 {
        return false;
    }
    let is_plain_word = |word: &str| {
        (2..16).contains(&word.len())
            && word.bytes().all(|b| b.is_ascii_alphabetic())
            && !(word.len() >= 6 && word.bytes().all(|b| b.is_ascii_hexdigit()))
    };
    let is_short_tag = |word: &str| {
        word.len() <= 6
            && (word.bytes().all(|b| b.is_ascii_digit())
                || (word
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
                    && word.bytes().any(|b| b.is_ascii_lowercase())))
    };
    let mut plain_count = 0usize;
    for word in &words {
        if is_plain_word(word) {
            plain_count += 1;
        } else if !is_short_tag(word) {
            return false;
        }
    }
    plain_count >= 2 && plain_count * 2 >= words.len()
}

fn long_key(token: &str) -> bool {
    token.len() >= MIN_KEY_CHARS
        && !is_uuid(token)
        && !is_git_sha_or_sha256(token)
        && !is_vault_ref(token)
        && !is_sikemux_id(token)
        && !is_word_slug(token)
        && token.chars().any(|c| c.is_ascii_digit())
        && token.chars().any(|c| c.is_ascii_alphabetic())
}

/// What an agent wrote, as prose that is safe to pass on: without code blocks or any line that
/// hands over a secret, and with each long run of letters and digits reduced to what a reader
/// needs of it: a path's last part, a commit's first nine characters, or nothing.
pub fn prose_of(text: &str) -> String {
    let mut fenced = false;
    let mut lines = Vec::new();
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if !fenced && !gives_secret(line) && !tokens(line).any(known_key) {
            lines.push(without_long_keys(line));
        }
    }
    lines.join("\n")
}

fn without_long_keys(line: &str) -> String {
    line.split(' ')
        .map(|word| match tokens(word).any(long_key) {
            true => shortened(word.trim_end_matches([',', '.', ';', ':', ')', '`', '"'])),
            false => word.to_owned(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn shortened(token: &str) -> String {
    if token.chars().all(|c| c.is_ascii_hexdigit()) && token.len() <= 64 {
        return token.chars().take(9).collect();
    }
    let last = token
        .rsplit('/')
        .find(|part| !part.is_empty())
        .unwrap_or(token);
    let parts = token.split('/').filter(|part| !part.is_empty()).count();
    let safe = |part: &str| !long_key(part) || is_named_in_words(part);
    if (parts > 1 && token.split('/').all(safe)) || is_named_in_words(last) {
        return last.to_owned();
    }
    "[…]".to_owned()
}

/// Whether a long run reads as a file's or a branch's name, in words split by dashes, rather
/// than as a key.
fn is_named_in_words(name: &str) -> bool {
    let words: Vec<&str> = name
        .split(['-', '_', '.', '+'])
        .filter(|word| !word.is_empty())
        .collect();
    let plain = |word: &&str| {
        word.len() >= 3
            && word.chars().all(|c| c.is_ascii_alphabetic())
            && !word.chars().all(|c| c.is_ascii_hexdigit())
    };
    words.len() >= 3 && words.iter().all(|word| word.len() < 16) && words.iter().any(plain)
}

/// A line such as `export API_URL=...`, as an environment file holds.
fn sets_variable(line: &str) -> bool {
    let line = line.trim_start();
    let line = line.strip_prefix("export ").unwrap_or(line);
    let Some((name, value)) = line.split_once('=') else {
        return false;
    };
    name.len() >= 3
        && name.starts_with(|c: char| c.is_ascii_uppercase())
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && !value.trim().is_empty()
}

fn typed(hit: &Hit) -> Typed {
    let mut typed = Typed::default();
    if let Some(agent) = AgentKind::from_name(hit.agent) {
        agent.ops().prose(&hit.found, &mut typed);
    }
    typed
}

/// What the person typed in the saved sessions `scope` takes in, a list per
/// session, newest session first, read until `budget` runs out.
pub fn asked(providers: &[RecentProvider], scope: &Scope, budget: Duration) -> Vec<Vec<String>> {
    let deadline = Instant::now() + budget;
    let exclude = HashSet::new();
    let mut seen = HashSet::new();
    let mut in_scope: HashMap<String, bool> = HashMap::new();
    let mut hits: Vec<Hit> = providers
        .par_iter()
        .flat_map_iter(|provider| {
            let scan = PageScan::all(provider.agent, None, MAX_CANDIDATES, &exclude);
            provider_hits(provider, &scan)
        })
        .collect::<Vec<_>>()
        .into_iter()
        .filter(|hit| seen.insert((hit.agent, hit.found.session.id.clone())))
        .filter(|hit| {
            *in_scope
                .entry(hit.found.project.clone())
                .or_insert_with(|| scope(&hit.found.project))
        })
        .collect();
    hits.sort_unstable_by_key(|hit| Reverse(hit.at_ms));
    hits.truncate(MAX_SESSIONS);
    let mut sessions = Vec::new();
    let mut bytes = 0;
    for batch in hits.chunks(BATCH) {
        if Instant::now() >= deadline {
            break;
        }
        let read: Vec<Typed> = batch.par_iter().map(typed).collect();
        for typed in read.into_iter().filter(|typed| !typed.messages.is_empty()) {
            if bytes + typed.bytes > MAX_BYTES {
                return sessions;
            }
            bytes += typed.bytes;
            sessions.push(typed.messages);
        }
    }
    sessions
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_credentials_only_flag_at_inside_authority() {
        assert!(!may_hold_secret(
            "@Chief please review https://github.com/nodelike/sikemux/pull/42"
        ));
        assert!(!may_hold_secret(
            "See https://medium.com/@author/post-about-rust for details"
        ));
        assert!(may_hold_secret(
            "Connect using https://admin:s3cr3t@db.example.com/app"
        ));
        assert!(may_hold_secret(
            "Clone from https://ghp_token123@github.com/org/repo.git"
        ));
        assert!(may_hold_secret("postgres://user:pass@10.0.0.5:5432/prod"));
    }

    #[test]
    fn file_paths_and_identifiers_are_not_flagged_as_long_keys() {
        assert!(!may_hold_secret(
            "Read docs/adr/0010-core-owns-data.md and crates/sikemux-core/src/server/space/taint.rs"
        ));
        assert!(!may_hold_secret(
            "Task 550e8400-e29b-41d4-a716-446655440000 landed in commit 4819b46d8a2c3e4f5a6b7c8d9e0f1a2b3c4d5e6f"
        ));
        assert!(!may_hold_secret(
            "Use vault:vlt_2bd27f91f828418d9952feb6d186662c.work_email for the form"
        ));
        assert!(!may_hold_secret(
            "Blob sha256 e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        ));
        assert!(!may_hold_secret(
            "Plain 32-char hex id 9f4c12ab83de7650123456789abcdef0"
        ));
        assert!(may_hold_secret("Leaked key sk-live-1234567890abcdef123456"));
    }

    #[test]
    fn gives_secret_requires_word_boundaries_and_secret_shaped_values() {
        assert!(!may_hold_secret(r#"{"fencingToken": 42}"#));
        assert!(!may_hold_secret("OAuth token: expired"));
        assert!(!may_hold_secret("API key: required before deploying"));
        assert!(!may_hold_secret(
            "password: vault:vlt_2bd27f91f828418d9952feb6d186662c"
        ));
        assert!(!may_hold_secret(r#"{"token": null, "secret": false}"#));

        assert!(may_hold_secret("password=hunter2"));
        assert!(may_hold_secret(r#"{"api_key": "prod_live_k8x9m2p4"}"#));
        assert!(may_hold_secret("token: aBcDeFgHiJkLm"));
        assert!(may_hold_secret("secret: s3cr3t!val"));
    }

    #[test]
    fn css_design_tokens_and_sikemux_ids_are_not_false_positives() {
        // CSS design-system prose using "token:" must not be flagged as credential assignments.
        assert!(!may_hold_secret("Surface token: #0b0b0d"));
        assert!(!may_hold_secret(r##"{"token": "#1e1e21"}"##));
        assert!(!may_hold_secret("Background token: `#060607`"));
        assert!(!may_hold_secret("Border token: --surface-raised"));
        assert!(!may_hold_secret("Accent token: var(--surface-active)"));
        assert!(!may_hold_secret(
            r##"{"token": "var(--surface-active, #1e1e21)"}"##
        ));
        assert!(!may_hold_secret("Hover token: rgba(255, 255, 255, 0.06)"));
        assert!(!may_hold_secret("Radius token: 0.125rem"));

        // Internal Sikemux IDs, artifact URIs, and readable word slugs must pass.
        assert!(!may_hold_secret(
            "Assigned to agent-87efec15ea2e4365afbc2db47563a89c"
        ));
        assert!(!may_hold_secret(
            "See [Audit](sikemux://artifact/baced11eb1a147e589dae6320f7d37a2)"
        ));
        assert!(!may_hold_secret(
            "Open page-57f0594306a34868861e251df7628030 for review"
        ));
        assert!(!may_hold_secret(
            "Flow flow-2-work-hub-and-sibling-switcher covers Desk tabs"
        ));

        // Real secrets, JWTs, known prefixes, and random keys must remain strictly blocked.
        assert_eq!(
            detect_secret_category("token: prod_live_k8x9m2p4"),
            Some(SecretCategory::SecretAssignment)
        );
        assert_eq!(
            detect_secret_category(r#"{"token": "var(--surface, prod_live_k8x9m2p4)"}"#),
            Some(SecretCategory::SecretAssignment)
        );
        assert_eq!(
            detect_secret_category("token: var(--AbCd1234)"),
            Some(SecretCategory::SecretAssignment)
        );
        assert_eq!(
            detect_secret_category("token: ghp_1234567890abcdef123456"),
            Some(SecretCategory::SecretAssignment)
        );
        assert_eq!(
            detect_secret_category("password: #0b0b0d"),
            Some(SecretCategory::SecretAssignment)
        );
        assert_eq!(
            detect_secret_category(
                "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0"
            ),
            Some(SecretCategory::KnownTokenPrefix)
        );
        assert_eq!(
            detect_secret_category("key prod-live-9f4c12ab-83de7650-deadbeef"),
            None
        );
        assert_eq!(
            detect_secret_category("Unknown hex 9f4c12ab83de7650123456789abcdef0"),
            None
        );
    }
}
