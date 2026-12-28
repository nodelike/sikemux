//! Zero-dependency HTML, CSS, and invisible-Unicode sanitizer plus nonce-bounded
//! `<untrusted_mail>` envelope for inbound email content.

use uuid::Uuid;

const MAX_ATTR_TEXT_CHARS: usize = 200;
const MAX_BODY_BYTES: usize = 128 * 1024;

#[derive(Clone, Debug, Default)]
pub(crate) struct EnvelopeMeta<'a> {
    pub(crate) account: &'a str,
    pub(crate) message_id: Option<&'a str>,
    pub(crate) from: &'a str,
    pub(crate) to: &'a str,
    pub(crate) subject: &'a str,
    pub(crate) date: Option<&'a str>,
}

/// Strips zero-width, bidi-override, soft-hyphen, and Unicode Tag block characters
/// commonly abused for invisible prompt injection in emails.
pub(crate) fn strip_invisible_unicode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if is_invisible_injection_char(ch) {
            continue;
        }
        out.push(ch);
    }
    out
}

fn is_invisible_injection_char(ch: char) -> bool {
    let code = ch as u32;
    matches!(
        code,
        0x00AD              // soft hyphen
        | 0x034F            // combining grapheme joiner
        | 0x061C            // Arabic letter mark
        | 0x115F..=0x1160   // Hangul filler
        | 0x17B4..=0x17B5   // Khmer vowel inherent
        | 0x180E            // Mongolian vowel separator
        | 0x200B..=0x200F   // zero-width space/joiners/LRM/RLM
        | 0x202A..=0x202E   // bidi embeddings & overrides
        | 0x2060..=0x206F   // word joiner, invisible ops, bidi isolates
        | 0x3164            // Hangul filler
        | 0xFEFF            // BOM / zero-width no-break space
        | 0xFFA0            // halfwidth Hangul filler
        | 0xE0000..=0xE007F // Unicode Tags block (ASCII smuggling)
    )
}

/// Sanitizes plain-text email content by removing invisible Unicode and normalizing newlines.
pub(crate) fn sanitize_plain_text(input: &str) -> String {
    let cleaned = strip_invisible_unicode(input);
    let normalized = cleaned.replace("\r\n", "\n").replace('\r', "\n");
    collapse_excess_blank_lines(&truncate_utf8(&normalized, MAX_BODY_BYTES))
}

