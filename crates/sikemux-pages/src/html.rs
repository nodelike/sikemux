use std::collections::BTreeMap;
use std::path::Path;

use sikemux_base::text::one_line;

use crate::storage::{page_file, read_raw_html_file};
use crate::MAX_TITLE_CHARS;

const HEAD_BYTES: u64 = 64 * 1024;

const PANEL_BASE_CSS: &str = "html{background:var(--background,Canvas);color:var(--foreground,CanvasText);font-family:var(--font-sans,system-ui);font-size:14px;line-height:1.5;-webkit-font-smoothing:antialiased;-webkit-text-size-adjust:100%}html[data-sikemux-framed]{background:transparent;overflow:hidden!important}body{margin:0}code,kbd,pre,samp{font-family:var(--font-mono,ui-monospace)}";

/// Palette-neutral cascade reset in `@layer sikemux` so unlayered author CSS overrides every rule.
const ARTIFACT_BASE_CSS: &str = concat!(
    "@layer sikemux{",
    "*,*::before,*::after{box-sizing:border-box}",
    "html{-webkit-font-smoothing:antialiased;-moz-osx-font-smoothing:grayscale;-webkit-text-size-adjust:100%;font-family:system-ui,-apple-system,BlinkMacSystemFont,\"Segoe UI\",Roboto,sans-serif;line-height:1.6;tab-size:4}",
    "body{margin:0;overflow-wrap:break-word}",
    "h1,h2,h3,h4,h5,h6{line-height:1.25;letter-spacing:-0.015em;text-wrap:balance}",
    "p,li{text-wrap:pretty}",
    "img,svg,video,canvas,iframe{max-width:100%}",
    "img,video{height:auto}",
    "a{color:inherit;text-underline-offset:0.18em;text-decoration-thickness:1px;text-decoration-color:color-mix(in oklab,currentColor 40%,transparent)}",
    "a:hover{text-decoration-color:currentColor}",
    "hr{border:0;border-top:1px solid color-mix(in oklab,currentColor 14%,transparent);margin:1.75em 0}",
    "blockquote{margin:1.25em 0;padding:0.25em 0 0.25em 1em;border-left:2px solid color-mix(in oklab,currentColor 24%,transparent)}",
    "code,kbd,pre,samp{font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,monospace}",
    ":not(pre)>code{font-size:0.88em;padding:0.15em 0.38em;border-radius:4px;background:color-mix(in oklab,currentColor 7%,transparent)}",
    "pre{overflow-x:auto;-webkit-overflow-scrolling:touch;padding:0.9em 1.05em;border-radius:8px;background:color-mix(in oklab,currentColor 5%,transparent);border:1px solid color-mix(in oklab,currentColor 12%,transparent);line-height:1.5;font-size:0.88em}",
    "pre code{background:transparent;padding:0;font-size:inherit}",
    "table{width:100%;border-collapse:collapse;font-variant-numeric:tabular-nums}",
    "th,td{padding:0.55em 0.75em;text-align:left;vertical-align:top;border-bottom:1px solid color-mix(in oklab,currentColor 14%,transparent)}",
    "thead th{font-weight:600;font-size:0.86em;border-bottom:1px solid color-mix(in oklab,currentColor 26%,transparent)}",
    "tbody tr:hover{background:color-mix(in oklab,currentColor 3.5%,transparent)}",
    "td,th,time,[data-num]{font-variant-numeric:tabular-nums}",
    "details{border-top:1px solid color-mix(in oklab,currentColor 14%,transparent);border-bottom:1px solid color-mix(in oklab,currentColor 14%,transparent);padding:0.55em 0}",
    "details+details{border-top:0}",
    "summary{cursor:pointer;font-weight:500;text-align:left;user-select:none}",
    "summary::marker{color:color-mix(in oklab,currentColor 55%,transparent)}",
    "summary::-webkit-details-marker{color:color-mix(in oklab,currentColor 55%,transparent)}",
    "details[open]>summary{margin-bottom:0.65em}",
    "button,input,select,textarea{font:inherit;color:inherit;letter-spacing:inherit}",
    "button,input:not([type=\"checkbox\"]):not([type=\"radio\"]):not([type=\"range\"]):not([type=\"color\"]),select,textarea{border:1px solid color-mix(in oklab,currentColor 20%,transparent);border-radius:6px;background:color-mix(in oklab,currentColor 3.5%,transparent);padding:0.42em 0.72em;line-height:1.4}",
    "button{cursor:pointer}",
    "button:hover:not(:disabled){background:color-mix(in oklab,currentColor 7%,transparent);border-color:color-mix(in oklab,currentColor 30%,transparent)}",
    "button:disabled,input:disabled,select:disabled,textarea:disabled{opacity:0.5;cursor:not-allowed}",
    "select:not([multiple]):not([size]){appearance:none;-webkit-appearance:none;padding-right:2em;background-image:linear-gradient(45deg,transparent 50%,currentColor 50%),linear-gradient(135deg,currentColor 50%,transparent 50%);background-position:calc(100% - 0.95em) 50%,calc(100% - 0.65em) 50%;background-size:0.32em 0.32em,0.32em 0.32em;background-repeat:no-repeat}",
    ":focus-visible{outline:2px solid color-mix(in oklab,currentColor 45%,transparent);outline-offset:2px}",
    "*{scrollbar-width:thin;scrollbar-color:color-mix(in oklab,currentColor 22%,transparent) transparent}",
    "::-webkit-scrollbar{width:8px;height:8px}::-webkit-scrollbar-track{background:transparent}::-webkit-scrollbar-thumb{background:color-mix(in oklab,currentColor 22%,transparent);border-radius:999px;border:2px solid transparent;background-clip:content-box}",
    "}"
);

