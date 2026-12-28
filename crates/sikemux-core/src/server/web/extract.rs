//! Pure-Rust HTML-to-Markdown and HTML-to-Text extractor (zero Chromium, zero new crates).
//!
//! Strips `<script>`, `<style>`, `<noscript>`, `<template>`, `<svg>`, `<iframe>`, HTML comments,
//! hidden CSS elements, and invisible Unicode prompt-injection characters.

use crate::server::mail::sanitize::{sanitize_html_to_text, strip_invisible_unicode};

const MAX_EXTRACT_BYTES: usize = 256 * 1024;
const MAX_LINK_LABEL_BYTES: usize = 4096;

/// Extracts the visible `<title>...</title>` from an HTML document, sanitized and bounded.
pub(crate) fn extract_title(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let start_idx = lower.find("<title")?;
    let after_open = html.get(start_idx..)?;
    let close_bracket = after_open.find('>')?;
    let content_start = start_idx + close_bracket + 1;
    let rest_lower = lower.get(content_start..)?;
    let end_rel = rest_lower.find("</title")?;
    let raw = html.get(content_start..content_start + end_rel)?;
    let decoded = strip_invisible_unicode(&decode_entities(raw));
    let collapsed: String = decoded.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.chars().take(200).collect())
    }
}

/// Converts HTML into clean, readable Markdown bounded to `max_chars`, returning `(text, truncated)`.
pub(crate) fn html_to_markdown(html: &str, max_chars: usize) -> (String, bool) {
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut out = String::with_capacity(html.len().min(MAX_EXTRACT_BYTES));
    let mut skip_hidden: Option<(String, usize)> = None;
    let mut in_pre = false;
    let mut active_link: Option<(String, String)> = None;

    while i < len && out.len() < MAX_EXTRACT_BYTES {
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
                    let text = strip_invisible_unicode(&decode_entities(chunk));
                    if let Some((_, ref mut link_label)) = active_link {
                        if link_label.len() < MAX_LINK_LABEL_BYTES {
                            let remaining = MAX_LINK_LABEL_BYTES - link_label.len();
                            if text.len() <= remaining {
                                link_label.push_str(&text);
                            } else {
                                let mut cut = remaining;
                                while cut > 0 && !text.is_char_boundary(cut) {
                                    cut -= 1;
                                }
                                if let Some(slice) = text.get(..cut) {
                                    link_label.push_str(slice);
                                }
                            }
                        }
                    } else if in_pre {
                        out.push_str(&text);
                    } else {
                        push_inline_text(&mut out, &text);
                    }
                }
            }
            continue;
        }

        // HTML comment
        if html.get(i..i.saturating_add(4)) == Some("<!--") {
            let from = i + 4;
            if let Some(rel) = html.get(from..).and_then(|s| s.find("-->")) {
                i = from + rel + 3;
            } else {
                break;
            }
            continue;
        }

        // DOCTYPE / processing instruction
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
            if name.is_empty() {
                continue;
            }
            if let Some((ref skip_name, ref mut depth)) = skip_hidden {
                if *skip_name == name {
                    *depth = depth.saturating_sub(1);
                    if *depth == 0 {
                        skip_hidden = None;
                    }
                }
                continue;
            }
            match name.as_str() {
                "a" => {
                    if let Some((href, label)) = active_link.take() {
                        let clean_label: String =
                            label.split_whitespace().collect::<Vec<_>>().join(" ");
                        if !clean_label.is_empty() {
                            if is_safe_http_url(&href) {
                                out.push('[');
                                out.push_str(&clean_label.replace(['[', ']'], ""));
                                out.push_str("](");
                                out.push_str(&href);
                                out.push(')');
                            } else {
                                out.push_str(&clean_label);
                            }
                        }
                    }
                }
                "pre" => {
                    if in_pre {
                        in_pre = false;
                        if !out.ends_with('\n') {
                            out.push('\n');
                        }
                        out.push_str("```\n\n");
                    }
                }
                "code" if !in_pre => {
                    out.push('`');
                }
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "p" | "div" | "section" | "article"
                | "blockquote" | "ul" | "ol" | "tr" | "table" | "header" | "footer" | "main" => {
                    push_newline(&mut out);
                }
                _ => {}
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

        if is_raw_skip_tag(&name) {
            if !self_closing {
                if let Some(end_pos) = find_raw_close_tag(html, i, &name) {
                    i = end_pos;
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
        if is_hidden_element(&name, &attrs) {
            if !self_closing && !is_void_tag(&name) {
                skip_hidden = Some((name, 1));
            }
            continue;
        }

        match name.as_str() {
            "h1" => {
                push_paragraph_break(&mut out);
                out.push_str("# ");
            }
            "h2" => {
                push_paragraph_break(&mut out);
                out.push_str("## ");
            }
            "h3" => {
                push_paragraph_break(&mut out);
                out.push_str("### ");
            }
            "h4" => {
                push_paragraph_break(&mut out);
                out.push_str("#### ");
            }
            "h5" => {
                push_paragraph_break(&mut out);
                out.push_str("##### ");
            }
            "h6" => {
                push_paragraph_break(&mut out);
                out.push_str("###### ");
            }
            "br" => out.push('\n'),
            "hr" => {
                push_paragraph_break(&mut out);
                out.push_str("---\n\n");
            }
            "li" => {
                push_newline(&mut out);
                out.push_str("- ");
            }
            "blockquote" => {
                push_paragraph_break(&mut out);
                out.push_str("> ");
            }
            "pre" => {
                push_paragraph_break(&mut out);
                out.push_str("```\n");
                in_pre = true;
            }
            "code" if !in_pre => {
                out.push('`');
            }
            "a" if !self_closing => {
                let href = attr_value(&attrs, "href")
                    .map(|h| {
                        strip_invisible_unicode(&decode_entities(h))
                            .trim()
                            .to_owned()
                    })
                    .unwrap_or_default();
                active_link = Some((href, String::new()));
            }
            "td" | "th" => {
                if !out.is_empty() && !out.ends_with('\n') && !out.ends_with(' ') {
                    out.push_str(" | ");
                }
            }
            "p" | "div" | "section" | "article" | "main" | "tr" | "ul" | "ol" => {
                push_newline(&mut out);
            }
            _ => {}
        }
    }

    let normalized = collapse_blank_lines(&out);
    truncate_chars_flag(&normalized, max_chars)
}

/// Converts HTML into clean plain text bounded to `max_chars`, returning `(text, truncated)`.
pub(crate) fn html_to_text(html: &str, max_chars: usize) -> (String, bool) {
    let cleaned = sanitize_html_to_text(html);
    truncate_chars_flag(&cleaned, max_chars)
}

pub(crate) fn truncate_chars_flag(text: &str, max_chars: usize) -> (String, bool) {
    let count = text.chars().count();
    if count <= max_chars {
        (text.to_owned(), false)
    } else {
        (text.chars().take(max_chars).collect(), true)
    }
}

pub(crate) fn decode_entities(input: &str) -> String {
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
            if let Some(decoded) = decode_single_entity(entity) {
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

fn decode_single_entity(entity: &str) -> Option<String> {
    match entity {
        "amp" => Some("&".to_owned()),
        "lt" => Some("<".to_owned()),
        "gt" => Some(">".to_owned()),
        "quot" => Some("\"".to_owned()),
        "apos" | "#39" | "#x27" | "#X27" => Some("'".to_owned()),
        "nbsp" => Some(" ".to_owned()),
        "mdash" => Some("—".to_owned()),
        "ndash" => Some("–".to_owned()),
        "hellip" => Some("…".to_owned()),
        "copy" => Some("©".to_owned()),
        "reg" => Some("®".to_owned()),
        "trade" => Some("™".to_owned()),
        _ => {
            if let Some(hex) = entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
            {
                let code = u32::from_str_radix(hex, 16).ok()?;
                let ch = char::from_u32(code)?;
                return Some(ch.to_string());
            }
            if let Some(dec) = entity.strip_prefix('#') {
                let code = dec.parse::<u32>().ok()?;
                let ch = char::from_u32(code)?;
                return Some(ch.to_string());
            }
            None
        }
    }
}

fn is_safe_http_url(href: &str) -> bool {
    let lower = href.trim().to_ascii_lowercase();
    (lower.starts_with("https://") || lower.starts_with("http://"))
        && !href.contains(['\r', '\n', '(', ')', ' '])
}

fn push_inline_text(out: &mut String, text: &str) {
    let mut prev_ws = out.ends_with([' ', '\n', '\t']) || out.is_empty();
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
}

fn push_newline(out: &mut String) {
    while out.ends_with(' ') {
        out.pop();
    }
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
}

fn push_paragraph_break(out: &mut String) {
    while out.ends_with(' ') {
        out.pop();
    }
    if out.is_empty() {
        return;
    }
    if !out.ends_with('\n') {
        out.push_str("\n\n");
    } else if !out.ends_with("\n\n") {
        out.push('\n');
    }
}

fn collapse_blank_lines(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut blank_run = 0usize;
    for raw_line in input.lines() {
        let line = raw_line.trim_end();
        if line.trim().is_empty() {
            blank_run += 1;
            if blank_run <= 1 && !out.is_empty() {
                out.push('\n');
            }
        } else {
            blank_run = 0;
            out.push_str(line);
            out.push('\n');
        }
    }
    out.trim().to_owned()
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
    let lower_needle = needle.as_bytes();
    let mut cursor = from;
    while cursor < html.len() {
        let tail = html.get(cursor..)?;
        let t_bytes = tail.as_bytes();
        let found = (0..=t_bytes.len().saturating_sub(lower_needle.len())).find(|&idx| {
            t_bytes
                .get(idx..idx + lower_needle.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(lower_needle))
        })?;
        let pos = cursor + found;
        let after = pos + lower_needle.len();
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
            | "canvas"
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

fn is_hidden_element(name: &str, attrs: &[(String, String)]) -> bool {
    if name == "input"
        && attr_value(attrs, "type").is_some_and(|t| t.eq_ignore_ascii_case("hidden"))
    {
        return true;
    }
    if attrs.iter().any(|(k, _)| k == "hidden") {
        return true;
    }
    if attr_value(attrs, "aria-hidden").is_some_and(|v| v.eq_ignore_ascii_case("true")) {
        return true;
    }
    if let Some(style) = attr_value(attrs, "style") {
        let compact: String = style
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_ascii_lowercase();
        if compact.contains("display:none")
            || compact.contains("visibility:hidden")
            || compact.contains("opacity:0;")
            || compact.ends_with("opacity:0")
            || compact.contains("font-size:0")
        {
            return true;
        }
    }
    false
}