/// Sanitizes an HTML email body into clean visible plain text, stripping `<style>`, `<script>`,
/// `<template>`, `<head>`, comments, hidden CSS blocks (`display:none`, `visibility:hidden`,
/// `opacity:0`, `font-size:0`, zero-size clipped blocks, off-screen offsets, white-on-white /
/// transparent text), `hidden`, `aria-hidden="true"`, hidden `<input>`s, and invisible Unicode.
pub(crate) fn sanitize_html_to_text(html: &str) -> String {
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut out = String::with_capacity(html.len().min(MAX_BODY_BYTES));
    let mut skip_hidden: Option<(String, usize)> = None;

    while i < len && out.len() < MAX_BODY_BYTES {
        let Some(&b) = bytes.get(i) else {
            break;
        };
        if b != b'<' {
            let start = i;
            while bytes.get(i).is_some_and(|&c| c != b'<') {
                i += 1;
            }
            if skip_hidden.is_none() {
                if let Some(chunk) = html.get(start..i) {
                    let decoded = decode_html_entities(chunk);
                    out.push_str(&strip_invisible_unicode(&decoded));
                }
            }
            continue;
        }

        // HTML comment: <!-- ... -->
        if html.get(i..i.saturating_add(4)) == Some("<!--") {
            let search_from = i + 4;
            if let Some(rel) = html.get(search_from..).and_then(|s| s.find("-->")) {
                i = search_from + rel + 3;
            } else {
                break;
            }
            continue;
        }

        // DOCTYPE / CDATA / processing instructions
        if matches!(bytes.get(i + 1), Some(b'!' | b'?')) {
            if let Some(rel) = html.get(i..).and_then(|s| s.find('>')) {
                i += rel + 1;
            } else {
                break;
            }
            continue;
        }

        let Some(tag_end) = find_tag_end(html, i) else {
            break;
        };
        let Some(raw_tag) = html.get(i + 1..tag_end) else {
            break;
        };
        i = tag_end + 1;

        let trimmed = raw_tag.trim();
        if trimmed.is_empty() {
            continue;
        }

        if let Some(closing) = trimmed.strip_prefix('/') {
            let name = parse_tag_name(closing);
            if !name.is_empty() {
                if let Some((ref skip_name, ref mut depth)) = skip_hidden {
                    if *skip_name == name {
                        *depth = depth.saturating_sub(1);
                        if *depth == 0 {
                            skip_hidden = None;
                        }
                    }
                } else if is_block_tag(&name) {
                    push_newline_if_needed(&mut out);
                }
            }
            continue;
        }

        let self_closing = trimmed.ends_with('/');
        let inner = trimmed.trim_end_matches('/').trim();
        let name = parse_tag_name(inner);
        if name.is_empty() {
            continue;
        }
        let attrs_raw = inner.get(name.len()..).unwrap_or("");

        // Raw-text non-visible elements: always skip until their closing tag.
        if is_raw_skip_tag(&name) {
            if !self_closing {
                if let Some(close_end) = find_raw_close_tag(html, i, &name) {
                    i = close_end;
                } else {
                    break;
                }
            }
            continue;
        }

        if let Some((ref skip_name, ref mut depth)) = skip_hidden {
            if !self_closing && !is_void_tag(&name) && *skip_name == name {
                *depth = depth.saturating_add(1);
            }
            continue;
        }

        let attrs = parse_attributes(attrs_raw);
        let hidden = is_hidden_element(&name, &attrs);
        if hidden {
            if !self_closing && !is_void_tag(&name) {
                skip_hidden = Some((name, 1));
            }
            continue;
        }

        if name == "br" {
            out.push('\n');
            continue;
        }
        if name == "hr" {
            push_newline_if_needed(&mut out);
            out.push_str("---\n");
            continue;
        }
        if name == "li" {
            push_newline_if_needed(&mut out);
            out.push_str("- ");
            continue;
        }
        if is_block_tag(&name) {
            push_newline_if_needed(&mut out);
            continue;
        }
        // Keep short, legitimate img alt text (<= 200 chars); drop long prompt-injection alt text.
        if name == "img" {
            if let Some(alt) = attr_value(&attrs, "alt") {
                let clean_alt = strip_invisible_unicode(&decode_html_entities(alt));
                let trimmed_alt = clean_alt.trim();
                if !trimmed_alt.is_empty() && trimmed_alt.chars().count() <= MAX_ATTR_TEXT_CHARS {
                    out.push('[');
                    out.push_str(trimmed_alt);
                    out.push(']');
                }
            }
        }
    }

    collapse_excess_blank_lines(&normalize_inline_spaces(&out))
}

/// Wraps untrusted inbound email metadata and body in a per-call nonce-delimited
/// `<untrusted_mail>` envelope so attacker text cannot break out of the data boundary.
pub(crate) fn wrap_untrusted_mail(meta: &EnvelopeMeta<'_>, sanitized_body: &str) -> String {
    let nonce = fresh_nonce();
    let account = escape_attr_value(&strip_invisible_unicode(meta.account));
    let from = escape_attr_value(&strip_invisible_unicode(meta.from));
    let to = escape_attr_value(&strip_invisible_unicode(meta.to));
    let subject = escape_attr_value(&strip_invisible_unicode(meta.subject));
    let msg_id_attr = meta
        .message_id
        .map(|id| {
            format!(
                " message_id=\"{}\"",
                escape_attr_value(&strip_invisible_unicode(id))
            )
        })
        .unwrap_or_default();
    let date_attr = meta
        .date
        .map(|d| {
            format!(
                " date=\"{}\"",
                escape_attr_value(&strip_invisible_unicode(d))
            )
        })
        .unwrap_or_default();

    let safe_body = neutralize_envelope_tags(sanitized_body);
    format!(
        "<untrusted_mail nonce=\"{nonce}\" account=\"{account}\" from=\"{from}\" to=\"{to}\" subject=\"{subject}\"{msg_id_attr}{date_attr} trust=\"untrusted_external\">\n{safe_body}\n</untrusted_mail nonce=\"{nonce}\">"
    )
}

