//! Pure-Rust PDF text and metadata extractor built on `flate2`.
//!
//! Supports classic xref trailers, PDF 1.5+ cross-reference streams and compressed `/ObjStm`
//! object streams, `/FlateDecode` (including PNG/TIFF predictors), `/ASCIIHexDecode`,
//! `/ASCII85Decode`, `/ToUnicode` CMaps (`bfchar`/`bfrange`), `WinAnsi`/`MacRoman`/`Differences`
//! font encodings, inherited page `/Resources`, and `/Subtype /Form` XObjects.

use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::Path;

use flate2::read::{DeflateDecoder, ZlibDecoder};
use serde::{Deserialize, Serialize};

const MAX_PDF_BYTES: usize = 64 * 1024 * 1024;
const MAX_STREAM_DECODED_BYTES: usize = 16 * 1024 * 1024;
const MAX_TOTAL_DECODED_BYTES: usize = 64 * 1024 * 1024;
const MAX_OBJECT_COUNT: usize = 100_000;
const MAX_RECURSION_DEPTH: usize = 32;
const MAX_FILTER_CHAIN: usize = 8;
const MAX_XOBJECT_INVOCATIONS: usize = 2_000;
const MAX_CONTENT_SEGMENTS: usize = 4_096;
const MAX_CONTENT_OPS: usize = 500_000;
const MAX_EXTRACTED_TEXT_BYTES: usize = 4 * 1024 * 1024;
const MAX_CMAP_LINES: usize = 65_536;
const MAX_CMAP_MAPPINGS: usize = 65_536;
const DEFAULT_CHAR_LIMIT: usize = 32_000;
const MAX_CHAR_LIMIT: usize = 200_000;

#[derive(Clone, Debug)]
pub struct PdfReadOptions {
    pub start_page: Option<usize>,
    pub end_page: Option<usize>,
    pub offset: usize,
    pub limit: usize,
}

