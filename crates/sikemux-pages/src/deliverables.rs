//! Deliverable file classification, lightweight metadata extraction (sheet names, slide counts,
//! page counts, table dimensions, image dimensions), and clean summary formatting.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::ooxml;

const MAX_PDF_SCAN_BYTES: u64 = 4 * 1024 * 1024;
const MAX_TEXT_SCAN_BYTES: u64 = 1024 * 1024;
const MAX_IMAGE_HEADER_BYTES: u64 = 64 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeliverableKind {
    Workbook,
    Deck,
    Pdf,
    Document,
    Image,
    Table,
    Markdown,
    Html,
    Artifact,
    Code,
    Audio,
    Video,
    Archive,
    #[default]
    File,
}

impl DeliverableKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Workbook => "workbook",
            Self::Deck => "deck",
            Self::Pdf => "pdf",
            Self::Document => "document",
            Self::Image => "image",
            Self::Table => "table",
            Self::Markdown => "markdown",
            Self::Html => "html",
            Self::Artifact => "artifact",
            Self::Code => "code",
            Self::Audio => "audio",
            Self::Video => "video",
            Self::Archive => "archive",
            Self::File => "file",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Workbook => "Workbook",
            Self::Deck => "Deck",
            Self::Pdf => "PDF",
            Self::Document => "Document",
            Self::Image => "Image",
            Self::Table => "Spreadsheet",
            Self::Markdown => "Markdown",
            Self::Html => "HTML",
            Self::Artifact => "Artifact",
            Self::Code => "Code",
            Self::Audio => "Audio",
            Self::Video => "Video",
            Self::Archive => "Archive",
            Self::File => "File",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeliverableMeta {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sheets: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slide_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_count: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub notes_stripped: bool,
}

