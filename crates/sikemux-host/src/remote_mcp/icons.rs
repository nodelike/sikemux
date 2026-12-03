use std::path::{Path, PathBuf};

use reqwest::header::{HeaderMap, HeaderValue, ACCEPT};
use reqwest::{Client, Method};
use sha2::{Digest, Sha256};

use super::client::ServerIcon;
use super::http::{send_pinned, validate_endpoint_url};

const MAX_SVG_BYTES: usize = 64 * 1024;
const MAX_RASTER_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug)]
pub struct CachedIcon {
    pub path: String,
    pub needs_plate: bool,
}

pub async fn fetch_and_cache_icon(
    http: &Client,
    cache_dir: &Path,
    icons: &[ServerIcon],
) -> Option<CachedIcon> {
    let icon = icons.first()?;
    let url = validate_endpoint_url(&icon.src).ok()?;
    let mut headers = HeaderMap::new();
    headers.insert(
        ACCEPT,
        HeaderValue::from_static("image/svg+xml, image/png, image/jpeg;q=0.8"),
    );
    let (_, response) = send_pinned(http, Method::GET, &url, &headers, &[], None)
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_ascii_lowercase)
        .or_else(|| icon.mime_type.as_deref().map(str::to_ascii_lowercase))
        .unwrap_or_default();
    let bytes = response.bytes().await.ok()?;
    let is_svg = content_type.contains("svg")
        || url.path().to_ascii_lowercase().ends_with(".svg")
        || looks_like_svg(&bytes);

    let (clean_bytes, ext, needs_plate) = if is_svg {
        let sanitized = sanitize_svg(&bytes)?;
        let plate = svg_needs_dark_plate(&sanitized);
        (sanitized.into_bytes(), "svg", plate)
    } else if bytes.len() <= MAX_RASTER_BYTES {
        let img = image::load_from_memory(&bytes).ok()?;
        let plate = raster_needs_dark_plate(&img);
        let mut png = Vec::new();
        let mut cursor = std::io::Cursor::new(&mut png);
        img.write_to(&mut cursor, image::ImageFormat::Png).ok()?;
        (png, "png", plate)
    } else {
        return None;
    };

    let digest = hex::encode(Sha256::digest(&clean_bytes));
    let dir = icon_cache_dir(cache_dir);
    std::fs::create_dir_all(&dir).ok()?;
    let file_path = dir.join(format!("{digest}.{ext}"));
    if !file_path.exists() {
        sikemux_process::files::write_atomic(&file_path, &clean_bytes, false).ok()?;
    }
    Some(CachedIcon {
        path: file_path.to_string_lossy().into_owned(),
        needs_plate,
    })
}

fn icon_cache_dir(cache_dir: &Path) -> PathBuf {
    cache_dir.join("icons")
}

fn looks_like_svg(bytes: &[u8]) -> bool {
    let head = String::from_utf8_lossy(bytes.get(..bytes.len().min(256)).unwrap_or(bytes));
    let trimmed = head.trim_start();
    trimmed.starts_with("<svg") || (trimmed.starts_with("<?xml") && trimmed.contains("<svg"))
}

pub fn sanitize_svg(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() || bytes.len() > MAX_SVG_BYTES {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    if !text.contains("<svg") {
        return None;
    }

    let mut out = strip_tag_block(text, "script");
    out = strip_tag_block(&out, "foreignObject");
    out = strip_tag_block(&out, "iframe");
    out = strip_dangerous_attributes(&out);
    if out.len() > MAX_SVG_BYTES || !out.contains("<svg") {
        return None;
    }
    Some(out)
}

fn strip_tag_block(input: &str, tag: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let open = format!("<{}", tag.to_ascii_lowercase());
    let close = format!("</{}>", tag.to_ascii_lowercase());
    let mut result = String::with_capacity(input.len());
    let mut cursor = 0;

    while let Some(rel_start) = lower.get(cursor..).and_then(|slice| slice.find(&open)) {
        let start = cursor + rel_start;
        if let Some(before) = input.get(cursor..start) {
            result.push_str(before);
        }
        let after_open = start + open.len();
        if let Some(rel_end) = lower.get(after_open..).and_then(|slice| slice.find(&close)) {
            cursor = after_open + rel_end + close.len();
        } else if let Some(rel_self_close) =
            lower.get(after_open..).and_then(|slice| slice.find("/>"))
        {
            cursor = after_open + rel_self_close + 2;
        } else {
            cursor = input.len();
            break;
        }
    }
    if let Some(tail) = input.get(cursor..) {
        result.push_str(tail);
    }
    result
}

fn strip_dangerous_attributes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;

    while let Some(lt) = rest.find('<') {
        if let Some(before) = rest.get(..lt) {
            out.push_str(before);
        }
        let Some(tag_rest) = rest.get(lt..) else {
            break;
        };
        let Some(gt) = tag_rest.find('>') else {
            out.push_str(tag_rest);
            return out;
        };
        if let Some(tag_slice) = tag_rest.get(..=gt) {
            out.push_str(&clean_tag_attributes(tag_slice));
        }
        rest = tag_rest.get(gt + 1..).unwrap_or_default();
    }
    out.push_str(rest);
    out
}