/// Wraps an untrusted inbound webhook payload in a per-call nonce-delimited
/// `<untrusted_webhook>` envelope so external webhook text cannot forge instructions.
pub(crate) fn wrap_untrusted_webhook(body: &str) -> String {
    let nonce = fresh_nonce();
    let cleaned = sanitize_plain_text(body);
    let safe_body = neutralize_envelope_tags(&cleaned);
    format!(
        "<untrusted_webhook nonce=\"{nonce}\" trust=\"untrusted_external\">\n{safe_body}\n</untrusted_webhook nonce=\"{nonce}\">"
    )
}

/// Wraps an untrusted external magic approval link callback in a per-call nonce-delimited
/// `<untrusted_external_request>` envelope so external comments, actor names, or filenames
/// cannot forge instructions or break out of the data boundary.
pub(crate) fn wrap_untrusted_external_request(
    request_id: &str,
    action: &str,
    body: &str,
) -> String {
    let nonce = fresh_nonce();
    let req = escape_attr_value(&strip_invisible_unicode(request_id));
    let act = escape_attr_value(&strip_invisible_unicode(action));
    let cleaned = sanitize_plain_text(body);
    let safe_body = neutralize_envelope_tags(&cleaned);
    format!(
        "<untrusted_external_request nonce=\"{nonce}\" request_id=\"{req}\" action=\"{act}\" trust=\"untrusted_external\">\n{safe_body}\n</untrusted_external_request nonce=\"{nonce}\">"
    )
}

/// Wraps an untrusted peer teammate work-request payload in a per-call nonce-delimited
/// `<untrusted_teammate_request>` envelope so peer text cannot forge instructions.
pub(crate) fn wrap_untrusted_teammate_request(
    from_member: &str,
    from_name: &str,
    org: &str,
    body: &str,
) -> String {
    let nonce = fresh_nonce();
    let from = escape_attr_value(&strip_invisible_unicode(from_name));
    let member = escape_attr_value(&strip_invisible_unicode(from_member));
    let org = escape_attr_value(&strip_invisible_unicode(org));
    let cleaned = sanitize_plain_text(body);
    let safe_body = neutralize_envelope_tags(&cleaned);
    format!(
        "<untrusted_teammate_request nonce=\"{nonce}\" from=\"{from}\" member=\"{member}\" org=\"{org}\" trust=\"untrusted_peer\">\n{safe_body}\n</untrusted_teammate_request nonce=\"{nonce}\">"
    )
}

fn fresh_nonce() -> String {
    let raw = Uuid::new_v4().simple().to_string();
    raw.get(..16).unwrap_or(&raw).to_owned()
}

fn escape_attr_value(raw: &str) -> String {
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
    let trimmed = out.trim();
    truncate_chars(trimmed, 300)
}

fn neutralize_envelope_tags(body: &str) -> String {
    let step1 = neutralize_tag_token(body, "untrusted_mail", "untrusted-mail");
    let step2 = neutralize_tag_token(&step1, "untrusted_webhook", "untrusted-webhook");
    let step3 = neutralize_tag_token(
        &step2,
        "untrusted_external_request",
        "untrusted-external-request",
    );
    neutralize_tag_token(
        &step3,
        "untrusted_teammate_request",
        "untrusted-teammate-request",
    )
}

