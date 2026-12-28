//! Pure-Rust DOCX reader and generator built on `crate::ooxml` ZIP IO, `quick-xml`, and
//! `pulldown-cmark`.

use std::io::{Read, Seek};
use std::path::Path;

use pulldown_cmark::{Event as MdEvent, Options as MdOptions, Parser as MdParser, Tag, TagEnd};
use quick_xml::events::Event;
use quick_xml::{Reader, XmlVersion};
use serde::{Deserialize, Serialize};

use crate::ooxml::{escape_xml, ZipArchive, ZipBuilder};

const MAX_DOCX_XML_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_CHAR_LIMIT: usize = 32_000;
const MAX_CHAR_LIMIT: usize = 200_000;

#[derive(Clone, Debug)]
pub struct DocxReadOptions {
    pub offset: usize,
    pub limit: usize,
}

impl Default for DocxReadOptions {
    fn default() -> Self {
        Self {
            offset: 0,
            limit: DEFAULT_CHAR_LIMIT,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocxMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pages: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "type")]
pub enum DocxBlock {
    Heading { level: u8, text: String },
    Paragraph { text: String },
    ListItem { text: String },
    Table { rows: Vec<Vec<String>> },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocxReadResult {
    pub format: &'static str,
    pub metadata: DocxMetadata,
    pub offset: usize,
    pub total_chars: usize,
    pub truncated: bool,
    pub text: String,
    pub blocks: Vec<DocxBlock>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tables: Vec<Vec<Vec<String>>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "type")]
pub enum DocxSection {
    Heading {
        #[serde(default = "default_heading_level")]
        level: u8,
        text: String,
    },
    Paragraph {
        text: String,
        #[serde(default)]
        bold: bool,
        #[serde(default)]
        italic: bool,
    },
    List {
        #[serde(default)]
        ordered: bool,
        items: Vec<String>,
    },
    Table {
        #[serde(default)]
        headers: Vec<String>,
        #[serde(default)]
        rows: Vec<Vec<String>>,
    },
    Quote {
        text: String,
    },
    PageBreak,
}

fn default_heading_level() -> u8 {
    1
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocxWriteRequest {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub markdown: Option<String>,
    #[serde(default)]
    pub sections: Vec<DocxSection>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocxWriteResult {
    pub path: String,
    pub format: &'static str,
    pub bytes: usize,
    pub paragraphs: usize,
    pub tables: usize,
}

pub fn read_docx(path: &Path, options: &DocxReadOptions) -> Result<DocxReadResult, String> {
    let mut zip = ZipArchive::open(path)?;
    read_docx_archive(&mut zip, options)
}

pub fn read_docx_bytes(bytes: &[u8], options: &DocxReadOptions) -> Result<DocxReadResult, String> {
    let mut zip = ZipArchive::from_bytes(bytes)?;
    read_docx_archive(&mut zip, options)
}

fn read_docx_archive<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    options: &DocxReadOptions,
) -> Result<DocxReadResult, String> {
    let doc_bytes = zip.read_entry_required("word/document.xml", MAX_DOCX_XML_BYTES)?;
    let doc_xml = std::str::from_utf8(&doc_bytes)
        .map_err(|_| "word/document.xml is not valid UTF-8".to_owned())?;

    let mut metadata = match zip.read_entry("docProps/core.xml", 512 * 1024)? {
        Some(bytes) => std::str::from_utf8(&bytes)
            .ok()
            .map(parse_core_metadata)
            .unwrap_or_default(),
        None => DocxMetadata::default(),
    };
    if let Some(app_bytes) = zip.read_entry("docProps/app.xml", 256 * 1024)? {
        if let Ok(app_xml) = std::str::from_utf8(&app_bytes) {
            metadata.pages = parse_app_pages(app_xml);
        }
    }

    let all_blocks = parse_document_blocks(doc_xml)?;
    let full_text = render_blocks_to_text(&all_blocks);
    let total_chars = full_text.chars().count();
    let limit = options.limit.clamp(1, MAX_CHAR_LIMIT);
    let offset = options.offset.min(total_chars);
    let text: String = full_text.chars().skip(offset).take(limit).collect();
    let truncated = offset.saturating_add(text.chars().count()) < total_chars;

    let blocks = bound_docx_blocks(&all_blocks, offset, limit);
    let tables: Vec<Vec<Vec<String>>> = blocks
        .iter()
        .filter_map(|block| match block {
            DocxBlock::Table { rows } => Some(rows.clone()),
            _ => None,
        })
        .collect();

    Ok(DocxReadResult {
        format: "docx",
        metadata,
        offset,
        total_chars,
        truncated,
        text,
        blocks,
        tables,
    })
}

fn bound_docx_blocks(blocks: &[DocxBlock], offset: usize, limit: usize) -> Vec<DocxBlock> {
    if offset == 0 && blocks.iter().map(block_char_len).sum::<usize>() <= limit {
        return blocks.to_vec();
    }
    let mut skip = offset;
    let mut remaining = limit;
    let mut out = Vec::new();
    for block in blocks {
        if remaining == 0 {
            break;
        }
        let blen = block_char_len(block);
        if skip >= blen {
            skip = skip.saturating_sub(blen);
            continue;
        }
        match block {
            DocxBlock::Heading { level, text } => {
                let slice: String = text.chars().skip(skip).take(remaining).collect();
                skip = 0;
                remaining = remaining.saturating_sub(slice.chars().count());
                if !slice.is_empty() {
                    out.push(DocxBlock::Heading {
                        level: *level,
                        text: slice,
                    });
                }
            }
            DocxBlock::Paragraph { text } => {
                let slice: String = text.chars().skip(skip).take(remaining).collect();
                skip = 0;
                remaining = remaining.saturating_sub(slice.chars().count());
                if !slice.is_empty() {
                    out.push(DocxBlock::Paragraph { text: slice });
                }
            }
            DocxBlock::ListItem { text } => {
                let slice: String = text.chars().skip(skip).take(remaining).collect();
                skip = 0;
                remaining = remaining.saturating_sub(slice.chars().count());
                if !slice.is_empty() {
                    out.push(DocxBlock::ListItem { text: slice });
                }
            }
            DocxBlock::Table { rows } => {
                let mut bounded_rows = Vec::new();
                for row in rows {
                    if remaining == 0 {
                        break;
                    }
                    let mut bounded_row = Vec::new();
                    for cell in row {
                        let clen = cell.chars().count().max(1);
                        if skip >= clen {
                            skip = skip.saturating_sub(clen);
                            continue;
                        }
                        let slice: String = cell.chars().skip(skip).take(remaining).collect();
                        skip = 0;
                        let taken = slice.chars().count();
                        remaining = remaining.saturating_sub(taken.max(1));
                        bounded_row.push(slice);
                        if remaining == 0 {
                            break;
                        }
                    }
                    if !bounded_row.is_empty() {
                        bounded_rows.push(bounded_row);
                    }
                }
                if !bounded_rows.is_empty() {
                    out.push(DocxBlock::Table { rows: bounded_rows });
                }
            }
        }
    }
    out
}

fn block_char_len(block: &DocxBlock) -> usize {
    match block {
        DocxBlock::Heading { text, .. }
        | DocxBlock::Paragraph { text }
        | DocxBlock::ListItem { text } => text.chars().count(),
        DocxBlock::Table { rows } => rows
            .iter()
            .flat_map(|row| row.iter())
            .map(|cell| cell.chars().count().max(1))
            .sum(),
    }
}

fn local_name(raw: &str) -> &str {
    raw.rsplit_once(':').map_or(raw, |(_, local)| local)
}

fn parse_core_metadata(xml: &str) -> DocxMetadata {
    let mut reader = Reader::from_str(xml);
    let mut meta = DocxMetadata::default();
    let mut current: Option<&'static str> = None;
    let mut buf = String::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                buf.clear();
                current = match local_name(e.name().as_ref()) {
                    "title" => Some("title"),
                    "creator" => Some("author"),
                    "subject" => Some("subject"),
                    "created" => Some("created"),
                    "modified" => Some("modified"),
                    _ => None,
                };
            }
            Ok(Event::Text(e)) if current.is_some() => {
                buf.push_str(&e.xml_content(XmlVersion::Explicit1_0));
            }
            Ok(Event::GeneralRef(e)) if current.is_some() => {
                if let Ok(Some(ch)) = e.resolve_char_ref() {
                    buf.push(ch);
                } else {
                    let name = e.xml_content(XmlVersion::Explicit1_0);
                    match name.as_ref() {
                        "amp" => buf.push('&'),
                        "lt" => buf.push('<'),
                        "gt" => buf.push('>'),
                        "quot" => buf.push('"'),
                        "apos" => buf.push('\''),
                        _ => {}
                    }
                }
            }
            Ok(Event::End(_)) => {
                if let Some(field) = current.take() {
                    let trimmed = buf.trim();
                    if !trimmed.is_empty() {
                        match field {
                            "title" => meta.title = Some(trimmed.to_owned()),
                            "author" => meta.author = Some(trimmed.to_owned()),
                            "subject" => meta.subject = Some(trimmed.to_owned()),
                            "created" => meta.created = Some(trimmed.to_owned()),
                            "modified" => meta.modified = Some(trimmed.to_owned()),
                            _ => {}
                        }
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    meta
}

fn parse_app_pages(xml: &str) -> Option<u32> {
    let mut reader = Reader::from_str(xml);
    let mut in_pages = false;
    let mut buf = String::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) if local_name(e.name().as_ref()) == "Pages" => {
                in_pages = true;
                buf.clear();
            }
            Ok(Event::Text(e)) if in_pages => {
                buf.push_str(&e.xml_content(XmlVersion::Explicit1_0));
            }
            Ok(Event::End(e)) if local_name(e.name().as_ref()) == "Pages" => {
                return buf.trim().parse::<u32>().ok().filter(|&n| n > 0);
            }
            Ok(Event::Eof) | Err(_) => return None,
            _ => {}
        }
    }
}

fn heading_level_from_style(style: &str) -> Option<u8> {
    let lower = style.to_ascii_lowercase();
    if lower == "title" {
        return Some(1);
    }
    if let Some(rest) = lower
        .strip_prefix("heading")
        .map(|s| s.trim_start_matches([' ', '-', '_']))
    {
        if let Ok(level) = rest.parse::<u8>() {
            return Some(level.clamp(1, 6));
        }
    }
    None
}

fn parse_document_blocks(xml: &str) -> Result<Vec<DocxBlock>, String> {
    let mut reader = Reader::from_str(xml);
    let mut blocks = Vec::new();

    let mut in_body = false;
    let mut table_depth: usize = 0;
    let mut current_table: Vec<Vec<String>> = Vec::new();
    let mut current_row: Vec<String> = Vec::new();
    let mut in_cell = false;
    let mut cell_paragraphs: Vec<String> = Vec::new();

    let mut in_paragraph = false;
    let mut para_text = String::new();
    let mut para_style: Option<String> = None;
    let mut para_is_list = false;
    let mut in_text = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => match local_name(e.name().as_ref()) {
                "body" => in_body = true,
                "tbl" if in_body => {
                    table_depth += 1;
                    if table_depth == 1 {
                        current_table.clear();
                    }
                }
                "tr" if table_depth == 1 => {
                    current_row.clear();
                }
                "tc" if table_depth == 1 => {
                    in_cell = true;
                    cell_paragraphs.clear();
                }
                "p" if in_body => {
                    in_paragraph = true;
                    para_text.clear();
                    para_style = None;
                    para_is_list = false;
                }
                "pStyle" if in_paragraph => {
                    for attr in e.attributes().flatten() {
                        if local_name(attr.key.as_ref()) == "val" {
                            if let Ok(val) = attr.normalized_value(XmlVersion::Explicit1_0) {
                                para_style = Some(val.into_owned());
                            }
                        }
                    }
                }
                "numPr" if in_paragraph => {
                    para_is_list = true;
                }
                "t" if in_paragraph => {
                    in_text = true;
                }
                _ => {}
            },
            Ok(Event::Empty(e)) => match local_name(e.name().as_ref()) {
                "pStyle" if in_paragraph => {
                    for attr in e.attributes().flatten() {
                        if local_name(attr.key.as_ref()) == "val" {
                            if let Ok(val) = attr.normalized_value(XmlVersion::Explicit1_0) {
                                para_style = Some(val.into_owned());
                            }
                        }
                    }
                }
                "numPr" if in_paragraph => para_is_list = true,
                "tab" if in_paragraph => para_text.push('\t'),
                "br" | "cr" if in_paragraph => para_text.push('\n'),
                _ => {}
            },
            Ok(Event::Text(e)) if in_paragraph && in_text => {
                para_text.push_str(&e.xml_content(XmlVersion::Explicit1_0));
            }
            Ok(Event::CData(e)) if in_paragraph && in_text => {
                para_text.push_str(&e.xml_content(XmlVersion::Explicit1_0));
            }
            Ok(Event::GeneralRef(e)) if in_paragraph && in_text => {
                if let Ok(Some(ch)) = e.resolve_char_ref() {
                    para_text.push(ch);
                } else {
                    let name = e.xml_content(XmlVersion::Explicit1_0);
                    match name.as_ref() {
                        "amp" => para_text.push('&'),
                        "lt" => para_text.push('<'),
                        "gt" => para_text.push('>'),
                        "quot" => para_text.push('"'),
                        "apos" => para_text.push('\''),
                        _ => {}
                    }
                }
            }
            Ok(Event::End(e)) => match local_name(e.name().as_ref()) {
                "body" => in_body = false,
                "t" => in_text = false,
                "p" if in_paragraph => {
                    in_paragraph = false;
                    in_text = false;
                    let text = para_text.trim().to_owned();
                    if in_cell {
                        if !text.is_empty() {
                            cell_paragraphs.push(text);
                        }
                    } else if table_depth == 0 && !text.is_empty() {
                        if let Some(level) =
                            para_style.as_deref().and_then(heading_level_from_style)
                        {
                            blocks.push(DocxBlock::Heading { level, text });
                        } else if para_is_list
                            || para_style
                                .as_deref()
                                .is_some_and(|s| s.to_ascii_lowercase().contains("list"))
                        {
                            blocks.push(DocxBlock::ListItem { text });
                        } else {
                            blocks.push(DocxBlock::Paragraph { text });
                        }
                    }
                }
                "tc" if table_depth == 1 && in_cell => {
                    in_cell = false;
                    current_row.push(cell_paragraphs.join("\n"));
                }
                "tr" if table_depth == 1 => {
                    if !current_row.is_empty() {
                        current_table.push(std::mem::take(&mut current_row));
                    }
                }
                "tbl" if table_depth > 0 => {
                    table_depth -= 1;
                    if table_depth == 0 && !current_table.is_empty() {
                        blocks.push(DocxBlock::Table {
                            rows: std::mem::take(&mut current_table),
                        });
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(error) => return Err(format!("could not parse word/document.xml: {error}")),
            _ => {}
        }
    }
    Ok(blocks)
}

fn render_blocks_to_text(blocks: &[DocxBlock]) -> String {
    let mut out = String::new();
    for (idx, block) in blocks.iter().enumerate() {
        if idx > 0 {
            out.push_str("\n\n");
        }
        match block {
            DocxBlock::Heading { level, text } => {
                let hashes = "#".repeat((*level as usize).clamp(1, 6));
                out.push_str(&format!("{hashes} {text}"));
            }
            DocxBlock::Paragraph { text } => out.push_str(text),
            DocxBlock::ListItem { text } => out.push_str(&format!("- {text}")),
            DocxBlock::Table { rows } => {
                for (r_idx, row) in rows.iter().enumerate() {
                    if r_idx > 0 {
                        out.push('\n');
                    }
                    let line: Vec<String> = row
                        .iter()
                        .map(|cell| cell.replace(['\r', '\n'], " "))
                        .collect();
                    out.push_str(&format!("| {} |", line.join(" | ")));
                }
            }
        }
    }
    out
}

pub fn write_docx(path: &Path, request: &DocxWriteRequest) -> Result<DocxWriteResult, String> {
    let mut sections = Vec::new();
    if let Some(md) = request
        .markdown
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        sections.extend(markdown_to_sections(md));
    }
    sections.extend(request.sections.clone());
    if sections.is_empty()
        && request
            .title
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
    {
        return Err("DOCX write requires sections, markdown, or a title".into());
    }

    let (bytes, paragraphs, tables) = build_docx_bytes(
        request.title.as_deref(),
        request.subtitle.as_deref(),
        request.author.as_deref(),
        &sections,
    )?;
    sikemux_process::files::write_atomic(path, &bytes, false)
        .map_err(|error| format!("could not write {}: {error}", path.display()))?;

    Ok(DocxWriteResult {
        path: path.to_string_lossy().into_owned(),
        format: "docx",
        bytes: bytes.len(),
        paragraphs,
        tables,
    })
}

fn markdown_to_sections(markdown: &str) -> Vec<DocxSection> {
    let mut opts = MdOptions::empty();
    opts.insert(MdOptions::ENABLE_TABLES);
    opts.insert(MdOptions::ENABLE_STRIKETHROUGH);
    let parser = MdParser::new_ext(markdown, opts);

    let mut sections = Vec::new();
    let mut heading_level: Option<u8> = None;
    let mut in_paragraph = false;
    let mut in_quote = false;
    let mut in_code_block = false;
    let mut in_list = false;
    let mut list_ordered = false;
    let mut list_items: Vec<String> = Vec::new();
    let mut in_item = false;
    let mut in_table = false;
    let mut in_table_head = false;
    let mut table_headers: Vec<String> = Vec::new();
    let mut table_rows: Vec<Vec<String>> = Vec::new();
    let mut current_row: Vec<String> = Vec::new();
    let mut in_cell = false;
    let mut buf = String::new();

    for event in parser {
        match event {
            MdEvent::Start(Tag::Heading { level, .. }) => {
                heading_level = Some(level as u8);
                buf.clear();
            }
            MdEvent::End(TagEnd::Heading(_)) => {
                if let Some(level) = heading_level.take() {
                    let text = buf.trim().to_owned();
                    if !text.is_empty() {
                        sections.push(DocxSection::Heading {
                            level: level.clamp(1, 4),
                            text,
                        });
                    }
                }
                buf.clear();
            }
            MdEvent::Start(Tag::BlockQuote(_)) => {
                in_quote = true;
                buf.clear();
            }
            MdEvent::End(TagEnd::BlockQuote(_)) => {
                in_quote = false;
                let text = buf.trim().to_owned();
                if !text.is_empty() {
                    sections.push(DocxSection::Quote { text });
                }
                buf.clear();
            }
            MdEvent::Start(Tag::CodeBlock(_)) => {
                in_code_block = true;
                buf.clear();
            }
            MdEvent::End(TagEnd::CodeBlock) => {
                in_code_block = false;
                let text = buf.trim_end().to_owned();
                if !text.is_empty() {
                    sections.push(DocxSection::Paragraph {
                        text,
                        bold: false,
                        italic: false,
                    });
                }
                buf.clear();
            }
            MdEvent::Start(Tag::List(first_num)) => {
                in_list = true;
                list_ordered = first_num.is_some();
                list_items.clear();
            }
            MdEvent::End(TagEnd::List(_)) => {
                in_list = false;
                if !list_items.is_empty() {
                    sections.push(DocxSection::List {
                        ordered: list_ordered,
                        items: std::mem::take(&mut list_items),
                    });
                }
            }
            MdEvent::Start(Tag::Item) => {
                in_item = true;
                buf.clear();
            }
            MdEvent::End(TagEnd::Item) => {
                in_item = false;
                let text = buf.trim().to_owned();
                if !text.is_empty() {
                    list_items.push(text);
                }
                buf.clear();
            }
            MdEvent::Start(Tag::Table(_)) => {
                in_table = true;
                table_headers.clear();
                table_rows.clear();
            }
            MdEvent::End(TagEnd::Table) => {
                in_table = false;
                if !table_headers.is_empty() || !table_rows.is_empty() {
                    sections.push(DocxSection::Table {
                        headers: std::mem::take(&mut table_headers),
                        rows: std::mem::take(&mut table_rows),
                    });
                }
            }
            MdEvent::Start(Tag::TableHead) => {
                in_table_head = true;
                current_row.clear();
            }
            MdEvent::End(TagEnd::TableHead) => {
                in_table_head = false;
                table_headers = std::mem::take(&mut current_row);
            }
            MdEvent::Start(Tag::TableRow) => {
                current_row.clear();
            }
            MdEvent::End(TagEnd::TableRow) => {
                if !current_row.is_empty() {
                    table_rows.push(std::mem::take(&mut current_row));
                }
            }
            MdEvent::Start(Tag::TableCell) => {
                in_cell = true;
                buf.clear();
            }
            MdEvent::End(TagEnd::TableCell) => {
                in_cell = false;
                current_row.push(buf.trim().to_owned());
                buf.clear();
            }
            MdEvent::Start(Tag::Paragraph) if !in_list && !in_quote && !in_table => {
                in_paragraph = true;
                buf.clear();
            }
            MdEvent::End(TagEnd::Paragraph) if in_paragraph => {
                in_paragraph = false;
                let text = buf.trim().to_owned();
                if !text.is_empty() {
                    sections.push(DocxSection::Paragraph {
                        text,
                        bold: false,
                        italic: false,
                    });
                }
                buf.clear();
            }
            MdEvent::Text(text) | MdEvent::Code(text) => {
                if heading_level.is_some()
                    || in_paragraph
                    || in_quote
                    || in_code_block
                    || in_item
                    || in_cell
                {
                    buf.push_str(&text);
                }
            }
            MdEvent::SoftBreak => {
                if in_paragraph || in_quote || in_item || in_cell || in_table_head {
                    buf.push(' ');
                } else if in_code_block {
                    buf.push('\n');
                }
            }
            MdEvent::HardBreak => {
                buf.push('\n');
            }
            _ => {}
        }
    }
    sections
}

fn build_docx_bytes(
    title: Option<&str>,
    subtitle: Option<&str>,
    author: Option<&str>,
    sections: &[DocxSection],
) -> Result<(Vec<u8>, usize, usize), String> {
    let mut body = String::new();
    let mut paragraph_count = 0usize;
    let mut table_count = 0usize;

    if let Some(title) = title.map(str::trim).filter(|s| !s.is_empty()) {
        write_styled_paragraph(&mut body, title, Some("Title"), false, false);
        paragraph_count += 1;
    }
    if let Some(subtitle) = subtitle.map(str::trim).filter(|s| !s.is_empty()) {
        write_styled_paragraph(&mut body, subtitle, Some("Subtitle"), false, false);
        paragraph_count += 1;
    }

    for section in sections {
        match section {
            DocxSection::Heading { level, text } => {
                let style = match (*level).clamp(1, 4) {
                    1 => "Heading1",
                    2 => "Heading2",
                    3 => "Heading3",
                    _ => "Heading4",
                };
                write_styled_paragraph(&mut body, text, Some(style), false, false);
                paragraph_count += 1;
            }
            DocxSection::Paragraph { text, bold, italic } => {
                write_styled_paragraph(&mut body, text, None, *bold, *italic);
                paragraph_count += 1;
            }
            DocxSection::Quote { text } => {
                write_styled_paragraph(&mut body, text, Some("Quote"), false, true);
                paragraph_count += 1;
            }
            DocxSection::List { ordered, items } => {
                let num_id = if *ordered { 2 } else { 1 };
                for item in items {
                    body.push_str("<w:p><w:pPr><w:pStyle w:val=\"ListParagraph\"/><w:numPr><w:ilvl w:val=\"0\"/><w:numId w:val=\"");
                    body.push_str(&num_id.to_string());
                    body.push_str("\"/></w:numPr></w:pPr>");
                    write_text_runs(&mut body, item, false, false);
                    body.push_str("</w:p>");
                    paragraph_count += 1;
                }
            }
            DocxSection::Table { headers, rows } => {
                if headers.is_empty() && rows.is_empty() {
                    continue;
                }
                write_table(&mut body, headers, rows);
                table_count += 1;
            }
            DocxSection::PageBreak => {
                body.push_str("<w:p><w:r><w:br w:type=\"page\"/></w:r></w:p>");
                paragraph_count += 1;
            }
        }
    }

    let document_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    {body}
    <w:sectPr>
      <w:pgSz w:w="12240" w:h="15840"/>
      <w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/>
    </w:sectPr>
  </w:body>
</w:document>"#
    );

    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
  <Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/>
  <Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/>
  <Override PartName="/docProps/app.xml" ContentType="application/vnd.openxmlformats-officedocument.extended-properties+xml"/>
</Types>"#;

    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties" Target="docProps/app.xml"/>
</Relationships>"#;

    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>
</Relationships>"#;

