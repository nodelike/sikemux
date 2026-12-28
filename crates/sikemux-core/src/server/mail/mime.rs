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
    let text = String::from_utf8_lossy(raw);
    let (header_part, body_part) = split_header_and_body(&text);
    let headers = parse_headers(header_part);
    let mut plain_parts: Vec<String> = Vec::new();
    let mut html_parts: Vec<String> = Vec::new();
    let mut attachment_parts: Vec<ParsedAttachment> = Vec::new();

    extract_mime_entity(
        &headers,
        body_part,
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

/// Extracts the bare lowercase email address from a header like `"Alice <alice@example.com>"`.
pub(crate) fn extract_email_address(header_value: &str) -> Option<String> {
    if let Some(open) = header_value.find('<') {
        if let Some(tail) = header_value.get(open + 1..) {
            if let Some(close) = tail.find('>') {
                let inner = tail.get(..close)?.trim();
                if inner.contains('@') {
                    return Some(inner.to_ascii_lowercase());
                }
            }
        }
    }
    for token in header_value
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '"' | '\'' | '(' | ')'))
    {
        let trimmed = token.trim();
        if trimmed.contains('@') && trimmed.contains('.') {
            return Some(trimmed.to_ascii_lowercase());
        }
    }
    None
}

fn split_header_and_body(raw: &str) -> (&str, &str) {
    if let Some(idx) = raw.find("\r\n\r\n") {
        return (
            raw.get(..idx).unwrap_or(""),
            raw.get(idx + 4..).unwrap_or(""),
        );
    }
    if let Some(idx) = raw.find("\n\n") {
        return (
            raw.get(..idx).unwrap_or(""),
            raw.get(idx + 2..).unwrap_or(""),
        );
    }
    (raw, "")
}

fn extract_mime_entity(
    headers: &ParsedHeaders,
    body: &str,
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
            for part in body.split(&delimiter).skip(1) {
                let trimmed = part.trim_start_matches(['\r', '\n']);
                if trimmed.starts_with("--") {
                    break;
                }
                let (part_hdr_raw, part_body) = split_header_and_body(trimmed);
                let part_headers = parse_headers(part_hdr_raw);
                extract_mime_entity(
                    &part_headers,
                    part_body.trim_end_matches(['\r', '\n']),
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
        extract_filename_param(raw_disposition).or_else(|| extract_param(content_type, "name"));
    let is_attachment = explicit_attachment
        || (header_filename.is_some() && mime_type != "text/plain" && mime_type != "text/html");
    if is_attachment {
        let filename = header_filename.unwrap_or_else(|| "attachment".to_owned());
        let decoded = decode_transfer_bytes(body, &encoding);
        let id = format!("att-{}", attachment_parts.len() + 1);
        let meta = AttachmentMeta {
            id,
            filename: strip_invisible_unicode(&decode_rfc2047(&filename)),
            mime_type,
            size: decoded.len(),
        };
        attachment_parts.push(ParsedAttachment {
            meta,
            data: decoded,
        });
        return;
    }

    let decoded_bytes = decode_transfer_bytes(body, &encoding);
    if mime_type == "text/html" {
        html_parts.push(String::from_utf8_lossy(&decoded_bytes).into_owned());
    } else if mime_type.starts_with("text/") {
        plain_parts.push(String::from_utf8_lossy(&decoded_bytes).into_owned());
    } else if !decoded_bytes.is_empty() {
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
        });
    }
}

pub(crate) fn extract_filename_param(header: &str) -> Option<String> {
    if let Some(ext) = extract_param(header, "filename*") {
        if let Some((_, encoded)) = ext.split_once("''") {
            let decoded = percent_decode_utf8(encoded);
            if !decoded.is_empty() {
                return Some(decoded);
            }
        }
    }
    extract_param(header, "filename")
}

fn percent_decode_utf8(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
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
    String::from_utf8_lossy(&out).into_owned()
}