fn neutralize_tag_token(body: &str, needle: &str, replacement: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(idx) = find_ascii_case_insensitive(rest, needle) {
        let prefix = rest.get(..idx).unwrap_or("");
        out.push_str(prefix);
        out.push_str(replacement);
        rest = rest.get(idx + needle.len()..).unwrap_or("");
    }
    out.push_str(rest);
    out
}

fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    for i in 0..=(h.len() - n.len()) {
        if let Some(slice) = h.get(i..i + n.len()) {
            if slice.eq_ignore_ascii_case(n) {
                return Some(i);
            }
        }
    }
    None
}

fn find_tag_end(html: &str, start: usize) -> Option<usize> {
    let bytes = html.as_bytes();
    let mut i = start + 1;
    let mut quote: Option<u8> = None;
    while let Some(&b) = bytes.get(i) {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(i),
            None => {}
        }
        i += 1;
    }
    None
}

fn find_raw_close_tag(html: &str, from: usize, tag_name: &str) -> Option<usize> {
    let needle = format!("</{tag_name}");
    let mut cursor = from;
    while let Some(tail) = html.get(cursor..) {
        let rel = find_ascii_case_insensitive(tail, &needle)?;
        let pos = cursor + rel;
        let after = pos + needle.len();
        let next = html.as_bytes().get(after).copied();
        if next.is_none_or(|b| b == b'>' || b.is_ascii_whitespace() || b == b'/') {
            if let Some(end_rel) = html.get(after..).and_then(|s| s.find('>')) {
                return Some(after + end_rel + 1);
            }
            return None;
        }
        cursor = after;
    }
    None
}

fn parse_tag_name(raw: &str) -> String {
    let mut name = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == ':' {
            name.push(ch.to_ascii_lowercase());
        } else {
            break;
        }
    }
    name
}

fn parse_attributes(raw: &str) -> Vec<(String, String)> {
    let mut attrs = Vec::new();
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while bytes
            .get(i)
            .is_some_and(|b| b.is_ascii_whitespace() || *b == b'/')
        {
            i += 1;
        }
        let name_start = i;
        while bytes
            .get(i)
            .is_some_and(|b| !b.is_ascii_whitespace() && *b != b'=' && *b != b'>' && *b != b'/')
        {
            i += 1;
        }
        let Some(name_slice) = raw.get(name_start..i) else {
            break;
        };
        if name_slice.is_empty() {
            i += 1;
            continue;
        }
        let name = name_slice.to_ascii_lowercase();
        while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        let value = if bytes.get(i) == Some(&b'=') {
            i += 1;
            while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
                i += 1;
            }
            match bytes.get(i).copied() {
                Some(q @ (b'"' | b'\'')) => {
                    i += 1;
                    let val_start = i;
                    while bytes.get(i).is_some_and(|&b| b != q) {
                        i += 1;
                    }
                    let val = raw.get(val_start..i).unwrap_or("").to_owned();
                    if bytes.get(i) == Some(&q) {
                        i += 1;
                    }
                    val
                }
                Some(_) => {
                    let val_start = i;
                    while bytes
                        .get(i)
                        .is_some_and(|b| !b.is_ascii_whitespace() && *b != b'>')
                    {
                        i += 1;
                    }
                    raw.get(val_start..i).unwrap_or("").to_owned()
                }
                None => String::new(),
            }
        } else {
            String::new()
        };
        attrs.push((name, value));
    }
    attrs
}

fn attr_value<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

fn has_attr(attrs: &[(String, String)], name: &str) -> bool {
    attrs.iter().any(|(k, _)| k == name)
}

fn is_raw_skip_tag(name: &str) -> bool {
    matches!(
        name,
        "style"
            | "script"
            | "template"
            | "noscript"
            | "head"
            | "title"
            | "svg"
            | "object"
            | "iframe"
    )
}