    let title_xml = title
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|t| format!("\n  <dc:title>{}</dc:title>", escape_xml(t)))
        .unwrap_or_default();
    let creator_xml = escape_xml(author.unwrap_or("Sikemux"));
    let core_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/">{title_xml}
  <dc:creator>{creator_xml}</dc:creator>
</cp:coreProperties>"#
    );
    let app_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties">
  <Application>Sikemux</Application>
</Properties>"#;

    let mut zip = ZipBuilder::new();
    zip.add_entry("[Content_Types].xml", content_types.as_bytes().to_vec());
    zip.add_entry("_rels/.rels", root_rels.as_bytes().to_vec());
    zip.add_entry("docProps/core.xml", core_xml.into_bytes());
    zip.add_entry("docProps/app.xml", app_xml.as_bytes().to_vec());
    zip.add_entry("word/_rels/document.xml.rels", doc_rels.as_bytes().to_vec());
    zip.add_entry("word/styles.xml", DOCX_STYLES_XML.as_bytes().to_vec());
    zip.add_entry("word/numbering.xml", DOCX_NUMBERING_XML.as_bytes().to_vec());
    zip.add_entry("word/document.xml", document_xml.into_bytes());

    let bytes = zip.finish_bytes()?;
    Ok((bytes, paragraph_count, table_count))
}