impl DeliverableMeta {
    pub fn is_empty(&self) -> bool {
        self.sheets.is_empty()
            && self.sheet_count.is_none()
            && self.slide_count.is_none()
            && self.page_count.is_none()
            && self.row_count.is_none()
            && self.column_count.is_none()
            && self.width.is_none()
            && self.height.is_none()
            && self.line_count.is_none()
            && !self.notes_stripped
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InspectedDeliverable {
    pub path: PathBuf,
    pub name: String,
    pub kind: DeliverableKind,
    pub mime: String,
    pub extension: Option<String>,
    pub size: u64,
    pub summary: String,
    pub short_summary: String,
    pub meta: DeliverableMeta,
}

/// Whether `path` is a `.md` or `.html` source that `page_show` keeps as an HTML artifact.
pub fn is_artifact_source(path: &Path) -> bool {
    let ext = extension_of(path);
    matches!(ext.as_deref(), Some("html" | "htm" | "md" | "markdown"))
}

pub fn extension_of(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .filter(|ext| !ext.is_empty())
}

pub fn classify(path: &Path, mime: &str) -> DeliverableKind {
    let ext = extension_of(path);
    match ext.as_deref() {
        Some("xlsx" | "xlsm" | "xlsb" | "xls" | "ods" | "numbers") => DeliverableKind::Workbook,
        Some("pptx" | "ppt" | "odp" | "key") => DeliverableKind::Deck,
        Some("pdf") => DeliverableKind::Pdf,
        Some("docx" | "doc" | "rtf" | "odt" | "pages" | "epub") => DeliverableKind::Document,
        Some("csv" | "tsv") => DeliverableKind::Table,
        Some("md" | "markdown" | "mdx") => DeliverableKind::Markdown,
        Some("html" | "htm") => DeliverableKind::Html,
        Some(
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif" | "svg" | "bmp" | "ico" | "tif"
            | "tiff" | "heic" | "heif" | "psd",
        ) => DeliverableKind::Image,
        Some("mp3" | "m4a" | "aac" | "wav" | "flac" | "aif" | "aiff" | "ogg" | "oga" | "opus") => {
            DeliverableKind::Audio
        }
        Some("mp4" | "m4v" | "webm" | "mov" | "mkv" | "avi") => DeliverableKind::Video,
        Some("zip" | "tar" | "gz" | "tgz" | "zst" | "7z" | "rar") => DeliverableKind::Archive,
        Some(
            "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "go" | "rb" | "java" | "kt"
            | "swift" | "c" | "h" | "cpp" | "cc" | "hpp" | "cs" | "sql" | "sh" | "zsh" | "bash"
            | "json" | "yaml" | "yml" | "toml" | "xml" | "css" | "scss" | "txt" | "log" | "diff"
            | "patch" | "graphql" | "proto",
        ) => DeliverableKind::Code,
        _ => {
            if mime == "application/pdf" {
                DeliverableKind::Pdf
            } else if mime.starts_with("image/") {
                DeliverableKind::Image
            } else if mime.starts_with("audio/") {
                DeliverableKind::Audio
            } else if mime.starts_with("video/") {
                DeliverableKind::Video
            } else if mime.starts_with("text/html") {
                DeliverableKind::Html
            } else if mime.starts_with("text/") {
                DeliverableKind::Code
            } else {
                DeliverableKind::File
            }
        }
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MB {
        let kb = b / KB;
        if kb >= 100.0 {
            format!("{kb:.0} KB")
        } else {
            format!("{kb:.1} KB")
        }
    } else if b < GB {
        format!("{:.1} MB", b / MB)
    } else {
        format!("{:.2} GB", b / GB)
    }
}

fn plural(count: u64, singular: &str, plural: &str) -> String {
    if count == 1 {
        format!("1 {singular}")
    } else {
        format!("{count} {plural}")
    }
}

fn build_summaries(
    kind: DeliverableKind,
    extension: Option<&str>,
    size: u64,
    meta: &DeliverableMeta,
) -> (String, String) {
    let size_label = format_bytes(size);
    match kind {
        DeliverableKind::Workbook => {
            if !meta.sheets.is_empty() {
                let total = meta.sheet_count.unwrap_or(meta.sheets.len() as u32);
                let shown: Vec<&str> = meta.sheets.iter().take(3).map(String::as_str).collect();
                let mut detail = shown.join(", ");
                if meta.sheets.len() > 3 {
                    detail.push_str(&format!(" +{}", meta.sheets.len() - 3));
                }
                (
                    format!("Workbook · {detail}"),
                    plural(u64::from(total), "sheet", "sheets"),
                )
            } else if let Some(count) = meta.sheet_count {
                let short = plural(u64::from(count), "sheet", "sheets");
                (format!("Workbook · {short}"), short)
            } else {
                (format!("Workbook · {size_label}"), size_label)
            }
        }
        DeliverableKind::Deck => {
            if let Some(slides) = meta.slide_count {
                let short = plural(u64::from(slides), "slide", "slides");
                (format!("Deck · {short}"), short)
            } else {
                (format!("Deck · {size_label}"), size_label)
            }
        }
        DeliverableKind::Pdf => {
            if let Some(pages) = meta.page_count {
                let short = plural(u64::from(pages), "page", "pages");
                (format!("PDF · {short}"), short)
            } else {
                (format!("PDF · {size_label}"), size_label)
            }
        }
        DeliverableKind::Document => {
            if let Some(pages) = meta.page_count {
                let short = plural(u64::from(pages), "page", "pages");
                (format!("Document · {short}"), short)
            } else {
                (format!("Document · {size_label}"), size_label)
            }
        }
        DeliverableKind::Table => {
            let label = match extension {
                Some("tsv") => "TSV",
                _ => "CSV",
            };
            match (meta.row_count, meta.column_count) {
                (Some(rows), Some(cols)) if cols > 0 => (
                    format!(
                        "{label} · {}, {}",
                        plural(rows, "row", "rows"),
                        plural(u64::from(cols), "col", "cols")
                    ),
                    plural(rows, "row", "rows"),
                ),
                (Some(rows), _) => {
                    let short = plural(rows, "row", "rows");
                    (format!("{label} · {short}"), short)
                }
                _ => (format!("{label} · {size_label}"), size_label),
            }
        }
        DeliverableKind::Image => match (meta.width, meta.height) {
            (Some(w), Some(h)) => {
                let dims = format!("{w}x{h}");
                (format!("Image · {dims}"), dims)
            }
            _ => (format!("Image · {size_label}"), size_label),
        },
        DeliverableKind::Markdown => {
            if let Some(lines) = meta.line_count {
                let short = plural(lines, "line", "lines");
                (format!("Markdown · {short}"), short)
            } else {
                (format!("Markdown · {size_label}"), size_label)
            }
        }
        DeliverableKind::Code => {
            if let Some(lines) = meta.line_count {
                let short = plural(lines, "line", "lines");
                (format!("{} · {short}", kind.label()), short)
            } else {
                (format!("{} · {size_label}", kind.label()), size_label)
            }
        }
        _ => (format!("{} · {size_label}", kind.label()), size_label),
    }
}

/// Inspects a regular file on disk and returns its deliverable classification, metadata, and
/// human-readable summaries.
pub fn inspect_file(path: &Path) -> Result<InspectedDeliverable, String> {
    if !path.is_absolute() {
        return Err("path must be absolute".into());
    }
    let metadata = std::fs::metadata(path)
        .map_err(|error| format!("could not read {}: {error}", path.display()))?;
    if !metadata.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    let size = metadata.len();
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| format!("{} has no file name", path.display()))?
        .to_owned();
    let extension = extension_of(path);
    let mime = mime_for_deliverable(path, extension.as_deref());
    let kind = classify(path, &mime);
    let mut meta = DeliverableMeta::default();

    match kind {
        DeliverableKind::Workbook => {
            let sheets = match extension.as_deref() {
                Some("ods") => ooxml::ods_sheet_names(path),
                Some("xlsx" | "xlsm") => ooxml::xlsx_sheet_names(path),
                _ => None,
            };
            if let Some(sheets) = sheets {
                meta.sheet_count = Some(sheets.len() as u32);
                meta.sheets = sheets;
            }
        }
        DeliverableKind::Deck => {
            if matches!(extension.as_deref(), Some("pptx")) {
                meta.slide_count = ooxml::pptx_slide_count(path);
            }
        }
        DeliverableKind::Document => {
            if matches!(extension.as_deref(), Some("docx")) {
                meta.page_count = ooxml::docx_page_count(path);
            }
        }
        DeliverableKind::Pdf => {
            meta.page_count = pdf_page_count(path);
        }
        DeliverableKind::Table => {
            let sep = if extension.as_deref() == Some("tsv") {
                b'\t'
            } else {
                b','
            };
            if let Some((rows, cols)) = delimited_stats(path, sep) {
                meta.row_count = Some(rows);
                meta.column_count = Some(cols);
            }
        }
        DeliverableKind::Image => {
            if let Some((w, h)) = image_dimensions(path) {
                meta.width = Some(w);
                meta.height = Some(h);
            }
        }
        DeliverableKind::Markdown | DeliverableKind::Code => {
            meta.line_count = text_line_count(path);
        }
        _ => {}
    }

    let (summary, short_summary) = build_summaries(kind, extension.as_deref(), size, &meta);
    Ok(InspectedDeliverable {
        path: path.to_owned(),
        name,
        kind,
        mime,
        extension,
        size,
        summary,
        short_summary,
        meta,
    })
}

fn mime_for_deliverable(path: &Path, extension: Option<&str>) -> String {
    match extension {
        Some("csv") => return "text/csv; charset=utf-8".to_owned(),
        Some("tsv") => return "text/tab-separated-values; charset=utf-8".to_owned(),
        Some("md" | "markdown") => return "text/markdown; charset=utf-8".to_owned(),
        _ => {}
    }
    sikemux_base::http::mime_of(path)
        .unwrap_or("application/octet-stream")
        .to_owned()
}

fn read_prefix(path: &Path, max_bytes: u64) -> Option<Vec<u8>> {
    let file = File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(max_bytes).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

fn pdf_page_count(path: &Path) -> Option<u32> {
    let bytes = read_prefix(path, MAX_PDF_SCAN_BYTES)?;
    if !bytes.starts_with(b"%PDF-") {
        return None;
    }
    // Count `/Type /Page` dictionaries (not `/Type /Pages`), which works across uncompressed PDFs.
    let needle = b"/Type";
    let mut count = 0u32;
    let mut i = 0usize;
    while i + needle.len() < bytes.len() {
        if bytes.get(i..i + needle.len()) == Some(needle) {
            let mut j = i + needle.len();
            while bytes
                .get(j)
                .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
            {
                j += 1;
            }
            if bytes.get(j..j + 5) == Some(b"/Page") {
                let next = bytes.get(j + 5).copied();
                if next.is_none_or(|b| !b.is_ascii_alphanumeric() && b != b'_') {
                    count = count.saturating_add(1);
                }
            }
            i = j;
        } else {
            i += 1;
        }
    }
    if count > 0 {
        return Some(count);
    }
    // Fallback: look for `/Count <N>` inside a `/Pages` dictionary.
    let count_needle = b"/Count";
    let mut best = 0u32;
    let mut k = 0usize;
    while k + count_needle.len() < bytes.len() {
        if bytes.get(k..k + count_needle.len()) == Some(count_needle) {
            let mut j = k + count_needle.len();
            while bytes
                .get(j)
                .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
            {
                j += 1;
            }
            let start = j;
            while bytes.get(j).is_some_and(u8::is_ascii_digit) {
                j += 1;
            }
            if let Some(num) = bytes
                .get(start..j)
                .and_then(|slice| std::str::from_utf8(slice).ok())
                .and_then(|s| s.parse::<u32>().ok())
            {
                best = best.max(num);
            }
            k = j;
        } else {
            k += 1;
        }
    }
    (best > 0).then_some(best)
}

fn delimited_stats(path: &Path, sep: u8) -> Option<(u64, u32)> {
    let bytes = read_prefix(path, MAX_TEXT_SCAN_BYTES)?;
    if bytes.is_empty() {
        return Some((0, 0));
    }
    let text = std::str::from_utf8(&bytes).ok()?;
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    let header = lines.next()?;
    let cols = count_delimited_fields(header, sep as char);
    let data_rows = lines.count() as u64;
    Some((data_rows, cols))
}

fn count_delimited_fields(line: &str, sep: char) -> u32 {
    let mut cols = 1u32;
    let mut in_quotes = false;
    for ch in line.chars() {
        if ch == '"' {
            in_quotes = !in_quotes;
        } else if ch == sep && !in_quotes {
            cols = cols.saturating_add(1);
        }
    }
    cols
}

fn text_line_count(path: &Path) -> Option<u64> {
    let file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len > MAX_TEXT_SCAN_BYTES {
        return None;
    }
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(MAX_TEXT_SCAN_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.iter().take(4096).any(|b| *b == 0) {
        return None;
    }
    let text = std::str::from_utf8(&bytes).ok()?;
    Some(text.lines().count() as u64)
}

fn image_dimensions(path: &Path) -> Option<(u32, u32)> {
    let bytes = read_prefix(path, MAX_IMAGE_HEADER_BYTES)?;
    // PNG: 8-byte signature + IHDR length/type + 4-byte width + 4-byte height.
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.len() >= 24 {
        let w = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
        let h = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
        return (w > 0 && h > 0).then_some((w, h));
    }
    // GIF: 6-byte signature + 2-byte LE width + 2-byte LE height.
    if (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) && bytes.len() >= 10 {
        let w = u16::from_le_bytes(bytes.get(6..8)?.try_into().ok()?) as u32;
        let h = u16::from_le_bytes(bytes.get(8..10)?.try_into().ok()?) as u32;
        return (w > 0 && h > 0).then_some((w, h));
    }
    // WebP: RIFF....WEBP + VP8X / VP8L / VP8
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") && bytes.len() >= 30 {
        match bytes.get(12..16) {
            Some(b"VP8X") => {
                let w =
                    u32::from_le_bytes([*bytes.get(24)?, *bytes.get(25)?, *bytes.get(26)?, 0]) + 1;
                let h =
                    u32::from_le_bytes([*bytes.get(27)?, *bytes.get(28)?, *bytes.get(29)?, 0]) + 1;
                return (w > 0 && h > 0).then_some((w, h));
            }
            Some(b"VP8L") => {
                let bits = u32::from_le_bytes(bytes.get(21..25)?.try_into().ok()?);
                let w = (bits & 0x3fff) + 1;
                let h = ((bits >> 14) & 0x3fff) + 1;
                return (w > 0 && h > 0).then_some((w, h));
            }
            Some(b"VP8 ") if bytes.len() >= 30 => {
                let w = (u16::from_le_bytes(bytes.get(26..28)?.try_into().ok()?) & 0x3fff) as u32;
                let h = (u16::from_le_bytes(bytes.get(28..30)?.try_into().ok()?) & 0x3fff) as u32;
                return (w > 0 && h > 0).then_some((w, h));
            }
            _ => {}
        }
    }
    // JPEG: scan markers for SOF0..SOF3.
    if bytes.starts_with(b"\xff\xd8") {
        let mut i = 2usize;
        while i + 9 < bytes.len() {
            if *bytes.get(i)? != 0xff {
                i += 1;
                continue;
            }
            while bytes.get(i) == Some(&0xff) {
                i += 1;
            }
            let marker = *bytes.get(i)?;
            i += 1;
            if matches!(marker, 0xd8 | 0xd9 | 0x01 | 0xd0..=0xd7) {
                continue;
            }
            let seg_len = u16::from_be_bytes(bytes.get(i..i + 2)?.try_into().ok()?) as usize;
            if seg_len < 2 || i + seg_len > bytes.len() {
                break;
            }
            if matches!(marker, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf)
                && seg_len >= 7
            {
                let h = u16::from_be_bytes(bytes.get(i + 3..i + 5)?.try_into().ok()?) as u32;
                let w = u16::from_be_bytes(bytes.get(i + 5..i + 7)?.try_into().ok()?) as u32;
                return (w > 0 && h > 0).then_some((w, h));
            }
            i += seg_len;
        }
    }
    None
}