/// Inserts markup right after any leading doctype so the HTML parser places it in `<head>`.
pub fn insert_head(html: &str, markup: &str) -> String {
    let body = html.trim_start_matches('\u{feff}');
    let rest = body.trim_start();
    let lead = body.len() - rest.len();
    let doctype = (rest.get(..9)).is_some_and(|start| start.eq_ignore_ascii_case("<!doctype"));
    let at = if doctype {
        rest.find('>').map_or(0, |end| lead + end + 1)
    } else {
        0
    };
    let (before, after) = body.split_at_checked(at).unwrap_or(("", body));
    format!("{before}{markup}{after}")
}

pub(crate) fn escape_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub fn title(dir: &Path, id: &str) -> Option<String> {
    let path = page_file(dir, id)?;
    let file = std::fs::File::open(&path).ok()?;
    let mut decoder = zstd::stream::read::Decoder::new(file).ok()?;
    let mut head = Vec::new();
    std::io::Read::read_to_end(
        &mut std::io::Read::take(&mut decoder, HEAD_BYTES),
        &mut head,
    )
    .ok()?;
    let head_text = String::from_utf8_lossy(&head);
    let page = if head_text.to_ascii_lowercase().contains("</title") {
        head_text.into_owned()
    } else {
        read_raw_html_file(&path).ok()?
    };
    let start = page.to_ascii_lowercase().find("<title")?;
    let (_, rest) = page.get(start..)?.split_once('>')?;
    let (title, _) = rest.split_once('<')?;
    let title = (title
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'"))
    .replace("&amp;", "&");
    let title: String = one_line(&title).chars().take(MAX_TITLE_CHARS).collect();
    Some(match title.is_empty() {
        true => "Page".to_owned(),
        false => title,
    })
}

/// Extracts readable plain text from kept artifact HTML, returning `(excerpt, truncated)`.
pub fn text_excerpt(html: &str, max_chars: usize) -> (String, bool) {
    let mut raw = String::new();
    let mut rest = html;
    let mut skip_until: Option<&'static str> = None;

    while !rest.is_empty() {
        if let Some(close_tag) = skip_until {
            let Some((_, after_lt)) = rest.split_once('<') else {
                break;
            };
            let Some((inside, tail)) = after_lt.split_once('>') else {
                break;
            };
            if let Some(name) = inside.trim().strip_prefix('/') {
                let tag = name
                    .split(|c: char| c.is_ascii_whitespace() || c == '/')
                    .next()
                    .unwrap_or_default();
                if tag.eq_ignore_ascii_case(close_tag) {
                    skip_until = None;
                }
            }
            rest = tail;
            continue;
        }

        if let Some(after_comment_open) = rest.strip_prefix("<!--") {
            let Some((_, tail)) = after_comment_open.split_once("-->") else {
                break;
            };
            rest = tail;
            continue;
        }

        if let Some(after_lt) = rest.strip_prefix('<') {
            if let Some((inside, tail)) = after_lt.split_once('>') {
                let inside = inside.trim();
                let is_closing = inside.starts_with('/');
                let name_part = inside.trim_start_matches('/');
                let tag = name_part
                    .split(|c: char| c.is_ascii_whitespace() || c == '/')
                    .next()
                    .unwrap_or_default();
                if !is_closing && !inside.ends_with('/') {
                    skip_until = match tag.to_ascii_lowercase().as_str() {
                        "script" => Some("script"),
                        "style" => Some("style"),
                        "noscript" => Some("noscript"),
                        "template" => Some("template"),
                        "title" => Some("title"),
                        _ => None,
                    };
                }
                if skip_until.is_none() {
                    if is_block_tag(tag) {
                        raw.push('\n');
                    } else if tag.eq_ignore_ascii_case("td") || tag.eq_ignore_ascii_case("th") {
                        raw.push(' ');
                    }
                }
                rest = tail;
                continue;
            }
            decode_entities_into(rest, &mut raw);
            break;
        }

        match rest.find('<') {
            Some(pos) => {
                if let Some((text, tail)) = rest.split_at_checked(pos) {
                    decode_entities_into(text, &mut raw);
                    rest = tail;
                } else {
                    break;
                }
            }
            None => {
                decode_entities_into(rest, &mut raw);
                break;
            }
        }
    }

    let mut normalized = String::new();
    let mut blank_pending = false;
    for line in raw.lines() {
        let mut collapsed = String::new();
        let mut in_space = false;
        for ch in line.chars() {
            if ch.is_whitespace() {
                if !collapsed.is_empty() {
                    in_space = true;
                }
            } else {
                if in_space {
                    collapsed.push(' ');
                    in_space = false;
                }
                collapsed.push(ch);
            }
        }
        if collapsed.is_empty() {
            if !normalized.is_empty() {
                blank_pending = true;
            }
            continue;
        }
        if !normalized.is_empty() {
            normalized.push('\n');
            if blank_pending {
                normalized.push('\n');
            }
        }
        blank_pending = false;
        normalized.push_str(&collapsed);
    }

    if max_chars == 0 {
        return (String::new(), !normalized.is_empty());
    }
    if let Some((cutoff, _)) = normalized.char_indices().nth(max_chars) {
        let prefix = normalized
            .get(..cutoff)
            .unwrap_or(&normalized)
            .trim_end()
            .to_owned();
        (prefix, true)
    } else {
        (normalized, false)
    }
}

fn is_block_tag(tag: &str) -> bool {
    matches!(
        tag.to_ascii_lowercase().as_str(),
        "p" | "div"
            | "br"
            | "li"
            | "tr"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "blockquote"
            | "pre"
            | "hr"
            | "dt"
            | "dd"
            | "table"
            | "ul"
            | "ol"
            | "figure"
            | "figcaption"
    )
}

fn decode_entities_into(text: &str, out: &mut String) {
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('&') {
        out.push_str(before);
        if let Some((entity, tail)) = after.split_once(';').filter(|(e, _)| e.len() <= 10) {
            let decoded = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                _ => entity
                    .strip_prefix("#x")
                    .or_else(|| entity.strip_prefix("#X"))
                    .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                    .or_else(|| entity.strip_prefix('#').and_then(|dec| dec.parse().ok()))
                    .and_then(char::from_u32),
            };
            if let Some(ch) = decoded {
                out.push(ch);
                rest = tail;
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
}

fn head_prefix(html: &str, max_bytes: usize) -> &str {
    let limit = html.len().min(max_bytes);
    let end = (0..=limit)
        .rev()
        .find(|&i| html.is_char_boundary(i))
        .unwrap_or(0);
    html.get(..end).unwrap_or(html)
}

fn has_raw_opt_out(html: &str) -> bool {
    head_prefix(html, 2048)
        .to_ascii_lowercase()
        .contains("data-sikemux-raw")
}

/// A Markdown write-up whose frontmatter picks no theme, given the viewer's theme and marked
/// `data-theme-auto` so [`markdown_theme_script`] can switch it live. `None` for any other page.
pub fn markdown_in_theme(html: &str, dark: bool) -> Option<String> {
    if !head_prefix(html, 4096).contains("<style id=\"sikemux-md\">") {
        return None;
    }
    let open = html.find("<html")?;
    let close = open + html.get(open..)?.find('>')?;
    if html.get(open..close)?.contains("data-theme") {
        return None;
    }
    let theme = if dark { "dark" } else { "light" };
    Some(format!(
        "{} data-theme=\"{theme}\" data-theme-auto{}",
        html.get(..close)?,
        html.get(close..)?
    ))
}

/// Switches a page [`markdown_in_theme`] themed, leaving every other page alone.
pub fn markdown_theme_script(dark: bool) -> &'static str {
    if dark {
        "(()=>{const r=document.documentElement;if(r.hasAttribute(\"data-theme-auto\"))r.dataset.theme=\"dark\"})()"
    } else {
        "(()=>{const r=document.documentElement;if(r.hasAttribute(\"data-theme-auto\"))r.dataset.theme=\"light\"})()"
    }
}

/// Builds a sanitized `:root` CSS rule from custom properties for host panels.
pub fn theme_rule(dark: bool, variables: &BTreeMap<String, String>) -> String {
    let mut rule = format!(
        ":root{{color-scheme:{};",
        if dark { "dark" } else { "light" }
    );
    for (name, value) in variables {
        let named = (name.strip_prefix("--")).is_some_and(|rest| {
            !rest.is_empty()
                && (rest.bytes())
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        });
        if named {
            let value: String = value.chars().filter(|c| !";{}<>".contains(*c)).collect();
            rule.push_str(&format!("{name}:{value};"));
        }
    }
    rule + "}"
}

pub fn network_closed(html: &str, origins: &[String]) -> String {
    let reached = origins.join(" ");
    let (pictures, connect) = match reached.is_empty() {
        true => (String::new(), "'none'"),
        false => (format!(" {reached}"), reached.as_str()),
    };
    let policy = format!(
        "default-src 'none'; script-src 'unsafe-inline' 'unsafe-eval'; style-src 'unsafe-inline'; img-src data: blob:{pictures}; font-src data: blob:; media-src data: blob:; connect-src {connect}; form-action 'none'; base-uri 'none'"
    );
    insert_head(
        html,
        &format!(
            "<meta http-equiv=\"Content-Security-Policy\" content=\"{policy}\"><meta http-equiv=\"x-dns-prefetch-control\" content=\"off\">"
        ),
    )
}

pub fn network_closed_lazy(html: &str) -> String {
    let policy = "default-src 'none'; script-src 'unsafe-inline' 'unsafe-eval'; style-src 'unsafe-inline'; img-src 'self' sikemux-page: data: blob:; font-src 'self' sikemux-page: data: blob:; media-src 'self' sikemux-page: data: blob:; connect-src 'self' sikemux-page:; form-action 'none'; base-uri 'none'";
    insert_head(
        html,
        &format!(
            "<meta http-equiv=\"Content-Security-Policy\" content=\"{policy}\"><meta http-equiv=\"x-dns-prefetch-control\" content=\"off\">"
        ),
    )
}

pub fn themed_panel(html: &str, theme: &str, script: Option<&str>) -> String {
    let script = script.map_or_else(String::new, |script| format!("<script>{script}</script>"));
    let markup = format!(
        "<meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><style id=\"sikemux-theme\">{theme}</style><style>{PANEL_BASE_CSS}</style>{script}"
    );
    insert_head(html, &markup)
}

fn has_viewport_meta(prefix_lower: &str) -> bool {
    prefix_lower.contains("name=\"viewport\"")
        || prefix_lower.contains("name='viewport'")
        || prefix_lower.match_indices("name=viewport").any(|(i, _)| {
            prefix_lower
                .as_bytes()
                .get(i + "name=viewport".len())
                .is_none_or(|b| b.is_ascii_whitespace() || *b == b'>' || *b == b'/')
        })
}

pub fn prepare(html: &str) -> String {
    let prefix_lower = head_prefix(html, 8192).to_ascii_lowercase();
    let mut head = String::new();
    if !prefix_lower.contains("charset=") && !prefix_lower.contains("charset =") {
        head.push_str("<meta charset=\"utf-8\">");
    }
    if !has_viewport_meta(&prefix_lower) {
        head.push_str(
            "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\" data-sikemux-auto>",
        );
    }
    if !has_raw_opt_out(html) && !prefix_lower.contains("id=\"sikemux-base\"") {
        head.push_str("<style id=\"sikemux-base\">");
        head.push_str(ARTIFACT_BASE_CSS);
        head.push_str("</style>");
    }
    if head.is_empty() {
        html.to_owned()
    } else {
        insert_head(html, &head)
    }
}