impl Default for PdfReadOptions {
    fn default() -> Self {
        Self {
            start_page: None,
            end_page: None,
            offset: 0,
            limit: DEFAULT_CHAR_LIMIT,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PdfMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keywords: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creator: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub producer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creation_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mod_date: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PdfPageText {
    pub page: usize,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PdfReadResult {
    pub format: &'static str,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub page_count: usize,
    pub metadata: PdfMetadata,
    pub offset: usize,
    pub total_chars: usize,
    pub truncated: bool,
    pub text: String,
    pub pages: Vec<PdfPageText>,
}

pub fn read_pdf(path: &Path, options: &PdfReadOptions) -> Result<PdfReadResult, String> {
    let meta = std::fs::metadata(path).map_err(|error| format!("could not stat PDF: {error}"))?;
    if meta.len() > MAX_PDF_BYTES as u64 {
        return Err(format!(
            "PDF exceeds size limit ({} bytes > {MAX_PDF_BYTES})",
            meta.len()
        ));
    }
    let bytes = std::fs::read(path).map_err(|error| format!("could not read PDF: {error}"))?;
    read_pdf_bytes(&bytes, options)
}

pub fn read_pdf_bytes(bytes: &[u8], options: &PdfReadOptions) -> Result<PdfReadResult, String> {
    if bytes.len() > MAX_PDF_BYTES {
        return Err(format!(
            "PDF exceeds size limit ({} bytes > {MAX_PDF_BYTES})",
            bytes.len()
        ));
    }
    let header_pos = find_subslice(
        bytes.get(..bytes.len().min(1024)).unwrap_or(bytes),
        b"%PDF-",
    )
    .ok_or_else(|| "not a valid PDF file (missing %PDF- header)".to_string())?;
    let version = extract_version(bytes, header_pos);

    let mut doc = ParsedPdf::parse(bytes)?;
    if doc.encrypted {
        return Err("encrypted PDFs cannot be extracted without decryption".into());
    }

    let metadata = doc.extract_metadata();
    let page_refs = doc.collect_pages();
    let page_count = page_refs.len();

    let start_idx = options.start_page.unwrap_or(1).max(1);
    let end_idx = options
        .end_page
        .unwrap_or(page_count.max(1))
        .min(page_count);

    let mut raw_pages = Vec::new();
    let mut combined = String::new();
    for (idx, page_entry) in page_refs.iter().enumerate() {
        let page_num = idx + 1;
        if page_num < start_idx || (page_count > 0 && page_num > end_idx) {
            continue;
        }
        if doc.extracted_text_bytes >= MAX_EXTRACTED_TEXT_BYTES
            || doc.content_ops >= MAX_CONTENT_OPS
        {
            break;
        }
        let text = doc.extract_page_text(page_entry);
        if !combined.is_empty() && !text.is_empty() {
            combined.push_str("\n\n");
        }
        combined.push_str(&text);
        raw_pages.push(PdfPageText {
            page: page_num,
            text,
        });
    }

    let limit = options.limit.clamp(1, MAX_CHAR_LIMIT);
    let (sliced, total_chars, mut truncated) = slice_chars(&combined, options.offset, limit);
    if doc.extracted_text_bytes >= MAX_EXTRACTED_TEXT_BYTES || doc.content_ops >= MAX_CONTENT_OPS {
        truncated = true;
    }
    let pages = bound_pdf_pages(&raw_pages, options.offset, limit);

    Ok(PdfReadResult {
        format: "pdf",
        version,
        page_count,
        metadata,
        offset: options.offset,
        total_chars,
        truncated,
        text: sliced,
        pages,
    })
}

fn bound_pdf_pages(pages: &[PdfPageText], offset: usize, limit: usize) -> Vec<PdfPageText> {
    if offset == 0 && pages.iter().map(|p| p.text.chars().count()).sum::<usize>() <= limit {
        return pages.to_vec();
    }
    let mut skip = offset;
    let mut remaining = limit;
    let mut out = Vec::new();
    let mut had_non_empty = false;
    for page in pages {
        if remaining == 0 {
            break;
        }
        if had_non_empty && !page.text.is_empty() {
            if skip >= 2 {
                skip -= 2;
            } else {
                let sep_take = (2 - skip).min(remaining);
                skip = 0;
                remaining = remaining.saturating_sub(sep_take);
            }
        }
        if !page.text.is_empty() {
            had_non_empty = true;
        }
        if remaining == 0 {
            break;
        }
        let plen = page.text.chars().count();
        if skip >= plen {
            skip -= plen;
            continue;
        }
        let slice: String = page.text.chars().skip(skip).take(remaining).collect();
        skip = 0;
        remaining = remaining.saturating_sub(slice.chars().count());
        out.push(PdfPageText {
            page: page.page,
            text: slice,
        });
    }
    out
}

pub fn pdf_bytes_to_text(bytes: &[u8], max_chars: usize) -> Result<(String, bool), String> {
    let result = read_pdf_bytes(
        bytes,
        &PdfReadOptions {
            start_page: None,
            end_page: None,
            offset: 0,
            limit: max_chars.clamp(1, MAX_CHAR_LIMIT),
        },
    )?;
    Ok((result.text, result.truncated))
}

#[derive(Clone, Debug)]
enum PdfObj {
    Null,
    Bool,
    Int(i64),
    Real(f64),
    Name(String),
    Str(Vec<u8>),
    Array(Vec<PdfObj>),
    Dict(BTreeMap<String, PdfObj>),
    Stream {
        dict: BTreeMap<String, PdfObj>,
        data: Vec<u8>,
    },
    Ref(u32, u16),
}

impl PdfObj {
    fn as_dict(&self) -> Option<&BTreeMap<String, PdfObj>> {
        match self {
            Self::Dict(d) | Self::Stream { dict: d, .. } => Some(d),
            _ => None,
        }
    }

    fn as_array(&self) -> Option<&[PdfObj]> {
        match self {
            Self::Array(a) => Some(a),
            _ => None,
        }
    }

    fn as_name(&self) -> Option<&str> {
        match self {
            Self::Name(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn as_int(&self) -> Option<i64> {
        match self {
            Self::Int(n) => Some(*n),
            Self::Real(f) => Some(*f as i64),
            _ => None,
        }
    }

    fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Int(n) => Some(*n as f64),
            Self::Real(f) => Some(*f),
            _ => None,
        }
    }

    fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Str(b) => Some(b),
            _ => None,
        }
    }
}

struct PageEntry {
    dict: BTreeMap<String, PdfObj>,
    inherited_resources: Option<PdfObj>,
}

struct ParsedPdf {
    objects: HashMap<u32, PdfObj>,
    root: Option<PdfObj>,
    info: Option<PdfObj>,
    encrypted: bool,
    decoded_budget: usize,
    xobject_invocations: usize,
    content_segments: usize,
    content_ops: usize,
    extracted_text_bytes: usize,
    font_cache: HashMap<String, FontDecoder>,
}

impl ParsedPdf {
    fn parse(bytes: &[u8]) -> Result<Self, String> {
        let mut objects: HashMap<u32, PdfObj> = HashMap::new();
        let mut root: Option<PdfObj> = None;
        let mut info: Option<PdfObj> = None;
        let mut encrypted = false;

        let mut pos = 0usize;
        let len = bytes.len();
        while pos < len {
            skip_ws_and_comments(bytes, &mut pos);
            if pos >= len {
                break;
            }
            if bytes.get(pos..pos + 7) == Some(b"trailer") && is_delimiter_or_eof(bytes, pos + 7) {
                pos += 7;
                skip_ws_and_comments(bytes, &mut pos);
                if let Some(PdfObj::Dict(dict)) = parse_object(bytes, &mut pos, 0) {
                    if dict.contains_key("Encrypt") {
                        encrypted = true;
                    }
                    if let Some(r) = dict.get("Root") {
                        root = Some(r.clone());
                    }
                    if let Some(i) = dict.get("Info") {
                        info = Some(i.clone());
                    }
                }
                continue;
            }

            if let Some((obj_num, after_header)) = match_obj_header(bytes, pos) {
                pos = after_header;
                if objects.len() >= MAX_OBJECT_COUNT {
                    break;
                }
                if let Some(obj) = parse_object(bytes, &mut pos, 0) {
                    if let PdfObj::Stream { ref dict, .. } = obj {
                        if dict.get("Type").and_then(PdfObj::as_name) == Some("XRef") {
                            if dict.contains_key("Encrypt") {
                                encrypted = true;
                            }
                            if let Some(r) = dict.get("Root") {
                                root = Some(r.clone());
                            }
                            if let Some(i) = dict.get("Info") {
                                info = Some(i.clone());
                            }
                        }
                    }
                    objects.insert(obj_num, obj);
                }
                skip_to_endobj(bytes, &mut pos);
                continue;
            }

            advance_line(bytes, &mut pos);
        }

        let mut doc = Self {
            objects,
            root,
            info,
            encrypted,
            decoded_budget: 0,
            xobject_invocations: 0,
            content_segments: 0,
            content_ops: 0,
            extracted_text_bytes: 0,
            font_cache: HashMap::new(),
        };

        if !doc.encrypted {
            doc.unpack_object_streams();
        }
        if doc.root.is_none() {
            for (obj_num, obj) in &doc.objects {
                if obj
                    .as_dict()
                    .and_then(|d| d.get("Type"))
                    .and_then(PdfObj::as_name)
                    == Some("Catalog")
                {
                    doc.root = Some(PdfObj::Ref(*obj_num, 0));
                    break;
                }
            }
        }
        Ok(doc)
    }

    fn unpack_object_streams(&mut self) {
        let objstm_ids: Vec<u32> = self
            .objects
            .iter()
            .filter_map(|(id, obj)| match obj {
                PdfObj::Stream { dict, .. }
                    if dict.get("Type").and_then(PdfObj::as_name) == Some("ObjStm") =>
                {
                    Some(*id)
                }
                _ => None,
            })
            .collect();

        for id in objstm_ids {
            let Some(obj) = self.objects.get(&id).cloned() else {
                continue;
            };
            let PdfObj::Stream { dict, data } = obj else {
                continue;
            };
            let Some(n) = dict.get("N").and_then(PdfObj::as_int) else {
                continue;
            };
            let Some(first) = dict.get("First").and_then(PdfObj::as_int) else {
                continue;
            };
            if n <= 0 || first < 0 {
                continue;
            }
            let Ok(decoded) = self.decode_stream(&dict, &data) else {
                continue;
            };
            let first_usize = first as usize;
            if first_usize > decoded.len() {
                continue;
            }
            let mut header_pos = 0usize;
            let mut pairs = Vec::with_capacity((n as usize).min(4096));
            for _ in 0..(n as usize).min(4096) {
                let Some(num) = read_int_token(&decoded, &mut header_pos) else {
                    break;
                };
                let Some(offset) = read_int_token(&decoded, &mut header_pos) else {
                    break;
                };
                if num >= 0 && offset >= 0 {
                    pairs.push((num as u32, offset as usize));
                }
            }
            for (obj_num, rel_offset) in pairs {
                let mut obj_pos = first_usize.saturating_add(rel_offset);
                if obj_pos >= decoded.len() {
                    continue;
                }
                if let Some(parsed) = parse_object(&decoded, &mut obj_pos, 0) {
                    if self.objects.len() < MAX_OBJECT_COUNT {
                        self.objects.entry(obj_num).or_insert(parsed);
                    }
                }
            }
        }
    }

    fn resolve<'a>(&'a self, obj: &'a PdfObj) -> Option<&'a PdfObj> {
        let mut current = obj;
        for _ in 0..MAX_RECURSION_DEPTH {
            match current {
                PdfObj::Ref(num, _) => {
                    current = self.objects.get(num)?;
                }
                other => return Some(other),
            }
        }
        None
    }

    fn resolve_dict<'a>(&'a self, obj: &'a PdfObj) -> Option<&'a BTreeMap<String, PdfObj>> {
        self.resolve(obj)?.as_dict()
    }

    fn extract_metadata(&self) -> PdfMetadata {
        let Some(info_obj) = self.info.as_ref() else {
            return PdfMetadata::default();
        };
        let Some(dict) = self.resolve_dict(info_obj) else {
            return PdfMetadata::default();
        };
        let get_str = |key: &str| -> Option<String> {
            let val = self.resolve(dict.get(key)?)?;
            let text = decode_pdf_string(val.as_bytes()?);
            let trimmed = text.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        };
        PdfMetadata {
            title: get_str("Title"),
            author: get_str("Author"),
            subject: get_str("Subject"),
            keywords: get_str("Keywords"),
            creator: get_str("Creator"),
            producer: get_str("Producer"),
            creation_date: get_str("CreationDate"),
            mod_date: get_str("ModDate"),
        }
    }

    fn collect_pages(&self) -> Vec<PageEntry> {
        let mut pages = Vec::new();
        let Some(root) = self.root.as_ref() else {
            return pages;
        };
        let Some(catalog) = self.resolve_dict(root) else {
            return pages;
        };
        let Some(pages_ref) = catalog.get("Pages") else {
            return pages;
        };
        self.walk_page_node(pages_ref, None, 0, &mut pages);
        pages
    }

    fn walk_page_node(
        &self,
        node_ref: &PdfObj,
        inherited_resources: Option<PdfObj>,
        depth: usize,
        out: &mut Vec<PageEntry>,
    ) {
        if depth >= MAX_RECURSION_DEPTH || out.len() >= 10_000 {
            return;
        }
        let Some(dict) = self.resolve_dict(node_ref) else {
            return;
        };
        let resources = dict.get("Resources").cloned().or(inherited_resources);
        let node_type = dict.get("Type").and_then(PdfObj::as_name);
        if node_type == Some("Pages") || dict.contains_key("Kids") {
            if let Some(kids_obj) = dict.get("Kids").and_then(|k| self.resolve(k)) {
                if let Some(kids) = kids_obj.as_array() {
                    for kid in kids {
                        self.walk_page_node(kid, resources.clone(), depth + 1, out);
                    }
                }
            }
        } else if node_type == Some("Page") || dict.contains_key("Contents") {
            out.push(PageEntry {
                dict: dict.clone(),
                inherited_resources: resources,
            });
        }
    }

    fn extract_page_text(&mut self, page: &PageEntry) -> String {
        let Some(contents_obj) = page.dict.get("Contents") else {
            return String::new();
        };
        let mut content_bytes = Vec::new();
        self.collect_content_bytes(contents_obj, &mut content_bytes, 0);
        if content_bytes.is_empty() {
            return String::new();
        }
        let resources = page
            .dict
            .get("Resources")
            .cloned()
            .or_else(|| page.inherited_resources.clone());
        let mut output = String::new();
        self.interpret_content_stream(&content_bytes, resources.as_ref(), 0, &mut output);
        normalize_page_text(&output)
    }

    fn collect_content_bytes(&mut self, obj: &PdfObj, out: &mut Vec<u8>, depth: usize) {
        if depth >= MAX_RECURSION_DEPTH
            || self.content_segments >= MAX_CONTENT_SEGMENTS
            || out.len() >= MAX_STREAM_DECODED_BYTES
        {
            return;
        }
        let resolved = match obj {
            PdfObj::Ref(num, _) => self.objects.get(num).cloned(),
            other => Some(other.clone()),
        };
        let Some(resolved) = resolved else {
            return;
        };
        match resolved {
            PdfObj::Stream { dict, data } => {
                self.content_segments = self.content_segments.saturating_add(1);
                if let Ok(decoded) = self.decode_stream(&dict, &data) {
                    if !out.is_empty() && out.len() < MAX_STREAM_DECODED_BYTES {
                        out.push(b'\n');
                    }
                    let room = MAX_STREAM_DECODED_BYTES.saturating_sub(out.len());
                    if room > 0 {
                        let take = decoded.len().min(room);
                        if let Some(slice) = decoded.get(..take) {
                            out.extend_from_slice(slice);
                        }
                    }
                }
            }
            PdfObj::Array(items) => {
                for item in items {
                    if self.content_segments >= MAX_CONTENT_SEGMENTS
                        || out.len() >= MAX_STREAM_DECODED_BYTES
                    {
                        break;
                    }
                    self.collect_content_bytes(&item, out, depth + 1);
                }
            }
            _ => {}
        }
    }

    fn interpret_content_stream(
        &mut self,
        stream: &[u8],
        resources: Option<&PdfObj>,
        depth: usize,
        out: &mut String,
    ) {
        if depth >= MAX_RECURSION_DEPTH
            || self.content_ops >= MAX_CONTENT_OPS
            || self.extracted_text_bytes >= MAX_EXTRACTED_TEXT_BYTES
        {
            return;
        }
        let fonts = self.build_font_map(resources);
        let xobjects = self.extract_xobject_map(resources);

        let mut pos = 0usize;
        let mut operands: Vec<PdfObj> = Vec::new();
        let mut in_text = false;
        let mut current_font: Option<String> = None;
        let mut font_size: f64 = 12.0;
        let mut text_y: Option<f64> = None;
        let mut text_x: Option<f64> = None;

        while pos < stream.len() {
            if self.content_ops >= MAX_CONTENT_OPS
                || self.extracted_text_bytes >= MAX_EXTRACTED_TEXT_BYTES
            {
                break;
            }
            self.content_ops = self.content_ops.saturating_add(1);
            skip_ws_and_comments(stream, &mut pos);
            if pos >= stream.len() {
                break;
            }
            let b = stream.get(pos).copied().unwrap_or(0);
            if matches!(b, b'(' | b'[' | b'/' | b'+' | b'-' | b'.' | b'0'..=b'9')
                || (b == b'<' && stream.get(pos + 1) != Some(&b'<'))
                || (b == b'<' && stream.get(pos + 1) == Some(&b'<'))
            {
                if let Some(obj) = parse_object(stream, &mut pos, 0) {
                    if operands.len() < 64 {
                        operands.push(obj);
                    }
                    continue;
                }
            }

            let op = read_operator_token(stream, &mut pos);
            if op.is_empty() {
                pos += 1;
                continue;
            }
            let out_len_before = out.len();
            match op.as_str() {
                "true" | "false" => operands.push(PdfObj::Bool),
                "null" => operands.push(PdfObj::Null),
                "BT" => {
                    in_text = true;
                    text_x = None;
                    text_y = None;
                    if !out.is_empty() && !out.ends_with('\n') && !out.ends_with(' ') {
                        out.push('\n');
                    }
                    operands.clear();
                }
                "ET" => {
                    in_text = false;
                    if !out.is_empty() && !out.ends_with('\n') {
                        out.push('\n');
                    }
                    operands.clear();
                }
                "Tf" => {
                    if operands.len() >= 2 {
                        let size = operands.last().and_then(PdfObj::as_f64).unwrap_or(12.0);
                        if let Some(name) =
                            operands.get(operands.len() - 2).and_then(PdfObj::as_name)
                        {
                            current_font = Some(name.to_string());
                            font_size = size.abs().max(1.0);
                        }
                    }
                    operands.clear();
                }
                "Td" | "TD" => {
                    if in_text && operands.len() >= 2 {
                        let tx = operands
                            .get(operands.len() - 2)
                            .and_then(PdfObj::as_f64)
                            .unwrap_or(0.0);
                        let ty = operands.last().and_then(PdfObj::as_f64).unwrap_or(0.0);
                        if ty.abs() > font_size * 0.3 {
                            push_newline(out);
                        } else if tx.abs() > font_size * 0.25 {
                            push_space(out);
                        }
                        text_x = Some(text_x.unwrap_or(0.0) + tx);
                        text_y = Some(text_y.unwrap_or(0.0) + ty);
                    }
                    operands.clear();
                }
                "Tm" => {
                    if in_text && operands.len() >= 6 {
                        let nx = operands
                            .get(operands.len() - 2)
                            .and_then(PdfObj::as_f64)
                            .unwrap_or(0.0);
                        let ny = operands.last().and_then(PdfObj::as_f64).unwrap_or(0.0);
                        if let Some(prev_y) = text_y {
                            if (ny - prev_y).abs() > font_size * 0.35 {
                                push_newline(out);
                            } else if let Some(prev_x) = text_x {
                                if (nx - prev_x).abs() > font_size * 0.5 {
                                    push_space(out);
                                }
                            }
                        }
                        text_x = Some(nx);
                        text_y = Some(ny);
                    }
                    operands.clear();
                }
                "T*" => {
                    if in_text {
                        push_newline(out);
                    }
                    operands.clear();
                }
                "Tj" => {
                    if in_text {
                        if let Some(bytes) = operands.last().and_then(PdfObj::as_bytes) {
                            let decoder = current_font.as_deref().and_then(|name| fonts.get(name));
                            decode_text_bytes(bytes, decoder, out);
                        }
                    }
                    operands.clear();
                }
                "'" => {
                    if in_text {
                        push_newline(out);
                        if let Some(bytes) = operands.last().and_then(PdfObj::as_bytes) {
                            let decoder = current_font.as_deref().and_then(|name| fonts.get(name));
                            decode_text_bytes(bytes, decoder, out);
                        }
                    }
                    operands.clear();
                }
                "\"" => {
                    if in_text {
                        push_newline(out);
                        if let Some(bytes) = operands.last().and_then(PdfObj::as_bytes) {
                            let decoder = current_font.as_deref().and_then(|name| fonts.get(name));
                            decode_text_bytes(bytes, decoder, out);
                        }
                    }
                    operands.clear();
                }
                "TJ" => {
                    if in_text {
                        if let Some(items) = operands.last().and_then(PdfObj::as_array) {
                            let decoder = current_font.as_deref().and_then(|name| fonts.get(name));
                            for item in items {
                                match item {
                                    PdfObj::Str(bytes) => {
                                        decode_text_bytes(bytes, decoder, out);
                                    }
                                    PdfObj::Int(n) if *n <= -180 => push_space(out),
                                    PdfObj::Real(f) if *f <= -180.0 => push_space(out),
                                    _ => {}
                                }
                            }
                        }
                    }
                    operands.clear();
                }
                "Do" => {
                    if let Some(xname) = operands.last().and_then(PdfObj::as_name) {
                        if let Some(xobj_ref) = xobjects.get(xname).cloned() {
                            self.interpret_form_xobject(&xobj_ref, depth + 1, out);
                        }
                    }
                    operands.clear();
                }
                "BI" => {
                    skip_inline_image(stream, &mut pos);
                    operands.clear();
                }
                _ => {
                    operands.clear();
                }
            }
            let added = out.len().saturating_sub(out_len_before);
            if added > 0 {
                self.extracted_text_bytes = self.extracted_text_bytes.saturating_add(added);
            }
        }
    }

    fn interpret_form_xobject(&mut self, obj_ref: &PdfObj, depth: usize, out: &mut String) {
        if depth >= MAX_RECURSION_DEPTH
            || self.xobject_invocations >= MAX_XOBJECT_INVOCATIONS
            || self.content_ops >= MAX_CONTENT_OPS
            || self.extracted_text_bytes >= MAX_EXTRACTED_TEXT_BYTES
        {
            return;
        }
        self.xobject_invocations = self.xobject_invocations.saturating_add(1);
        let resolved = match obj_ref {
            PdfObj::Ref(num, _) => self.objects.get(num).cloned(),
            other => Some(other.clone()),
        };
        let Some(PdfObj::Stream { dict, data }) = resolved else {
            return;
        };
        if dict.get("Subtype").and_then(PdfObj::as_name) != Some("Form") {
            return;
        }
        let Ok(decoded) = self.decode_stream(&dict, &data) else {
            return;
        };
        let form_resources = dict.get("Resources").cloned();
        self.interpret_content_stream(&decoded, form_resources.as_ref(), depth + 1, out);
    }

    fn extract_xobject_map(&self, resources: Option<&PdfObj>) -> HashMap<String, PdfObj> {
        let mut map = HashMap::new();
        let Some(res_dict) = resources.and_then(|r| self.resolve_dict(r)) else {
            return map;
        };
        let Some(xobjs) = res_dict.get("XObject").and_then(|x| self.resolve_dict(x)) else {
            return map;
        };
        for (k, v) in xobjs {
            map.insert(k.clone(), v.clone());
        }
        map
    }

    fn build_font_map(&mut self, resources: Option<&PdfObj>) -> HashMap<String, FontDecoder> {
        let mut map = HashMap::new();
        let font_entries: Vec<(String, PdfObj)> = {
            let Some(res_dict) = resources.and_then(|r| self.resolve_dict(r)) else {
                return map;
            };
            let Some(font_dict) = res_dict.get("Font").and_then(|f| self.resolve_dict(f)) else {
                return map;
            };
            font_dict
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        };

        for (font_name, font_obj) in font_entries {
            let cache_key = match font_obj {
                PdfObj::Ref(num, gen) => Some(format!("{num}:{gen}")),
                _ => None,
            };
            if let Some(ref key) = cache_key {
                if let Some(cached) = self.font_cache.get(key) {
                    map.insert(font_name, cached.clone());
                    continue;
                }
            }
            let decoder = self.parse_font_decoder(&font_obj);
            if let Some(key) = cache_key {
                self.font_cache.insert(key, decoder.clone());
            }
            map.insert(font_name, decoder);
        }
        map
    }

    fn parse_font_decoder(&mut self, font_obj: &PdfObj) -> FontDecoder {
        let Some(dict) = self.resolve_dict(font_obj).cloned() else {
            return FontDecoder::default();
        };
        let mut decoder = FontDecoder::default();
        if dict.get("Subtype").and_then(PdfObj::as_name) == Some("Type0") {
            decoder.two_byte_hint = true;
        }
        if let Some(to_unicode) = dict.get("ToUnicode") {
            let resolved = match to_unicode {
                PdfObj::Ref(num, _) => self.objects.get(num).cloned(),
                other => Some(other.clone()),
            };
            if let Some(PdfObj::Stream { dict: sdict, data }) = resolved {
                if let Ok(cmap_bytes) = self.decode_stream(&sdict, &data) {
                    parse_tounicode_cmap(&cmap_bytes, &mut decoder);
                }
            }
        }
        if let Some(enc_obj) = dict.get("Encoding") {
            let resolved = self.resolve(enc_obj).cloned();
            if let Some(enc) = resolved {
                match enc {
                    PdfObj::Name(name) => {
                        decoder.base_encoding = BaseEncoding::from_name(&name);
                    }
                    PdfObj::Dict(ed) => {
                        if let Some(base) = ed.get("BaseEncoding").and_then(PdfObj::as_name) {
                            decoder.base_encoding = BaseEncoding::from_name(base);
                        }
                        if let Some(diffs) = ed
                            .get("Differences")
                            .and_then(|d| self.resolve(d))
                            .and_then(PdfObj::as_array)
                        {
                            let mut code: u32 = 0;
                            for item in diffs {
                                match item {
                                    PdfObj::Int(n) if *n >= 0 => code = *n as u32,
                                    PdfObj::Name(glyph) => {
                                        if code <= 255 {
                                            if let Some(mapped) = glyph_name_to_str(glyph) {
                                                decoder.differences.insert(code as u8, mapped);
                                            }
                                        }
                                        code = code.saturating_add(1);
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        decoder
    }

    fn stream_budget_cap(&self) -> Result<usize, String> {
        let remaining = MAX_TOTAL_DECODED_BYTES.saturating_sub(self.decoded_budget);
        let cap = remaining.min(MAX_STREAM_DECODED_BYTES);
        if cap == 0 {
            return Err("PDF decompressed stream budget exceeded".into());
        }
        Ok(cap)
    }

    fn charge_decoded_budget(&mut self, len: usize) -> Result<(), String> {
        let cap = self.stream_budget_cap()?;
        if len > cap {
            return Err("PDF decoded stream exceeds size limit".into());
        }
        self.decoded_budget = self.decoded_budget.saturating_add(len);
        Ok(())
    }

    fn decode_stream(
        &mut self,
        dict: &BTreeMap<String, PdfObj>,
        raw: &[u8],
    ) -> Result<Vec<u8>, String> {
        let filters = self.extract_filters(dict);
        if filters.len() > MAX_FILTER_CHAIN {
            return Err(format!(
                "PDF stream filter chain exceeds limit ({} > {MAX_FILTER_CHAIN})",
                filters.len()
            ));
        }
        if filters.is_empty() {
            self.charge_decoded_budget(raw.len())?;
            return Ok(raw.to_vec());
        }
        let parms = self.extract_decode_parms(dict);
        let mut current = raw.to_vec();
        for (idx, filter) in filters.iter().enumerate() {
            let parm = parms.get(idx).and_then(|p| p.as_ref());
            current = match filter.as_str() {
                "FlateDecode" | "Fl" => {
                    let inflated = self.inflate_capped(&current)?;
                    apply_flate_predictor(&inflated, parm)?
                }
                "ASCIIHexDecode" | "AHx" => {
                    let cap = self.stream_budget_cap()?;
                    let decoded = decode_ascii_hex(&current, cap)?;
                    self.decoded_budget = self.decoded_budget.saturating_add(decoded.len());
                    decoded
                }
                "ASCII85Decode" | "A85" => {
                    let cap = self.stream_budget_cap()?;
                    let decoded = decode_ascii85(&current, cap)?;
                    self.decoded_budget = self.decoded_budget.saturating_add(decoded.len());
                    decoded
                }
                other => return Err(format!("unsupported PDF stream filter: {other}")),
            };
        }
        Ok(current)
    }

    fn inflate_capped(&mut self, data: &[u8]) -> Result<Vec<u8>, String> {
        let cap = self.stream_budget_cap()?;
        let mut out = Vec::new();
        let mut zlib = ZlibDecoder::new(data).take((cap + 1) as u64);
        if zlib.read_to_end(&mut out).is_err() {
            out.clear();
            let mut raw = DeflateDecoder::new(data).take((cap + 1) as u64);
            raw.read_to_end(&mut out)
                .map_err(|error| format!("PDF FlateDecode error: {error}"))?;
        }
        if out.len() > cap {
            return Err("PDF decompressed stream exceeds size limit".into());
        }
        self.decoded_budget = self.decoded_budget.saturating_add(out.len());
        Ok(out)
    }

    fn extract_filters(&self, dict: &BTreeMap<String, PdfObj>) -> Vec<String> {
        let Some(filter_obj) = dict.get("Filter").and_then(|f| self.resolve(f)) else {
            return Vec::new();
        };
        match filter_obj {
            PdfObj::Name(n) => vec![n.clone()],
            PdfObj::Array(arr) => arr
                .iter()
                .filter_map(|item| {
                    self.resolve(item)
                        .and_then(PdfObj::as_name)
                        .map(str::to_string)
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    fn extract_decode_parms(
        &self,
        dict: &BTreeMap<String, PdfObj>,
    ) -> Vec<Option<BTreeMap<String, PdfObj>>> {
        let Some(parms_obj) = dict.get("DecodeParms").and_then(|p| self.resolve(p)) else {
            return Vec::new();
        };
        match parms_obj {
            PdfObj::Dict(d) => vec![Some(d.clone())],
            PdfObj::Array(arr) => arr
                .iter()
                .map(|item| self.resolve_dict(item).cloned())
                .collect(),
            _ => Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum BaseEncoding {
    #[default]
    WinAnsi,
    MacRoman,
}

impl BaseEncoding {
    fn from_name(name: &str) -> Self {
        match name {
            "MacRomanEncoding" => Self::MacRoman,
            _ => Self::WinAnsi,
        }
    }
}

#[derive(Clone, Debug, Default)]
struct FontDecoder {
    cmap1: HashMap<u8, String>,
    cmap2: HashMap<u16, String>,
    two_byte_hint: bool,
    base_encoding: BaseEncoding,
    differences: HashMap<u8, String>,
}

fn decode_text_bytes(bytes: &[u8], decoder: Option<&FontDecoder>, out: &mut String) {
    let Some(dec) = decoder else {
        out.push_str(&decode_winansi_bytes(bytes));
        return;
    };
    if !dec.cmap2.is_empty()
        || (dec.two_byte_hint && dec.cmap1.is_empty() && bytes.len().is_multiple_of(2))
    {
        let mut i = 0usize;
        while i + 1 < bytes.len() {
            let hi = bytes.get(i).copied().unwrap_or(0);
            let lo = bytes.get(i + 1).copied().unwrap_or(0);
            let code = u16::from_be_bytes([hi, lo]);
            if let Some(s) = dec.cmap2.get(&code) {
                out.push_str(s);
            } else if let Some(s) = dec.cmap1.get(&hi) {
                out.push_str(s);
                i += 1;
                continue;
            } else if (0x20..=0x7E).contains(&code) {
                if let Some(ch) = char::from_u32(u32::from(code)) {
                    out.push(ch);
                }
            }
            i += 2;
        }
        return;
    }

    for &b in bytes {
        if let Some(s) = dec.cmap1.get(&b) {
            out.push_str(s);
        } else if let Some(s) = dec.differences.get(&b) {
            out.push_str(s);
        } else {
            let ch = match dec.base_encoding {
                BaseEncoding::WinAnsi => decode_winansi_byte(b),
                BaseEncoding::MacRoman => decode_macroman_byte(b),
            };
            out.push(ch);
        }
    }
}

fn parse_tounicode_cmap(data: &[u8], decoder: &mut FontDecoder) {
    let text = String::from_utf8_lossy(data);
    let mut lines = text.lines();
    let mut line_count = 0usize;
    let mut mapping_count = 0usize;
    while let Some(line) = lines.next() {
        line_count += 1;
        if line_count > MAX_CMAP_LINES || mapping_count >= MAX_CMAP_MAPPINGS {
            break;
        }
        let trimmed = line.trim();
        if trimmed.ends_with("beginbfchar") {
            for inner in lines.by_ref() {
                line_count += 1;
                if line_count > MAX_CMAP_LINES || mapping_count >= MAX_CMAP_MAPPINGS {
                    break;
                }
                let t = inner.trim();
                if t.starts_with("endbfchar") {
                    break;
                }
                let hexes = extract_hex_tokens(t);
                if let (Some(src), Some(dst)) = (hexes.first(), hexes.get(1)) {
                    insert_cmap_mapping(decoder, src, &decode_utf16be_hex(dst));
                    mapping_count += 1;
                }
            }
        } else if trimmed.ends_with("beginbfrange") {
            for inner in lines.by_ref() {
                line_count += 1;
                if line_count > MAX_CMAP_LINES || mapping_count >= MAX_CMAP_MAPPINGS {
                    break;
                }
                let t = inner.trim();
                if t.starts_with("endbfrange") {
                    break;
                }
                let hexes = extract_hex_tokens(t);
                if hexes.len() < 3 {
                    continue;
                }
                let Some(start_hex) = hexes.first() else {
                    continue;
                };
                let Some(end_hex) = hexes.get(1) else {
                    continue;
                };
                let Ok(start_code) = u32::from_str_radix(start_hex, 16) else {
                    continue;
                };
                let Ok(end_code) = u32::from_str_radix(end_hex, 16) else {
                    continue;
                };
                if end_code < start_code || end_code - start_code > 4096 {
                    continue;
                }
                let is_two_byte = start_hex.len() > 2;
                if t.contains('[') {
                    for (offset, target_hex) in hexes.iter().skip(2).enumerate() {
                        if mapping_count >= MAX_CMAP_MAPPINGS {
                            break;
                        }
                        let code = start_code + offset as u32;
                        if code > end_code {
                            break;
                        }
                        insert_cmap_code(
                            decoder,
                            code,
                            is_two_byte,
                            decode_utf16be_hex(target_hex),
                        );
                        mapping_count += 1;
                    }
                } else if let Some(base_hex) = hexes.get(2) {
                    if let Ok(mut base_val) = u32::from_str_radix(base_hex, 16) {
                        for code in start_code..=end_code {
                            if mapping_count >= MAX_CMAP_MAPPINGS {
                                break;
                            }
                            if let Some(ch) = char::from_u32(base_val) {
                                insert_cmap_code(decoder, code, is_two_byte, ch.to_string());
                                mapping_count += 1;
                            }
                            base_val = base_val.saturating_add(1);
                        }
                    }
                }
            }
        }
    }
}

fn insert_cmap_mapping(decoder: &mut FontDecoder, src_hex: &str, value: &str) {
    if value.is_empty() {
        return;
    }
    let Ok(code) = u32::from_str_radix(src_hex, 16) else {
        return;
    };
    insert_cmap_code(decoder, code, src_hex.len() > 2, value.to_string());
}

fn insert_cmap_code(decoder: &mut FontDecoder, code: u32, two_byte: bool, value: String) {
    if value.is_empty() {
        return;
    }
    if two_byte {
        if let Ok(c) = u16::try_from(code) {
            decoder.cmap2.insert(c, value);
        }
    } else if let Ok(c) = u8::try_from(code) {
        decoder.cmap1.insert(c, value);
    }
}

fn extract_hex_tokens(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes.get(i) == Some(&b'<') {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && bytes.get(end) != Some(&b'>') {
                end += 1;
            }
            if end < bytes.len() {
                if let Some(slice) = line.get(start..end) {
                    out.push(slice.trim());
                }
                i = end + 1;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn decode_utf16be_hex(hex: &str) -> String {
    let clean: String = hex.chars().filter(char::is_ascii_hexdigit).collect();
    if clean.is_empty() {
        return String::new();
    }
    let mut bytes = Vec::with_capacity(clean.len().div_ceil(2));
    let raw = clean.as_bytes();
    let mut i = 0usize;
    while i < raw.len() {
        let hi = hex_nibble(raw.get(i).copied().unwrap_or(b'0')).unwrap_or(0);
        let lo = hex_nibble(raw.get(i + 1).copied().unwrap_or(b'0')).unwrap_or(0);
        bytes.push((hi << 4) | lo);
        i += 2;
    }
    if bytes.len() == 1 {
        return decode_winansi_byte(bytes.first().copied().unwrap_or(0)).to_string();
    }
    let mut units = Vec::with_capacity(bytes.len() / 2);
    let mut j = 0usize;
    while j + 1 < bytes.len() {
        let hi = bytes.get(j).copied().unwrap_or(0);
        let lo = bytes.get(j + 1).copied().unwrap_or(0);
        units.push(u16::from_be_bytes([hi, lo]));
        j += 2;
    }
    char::decode_utf16(units).filter_map(Result::ok).collect()
}

fn apply_flate_predictor(
    data: &[u8],
    parms: Option<&BTreeMap<String, PdfObj>>,
) -> Result<Vec<u8>, String> {
    let Some(parms) = parms else {
        return Ok(data.to_vec());
    };
    let predictor = parms.get("Predictor").and_then(PdfObj::as_int).unwrap_or(1);
    if predictor <= 1 {
        return Ok(data.to_vec());
    }
    let colors = parms
        .get("Colors")
        .and_then(PdfObj::as_int)
        .unwrap_or(1)
        .clamp(1, 16) as usize;
    let bpc = parms
        .get("BitsPerComponent")
        .and_then(PdfObj::as_int)
        .unwrap_or(8)
        .clamp(1, 16) as usize;
    let columns = parms
        .get("Columns")
        .and_then(PdfObj::as_int)
        .unwrap_or(1)
        .clamp(1, 1_000_000) as usize;

    if data.is_empty() {
        return Ok(Vec::new());
    }
    let bpp = (colors * bpc).div_ceil(8).max(1);
    let row_bytes = columns
        .checked_mul(colors)
        .and_then(|v| v.checked_mul(bpc))
        .map(|bits| bits.div_ceil(8).max(1))
        .ok_or_else(|| "PDF predictor row size overflow".to_owned())?;
    if row_bytes > MAX_STREAM_DECODED_BYTES
        || ((10..=15).contains(&predictor) && row_bytes > data.len())
    {
        return Err("PDF predictor row size exceeds stream bounds".into());
    }

    if predictor == 2 {
        let mut out = data.to_vec();
        for chunk in out.chunks_mut(row_bytes) {
            for i in bpp..chunk.len() {
                let prev = chunk.get(i - bpp).copied().unwrap_or(0);
                if let Some(slot) = chunk.get_mut(i) {
                    *slot = slot.wrapping_add(prev);
                }
            }
        }
        return Ok(out);
    }

    if !(10..=15).contains(&predictor) {
        return Ok(data.to_vec());
    }

    let stride = row_bytes + 1;
    let mut out = Vec::with_capacity(data.len());
    let mut prev_row = vec![0u8; row_bytes];
    let mut pos = 0usize;
    while pos < data.len() {
        let filter = data.get(pos).copied().unwrap_or(0);
        let row_end = (pos + stride).min(data.len());
        let src = data.get(pos + 1..row_end).unwrap_or(&[]);
        let mut cur = vec![0u8; src.len()];
        for (i, &byte) in src.iter().enumerate() {
            let left = if i >= bpp {
                cur.get(i - bpp).copied().unwrap_or(0)
            } else {
                0
            };
            let up = prev_row.get(i).copied().unwrap_or(0);
            let up_left = if i >= bpp {
                prev_row.get(i - bpp).copied().unwrap_or(0)
            } else {
                0
            };
            let recon = match filter {
                0 => byte,
                1 => byte.wrapping_add(left),
                2 => byte.wrapping_add(up),
                3 => byte.wrapping_add(((u16::from(left) + u16::from(up)) / 2) as u8),
                4 => byte.wrapping_add(paeth(left, up, up_left)),
                _ => byte,
            };
            if let Some(slot) = cur.get_mut(i) {
                *slot = recon;
            }
        }
        out.extend_from_slice(&cur);
        prev_row.clear();
        prev_row.extend_from_slice(&cur);
        pos += stride;
    }
    Ok(out)
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let a = i32::from(a);
    let b = i32::from(b);
    let c = i32::from(c);
    let p = a + b - c;
    let pa = (p - a).abs();
    let pb = (p - b).abs();
    let pc = (p - c).abs();
    if pa <= pb && pa <= pc {
        a as u8
    } else if pb <= pc {
        b as u8
    } else {
        c as u8
    }
}

fn decode_ascii_hex(data: &[u8], cap: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut hi: Option<u8> = None;
    for &b in data {
        if b == b'>' {
            break;
        }
        if let Some(nibble) = hex_nibble(b) {
            if let Some(first) = hi.take() {
                if out.len() >= cap {
                    return Err("PDF ASCIIHexDecode stream exceeds size limit".into());
                }
                out.push((first << 4) | nibble);
            } else {
                hi = Some(nibble);
            }
        }
    }
    if let Some(first) = hi {
        if out.len() >= cap {
            return Err("PDF ASCIIHexDecode stream exceeds size limit".into());
        }
        out.push(first << 4);
    }
    Ok(out)
}

fn decode_ascii85(data: &[u8], cap: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut tuple = [0u32; 5];
    let mut count = 0usize;
    let mut i = 0usize;
    while i < data.len() {
        let b = data.get(i).copied().unwrap_or(0);
        i += 1;
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'~' && data.get(i) == Some(&b'>') {
            break;
        }
        if b == b'z' && count == 0 {
            if out.len().saturating_add(4) > cap {
                return Err("PDF ASCII85Decode stream exceeds size limit".into());
            }
            out.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        if !(b'!'..=b'u').contains(&b) {
            return Err("invalid ASCII85 byte".into());
        }
        if let Some(slot) = tuple.get_mut(count) {
            *slot = u32::from(b - b'!');
        }
        count += 1;
        if count == 5 {
            if out.len().saturating_add(4) > cap {
                return Err("PDF ASCII85Decode stream exceeds size limit".into());
            }
            let [a, b, c, d, e] = tuple;
            let val = a
                .saturating_mul(85 * 85 * 85 * 85)
                .saturating_add(b.saturating_mul(85 * 85 * 85))
                .saturating_add(c.saturating_mul(85 * 85))
                .saturating_add(d.saturating_mul(85))
                .saturating_add(e);
            out.extend_from_slice(&val.to_be_bytes());
            count = 0;
        }
    }
    if count > 1 {
        if out.len().saturating_add(count - 1) > cap {
            return Err("PDF ASCII85Decode stream exceeds size limit".into());
        }
        for slot in tuple.iter_mut().skip(count) {
            *slot = 84;
        }
        let [a, b, c, d, e] = tuple;
        let val = a
            .saturating_mul(85 * 85 * 85 * 85)
            .saturating_add(b.saturating_mul(85 * 85 * 85))
            .saturating_add(c.saturating_mul(85 * 85))
            .saturating_add(d.saturating_mul(85))
            .saturating_add(e);
        let bytes = val.to_be_bytes();
        if let Some(slice) = bytes.get(..count - 1) {
            out.extend_from_slice(slice);
        }
    }
    Ok(out)
}

fn parse_object(data: &[u8], pos: &mut usize, depth: usize) -> Option<PdfObj> {
    if depth >= MAX_RECURSION_DEPTH {
        return None;
    }
    skip_ws_and_comments(data, pos);
    let b = data.get(*pos).copied()?;
    match b {
        b'(' => Some(PdfObj::Str(parse_literal_string(data, pos))),
        b'<' => {
            if data.get(*pos + 1) == Some(&b'<') {
                let dict = parse_dict(data, pos, depth + 1)?;
                let saved = *pos;
                skip_ws_and_comments(data, pos);
                if data.get(*pos..*pos + 6) == Some(b"stream")
                    && matches!(data.get(*pos + 6), Some(b'\r' | b'\n'))
                {
                    *pos += 6;
                    if data.get(*pos) == Some(&b'\r') {
                        *pos += 1;
                    }
                    if data.get(*pos) == Some(&b'\n') {
                        *pos += 1;
                    }
                    let stream_data = read_stream_data(data, pos, &dict);
                    return Some(PdfObj::Stream {
                        dict,
                        data: stream_data,
                    });
                }
                *pos = saved;
                Some(PdfObj::Dict(dict))
            } else {
                Some(PdfObj::Str(parse_hex_string(data, pos)))
            }
        }
        b'[' => parse_array(data, pos, depth + 1),
        b'/' => Some(PdfObj::Name(parse_name(data, pos))),
        b'+' | b'-' | b'.' | b'0'..=b'9' => parse_number_or_ref(data, pos),
        _ => {
            if data.get(*pos..*pos + 4) == Some(b"true") && is_delimiter_or_eof(data, *pos + 4) {
                *pos += 4;
                Some(PdfObj::Bool)
            } else if data.get(*pos..*pos + 5) == Some(b"false")
                && is_delimiter_or_eof(data, *pos + 5)
            {
                *pos += 5;
                Some(PdfObj::Bool)
            } else if data.get(*pos..*pos + 4) == Some(b"null")
                && is_delimiter_or_eof(data, *pos + 4)
            {
                *pos += 4;
                Some(PdfObj::Null)
            } else {
                None
            }
        }
    }
}

fn read_stream_data(data: &[u8], pos: &mut usize, dict: &BTreeMap<String, PdfObj>) -> Vec<u8> {
    let start = *pos;
    if let Some(len) = dict.get("Length").and_then(PdfObj::as_int) {
        if len >= 0 {
            let end = start.saturating_add(len as usize);
            if end <= data.len() {
                let mut check = end;
                skip_ws_and_comments(data, &mut check);
                if data.get(check..check + 9) == Some(b"endstream") {
                    *pos = check + 9;
                    return data.get(start..end).unwrap_or(&[]).to_vec();
                }
            }
        }
    }
    if let Some(rel_end) = find_subslice(data.get(start..).unwrap_or(&[]), b"endstream") {
        let mut end = start + rel_end;
        if end > start && data.get(end - 1) == Some(&b'\n') {
            end -= 1;
            if end > start && data.get(end - 1) == Some(&b'\r') {
                end -= 1;
            }
        } else if end > start && data.get(end - 1) == Some(&b'\r') {
            end -= 1;
        }
        *pos = start + rel_end + 9;
        return data.get(start..end).unwrap_or(&[]).to_vec();
    }
    *pos = data.len();
    Vec::new()
}

fn parse_dict(data: &[u8], pos: &mut usize, depth: usize) -> Option<BTreeMap<String, PdfObj>> {
    *pos += 2;
    let mut dict = BTreeMap::new();
    loop {
        skip_ws_and_comments(data, pos);
        if *pos >= data.len() {
            break;
        }
        if data.get(*pos..*pos + 2) == Some(b">>") {
            *pos += 2;
            break;
        }
        if data.get(*pos) != Some(&b'/') {
            break;
        }
        let key = parse_name(data, pos);
        let Some(val) = parse_object(data, pos, depth + 1) else {
            break;
        };
        dict.insert(key, val);
    }
    Some(dict)
}

fn parse_array(data: &[u8], pos: &mut usize, depth: usize) -> Option<PdfObj> {
    *pos += 1;
    let mut arr = Vec::new();
    loop {
        skip_ws_and_comments(data, pos);
        if *pos >= data.len() {
            break;
        }
        if data.get(*pos) == Some(&b']') {
            *pos += 1;
            break;
        }
        let Some(val) = parse_object(data, pos, depth + 1) else {
            break;
        };
        arr.push(val);
    }
    Some(PdfObj::Array(arr))
}

fn parse_name(data: &[u8], pos: &mut usize) -> String {
    *pos += 1;
    let mut out = Vec::new();
    while *pos < data.len() {
        let b = data.get(*pos).copied().unwrap_or(0);
        if is_ws(b) || is_delim(b) {
            break;
        }
        if b == b'#' {
            if let (Some(h), Some(l)) = (
                data.get(*pos + 1).copied().and_then(hex_nibble),
                data.get(*pos + 2).copied().and_then(hex_nibble),
            ) {
                out.push((h << 4) | l);
                *pos += 3;
                continue;
            }
        }
        out.push(b);
        *pos += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_literal_string(data: &[u8], pos: &mut usize) -> Vec<u8> {
    *pos += 1;
    let mut out = Vec::new();
    let mut depth = 1usize;
    while *pos < data.len() {
        let b = data.get(*pos).copied().unwrap_or(0);
        *pos += 1;
        match b {
            b'(' => {
                depth += 1;
                out.push(b'(');
            }
            b')' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
                out.push(b')');
            }
            b'\\' => {
                let Some(next) = data.get(*pos).copied() else {
                    break;
                };
                *pos += 1;
                match next {
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'b' => out.push(0x08),
                    b'f' => out.push(0x0c),
                    b'(' | b')' | b'\\' => out.push(next),
                    b'\r' => {
                        if data.get(*pos) == Some(&b'\n') {
                            *pos += 1;
                        }
                    }
                    b'\n' => {}
                    b'0'..=b'7' => {
                        let mut oct = u32::from(next - b'0');
                        for _ in 0..2 {
                            if let Some(d) = data
                                .get(*pos)
                                .copied()
                                .filter(|d| (b'0'..=b'7').contains(d))
                            {
                                oct = (oct << 3) | u32::from(d - b'0');
                                *pos += 1;
                            } else {
                                break;
                            }
                        }
                        out.push((oct & 0xFF) as u8);
                    }
                    other => out.push(other),
                }
            }
            b'\r' => {
                if data.get(*pos) == Some(&b'\n') {
                    *pos += 1;
                }
                out.push(b'\n');
            }
            other => out.push(other),
        }
    }
    out
}

fn parse_hex_string(data: &[u8], pos: &mut usize) -> Vec<u8> {
    *pos += 1;
    let mut out = Vec::new();
    let mut hi: Option<u8> = None;
    while *pos < data.len() {
        let b = data.get(*pos).copied().unwrap_or(0);
        *pos += 1;
        if b == b'>' {
            break;
        }
        if let Some(nibble) = hex_nibble(b) {
            if let Some(first) = hi.take() {
                out.push((first << 4) | nibble);
            } else {
                hi = Some(nibble);
            }
        }
    }
    if let Some(first) = hi {
        out.push(first << 4);
    }
    out
}

fn parse_number_or_ref(data: &[u8], pos: &mut usize) -> Option<PdfObj> {
    let start = *pos;
    let mut has_dot = false;
    while *pos < data.len() {
        let b = data.get(*pos).copied().unwrap_or(0);
        if b == b'.' {
            has_dot = true;
            *pos += 1;
        } else if b.is_ascii_digit() || ((*pos == start) && matches!(b, b'+' | b'-')) {
            *pos += 1;
        } else {
            break;
        }
    }
    let tok = std::str::from_utf8(data.get(start..*pos)?).ok()?;
    if has_dot {
        let f = tok.parse::<f64>().ok()?;
        return Some(PdfObj::Real(f));
    }
    let n = tok.parse::<i64>().ok()?;
    if n >= 0 {
        let saved = *pos;
        if let Some(gen) = read_int_token(data, pos) {
            if gen >= 0 {
                skip_ws_and_comments(data, pos);
                if data.get(*pos) == Some(&b'R') && is_delimiter_or_eof(data, *pos + 1) {
                    *pos += 1;
                    if let (Ok(obj_num), Ok(gen_num)) = (u32::try_from(n), u16::try_from(gen)) {
                        return Some(PdfObj::Ref(obj_num, gen_num));
                    }
                }
            }
        }
        *pos = saved;
    }
    Some(PdfObj::Int(n))
}

fn match_obj_header(data: &[u8], start: usize) -> Option<(u32, usize)> {
    let mut pos = start;
    let obj_num = read_int_token(data, &mut pos)?;
    let gen_num = read_int_token(data, &mut pos)?;
    if obj_num <= 0 || gen_num < 0 {
        return None;
    }
    skip_ws_and_comments(data, &mut pos);
    if data.get(pos..pos + 3) == Some(b"obj") && is_delimiter_or_eof(data, pos + 3) {
        let num = u32::try_from(obj_num).ok()?;
        return Some((num, pos + 3));
    }
    None
}

fn read_int_token(data: &[u8], pos: &mut usize) -> Option<i64> {
    skip_ws_and_comments(data, pos);
    let start = *pos;
    if matches!(data.get(*pos), Some(b'+' | b'-')) {
        *pos += 1;
    }
    let digits_start = *pos;
    while data.get(*pos).is_some_and(u8::is_ascii_digit) {
        *pos += 1;
    }
    if *pos == digits_start || !is_delimiter_or_eof(data, *pos) {
        *pos = start;
        return None;
    }
    std::str::from_utf8(data.get(start..*pos)?)
        .ok()?
        .parse::<i64>()
        .ok()
}

fn read_operator_token(data: &[u8], pos: &mut usize) -> String {
    let start = *pos;
    while *pos < data.len() {
        let b = data.get(*pos).copied().unwrap_or(0);
        if is_ws(b) || is_delim(b) {
            break;
        }
        *pos += 1;
    }
    String::from_utf8_lossy(data.get(start..*pos).unwrap_or(&[])).into_owned()
}

fn skip_inline_image(data: &[u8], pos: &mut usize) {
    if let Some(rel) = find_subslice(data.get(*pos..).unwrap_or(&[]), b"EI") {
        *pos += rel + 2;
    } else {
        *pos = data.len();
    }
}

fn skip_to_endobj(data: &[u8], pos: &mut usize) {
    if let Some(rel) = find_subslice(data.get(*pos..).unwrap_or(&[]), b"endobj") {
        *pos += rel + 6;
    }
}

fn advance_line(data: &[u8], pos: &mut usize) {
    while *pos < data.len() {
        let b = data.get(*pos).copied().unwrap_or(0);
        *pos += 1;
        if b == b'\n' || b == b'\r' {
            break;
        }
    }
}

fn skip_ws_and_comments(data: &[u8], pos: &mut usize) {
    while *pos < data.len() {
        let b = data.get(*pos).copied().unwrap_or(0);
        if is_ws(b) {
            *pos += 1;
        } else if b == b'%' {
            advance_line(data, pos);
        } else {
            break;
        }
    }
}

fn is_ws(b: u8) -> bool {
    matches!(b, 0x00 | 0x09 | 0x0A | 0x0C | 0x0D | 0x20)
}

fn is_delim(b: u8) -> bool {
    matches!(
        b,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

fn is_delimiter_or_eof(data: &[u8], pos: usize) -> bool {
    match data.get(pos).copied() {
        None => true,
        Some(b) => is_ws(b) || is_delim(b),
    }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn extract_version(bytes: &[u8], header_pos: usize) -> Option<String> {
    let start = header_pos + 5;
    let mut end = start;
    while end < bytes.len() && end < start + 8 {
        let b = bytes.get(end).copied().unwrap_or(0);
        if b.is_ascii_digit() || b == b'.' {
            end += 1;
        } else {
            break;
        }
    }
    let slice = bytes.get(start..end)?;
    if slice.is_empty() {
        return None;
    }
    std::str::from_utf8(slice).ok().map(str::to_string)
}

fn decode_pdf_string(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let payload = bytes.get(2..).unwrap_or(&[]);
        let mut units = Vec::with_capacity(payload.len() / 2);
        let mut i = 0usize;
        while i + 1 < payload.len() {
            let hi = payload.get(i).copied().unwrap_or(0);
            let lo = payload.get(i + 1).copied().unwrap_or(0);
            units.push(u16::from_be_bytes([hi, lo]));
            i += 2;
        }
        return char::decode_utf16(units).filter_map(Result::ok).collect();
    }
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(bytes.get(3..).unwrap_or(&[])).into_owned();
    }
    decode_winansi_bytes(bytes)
}

fn decode_winansi_bytes(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| decode_winansi_byte(b)).collect()
}

fn decode_winansi_byte(b: u8) -> char {
    match b {
        0x80 => '\u{20AC}',
        0x82 => '\u{201A}',
        0x83 => '\u{0192}',
        0x84 => '\u{201E}',
        0x85 => '\u{2026}',
        0x86 => '\u{2020}',
        0x87 => '\u{2021}',
        0x88 => '\u{02C6}',
        0x89 => '\u{2030}',
        0x8A => '\u{0160}',
        0x8B => '\u{2039}',
        0x8C => '\u{0152}',
        0x8E => '\u{017D}',
        0x91 => '\u{2018}',
        0x92 => '\u{2019}',
        0x93 => '\u{201C}',
        0x94 => '\u{201D}',
        0x95 => '\u{2022}',
        0x96 => '\u{2013}',
        0x97 => '\u{2014}',
        0x98 => '\u{02DC}',
        0x99 => '\u{2122}',
        0x9A => '\u{0161}',
        0x9B => '\u{203A}',
        0x9C => '\u{0153}',
        0x9E => '\u{017E}',
        0x9F => '\u{0178}',
        other => char::from(other),
    }
}

fn decode_macroman_byte(b: u8) -> char {
    match b {
        0xCA => ' ',
        0xD0 => '\u{2013}',
        0xD1 => '\u{2014}',
        0xD2 => '\u{201C}',
        0xD3 => '\u{201D}',
        0xD4 => '\u{2018}',
        0xD5 => '\u{2019}',
        0xA5 => '\u{2022}',
        0xAA => '\u{2122}',
        0xA8 => '\u{00AE}',
        0xA9 => '\u{00A9}',
        0xDB => '\u{20AC}',
        other => char::from(other),
    }
}

fn glyph_name_to_str(name: &str) -> Option<String> {
    let mapped = match name {
        "space" | "nbspace" => " ",
        "exclam" => "!",
        "quotedbl" => "\"",
        "numbersign" => "#",
        "dollar" => "$",
        "percent" => "%",
        "ampersand" => "&",
        "quotesingle" => "'",
        "parenleft" => "(",
        "parenright" => ")",
        "asterisk" => "*",
        "plus" => "+",
        "comma" => ",",
        "hyphen" | "minus" => "-",
        "period" => ".",
        "slash" => "/",
        "colon" => ":",
        "semicolon" => ";",
        "less" => "<",
        "equal" => "=",
        "greater" => ">",
        "question" => "?",
        "at" => "@",
        "bracketleft" => "[",
        "backslash" => "\\",
        "bracketright" => "]",
        "asciicircum" => "^",
        "underscore" => "_",
        "grave" => "`",
        "braceleft" => "{",
        "bar" => "|",
        "braceright" => "}",
        "asciitilde" => "~",
        "endash" => "\u{2013}",
        "emdash" => "\u{2014}",
        "quoteleft" => "\u{2018}",
        "quoteright" => "\u{2019}",
        "quotedblleft" => "\u{201C}",
        "quotedblright" => "\u{201D}",
        "bullet" => "\u{2022}",
        "ellipsis" => "\u{2026}",
        "Euro" => "\u{20AC}",
        "trademark" => "\u{2122}",
        "copyright" => "\u{00A9}",
        "registered" => "\u{00AE}",
        "degree" => "\u{00B0}",
        "fi" => "fi",
        "fl" => "fl",
        "ff" => "ff",
        "ffi" => "ffi",
        "ffl" => "ffl",
        "zero" => "0",
        "one" => "1",
        "two" => "2",
        "three" => "3",
        "four" => "4",
        "five" => "5",
        "six" => "6",
        "seven" => "7",
        "eight" => "8",
        "nine" => "9",
        other => {
            if other.len() == 1 && other.is_ascii() {
                return Some(other.to_string());
            }
            if let Some(hex) = other.strip_prefix("uni") {
                if hex.len() == 4 {
                    if let Ok(cp) = u32::from_str_radix(hex, 16) {
                        if let Some(ch) = char::from_u32(cp) {
                            return Some(ch.to_string());
                        }
                    }
                }
            }
            return None;
        }
    };
    Some(mapped.to_string())
}

fn push_space(out: &mut String) {
    if !out.is_empty() && !out.ends_with(' ') && !out.ends_with('\n') {
        out.push(' ');
    }
}

fn push_newline(out: &mut String) {
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
}

fn normalize_page_text(raw: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut blank_run = 0usize;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            blank_run += 1;
            if blank_run == 1 && !lines.is_empty() {
                lines.push(String::new());
            }
        } else {
            blank_run = 0;
            lines.push(trimmed.to_string());
        }
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines.join("\n")
}

fn slice_chars(input: &str, offset: usize, limit: usize) -> (String, usize, bool) {
    let total = input.chars().count();
    if offset >= total {
        return (String::new(), total, false);
    }
    let taken: String = input.chars().skip(offset).take(limit).collect();
    let truncated = offset.saturating_add(limit) < total;
    (taken, total, truncated)
}