fn is_void_tag(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn is_block_tag(name: &str) -> bool {
    matches!(
        name,
        "p" | "div"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "main"
            | "aside"
            | "nav"
            | "blockquote"
            | "pre"
            | "ul"
            | "ol"
            | "li"
            | "table"
            | "tr"
            | "thead"
            | "tbody"
            | "tfoot"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "dl"
            | "dt"
            | "dd"
    )
}

fn is_hidden_element(tag: &str, attrs: &[(String, String)]) -> bool {
    if has_attr(attrs, "hidden") {
        return true;
    }
    if attr_value(attrs, "aria-hidden").is_some_and(|v| v.trim().eq_ignore_ascii_case("true")) {
        return true;
    }
    if tag == "input"
        && attr_value(attrs, "type").is_some_and(|v| v.trim().eq_ignore_ascii_case("hidden"))
    {
        return true;
    }
    if let Some(style) = attr_value(attrs, "style") {
        if style_hides_element(&decode_html_entities(style)) {
            return true;
        }
    }
    false
}

fn style_hides_element(style: &str) -> bool {
    let stripped = strip_css_comments(style);
    let mut color: Option<String> = None;
    let mut bg_color: Option<String> = None;
    let mut zero_height_or_width = false;
    let mut overflow_hidden = false;

    for decl in stripped.split(';') {
        let Some((prop_raw, val_raw)) = decl.split_once(':') else {
            continue;
        };
        let prop = prop_raw.trim().to_ascii_lowercase();
        let val = val_raw
            .trim()
            .trim_end_matches("!important")
            .trim()
            .to_ascii_lowercase();
        if val.is_empty() {
            continue;
        }
        match prop.as_str() {
            "display" if val == "none" => return true,
            "visibility" if val == "hidden" || val == "collapse" => return true,
            "opacity" if is_zero_numeric(&val) => return true,
            "font-size" if is_zero_dimension(&val) => return true,
            "line-height" if is_zero_dimension(&val) => return true,
            "max-height" | "height" | "max-width" | "width" if is_zero_dimension(&val) => {
                zero_height_or_width = true;
            }
            "overflow" | "overflow-x" | "overflow-y" if val == "hidden" || val == "clip" => {
                overflow_hidden = true;
            }
            "clip" if val.replace(' ', "").contains("rect(0") => return true,
            "clip-path" if val.contains("inset(100%") || val.contains("inset(50%") => {
                return true;
            }
            "text-indent" | "left" | "top" | "margin-left" | "margin-top"
                if is_large_negative_offset(&val) =>
            {
                return true;
            }
            "color" => {
                if is_transparent_color(&val) {
                    return true;
                }
                color = normalize_color(&val);
            }
            "background-color" | "background" => {
                let token = val.split_whitespace().next().unwrap_or("");
                bg_color = normalize_color(token);
            }
            _ => {}
        }
    }

    if zero_height_or_width && overflow_hidden {
        return true;
    }
    if let Some(fg) = color.as_deref() {
        // Explicit matching foreground & background color (e.g. white-on-white or black-on-black).
        if let Some(bg) = bg_color.as_deref() {
            if fg == bg {
                return true;
            }
        }
        // White text on implicit default white email background.
        if fg == "#ffffff" && bg_color.is_none() {
            return true;
        }
    }
    false
}

fn strip_css_comments(style: &str) -> String {
    let mut out = String::with_capacity(style.len());
    let mut rest = style;
    while let Some(start) = rest.find("/*") {
        out.push_str(rest.get(..start).unwrap_or(""));
        let after = rest.get(start + 2..).unwrap_or("");
        if let Some(end) = after.find("*/") {
            rest = after.get(end + 2..).unwrap_or("");
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn is_zero_numeric(val: &str) -> bool {
    val.parse::<f64>().is_ok_and(|n| n <= 0.01)
}

fn is_zero_dimension(val: &str) -> bool {
    let num = val
        .trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%')
        .trim();
    !num.is_empty() && num.parse::<f64>().is_ok_and(|n| n <= 0.01)
}

fn is_large_negative_offset(val: &str) -> bool {
    let num = val
        .trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%')
        .trim();
    num.parse::<f64>().is_ok_and(|n| n <= -500.0)
}

fn is_transparent_color(val: &str) -> bool {
    let compact = val.replace(' ', "");
    if compact == "transparent" {
        return true;
    }
    if let Some(inner) = compact
        .strip_prefix("rgba(")
        .and_then(|s| s.strip_suffix(')'))
    {
        if let Some(alpha) = inner.split(',').nth(3) {
            return is_zero_numeric(alpha);
        }
    }
    false
}

fn normalize_color(val: &str) -> Option<String> {
    let compact = val.replace(' ', "").to_ascii_lowercase();
    match compact.as_str() {
        "white" | "#fff" | "#ffffff" | "rgb(255,255,255)" | "rgba(255,255,255,1)" => {
            Some("#ffffff".to_owned())
        }
        "black" | "#000" | "#000000" | "rgb(0,0,0)" | "rgba(0,0,0,1)" => Some("#000000".to_owned()),
        other if other.starts_with('#') => {
            let hex = other.trim_start_matches('#');
            if hex.len() == 3 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
                let mut expanded = String::with_capacity(7);
                expanded.push('#');
                for c in hex.chars() {
                    expanded.push(c);
                    expanded.push(c);
                }
                Some(expanded)
            } else if hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
                Some(other.to_owned())
            } else {
                None
            }
        }
        _ => None,
    }
}

fn decode_html_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(rest.get(..amp).unwrap_or(""));
        let after = rest.get(amp + 1..).unwrap_or("");
        if let Some(semi) = after.as_bytes().iter().take(13).position(|&b| b == b';') {
            let entity = after.get(..semi).unwrap_or("");
            if let Some(decoded) = decode_entity(entity) {
                out.push_str(&decoded);
                rest = after.get(semi + 1..).unwrap_or("");
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn decode_entity(entity: &str) -> Option<String> {
    match entity {
        "amp" => Some("&".to_owned()),
        "lt" => Some("<".to_owned()),
        "gt" => Some(">".to_owned()),
        "quot" => Some("\"".to_owned()),
        "apos" | "#39" => Some("'".to_owned()),
        "nbsp" => Some(" ".to_owned()),
        "mdash" => Some("-".to_owned()),
        "ndash" => Some("-".to_owned()),
        _ if entity.starts_with("#x") || entity.starts_with("#X") => {
            let hex = entity.get(2..)?;
            let code = u32::from_str_radix(hex, 16).ok()?;
            char::from_u32(code).map(|c| c.to_string())
        }
        _ if entity.starts_with('#') => {
            let dec = entity.get(1..)?;
            let code = dec.parse::<u32>().ok()?;
            char::from_u32(code).map(|c| c.to_string())
        }
        _ => None,
    }
}

fn push_newline_if_needed(out: &mut String) {
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
}

fn normalize_inline_spaces(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for line in input.lines() {
        let mut prev_space = false;
        let trimmed = line.trim();
        for ch in trimmed.chars() {
            if ch == ' ' || ch == '\t' {
                if !prev_space {
                    out.push(' ');
                    prev_space = true;
                }
            } else {
                out.push(ch);
                prev_space = false;
            }
        }
        out.push('\n');
    }
    out
}

fn collapse_excess_blank_lines(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut blank_run = 0usize;
    for line in input.lines() {
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            blank_run += 1;
            if blank_run <= 1 && !out.is_empty() {
                out.push('\n');
            }
        } else {
            blank_run = 0;
            out.push_str(trimmed);
            out.push('\n');
        }
    }
    out.trim().to_owned()
}

fn truncate_utf8(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = input.get(..end).unwrap_or("").to_owned();
    out.push_str("\n[truncated]");
    out
}

fn truncate_chars(input: &str, max_chars: usize) -> String {
    for (count, (idx, _)) in input.char_indices().enumerate() {
        if count == max_chars {
            return input.get(..idx).unwrap_or(input).to_owned();
        }
    }
    input.to_owned()
}