fn write_styled_paragraph(
    out: &mut String,
    text: &str,
    style: Option<&str>,
    bold: bool,
    italic: bool,
) {
    out.push_str("<w:p>");
    if let Some(style) = style {
        out.push_str("<w:pPr><w:pStyle w:val=\"");
        out.push_str(style);
        out.push_str("\"/></w:pPr>");
    }
    write_text_runs(out, text, bold, italic);
    out.push_str("</w:p>");
}

fn write_text_runs(out: &mut String, text: &str, bold: bool, italic: bool) {
    let lines: Vec<&str> = text.split('\n').collect();
    for (idx, line) in lines.iter().enumerate() {
        out.push_str("<w:r>");
        if bold || italic {
            out.push_str("<w:rPr>");
            if bold {
                out.push_str("<w:b/>");
            }
            if italic {
                out.push_str("<w:i/>");
            }
            out.push_str("</w:rPr>");
        }
        out.push_str("<w:t xml:space=\"preserve\">");
        out.push_str(&escape_xml(line));
        out.push_str("</w:t>");
        if idx + 1 < lines.len() {
            out.push_str("<w:br/>");
        }
        out.push_str("</w:r>");
    }
}

fn write_table(out: &mut String, headers: &[String], rows: &[Vec<String>]) {
    let col_count = headers
        .len()
        .max(rows.iter().map(Vec::len).max().unwrap_or(0))
        .max(1);
    let col_width = 9360 / col_count;

    out.push_str(
        r#"<w:tbl><w:tblPr><w:tblW w:w="9360" w:type="dxa"/><w:tblBorders><w:top w:val="single" w:sz="4" w:space="0" w:color="CBD5E1"/><w:bottom w:val="single" w:sz="4" w:space="0" w:color="CBD5E1"/><w:insideH w:val="single" w:sz="4" w:space="0" w:color="E2E8F0"/><w:left w:val="none"/><w:right w:val="none"/><w:insideV w:val="none"/></w:tblBorders><w:tblCellMar><w:top w:w="100" w:type="dxa"/><w:bottom w:w="100" w:type="dxa"/><w:left w:w="120" w:type="dxa"/><w:right w:w="120" w:type="dxa"/></w:tblCellMar></w:tblPr>"#,
    );
    out.push_str("<w:tblGrid>");
    for _ in 0..col_count {
        out.push_str(&format!("<w:gridCol w:w=\"{col_width}\"/>"));
    }
    out.push_str("</w:tblGrid>");

    if !headers.is_empty() {
        out.push_str("<w:tr><w:trPr><w:tblHeader/></w:trPr>");
        for idx in 0..col_count {
            let text = headers.get(idx).map(String::as_str).unwrap_or("");
            out.push_str(&format!(
                "<w:tc><w:tcPr><w:tcW w:w=\"{col_width}\" w:type=\"dxa\"/><w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"F1F5F9\"/></w:tcPr><w:p>"
            ));
            write_text_runs(out, text, true, false);
            out.push_str("</w:p></w:tc>");
        }
        out.push_str("</w:tr>");
    }

    for row in rows {
        out.push_str("<w:tr>");
        for idx in 0..col_count {
            let text = row.get(idx).map(String::as_str).unwrap_or("");
            out.push_str(&format!(
                "<w:tc><w:tcPr><w:tcW w:w=\"{col_width}\" w:type=\"dxa\"/></w:tcPr><w:p>"
            ));
            write_text_runs(out, text, false, false);
            out.push_str("</w:p></w:tc>");
        }
        out.push_str("</w:tr>");
    }
    out.push_str("</w:tbl>");
}