fn extract_param(header: &str, key: &str) -> Option<String> {
    for segment in header.split(';').skip(1) {
        let Some((k, v)) = segment.split_once('=') else {
            continue;
        };
        if k.trim().eq_ignore_ascii_case(key) {
            let trimmed = v.trim().trim_matches('"').trim_matches('\'');
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn decode_transfer_bytes(body: &str, encoding: &str) -> Vec<u8> {
    match encoding {
        "base64" => {
            let compact: String = body.chars().filter(|c| !c.is_ascii_whitespace()).collect();
            BASE64_STANDARD
                .decode(compact.as_bytes())
                .unwrap_or_else(|_| body.as_bytes().to_vec())
        }
        "quoted-printable" => decode_quoted_printable(body),
        _ => body.as_bytes().to_vec(),
    }
}

pub(crate) fn decode_quoted_printable(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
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
    for addr in msg.to.iter().chain(msg.cc.iter()).chain(msg.bcc.iter()) {
        validate_header_value("recipient", addr)?;
        if !addr.contains('@') {
            return Err(format!("invalid email recipient: `{addr}`"));
        }
    }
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
        validate_header_value("attachment mimeType", &att.mime_type)?;
        if att.mime_type.contains(';') || !att.mime_type.contains('/') {
            return Err(format!("invalid attachment MIME type: `{}`", att.mime_type));
        }
    }

    let date = OffsetDateTime::now_utc()
        .format(&Rfc2822)
        .unwrap_or_else(|_| "Thu, 01 Jan 1970 00:00:00 +0000".to_owned());
    let msg_id = format!("<{}@sikemux.local>", Uuid::new_v4().simple());

    let mut raw = String::new();
    if let Some(from) = msg.from {
        raw.push_str(&format!("From: {from}\r\n"));
    }
    raw.push_str(&format!("To: {}\r\n", msg.to.join(", ")));
    if !msg.cc.is_empty() {
        raw.push_str(&format!("Cc: {}\r\n", msg.cc.join(", ")));
    }
    if include_bcc_header && !msg.bcc.is_empty() {
        raw.push_str(&format!("Bcc: {}\r\n", msg.bcc.join(", ")));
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
            let encoded_name = encode_mime_param_filename(&safe_name);
            raw.push_str(&format!("--{mix_boundary}\r\n"));
            raw.push_str(&format!(
                "Content-Type: {}; name=\"{encoded_name}\"\r\n",
                att.mime_type
            ));
            raw.push_str(&format!(
                "Content-Disposition: attachment; filename=\"{encoded_name}\"\r\n"
            ));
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

fn encode_mime_param_filename(safe_name: &str) -> String {
    let cleaned = safe_name.replace(['"', '\\', '\r', '\n', '\0'], "_");
    if cleaned.is_ascii() {
        cleaned
    } else {
        format!("=?UTF-8?B?{}?=", BASE64_STANDARD.encode(cleaned.as_bytes()))
    }
}

/// Strictly sanitizes an untrusted attachment filename into a safe single path component.
/// Strips directory traversal (`../`, `..\`), leading dots, control chars, and invisible Unicode.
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
        if ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            if !prev_underscore && !cleaned.is_empty() {
                cleaned.push('_');
                prev_underscore = true;
            }
        } else if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_' | ' ') {
            cleaned.push(ch);
            prev_underscore = ch == '_';
        } else if !ch.is_whitespace() && !ch.is_control() && !prev_underscore && !cleaned.is_empty()
        {
            cleaned.push('_');
            prev_underscore = true;
        }
    }

    let trimmed = cleaned.trim().trim_matches('.').trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return "attachment.bin".to_owned();
    }

    // Cap length to 120 ASCII chars while preserving a short extension.
    if trimmed.len() <= 120 {
        return trimmed.to_owned();
    }
    if let Some((stem, ext)) = trimmed.rsplit_once('.') {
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
    trimmed.chars().take(120).collect()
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