fn clean_tag_attributes(tag: &str) -> String {
    let lower = tag.to_ascii_lowercase();
    let mut result = String::with_capacity(tag.len());
    let bytes = tag.as_bytes();
    let lower_bytes = lower.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        let is_attr_start = i > 0 && bytes.get(i - 1).is_some_and(|b| b.is_ascii_whitespace());
        if is_attr_start {
            let tail = lower.get(i..).unwrap_or_default();
            let dangerous_event = tail.starts_with("on")
                && tail
                    .get(2..)
                    .is_some_and(|r| r.starts_with(|c: char| c.is_ascii_alphabetic()));
            let is_href = tail.starts_with("href=") || tail.starts_with("xlink:href=");
            if dangerous_event || is_href {
                if let Some((attr_end, attr_val)) = parse_attribute_span(tag, i) {
                    let val_lower = attr_val.trim().to_ascii_lowercase();
                    let drop_attr = dangerous_event
                        || val_lower.starts_with("javascript:")
                        || val_lower.starts_with("http://")
                        || val_lower.starts_with("https://")
                        || val_lower.starts_with("//")
                        || val_lower.starts_with("data:text/html");
                    if drop_attr {
                        i = attr_end;
                        continue;
                    }
                }
            }
        }
        let ch = tag.get(i..).and_then(|s| s.chars().next());
        match ch {
            Some(c) => {
                result.push(c);
                i += c.len_utf8();
            }
            None => break,
        }
    }
    let _ = lower_bytes;
    result
}

fn parse_attribute_span(tag: &str, start: usize) -> Option<(usize, &str)> {
    let slice = tag.get(start..)?;
    let eq = slice.find('=')?;
    let after_eq = slice.get(eq + 1..)?;
    let trimmed_offset = after_eq.len() - after_eq.trim_start().len();
    let val_start_rel = eq + 1 + trimmed_offset;
    let val_slice = slice.get(val_start_rel..)?;
    let first = val_slice.chars().next()?;
    if first == '"' || first == '\'' {
        let rest = val_slice.get(1..)?;
        let end_quote = rest.find(first)?;
        let val = rest.get(..end_quote)?;
        Some((start + val_start_rel + 1 + end_quote + 1, val))
    } else {
        let end = val_slice
            .find(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/')
            .unwrap_or(val_slice.len());
        let val = val_slice.get(..end)?;
        Some((start + val_start_rel + end, val))
    }
}

pub fn svg_needs_dark_plate(svg: &str) -> bool {
    let lower = svg.to_ascii_lowercase();
    if lower.contains("currentcolor") {
        return false;
    }
    let mut luminances = Vec::new();
    let mut rest = lower.as_str();
    while let Some(idx) = rest.find('#') {
        let after = rest.get(idx + 1..).unwrap_or_default();
        let hex_digits: String = after
            .chars()
            .take(6)
            .take_while(|c| c.is_ascii_hexdigit())
            .collect();
        if let Some(lum) = hex_luminance(&hex_digits) {
            luminances.push(lum);
        }
        rest = after;
    }
    if lower.contains("fill=\"black\"") || lower.contains("stroke=\"black\"") {
        luminances.push(0.0);
    }
    if luminances.is_empty() {
        return true;
    }
    let avg = luminances.iter().sum::<f32>() / luminances.len() as f32;
    avg < 0.16
}

fn hex_luminance(hex_digits: &str) -> Option<f32> {
    let (r, g, b) = match hex_digits.len() {
        3 => {
            let r = u8::from_str_radix(hex_digits.get(0..1)?, 16).ok()? * 17;
            let g = u8::from_str_radix(hex_digits.get(1..2)?, 16).ok()? * 17;
            let b = u8::from_str_radix(hex_digits.get(2..3)?, 16).ok()? * 17;
            (r, g, b)
        }
        6 => {
            let r = u8::from_str_radix(hex_digits.get(0..2)?, 16).ok()?;
            let g = u8::from_str_radix(hex_digits.get(2..4)?, 16).ok()?;
            let b = u8::from_str_radix(hex_digits.get(4..6)?, 16).ok()?;
            (r, g, b)
        }
        _ => return None,
    };
    Some(relative_luminance(r, g, b))
}

fn raster_needs_dark_plate(img: &image::DynamicImage) -> bool {
    let rgba = img.to_rgba8();
    let mut sum = 0.0f32;
    let mut count = 0u64;
    for pixel in rgba.pixels() {
        if pixel.0[3] > 64 {
            sum += relative_luminance(pixel.0[0], pixel.0[1], pixel.0[2]);
            count += 1;
        }
    }
    count > 0 && (sum / count as f32) < 0.16
}

fn relative_luminance(r: u8, g: u8, b: u8) -> f32 {
    let to_linear = |c: u8| {
        let s = f32::from(c) / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * to_linear(r) + 0.7152 * to_linear(g) + 0.0722 * to_linear(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_scripts_foreign_objects_and_event_handlers() {
        let malicious = r##"<svg xmlns="http://www.w3.org/2000/svg" onload="alert(1)"><script>evil()</script><foreignObject><div>x</div></foreignObject><a href="https://evil.example/x"><path fill="#ffffff" d="M0 0h10v10H0z"/></a></svg>"##;
        let clean = sanitize_svg(malicious.as_bytes()).unwrap_or_default();
        assert!(!clean.contains("<script"));
        assert!(!clean.contains("foreignObject"));
        assert!(!clean.contains("onload"));
        assert!(!clean.contains("https://evil.example"));
        assert!(clean.contains("<path"));
    }

    #[test]
    fn dark_mode_contrast_guard_detects_dark_svgs() {
        assert!(svg_needs_dark_plate(
            r##"<svg><path fill="#000000" d="M0 0"/></svg>"##
        ));
        assert!(!svg_needs_dark_plate(
            r##"<svg><path fill="#ffffff" d="M0 0"/></svg>"##
        ));
        assert!(!svg_needs_dark_plate(
            r##"<svg><path fill="currentColor" d="M0 0"/></svg>"##
        ));
    }
}