const DOCX_STYLES_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:docDefaults>
    <w:rPrDefault>
      <w:rPr>
        <w:rFonts w:ascii="Calibri" w:hAnsi="Calibri" w:cs="Calibri"/>
        <w:sz w:val="22"/>
        <w:color w:val="1E293B"/>
      </w:rPr>
    </w:rPrDefault>
    <w:pPrDefault>
      <w:pPr><w:spacing w:after="140" w:line="276" w:lineRule="auto"/></w:pPr>
    </w:pPrDefault>
  </w:docDefaults>
  <w:style w:type="paragraph" w:default="1" w:styleId="Normal">
    <w:name w:val="Normal"/>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Title">
    <w:name w:val="Title"/>
    <w:pPr><w:spacing w:before="0" w:after="120"/></w:pPr>
    <w:rPr><w:b/><w:sz w:val="44"/><w:color w:val="0F172A"/></w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Subtitle">
    <w:name w:val="Subtitle"/>
    <w:pPr><w:spacing w:before="0" w:after="240"/></w:pPr>
    <w:rPr><w:sz w:val="24"/><w:color w:val="475569"/></w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading1">
    <w:name w:val="heading 1"/>
    <w:pPr><w:keepNext/><w:spacing w:before="280" w:after="120"/></w:pPr>
    <w:rPr><w:b/><w:sz w:val="32"/><w:color w:val="0F172A"/></w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading2">
    <w:name w:val="heading 2"/>
    <w:pPr><w:keepNext/><w:spacing w:before="240" w:after="100"/></w:pPr>
    <w:rPr><w:b/><w:sz w:val="26"/><w:color w:val="0F172A"/></w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading3">
    <w:name w:val="heading 3"/>
    <w:pPr><w:keepNext/><w:spacing w:before="200" w:after="80"/></w:pPr>
    <w:rPr><w:b/><w:sz w:val="23"/><w:color w:val="1E293B"/></w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading4">
    <w:name w:val="heading 4"/>
    <w:pPr><w:keepNext/><w:spacing w:before="160" w:after="60"/></w:pPr>
    <w:rPr><w:b/><w:sz w:val="22"/><w:color w:val="334155"/></w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="ListParagraph">
    <w:name w:val="List Paragraph"/>
    <w:pPr><w:ind w:left="720"/><w:spacing w:after="80"/></w:pPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Quote">
    <w:name w:val="Quote"/>
    <w:pPr>
      <w:ind w:left="540" w:right="360"/>
      <w:pBdr><w:left w:val="single" w:sz="12" w:space="12" w:color="94A3B8"/></w:pBdr>
      <w:spacing w:before="120" w:after="140"/>
    </w:pPr>
    <w:rPr><w:i/><w:color w:val="475569"/></w:rPr>
  </w:style>
</w:styles>"#;

const DOCX_NUMBERING_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:abstractNum w:abstractNumId="0">
    <w:lvl w:ilvl="0">
      <w:start w:val="1"/>
      <w:numFmt w:val="bullet"/>
      <w:lvlText w:val="•"/>
      <w:lvlJc w:val="left"/>
      <w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr>
    </w:lvl>
  </w:abstractNum>
  <w:abstractNum w:abstractNumId="1">
    <w:lvl w:ilvl="0">
      <w:start w:val="1"/>
      <w:numFmt w:val="decimal"/>
      <w:lvlText w:val="%1."/>
      <w:lvlJc w:val="left"/>
      <w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr>
    </w:lvl>
  </w:abstractNum>
  <w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>
  <w:num w:numId="2"><w:abstractNumId w:val="1"/></w:num>
</w:numbering>"#;
