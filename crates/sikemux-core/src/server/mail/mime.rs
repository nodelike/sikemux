//! Minimal pure-Rust RFC 5322, RFC 2047, and MIME parser/builder for email messages.

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use time::format_description::well_known::Rfc2822;
use time::OffsetDateTime;
use uuid::Uuid;

use super::sanitize::{sanitize_html_to_text, sanitize_plain_text, strip_invisible_unicode};

const MAX_MIME_DEPTH: usize = 8;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AttachmentMeta {
    pub(crate) id: String,
    pub(crate) filename: String,
    pub(crate) mime_type: String,
    pub(crate) size: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedAttachment {
    pub(crate) meta: AttachmentMeta,
    pub(crate) data: Vec<u8>,
    pub(crate) decode_error: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct OutboundAttachment {
    pub(crate) filename: String,
    pub(crate) mime_type: String,
    pub(crate) data: Vec<u8>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ParsedHeaders {
    pub(crate) raw: Vec<(String, String)>,
}

impl ParsedHeaders {
    #[cfg(test)]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub(crate) fn insert(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.raw.push((name.into(), value.into()));
    }

    pub(crate) fn get(&self, name: &str) -> Option<&str> {
        self.first(name)
    }

    pub(crate) fn first(&self, name: &str) -> Option<&str> {
        self.raw
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ParsedMessage {
    pub(crate) headers: ParsedHeaders,
    pub(crate) message_id: Option<String>,
    pub(crate) from: String,
    pub(crate) to: String,
    pub(crate) cc: String,
    pub(crate) bcc: String,
    pub(crate) subject: String,
    pub(crate) date: Option<String>,
    pub(crate) body_text: String,
    pub(crate) attachments: Vec<AttachmentMeta>,
    pub(crate) attachment_parts: Vec<ParsedAttachment>,
}

/// Parses an RFC 5322 raw header block into unfolded `(name, decoded_value)` pairs.
pub(crate) fn parse_headers(raw_headers: &str) -> ParsedHeaders {
    let mut unfolded: Vec<String> = Vec::new();
    for line in raw_headers.replace("\r\n", "\n").split('\n') {
        if line.is_empty() {
            break;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some(prev) = unfolded.last_mut() {
                prev.push(' ');
                prev.push_str(line.trim());
            }
        } else {
            unfolded.push(line.to_owned());
        }
    }
    let mut pairs = Vec::with_capacity(unfolded.len());
    for line in unfolded {
        if let Some((name, value)) = line.split_once(':') {
            let clean_name = name.trim().to_owned();
            let decoded_val = decode_rfc2047(value.trim());
            pairs.push((clean_name, decoded_val));
        }
    }
    ParsedHeaders { raw: pairs }
}

/// Parses a full raw RFC 5322 / MIME email into headers, sanitized plain-text body, and
/// attachments (metadata + decoded bytes).
pub(crate) fn parse_raw_message(raw: &[u8]) -> ParsedMessage {
    let (header_bytes, body_bytes) = split_header_and_body_bytes(raw);
    let header_text = String::from_utf8_lossy(header_bytes);
    let headers = parse_headers(&header_text);
    let mut plain_parts: Vec<String> = Vec::new();
    let mut html_parts: Vec<String> = Vec::new();
    let mut attachment_parts: Vec<ParsedAttachment> = Vec::new();

    extract_mime_entity(
        &headers,
        body_bytes,
        0,
        &mut plain_parts,
        &mut html_parts,
        &mut attachment_parts,
    );

    let body_text = if !plain_parts.is_empty() {
        sanitize_plain_text(&plain_parts.join("\n\n"))
    } else if !html_parts.is_empty() {
        sanitize_html_to_text(&html_parts.join("\n"))
    } else {
        String::new()
    };

    let attachments = attachment_parts.iter().map(|p| p.meta.clone()).collect();

    ParsedMessage {
        message_id: headers.first("Message-ID").map(normalize_message_id),
        from: strip_invisible_unicode(headers.first("From").unwrap_or("")),
        to: strip_invisible_unicode(headers.first("To").unwrap_or("")),
        cc: strip_invisible_unicode(headers.first("Cc").unwrap_or("")),
        bcc: strip_invisible_unicode(headers.first("Bcc").unwrap_or("")),
        subject: strip_invisible_unicode(headers.first("Subject").unwrap_or("")),
        date: headers.first("Date").map(str::to_owned),
        headers,
        body_text,
        attachments,
        attachment_parts,
    }
}

pub(crate) fn normalize_message_id(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim()
        .to_ascii_lowercase()
}

/// Returns the byte offset of the single unquoted `<...>` angle-addr pair outside RFC 5322
/// quoted strings. Fails closed (`Err(())`) on RFC 5322 comments `(...)`, unquoted list/group
/// separators (`,`, `;`, `:`), multiple/nested/unclosed `<...>`, unquoted `@` outside `<...>`,
/// unclosed quotes, or any non-whitespace tokens trailing `>`.
fn find_unquoted_angle_addr(header_value: &str) -> Result<Option<(usize, usize)>, ()> {
    let bytes = header_value.as_bytes();
    let mut in_quotes = false;
    let mut escape = false;
    let mut open_idx: Option<usize> = None;
    let mut found: Option<(usize, usize)> = None;
    let mut saw_unquoted_at_outside_angle = false;

    for (idx, &b) in bytes.iter().enumerate() {
        if found.is_some() {
            if !b.is_ascii_whitespace() {
                return Err(());
            }
            continue;
        }
        if escape {
            escape = false;
            continue;
        }
        if in_quotes {
            match b {
                b'\\' => escape = true,
                b'"' => in_quotes = false,
                _ => {}
            }
            continue;
        }
        if open_idx.is_some() {
            match b {
                b'<' | b'(' | b')' | b',' | b';' | b':' | b'"' => return Err(()),
                b'>' => {
                    let start = open_idx.take().ok_or(())?;
                    found = Some((start, idx));
                }
                _ => {}
            }
            continue;
        }
        match b {
            b'"' => in_quotes = true,
            // Reject RFC 5322 comments and list/group delimiters so parsers cannot disagree on
            // quoted/commented multi-mailbox payloads.
            b'(' | b')' | b',' | b';' | b':' => return Err(()),
            b'@' => saw_unquoted_at_outside_angle = true,
            b'<' => {
                if saw_unquoted_at_outside_angle {
                    return Err(());
                }
                open_idx = Some(idx);
            }
            b'>' => return Err(()),
            _ => {}
        }
    }
    if in_quotes || escape || open_idx.is_some() {
        return Err(());
    }
    Ok(found)
}

/// Strict DNS hostname check for email domains and external trigger hostnames.
pub(crate) fn is_valid_dns_domain(domain: &str) -> bool {
    if domain.is_empty() || domain.len() > 253 || !domain.contains('.') {
        return false;
    }
    if domain.starts_with('.') || domain.ends_with('.') || domain.contains("..") {
        return false;
    }
    let mut last_label = "";
    for label in domain.split('.') {
        if label.is_empty() || label.len() > 63 {
            return false;
        }
        let bytes = label.as_bytes();
        let (Some(&first), Some(&last)) = (bytes.first(), bytes.last()) else {
            return false;
        };
        if !first.is_ascii_alphanumeric() || !last.is_ascii_alphanumeric() {
            return false;
        }
        if !bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
        {
            return false;
        }
        last_label = label;
    }
    if last_label.len() < 2 {
        return false;
    }
    let tld_alpha = last_label.len() <= 24 && last_label.bytes().all(|b| b.is_ascii_alphabetic());
    let tld_punycode = last_label.len() >= 5 && last_label.to_ascii_lowercase().starts_with("xn--");
    tld_alpha || tld_punycode
}

fn is_valid_addr_spec(candidate: &str) -> bool {
    if candidate.is_empty() || candidate.len() > 254 {
        return false;
    }
    let Some((local, domain)) = candidate.split_once('@') else {
        return false;
    };
    if local.is_empty()
        || local.len() > 64
        || local.starts_with('.')
        || local.ends_with('.')
        || local.contains("..")
    {
        return false;
    }
    if local.bytes().any(|b| {
        !b.is_ascii_graphic()
            || matches!(
                b,
                b'<' | b'>' | b'"' | b',' | b';' | b':' | b'(' | b')' | b'[' | b']' | b'\\' | b'@'
            )
    }) {
        return false;
    }
    is_valid_dns_domain(domain)
}

/// Extracts the bare lowercase email address from a single RFC 5322 mailbox like
/// `"Alice <alice@example.com>"` or `alice@example.com`. Ignores `<...>` inside quoted display
/// names and fails closed on comments, multi-address lists, semicolons, or trailing tokens.
pub(crate) fn extract_email_address(header_value: &str) -> Option<String> {
    let trimmed = header_value.trim();
    if trimmed.is_empty() {
        return None;
    }
    match find_unquoted_angle_addr(trimmed) {
        Err(()) => None,
        Ok(Some((open, close))) => {
            let inner = trimmed.get(open + 1..close)?.trim();
            is_valid_addr_spec(inner).then(|| inner.to_ascii_lowercase())
        }
        Ok(None) => is_valid_addr_spec(trimmed).then(|| trimmed.to_ascii_lowercase()),
    }
}

/// Extracts the optional display name preceding an unquoted `<addr>` in a validated mailbox.
pub(crate) fn extract_display_name(header_value: &str) -> Option<String> {
    let trimmed = header_value.trim();
    let (open, _) = find_unquoted_angle_addr(trimmed).ok()??;
    let before = trimmed.get(..open)?.trim();
    if before.is_empty() {
        return None;
    }
    let unquoted = if before.starts_with('"') && before.ends_with('"') && before.len() >= 2 {
        let inner = before.get(1..before.len() - 1)?;
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                if let Some(escaped) = chars.next() {
                    out.push(escaped);
                }
            } else {
                out.push(ch);
            }
        }
        out
    } else {
        before.to_owned()
    };
    let name = unquoted.trim();
    (!name.is_empty() && !name.bytes().any(|b| b.is_ascii_control())).then(|| name.to_owned())
}

/// Validates and canonicalizes a single outbound mailbox into either bare `addr@domain` or a
/// safely quoted `"Display Name" <addr@domain>` form so downstream MTAs cannot re-parse comments,
/// semicolons, or hidden multi-recipient syntax.
pub(crate) fn canonicalize_mailbox(raw: &str) -> Result<String, String> {
    validate_header_value("recipient", raw)?;
    let addr = extract_email_address(raw)
        .ok_or_else(|| format!("invalid or multi-address email recipient: `{raw}`"))?;
    if let Some(display) = extract_display_name(raw) {
        if !display.is_ascii() {
            Ok(format!("{} <{addr}>", encode_header_if_non_ascii(&display)))
        } else {
            let escaped = display.replace('\\', "\\\\").replace('"', "\\\"");
            Ok(format!("\"{escaped}\" <{addr}>"))
        }
    } else {
        Ok(addr)
    }
}

/// Splits a comma/semicolon-separated RFC 5322 address list while ignoring separators inside
/// quoted display names or parenthesized comments (matching RFC 5322 comment/quote precedence).
pub(crate) fn split_address_list(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut comment_depth = 0usize;
    let mut escape = false;
    for ch in raw.chars() {
        if escape {
            cur.push(ch);
            escape = false;
            continue;
        }
        if in_quotes {
            match ch {
                '\\' => {
                    cur.push(ch);
                    escape = true;
                }
                '"' => {
                    in_quotes = false;
                    cur.push(ch);
                }
                _ => cur.push(ch),
            }
            continue;
        }
        if comment_depth > 0 {
            match ch {
                '\\' => {
                    cur.push(ch);
                    escape = true;
                }
                '(' => {
                    comment_depth += 1;
                    cur.push(ch);
                }
                ')' => {
                    comment_depth -= 1;
                    cur.push(ch);
                }
                _ => cur.push(ch),
            }
            continue;
        }
        match ch {
            '"' => {
                in_quotes = true;
                cur.push(ch);
            }
            '(' => {
                comment_depth += 1;
                cur.push(ch);
            }
            ',' | ';' => {
                let item = cur.trim();
                if !item.is_empty() {
                    out.push(item.to_owned());
                }
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    let item = cur.trim();
    if !item.is_empty() {
        out.push(item.to_owned());
    }
    out
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn split_header_and_body_bytes(raw: &[u8]) -> (&[u8], &[u8]) {
    let crlf = find_subslice(raw, b"\r\n\r\n");
    let lf = find_subslice(raw, b"\n\n");
    match (crlf, lf) {
        (Some(c), Some(l)) if c <= l => {
            (raw.get(..c).unwrap_or(b""), raw.get(c + 4..).unwrap_or(b""))
        }
        (Some(_), Some(l)) => (raw.get(..l).unwrap_or(b""), raw.get(l + 2..).unwrap_or(b"")),
        (Some(c), None) => (raw.get(..c).unwrap_or(b""), raw.get(c + 4..).unwrap_or(b"")),
        (None, Some(l)) => (raw.get(..l).unwrap_or(b""), raw.get(l + 2..).unwrap_or(b"")),
        (None, None) => (raw, b""),
    }
}

fn split_multipart_bytes<'a>(body: &'a [u8], delimiter: &[u8]) -> Vec<&'a [u8]> {
    let mut parts = Vec::new();
    let Some(first) = find_subslice(body, delimiter) else {
        return parts;
    };
    let mut cursor = first + delimiter.len();

    loop {
        let rest = body.get(cursor..).unwrap_or(b"");
        if rest.starts_with(b"--") {
            break;
        }
        // Skip optional trailing linear whitespace on the boundary line and its single EOL.
        let mut line_end = 0usize;
        while let Some(&b) = rest.get(line_end) {
            if b == b' ' || b == b'\t' {
                line_end += 1;
            } else {
                break;
            }
        }
        if rest.get(line_end..line_end + 2) == Some(b"\r\n") {
            line_end += 2;
        } else if rest.get(line_end) == Some(&b'\n') {
            line_end += 1;
        }
        let part_start = cursor + line_end;
        let tail = body.get(part_start..).unwrap_or(b"");
        let Some(rel_next) = find_subslice(tail, delimiter) else {
            break;
        };
        let mut part = tail.get(..rel_next).unwrap_or(b"");
        // Strip the single boundary-preceding CRLF or LF (RFC 2046 §5.1.1).
        if let Some(stripped) = part.strip_suffix(b"\r\n") {
            part = stripped;
        } else if let Some(stripped) = part.strip_suffix(b"\n") {
            part = stripped;
        }
        parts.push(part);
        cursor = part_start + rel_next + delimiter.len();
    }
    parts
}

fn extract_mime_entity(
    headers: &ParsedHeaders,
    body: &[u8],
    depth: usize,
    plain_parts: &mut Vec<String>,
    html_parts: &mut Vec<String>,
    attachment_parts: &mut Vec<ParsedAttachment>,
) {
    if depth > MAX_MIME_DEPTH {
        return;
    }
    let content_type = headers
        .first("Content-Type")
        .unwrap_or("text/plain; charset=utf-8");
    let mime_type = content_type
        .split(';')
        .next()
        .unwrap_or("text/plain")
        .trim()
        .to_ascii_lowercase();
    let raw_disposition = headers.first("Content-Disposition").unwrap_or("");
    let disposition = raw_disposition.trim().to_ascii_lowercase();
    let encoding = headers
        .first("Content-Transfer-Encoding")
        .unwrap_or("7bit")
        .trim()
        .to_ascii_lowercase();

    if mime_type.starts_with("multipart/") {
        if let Some(boundary) = extract_param(content_type, "boundary") {
            let delimiter = format!("--{boundary}");
            for part in split_multipart_bytes(body, delimiter.as_bytes()) {
                let (part_hdr_bytes, part_body_bytes) = split_header_and_body_bytes(part);
                let part_hdr_text = String::from_utf8_lossy(part_hdr_bytes);
                let part_headers = parse_headers(&part_hdr_text);
                extract_mime_entity(
                    &part_headers,
                    part_body_bytes,
                    depth + 1,
                    plain_parts,
                    html_parts,
                    attachment_parts,
                );
            }
            return;
        }
    }

    let explicit_attachment = disposition.starts_with("attachment");
    let header_filename =
        extract_filename_param(raw_disposition).or_else(|| extract_name_param(content_type));
    let is_attachment = explicit_attachment
        || (header_filename.is_some() && mime_type != "text/plain" && mime_type != "text/html");
    if is_attachment {
        let filename = header_filename.unwrap_or_else(|| "attachment".to_owned());
        let id = format!("att-{}", attachment_parts.len() + 1);
        let (decoded, decode_error) = match decode_transfer_bytes(body, &encoding) {
            Ok(bytes) => (bytes, None),
            Err(err) => (Vec::new(), Some(err)),
        };
        let meta = AttachmentMeta {
            id,
            filename: strip_invisible_unicode(&decode_rfc2047(&filename)),
            mime_type,
            size: decoded.len(),
        };
        attachment_parts.push(ParsedAttachment {
            meta,
            data: decoded,
            decode_error,
        });
        return;
    }

    let decoded_result = decode_transfer_bytes(body, &encoding);
    if mime_type == "text/html" {
        if let Ok(decoded_bytes) = decoded_result {
            html_parts.push(String::from_utf8_lossy(&decoded_bytes).into_owned());
        }
    } else if mime_type.starts_with("text/") {
        if let Ok(decoded_bytes) = decoded_result {
            plain_parts.push(String::from_utf8_lossy(&decoded_bytes).into_owned());
        }
    } else {
        match decoded_result {
            Ok(decoded_bytes) if !decoded_bytes.is_empty() => {
                let filename = header_filename.unwrap_or_else(|| "part".to_owned());
                let id = format!("att-{}", attachment_parts.len() + 1);
                let meta = AttachmentMeta {
                    id,
                    filename: strip_invisible_unicode(&decode_rfc2047(&filename)),
                    mime_type,
                    size: decoded_bytes.len(),
                };
                attachment_parts.push(ParsedAttachment {
                    meta,
                    data: decoded_bytes,
                    decode_error: None,
                });
            }
            Err(err) => {
                let filename = header_filename.unwrap_or_else(|| "part".to_owned());
                let id = format!("att-{}", attachment_parts.len() + 1);
                let meta = AttachmentMeta {
                    id,
                    filename: strip_invisible_unicode(&decode_rfc2047(&filename)),
                    mime_type,
                    size: 0,
                };
                attachment_parts.push(ParsedAttachment {
                    meta,
                    data: Vec::new(),
                    decode_error: Some(err),
                });
            }
            Ok(_) => {}
        }
    }
}

pub(crate) fn extract_filename_param(header: &str) -> Option<String> {
    extract_rfc2231_param(header, "filename")
}

fn extract_name_param(header: &str) -> Option<String> {
    extract_rfc2231_param(header, "name")
}

fn extract_rfc2231_param(header: &str, base_key: &str) -> Option<String> {
    let params = parse_header_params(header);
    let star_key = format!("{base_key}*");

    // 1. Single extended RFC 5987/2231 parameter: `filename*=UTF-8'lang'%XX...`
    if let Some((_, ext)) = params.iter().find(|(k, _)| k == &star_key) {
        let decoded = decode_rfc2231_extended_value(ext);
        if !decoded.is_empty() {
            return Some(decoded);
        }
    }

    // 2. RFC 2231 continuation parameters: `filename*0*`, `filename*1*`, `filename*0`, `filename*1`.
    let mut continuations: Vec<(usize, bool, &str)> = Vec::new();
    for (k, v) in &params {
        let Some(rest) = k.strip_prefix(&star_key) else {
            continue;
        };
        if rest.is_empty() {
            continue;
        }
        let (digits, is_extended) = match rest.strip_suffix('*') {
            Some(d) => (d, true),
            None => (rest, false),
        };
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(idx) = digits.parse::<usize>() {
                continuations.push((idx, is_extended, v.as_str()));
            }
        }
    }
    if !continuations.is_empty() {
        sikemux_base::sort::by_key(&mut continuations, |(idx, _, _)| *idx);
        let mut combined_bytes: Vec<u8> = Vec::new();
        for (pos, (idx, is_extended, val)) in continuations.into_iter().enumerate() {
            if is_extended {
                let encoded = if pos == 0 && idx == 0 {
                    strip_rfc2231_charset_lang(val)
                } else {
                    val
                };
                percent_decode_into(encoded, &mut combined_bytes);
            } else {
                combined_bytes.extend_from_slice(val.as_bytes());
            }
        }
        let decoded = String::from_utf8_lossy(&combined_bytes).into_owned();
        if !decoded.is_empty() {
            return Some(decoded);
        }
    }

    // 3. Plain `filename="..."` parameter.
    params
        .into_iter()
        .find(|(k, _)| k == base_key)
        .map(|(_, v)| v)
        .filter(|v| !v.is_empty())
}

fn strip_rfc2231_charset_lang(raw: &str) -> &str {
    let mut parts = raw.splitn(3, '\'');
    let _charset = parts.next();
    let _lang = parts.next();
    parts.next().unwrap_or(raw)
}

fn decode_rfc2231_extended_value(ext: &str) -> String {
    let encoded = strip_rfc2231_charset_lang(ext);
    let mut out = Vec::with_capacity(encoded.len());
    percent_decode_into(encoded, &mut out);
    String::from_utf8_lossy(&out).into_owned()
}

fn percent_decode_into(input: &str, out: &mut Vec<u8>) {
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while let Some(&b) = bytes.get(i) {
        if b == b'%' {
            if let (Some(&hi), Some(&lo)) = (bytes.get(i + 1), bytes.get(i + 2)) {
                if let (Some(h), Some(l)) = (hex_nibble(hi), hex_nibble(lo)) {
                    out.push((h << 4) | l);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(b);
        i += 1;
    }
}

/// Parses RFC 2045 / RFC 2231 header parameters respecting double-quoted values containing `;`
/// and backslash escapes.
fn parse_header_params(header: &str) -> Vec<(String, String)> {
    let mut params = Vec::new();
    let chars: Vec<char> = header.chars().collect();
    let len = chars.len();
    let mut i = 0usize;

    // Skip the main header value before the first unquoted `;`.
    let mut in_quotes = false;
    while i < len {
        let ch = chars.get(i).copied().unwrap_or('\0');
        if in_quotes {
            if ch == '\\' {
                i = (i + 2).min(len);
                continue;
            }
            if ch == '"' {
                in_quotes = false;
            }
        } else if ch == '"' {
            in_quotes = true;
        } else if ch == ';' {
            i += 1;
            break;
        }
        i += 1;
    }

    while i < len {
        while i < len && chars.get(i).is_some_and(|c| c.is_whitespace() || *c == ';') {
            i += 1;
        }
        if i >= len {
            break;
        }

        // Read parameter key up to `=` or `;`.
        let key_start = i;
        while i < len && !matches!(chars.get(i), Some('=' | ';')) {
            i += 1;
        }
        let key: String = chars
            .get(key_start..i)
            .unwrap_or(&[])
            .iter()
            .collect::<String>()
            .trim()
            .to_ascii_lowercase();
        if chars.get(i) != Some(&'=') {
            if i < len {
                i += 1;
            }
            continue;
        }
        i += 1; // consume `=`

        while i < len && chars.get(i).is_some_and(|c| c.is_whitespace()) {
            i += 1;
        }
        let value = if chars.get(i) == Some(&'"') {
            i += 1; // consume opening `"`
            let mut buf = String::new();
            while i < len {
                let ch = chars.get(i).copied().unwrap_or('\0');
                if ch == '\\' {
                    if let Some(&escaped) = chars.get(i + 1) {
                        buf.push(escaped);
                        i += 2;
                        continue;
                    }
                }
                if ch == '"' {
                    i += 1;
                    break;
                }
                buf.push(ch);
                i += 1;
            }
            while i < len && chars.get(i) != Some(&';') {
                i += 1;
            }
            buf
        } else {
            let val_start = i;
            while i < len && chars.get(i) != Some(&';') {
                i += 1;
            }
            chars
                .get(val_start..i)
                .unwrap_or(&[])
                .iter()
                .collect::<String>()
                .trim()
                .to_owned()
        };

        if !key.is_empty() && !value.is_empty() {
            params.push((key, value));
        }
    }
    params
}

fn extract_param(header: &str, key: &str) -> Option<String> {
    let wanted = key.to_ascii_lowercase();
    parse_header_params(header)
        .into_iter()
        .find(|(k, _)| k == &wanted)
        .map(|(_, v)| v)
        .filter(|v| !v.is_empty())
}

pub(crate) fn decode_transfer_bytes(body: &[u8], encoding: &str) -> Result<Vec<u8>, String> {
    match encoding {
        "base64" => {
            let compact: Vec<u8> = body
                .iter()
                .copied()
                .filter(|b| !b.is_ascii_whitespace())
                .collect();
            BASE64_STANDARD
                .decode(&compact)
                .map_err(|err| format!("base64 transfer decode failed: {err}"))
        }
        "quoted-printable" => Ok(decode_quoted_printable_bytes(body)),
        _ => Ok(body.to_vec()),
    }
}

pub(crate) fn decode_quoted_printable(input: &str) -> Vec<u8> {
    decode_quoted_printable_bytes(input.as_bytes())
}

fn decode_quoted_printable_bytes(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while let Some(&b) = bytes.get(i) {
        if b == b'=' {
            match (bytes.get(i + 1).copied(), bytes.get(i + 2).copied()) {
                (Some(b'\r'), Some(b'\n')) => {
                    i += 3;
                    continue;
                }
                (Some(b'\n'), _) => {
                    i += 2;
                    continue;
                }
                (Some(hi), Some(lo)) => {
                    if let (Some(h), Some(l)) = (hex_nibble(hi), hex_nibble(lo)) {
                        out.push((h << 4) | l);
                        i += 3;
                        continue;
                    }
                }
                _ => {}
            }
        }
        out.push(b);
        i += 1;
    }
    out
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Decodes RFC 2047 encoded words (`=?charset?B?...?=` and `=?charset?Q?...?=`).
pub(crate) fn decode_rfc2047(input: &str) -> String {
    if !input.contains("=?") {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("=?") {
        let prefix = rest.get(..start).unwrap_or("");
        if !prefix.trim().is_empty() || out.is_empty() {
            out.push_str(prefix);
        }
        let after = rest.get(start + 2..).unwrap_or("");
        let Some(end) = after.find("?=") else {
            out.push_str(rest.get(start..).unwrap_or(""));
            return out;
        };
        let token = after.get(..end).unwrap_or("");
        if let Some(decoded) = decode_rfc2047_token(token) {
            out.push_str(&decoded);
        } else {
            out.push_str("=?");
            out.push_str(token);
            out.push_str("?=");
        }
        rest = after.get(end + 2..).unwrap_or("");
    }
    out.push_str(rest);
    out
}

fn decode_rfc2047_token(token: &str) -> Option<String> {
    let mut parts = token.splitn(3, '?');
    let _charset = parts.next()?;
    let encoding = parts.next()?.to_ascii_uppercase();
    let payload = parts.next()?;
    let bytes = match encoding.as_str() {
        "B" => BASE64_STANDARD.decode(payload.as_bytes()).ok()?,
        "Q" => decode_quoted_printable(&payload.replace('_', " ")),
        _ => return None,
    };
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

#[derive(Clone, Debug)]
pub(crate) struct OutboundMessage<'a> {
    pub(crate) from: Option<&'a str>,
    pub(crate) to: &'a [String],
    pub(crate) cc: &'a [String],
    pub(crate) bcc: &'a [String],
    pub(crate) subject: &'a str,
    pub(crate) body: &'a str,
    pub(crate) html: Option<&'a str>,
    pub(crate) attachments: &'a [OutboundAttachment],
    pub(crate) in_reply_to: Option<&'a str>,
    pub(crate) references: Option<&'a str>,
}

/// Builds a clean UTF-8 RFC 5322 / MIME email message (including `Bcc:` header for drafts / Gmail
/// API), supporting optional HTML (`multipart/alternative`) and attachments (`multipart/mixed`),
/// and rejecting CRLF header injection.
pub(crate) fn build_rfc5322_message(msg: &OutboundMessage<'_>) -> Result<String, String> {
    build_rfc5322_message_with_options(msg, true)
}

/// Builds a clean UTF-8 RFC 5322 / MIME message for SMTP `DATA` (omitting `Bcc:` header so blind
/// recipients are never leaked to `To:`/`Cc:` recipients).
pub(crate) fn build_rfc5322_message_for_smtp(msg: &OutboundMessage<'_>) -> Result<String, String> {
    build_rfc5322_message_with_options(msg, false)
}

fn build_rfc5322_message_with_options(
    msg: &OutboundMessage<'_>,
    include_bcc_header: bool,
) -> Result<String, String> {
    if msg.to.is_empty() {
        return Err("at least one recipient in `to` is required".to_owned());
    }
    let canonical_to = msg
        .to
        .iter()
        .map(|addr| canonicalize_mailbox(addr))
        .collect::<Result<Vec<_>, _>>()?;
    let canonical_cc = msg
        .cc
        .iter()
        .map(|addr| canonicalize_mailbox(addr))
        .collect::<Result<Vec<_>, _>>()?;
    let canonical_bcc = msg
        .bcc
        .iter()
        .map(|addr| canonicalize_mailbox(addr))
        .collect::<Result<Vec<_>, _>>()?;
    if let Some(from) = msg.from {
        validate_header_value("from", from)?;
    }
    validate_header_value("subject", msg.subject)?;
    if let Some(reply) = msg.in_reply_to {
        validate_header_value("in_reply_to", reply)?;
    }
    if let Some(refs) = msg.references {
        validate_header_value("references", refs)?;
    }
    for att in msg.attachments {
        validate_mime_type(&att.mime_type)?;
    }

    let date = OffsetDateTime::now_utc()
        .format(&Rfc2822)
        .unwrap_or_else(|_| "Thu, 01 Jan 1970 00:00:00 +0000".to_owned());
    let msg_id = format!("<{}@sikemux.local>", Uuid::new_v4().simple());

    let mut raw = String::new();
    if let Some(from) = msg.from {
        raw.push_str(&format!("From: {from}\r\n"));
    }
    raw.push_str(&format!("To: {}\r\n", canonical_to.join(", ")));
    if !canonical_cc.is_empty() {
        raw.push_str(&format!("Cc: {}\r\n", canonical_cc.join(", ")));
    }
    if include_bcc_header && !canonical_bcc.is_empty() {
        raw.push_str(&format!("Bcc: {}\r\n", canonical_bcc.join(", ")));
    }
    raw.push_str(&format!(
        "Subject: {}\r\n",
        encode_header_if_non_ascii(msg.subject)
    ));
    raw.push_str(&format!("Date: {date}\r\n"));
    raw.push_str(&format!("Message-ID: {msg_id}\r\n"));
    if let Some(reply) = msg.in_reply_to {
        raw.push_str(&format!("In-Reply-To: {reply}\r\n"));
    }
    if let Some(refs) = msg.references {
        raw.push_str(&format!("References: {refs}\r\n"));
    }
    raw.push_str("MIME-Version: 1.0\r\n");

    let html = msg.html.filter(|h| !h.trim().is_empty());
    let plain_fallback = if !msg.body.is_empty() {
        msg.body.to_owned()
    } else if let Some(html_body) = html {
        sanitize_html_to_text(html_body)
    } else {
        String::new()
    };

    if msg.attachments.is_empty() {
        match html {
            None => {
                write_plain_part(&mut raw, &plain_fallback);
            }
            Some(html_body) => {
                let alt_boundary = format!("smx-alt-{}", Uuid::new_v4().simple());
                write_alternative_part(&mut raw, &alt_boundary, &plain_fallback, html_body);
            }
        }
    } else {
        let mix_boundary = format!("smx-mix-{}", Uuid::new_v4().simple());
        raw.push_str(&format!(
            "Content-Type: multipart/mixed; boundary=\"{mix_boundary}\"\r\n\r\n"
        ));
        raw.push_str(&format!("--{mix_boundary}\r\n"));
        match html {
            None => {
                write_plain_part(&mut raw, &plain_fallback);
            }
            Some(html_body) => {
                let alt_boundary = format!("smx-alt-{}", Uuid::new_v4().simple());
                write_alternative_part(&mut raw, &alt_boundary, &plain_fallback, html_body);
            }
        }
        raw.push_str("\r\n");
        for att in msg.attachments {
            let safe_name = sanitize_attachment_filename(&att.filename);
            let ascii_fallback = ascii_fallback_filename(&safe_name);
            raw.push_str(&format!("--{mix_boundary}\r\n"));
            if safe_name.is_ascii() {
                raw.push_str(&format!(
                    "Content-Type: {}; name=\"{ascii_fallback}\"\r\n",
                    att.mime_type
                ));
                raw.push_str(&format!(
                    "Content-Disposition: attachment; filename=\"{ascii_fallback}\"\r\n"
                ));
            } else {
                let encoded_star = rfc5987_encode(&safe_name);
                raw.push_str(&format!(
                    "Content-Type: {}; name=\"{ascii_fallback}\"; name*=UTF-8''{encoded_star}\r\n",
                    att.mime_type
                ));
                raw.push_str(&format!(
                    "Content-Disposition: attachment; filename=\"{ascii_fallback}\"; filename*=UTF-8''{encoded_star}\r\n"
                ));
            }
            raw.push_str("Content-Transfer-Encoding: base64\r\n\r\n");
            push_base64_mime_lines(&mut raw, &att.data);
            raw.push_str("\r\n");
        }
        raw.push_str(&format!("--{mix_boundary}--\r\n"));
    }

    Ok(raw)
}

fn write_plain_part(out: &mut String, text: &str) {
    out.push_str("Content-Type: text/plain; charset=\"utf-8\"\r\n");
    out.push_str("Content-Transfer-Encoding: 8bit\r\n\r\n");
    out.push_str(&text.replace("\r\n", "\n").replace('\n', "\r\n"));
}

fn write_alternative_part(out: &mut String, boundary: &str, plain: &str, html: &str) {
    out.push_str(&format!(
        "Content-Type: multipart/alternative; boundary=\"{boundary}\"\r\n\r\n"
    ));
    out.push_str(&format!("--{boundary}\r\n"));
    write_plain_part(out, plain);
    out.push_str(&format!("\r\n--{boundary}\r\n"));
    out.push_str("Content-Type: text/html; charset=\"utf-8\"\r\n");
    out.push_str("Content-Transfer-Encoding: base64\r\n\r\n");
    push_base64_mime_lines(out, html.as_bytes());
    out.push_str(&format!("\r\n--{boundary}--\r\n"));
}

fn push_base64_mime_lines(out: &mut String, bytes: &[u8]) {
    let encoded = BASE64_STANDARD.encode(bytes);
    for (idx, chunk) in encoded.as_bytes().chunks(76).enumerate() {
        if idx > 0 {
            out.push_str("\r\n");
        }
        if let Ok(line) = std::str::from_utf8(chunk) {
            out.push_str(line);
        }
    }
}

/// Validates that a MIME type is strictly `type/subtype` using RFC 2045 §5.1 token characters.
pub(crate) fn validate_mime_type(mime_type: &str) -> Result<(), String> {
    validate_header_value("attachment mimeType", mime_type)?;
    let Some((kind, subtype)) = mime_type.split_once('/') else {
        return Err(format!("invalid attachment MIME type: `{mime_type}`"));
    };
    if kind.is_empty()
        || subtype.is_empty()
        || kind.len() > 127
        || subtype.len() > 127
        || !kind.bytes().all(is_rfc2045_token_byte)
        || !subtype.bytes().all(is_rfc2045_token_byte)
    {
        return Err(format!("invalid attachment MIME type: `{mime_type}`"));
    }
    Ok(())
}

fn is_rfc2045_token_byte(b: u8) -> bool {
    b.is_ascii_graphic()
        && !matches!(
            b,
            b'(' | b')'
                | b'<'
                | b'>'
                | b'@'
                | b','
                | b';'
                | b':'
                | b'\\'
                | b'"'
                | b'/'
                | b'['
                | b']'
                | b'?'
                | b'='
        )
}

fn ascii_fallback_filename(safe_name: &str) -> String {
    let mut cleaned = String::with_capacity(safe_name.len());
    for ch in safe_name.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_' | ' ') {
            cleaned.push(ch);
        }
    }
    let trimmed = cleaned.trim().trim_matches('.').trim();
    if trimmed.is_empty() || !trimmed.chars().any(|c| c.is_ascii_alphanumeric()) {
        if let Some((_, ext)) = safe_name.rsplit_once('.') {
            let ascii_ext: String = ext
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .take(16)
                .collect();
            if !ascii_ext.is_empty() {
                return format!("attachment.{ascii_ext}");
            }
        }
        return "attachment.bin".to_owned();
    }
    if safe_name.contains('.') && !trimmed.contains('.') {
        // e.g. "請求書.pdf" -> trimmed became "pdf"; keep extension intact on "attachment.pdf"
        if let Some((stem, ext)) = safe_name.rsplit_once('.') {
            let ascii_stem: String = stem
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ' '))
                .collect();
            let ascii_ext: String = ext
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .take(16)
                .collect();
            if ascii_stem.trim().is_empty() && !ascii_ext.is_empty() {
                return format!("attachment.{ascii_ext}");
            }
        }
    }
    trimmed.to_owned()
}

fn rfc5987_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 3);
    for &b in input.as_bytes() {
        let is_attr_char = b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'!' | b'#' | b'$' | b'&' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~'
            );
        if is_attr_char {
            out.push(char::from(b));
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

fn is_windows_reserved_stem(stem: &str) -> bool {
    let upper = stem.trim_end_matches([' ', '.']).to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Strictly sanitizes an untrusted attachment filename into a safe single path component.
/// Strips directory traversal (`../`, `..\`), leading dots, control chars, invisible Unicode,
/// and Windows reserved device names while preserving valid Unicode characters.
pub(crate) fn sanitize_attachment_filename(raw: &str) -> String {
    let stripped = strip_invisible_unicode(raw);
    let base = stripped
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim()
        .trim_start_matches('.');

    let mut cleaned = String::with_capacity(base.len().min(120));
    let mut prev_underscore = false;
    for ch in base.chars() {
        if ch.is_control()
            || ch == '\u{007f}'
            || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        {
            if !prev_underscore && !cleaned.is_empty() {
                cleaned.push('_');
                prev_underscore = true;
            }
        } else if ch.is_alphanumeric() || matches!(ch, '.' | '-' | '_' | ' ') {
            cleaned.push(ch);
            prev_underscore = ch == '_';
        } else if !ch.is_whitespace() && !prev_underscore && !cleaned.is_empty() {
            cleaned.push('_');
            prev_underscore = true;
        }
    }

    let trimmed = cleaned.trim().trim_matches('.').trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return "attachment.bin".to_owned();
    }

    let first_stem = trimmed.split('.').next().unwrap_or(trimmed);
    let safe = if is_windows_reserved_stem(first_stem) {
        format!("file_{trimmed}")
    } else {
        trimmed.to_owned()
    };

    // Cap length to 120 UTF-8 bytes while preserving a short extension on char boundaries.
    if safe.len() <= 120 {
        return safe;
    }
    if let Some((stem, ext)) = safe.rsplit_once('.') {
        if !ext.is_empty() && ext.len() <= 16 && !stem.is_empty() {
            let max_stem = 120usize.saturating_sub(ext.len() + 1);
            let mut prefix = String::new();
            for ch in stem.chars() {
                if prefix.len() + ch.len_utf8() > max_stem {
                    break;
                }
                prefix.push(ch);
            }
            let prefix = prefix.trim_end_matches(['.', ' ', '_']);
            if !prefix.is_empty() {
                return format!("{prefix}.{ext}");
            }
        }
    }
    let mut truncated = String::new();
    for ch in safe.chars() {
        if truncated.len() + ch.len_utf8() > 120 {
            break;
        }
        truncated.push(ch);
    }
    let truncated = truncated.trim_end_matches(['.', ' ', '_']);
    if truncated.is_empty() {
        "attachment.bin".to_owned()
    } else {
        truncated.to_owned()
    }
}

pub(crate) fn guess_mime_type(path: &std::path::Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("pdf") => "application/pdf",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("csv") => "text/csv",
        Some("txt" | "md" | "log") => "text/plain",
        Some("html" | "htm") => "text/html",
        Some("json") => "application/json",
        Some("xml") => "application/xml",
        Some("zip") => "application/zip",
        Some("gz" | "gzip") => "application/gzip",
        Some("docx") => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        Some("xlsx") => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        Some("pptx") => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        Some("doc") => "application/msword",
        Some("xls") => "application/vnd.ms-excel",
        Some("ppt") => "application/vnd.ms-powerpoint",
        _ => "application/octet-stream",
    }
}

fn validate_header_value(field: &str, value: &str) -> Result<(), String> {
    if value.contains('\r') || value.contains('\n') || value.contains('\0') {
        return Err(format!("invalid newline or control byte in {field} header"));
    }
    Ok(())
}

fn encode_header_if_non_ascii(value: &str) -> String {
    if value.is_ascii() {
        value.to_owned()
    } else {
        format!("=?UTF-8?B?{}?=", BASE64_STANDARD.encode(value.as_bytes()))
    }
}
