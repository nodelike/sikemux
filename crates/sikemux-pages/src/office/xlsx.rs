//! Pure-Rust XLSX workbook reader and writer built on `crate::ooxml` ZIP IO and `quick-xml`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Seek};
use std::path::Path;

use quick_xml::events::Event;
use quick_xml::{Reader, XmlVersion};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ooxml::{escape_xml, ZipArchive, ZipBuilder};

const MAX_WORKBOOK_XML_BYTES: usize = 16 * 1024 * 1024;
const MAX_SHARED_STRINGS_BYTES: usize = 32 * 1024 * 1024;
const MAX_SHEET_XML_BYTES: usize = 32 * 1024 * 1024;
const MAX_TOTAL_SHEET_XML_BYTES: usize = 48 * 1024 * 1024;
const MAX_SHEETS_PER_WORKBOOK: usize = 128;
const MAX_ROWS_PER_SHEET: usize = 100_000;
const MAX_TOTAL_ROWS_PER_WORKBOOK: usize = 250_000;
const MAX_MATERIALIZED_CELLS_PER_SHEET: usize = 500_000;
const MAX_MATERIALIZED_CELLS_PER_WORKBOOK: usize = 1_000_000;
const DEFAULT_ROW_LIMIT: usize = 200;
const MAX_ROW_LIMIT: usize = 2_000;
const MAX_COLS_PER_ROW: usize = 512;

#[derive(Clone, Debug)]
pub struct XlsxReadOptions {
    pub sheet: Option<String>,
    pub offset: usize,
    pub limit: usize,
    pub formulas: bool,
}

impl Default for XlsxReadOptions {
    fn default() -> Self {
        Self {
            sheet: None,
            offset: 0,
            limit: DEFAULT_ROW_LIMIT,
            formulas: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XlsxSheetInfo {
    pub name: String,
    pub index: usize,
    pub rows: usize,
    pub cols: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XlsxReadResult {
    pub format: &'static str,
    pub sheets: Vec<XlsxSheetInfo>,
    pub sheet: String,
    pub sheet_index: usize,
    pub offset: usize,
    pub total_rows: usize,
    pub total_cols: usize,
    pub truncated: bool,
    pub rows: Vec<Vec<Value>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub formulas: BTreeMap<String, String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum XlsxWriteMode {
    #[default]
    Create,
    Update,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum XlsxCellFormat {
    #[default]
    General,
    Currency,
    Percent,
    Integer,
    Decimal,
    Date,
    Text,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XlsxStyledCell {
    #[serde(default)]
    pub value: Option<Value>,
    #[serde(default)]
    pub formula: Option<String>,
    #[serde(default)]
    pub bold: bool,
    #[serde(default)]
    pub format: XlsxCellFormat,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum XlsxCellInput {
    Styled(XlsxStyledCell),
    Scalar(Value),
}

impl XlsxCellInput {
    fn into_cell(self) -> WriteCell {
        match self {
            Self::Styled(styled) => {
                let formula = styled
                    .formula
                    .map(|f| f.trim().trim_start_matches('=').to_owned())
                    .filter(|f| !f.is_empty());
                let (formula, value) = match (formula, styled.value) {
                    (Some(f), v) => (Some(f), v),
                    (None, Some(Value::String(s)))
                        if s.starts_with('=')
                            && s.len() > 1
                            && styled.format != XlsxCellFormat::Text =>
                    {
                        (Some(s.trim_start_matches('=').to_owned()), None)
                    }
                    (None, v) => (None, v),
                };
                WriteCell {
                    value: value.unwrap_or(Value::Null),
                    formula,
                    bold: styled.bold,
                    format: styled.format,
                    header: false,
                }
            }
            Self::Scalar(value) => match value {
                Value::String(s) if s.starts_with('=') && s.len() > 1 => WriteCell {
                    value: Value::Null,
                    formula: Some(s.trim_start_matches('=').to_owned()),
                    bold: false,
                    format: XlsxCellFormat::General,
                    header: false,
                },
                other => WriteCell {
                    value: other,
                    formula: None,
                    bold: false,
                    format: XlsxCellFormat::General,
                    header: false,
                },
            },
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XlsxSheetInput {
    pub name: String,
    #[serde(default)]
    pub headers: Vec<String>,
    #[serde(default)]
    pub rows: Vec<Vec<XlsxCellInput>>,
    #[serde(default)]
    pub column_widths: Vec<f64>,
    #[serde(default)]
    pub freeze_header: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XlsxWriteRequest {
    #[serde(default)]
    pub mode: XlsxWriteMode,
    #[serde(default)]
    pub author: Option<String>,
    pub sheets: Vec<XlsxSheetInput>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XlsxWriteResult {
    pub path: String,
    pub format: &'static str,
    pub bytes: usize,
    pub sheets: Vec<XlsxSheetInfo>,
}

#[derive(Clone, Debug)]
struct ParsedSheet {
    name: String,
    rows: Vec<Vec<Value>>,
    formulas: BTreeMap<String, String>,
    max_cols: usize,
}

#[derive(Clone, Debug)]
struct WriteCell {
    value: Value,
    formula: Option<String>,
    bold: bool,
    format: XlsxCellFormat,
    header: bool,
}

#[derive(Clone, Debug)]
struct WriteSheet {
    name: String,
    rows: Vec<Vec<WriteCell>>,
    column_widths: Vec<f64>,
    freeze_header: bool,
}

pub fn read_xlsx(path: &Path, options: &XlsxReadOptions) -> Result<XlsxReadResult, String> {
    let mut zip = ZipArchive::open(path)?;
    read_xlsx_archive(&mut zip, options)
}

pub fn read_xlsx_bytes(bytes: &[u8], options: &XlsxReadOptions) -> Result<XlsxReadResult, String> {
    let mut zip = ZipArchive::from_bytes(bytes)?;
    read_xlsx_archive(&mut zip, options)
}

/// Renders an XLSX workbook's sheets into a clean human/agent-readable text summary.
pub fn xlsx_bytes_to_text(bytes: &[u8], max_chars: usize) -> Result<String, String> {
    let mut zip = ZipArchive::from_bytes(bytes)?;
    let sheets = parse_all_sheets(&mut zip)?;
    let mut out = String::new();
    for (idx, sheet) in sheets.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(&format!("## Sheet: {}\n", sheet.name));
        for row in &sheet.rows {
            let line: Vec<String> = row.iter().map(format_cell_text).collect();
            out.push_str(&line.join("\t"));
            out.push('\n');
            if out.len() >= max_chars {
                return Ok(truncate_chars(&out, max_chars));
            }
        }
    }
    Ok(truncate_chars(&out, max_chars))
}

fn format_cell_text(val: &Value) -> String {
    match val {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.replace(['\t', '\r', '\n'], " "),
        other => other.to_string(),
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    text.chars().take(max_chars).collect()
}

fn read_xlsx_archive<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    options: &XlsxReadOptions,
) -> Result<XlsxReadResult, String> {
    let parsed = parse_all_sheets(zip)?;
    if parsed.is_empty() {
        return Err("XLSX workbook contains no worksheets".into());
    }
    let infos: Vec<XlsxSheetInfo> = parsed
        .iter()
        .enumerate()
        .map(|(index, sheet)| XlsxSheetInfo {
            name: sheet.name.clone(),
            index,
            rows: sheet.rows.len(),
            cols: sheet.max_cols,
        })
        .collect();

    let selected_index = match options
        .sheet
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => 0,
        Some(target) => {
            if let Some(pos) = parsed
                .iter()
                .position(|sheet| sheet.name.eq_ignore_ascii_case(target))
            {
                pos
            } else if let Ok(idx) = target.parse::<usize>() {
                if idx < parsed.len() {
                    idx
                } else {
                    return Err(format!(
                        "sheet index {idx} is out of range (workbook has {} sheets)",
                        parsed.len()
                    ));
                }
            } else {
                let names: Vec<&str> = parsed.iter().map(|s| s.name.as_str()).collect();
                return Err(format!(
                    "sheet '{target}' not found; available sheets: {}",
                    names.join(", ")
                ));
            }
        }
    };

    let Some(selected) = parsed.get(selected_index) else {
        return Err("selected worksheet missing".into());
    };
    let limit = options.limit.clamp(1, MAX_ROW_LIMIT);
    let total_rows = selected.rows.len();
    let offset = options.offset.min(total_rows);
    let end = offset.saturating_add(limit).min(total_rows);
    let rows = selected.rows.get(offset..end).unwrap_or_default().to_vec();
    let truncated = end < total_rows;

    let formulas = if options.formulas {
        selected
            .formulas
            .iter()
            .filter(|(coord, _)| {
                parse_cell_ref(coord)
                    .map(|(r, _)| r >= offset && r < end)
                    .unwrap_or(true)
            })
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    } else {
        BTreeMap::new()
    };

    Ok(XlsxReadResult {
        format: "xlsx",
        sheets: infos,
        sheet: selected.name.clone(),
        sheet_index: selected_index,
        offset,
        total_rows,
        total_cols: selected.max_cols,
        truncated,
        rows,
        formulas,
    })
}

fn parse_all_sheets<R: Read + Seek>(zip: &mut ZipArchive<R>) -> Result<Vec<ParsedSheet>, String> {
    let workbook_bytes = zip.read_entry_required("xl/workbook.xml", MAX_WORKBOOK_XML_BYTES)?;
    let workbook_xml = std::str::from_utf8(&workbook_bytes)
        .map_err(|_| "xl/workbook.xml is not valid UTF-8".to_owned())?;

    let rels = match zip.read_entry("xl/_rels/workbook.xml.rels", MAX_WORKBOOK_XML_BYTES)? {
        Some(bytes) => {
            let xml = std::str::from_utf8(&bytes)
                .map_err(|_| "xl/_rels/workbook.xml.rels is not valid UTF-8".to_owned())?;
            parse_rels(xml)?
        }
        None => HashMap::new(),
    };

    let shared_strings = match zip.read_entry("xl/sharedStrings.xml", MAX_SHARED_STRINGS_BYTES)? {
        Some(bytes) => {
            let xml = std::str::from_utf8(&bytes)
                .map_err(|_| "xl/sharedStrings.xml is not valid UTF-8".to_owned())?;
            parse_shared_strings(xml)?
        }
        None => Vec::new(),
    };

    let sheet_refs = parse_workbook_sheets(workbook_xml)?;
    if sheet_refs.len() > MAX_SHEETS_PER_WORKBOOK {
        return Err(format!(
            "XLSX workbook exceeds maximum sheet limit ({} > {MAX_SHEETS_PER_WORKBOOK})",
            sheet_refs.len()
        ));
    }
    let mut parsed = Vec::with_capacity(sheet_refs.len());
    let mut seen_targets = HashSet::with_capacity(sheet_refs.len());
    let mut total_sheet_bytes = 0usize;
    let mut remaining_rows = MAX_TOTAL_ROWS_PER_WORKBOOK;
    let mut remaining_cells = MAX_MATERIALIZED_CELLS_PER_WORKBOOK;
    for (idx, (name, rel_id)) in sheet_refs.into_iter().enumerate() {
        let target = rel_id
            .as_deref()
            .and_then(|id| rels.get(id))
            .map(|t| resolve_xl_target(t))
            .unwrap_or_else(|| format!("xl/worksheets/sheet{}.xml", idx + 1));
        if !seen_targets.insert(target.to_ascii_lowercase()) {
            return Err(format!(
                "XLSX workbook contains duplicate worksheet target '{target}'"
            ));
        }
        let remaining_budget = MAX_TOTAL_SHEET_XML_BYTES.saturating_sub(total_sheet_bytes);
        if remaining_budget == 0 {
            return Err("XLSX workbook exceeds cumulative worksheet size limit".into());
        }
        let Some(sheet_bytes) =
            zip.read_entry(&target, MAX_SHEET_XML_BYTES.min(remaining_budget))?
        else {
            parsed.push(ParsedSheet {
                name,
                rows: Vec::new(),
                formulas: BTreeMap::new(),
                max_cols: 0,
            });
            continue;
        };
        total_sheet_bytes = total_sheet_bytes.saturating_add(sheet_bytes.len());
        let sheet_xml = std::str::from_utf8(&sheet_bytes)
            .map_err(|_| format!("{target} is not valid UTF-8"))?;
        let (rows, formulas, max_cols) = parse_worksheet(
            sheet_xml,
            &shared_strings,
            &mut remaining_rows,
            &mut remaining_cells,
        )?;
        parsed.push(ParsedSheet {
            name,
            rows,
            formulas,
            max_cols,
        });
    }
    Ok(parsed)
}

fn resolve_xl_target(target: &str) -> String {
    let trimmed = target.trim().trim_start_matches('/');
    if trimmed.starts_with("xl/") {
        trimmed.to_owned()
    } else if let Some(rest) = trimmed.strip_prefix("../") {
        rest.to_owned()
    } else {
        format!("xl/{trimmed}")
    }
}

fn local_name(raw: &str) -> &str {
    raw.rsplit_once(':').map_or(raw, |(_, local)| local)
}

fn parse_rels(xml: &str) -> Result<HashMap<String, String>, String> {
    let mut reader = Reader::from_str(xml);
    let mut map = HashMap::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(e) | Event::Empty(e)) => {
                if local_name(e.name().as_ref()) == "Relationship" {
                    let mut id = None;
                    let mut target = None;
                    for attr in e.attributes().flatten() {
                        let key = local_name(attr.key.as_ref());
                        if let Ok(val) = attr.normalized_value(XmlVersion::Explicit1_0) {
                            match key {
                                "Id" => id = Some(val.into_owned()),
                                "Target" => target = Some(val.into_owned()),
                                _ => {}
                            }
                        }
                    }
                    if let (Some(id), Some(target)) = (id, target) {
                        map.insert(id, target);
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(error) => return Err(format!("could not parse workbook relationships: {error}")),
            _ => {}
        }
    }
    Ok(map)
}

fn parse_workbook_sheets(xml: &str) -> Result<Vec<(String, Option<String>)>, String> {
    let mut reader = Reader::from_str(xml);
    let mut sheets = Vec::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(e) | Event::Empty(e)) => {
                if local_name(e.name().as_ref()) == "sheet" {
                    let mut name = None;
                    let mut rel_id = None;
                    for attr in e.attributes().flatten() {
                        let key = local_name(attr.key.as_ref());
                        if let Ok(val) = attr.normalized_value(XmlVersion::Explicit1_0) {
                            match key {
                                "name" => name = Some(val.into_owned()),
                                "id" => rel_id = Some(val.into_owned()),
                                _ => {}
                            }
                        }
                    }
                    if let Some(name) = name.filter(|n| !n.is_empty()) {
                        sheets.push((name, rel_id));
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(error) => return Err(format!("could not parse xl/workbook.xml: {error}")),
            _ => {}
        }
    }
    Ok(sheets)
}

fn parse_shared_strings(xml: &str) -> Result<Vec<String>, String> {
    let mut reader = Reader::from_str(xml);
    let mut strings = Vec::new();
    let mut in_si = false;
    let mut in_t = false;
    let mut in_rph = false;
    let mut current = String::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => match local_name(e.name().as_ref()) {
                "si" => {
                    in_si = true;
                    current.clear();
                }
                "rPh" => in_rph = true,
                "t" if in_si && !in_rph => in_t = true,
                _ => {}
            },
            Ok(Event::Empty(e)) => {
                if local_name(e.name().as_ref()) == "si" {
                    strings.push(String::new());
                }
            }
            Ok(Event::Text(e)) if in_si && in_t && !in_rph => {
                current.push_str(&e.xml_content(XmlVersion::Explicit1_0));
            }
            Ok(Event::CData(e)) if in_si && in_t && !in_rph => {
                current.push_str(&e.xml_content(XmlVersion::Explicit1_0));
            }
            Ok(Event::GeneralRef(e)) if in_si && in_t && !in_rph => {
                if let Ok(Some(ch)) = e.resolve_char_ref() {
                    current.push(ch);
                } else {
                    let name = e.xml_content(XmlVersion::Explicit1_0);
                    match name.as_ref() {
                        "amp" => current.push('&'),
                        "lt" => current.push('<'),
                        "gt" => current.push('>'),
                        "quot" => current.push('"'),
                        "apos" => current.push('\''),
                        _ => {}
                    }
                }
            }
            Ok(Event::End(e)) => match local_name(e.name().as_ref()) {
                "si" => {
                    in_si = false;
                    in_t = false;
                    in_rph = false;
                    strings.push(std::mem::take(&mut current));
                }
                "rPh" => in_rph = false,
                "t" => in_t = false,
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(error) => return Err(format!("could not parse xl/sharedStrings.xml: {error}")),
            _ => {}
        }
    }
    Ok(strings)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CellTag {
    None,
    Value,
    Formula,
    InlineText,
}

type ParsedWorksheetData = (Vec<Vec<Value>>, BTreeMap<String, String>, usize);

fn parse_worksheet(
    xml: &str,
    shared_strings: &[String],
    remaining_workbook_rows: &mut usize,
    remaining_workbook_cells: &mut usize,
) -> Result<ParsedWorksheetData, String> {
    let mut reader = Reader::from_str(xml);
    let mut grid: BTreeMap<usize, BTreeMap<usize, Value>> = BTreeMap::new();
    let mut formulas = BTreeMap::new();
    let mut max_cols = 0usize;
    let mut populated_cells = 0usize;

    let mut current_row: usize = 0;
    let mut next_col: usize = 0;
    let mut in_cell = false;
    let mut cell_row: usize = 0;
    let mut cell_col: usize = 0;
    let mut cell_ref = String::new();
    let mut cell_type = String::new();
    let mut active_tag = CellTag::None;
    let mut val_buf = String::new();
    let mut formula_buf = String::new();
    let mut inline_buf = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => match local_name(e.name().as_ref()) {
                "row" => {
                    let mut explicit_row = None;
                    for attr in e.attributes().flatten() {
                        if local_name(attr.key.as_ref()) == "r" {
                            if let Ok(val) = attr.normalized_value(XmlVersion::Explicit1_0) {
                                if let Ok(r) = val.parse::<usize>() {
                                    explicit_row = r.checked_sub(1);
                                }
                            }
                        }
                    }
                    current_row = explicit_row.unwrap_or(current_row);
                    next_col = 0;
                }
                "c" => {
                    in_cell = true;
                    cell_ref.clear();
                    cell_type.clear();
                    val_buf.clear();
                    formula_buf.clear();
                    inline_buf.clear();
                    active_tag = CellTag::None;
                    for attr in e.attributes().flatten() {
                        let key = local_name(attr.key.as_ref());
                        if let Ok(val) = attr.normalized_value(XmlVersion::Explicit1_0) {
                            match key {
                                "r" => cell_ref = val.into_owned(),
                                "t" => cell_type = val.into_owned(),
                                _ => {}
                            }
                        }
                    }
                    if let Some((r, c)) = parse_cell_ref(&cell_ref) {
                        if r >= MAX_ROWS_PER_SHEET {
                            return Err(format!(
                                "worksheet row {} exceeds maximum supported row limit ({MAX_ROWS_PER_SHEET})",
                                r.saturating_add(1)
                            ));
                        }
                        cell_row = r;
                        cell_col = c;
                        current_row = r;
                        next_col = c.saturating_add(1);
                    } else {
                        if current_row >= MAX_ROWS_PER_SHEET {
                            return Err(format!(
                                "worksheet row {} exceeds maximum supported row limit ({MAX_ROWS_PER_SHEET})",
                                current_row.saturating_add(1)
                            ));
                        }
                        cell_row = current_row;
                        cell_col = next_col;
                        cell_ref = format_cell_ref(cell_row, cell_col);
                        next_col = next_col.saturating_add(1);
                    }
                }
                "v" if in_cell => active_tag = CellTag::Value,
                "f" if in_cell => active_tag = CellTag::Formula,
                "t" if in_cell => active_tag = CellTag::InlineText,
                _ => {}
            },
            Ok(Event::Text(e)) if in_cell => {
                let text = e.xml_content(XmlVersion::Explicit1_0);
                match active_tag {
                    CellTag::Value => val_buf.push_str(&text),
                    CellTag::Formula => formula_buf.push_str(&text),
                    CellTag::InlineText => inline_buf.push_str(&text),
                    CellTag::None => {}
                }
            }
            Ok(Event::CData(e)) if in_cell => {
                let text = e.xml_content(XmlVersion::Explicit1_0);
                match active_tag {
                    CellTag::Value => val_buf.push_str(&text),
                    CellTag::Formula => formula_buf.push_str(&text),
                    CellTag::InlineText => inline_buf.push_str(&text),
                    CellTag::None => {}
                }
            }
            Ok(Event::GeneralRef(e)) if in_cell => {
                let target = match active_tag {
                    CellTag::Value => Some(&mut val_buf),
                    CellTag::Formula => Some(&mut formula_buf),
                    CellTag::InlineText => Some(&mut inline_buf),
                    CellTag::None => None,
                };
                if let Some(buf) = target {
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
            }
            Ok(Event::End(e)) => match local_name(e.name().as_ref()) {
                "v" | "f" | "t" => active_tag = CellTag::None,
                "c" if in_cell => {
                    in_cell = false;
                    active_tag = CellTag::None;
                    if cell_col < MAX_COLS_PER_ROW {
                        let formula = formula_buf.trim();
                        if !formula.is_empty() {
                            let normalized = if formula.starts_with('=') {
                                formula.to_owned()
                            } else {
                                format!("={formula}")
                            };
                            formulas.insert(cell_ref.clone(), normalized);
                        }
                        let parsed_val =
                            decode_cell_value(&cell_type, &val_buf, &inline_buf, shared_strings);
                        if !parsed_val.is_null() || !formula.is_empty() {
                            populated_cells = populated_cells.saturating_add(1);
                            if populated_cells > MAX_MATERIALIZED_CELLS_PER_SHEET
                                || populated_cells > *remaining_workbook_cells
                            {
                                return Err(format!(
                                    "XLSX workbook exceeds maximum materialized cell limit ({MAX_MATERIALIZED_CELLS_PER_WORKBOOK} cells)"
                                ));
                            }
                            let stored = if parsed_val.is_null() && !formula.is_empty() {
                                Value::String(
                                    formulas
                                        .get(&cell_ref)
                                        .cloned()
                                        .unwrap_or_else(|| format!("={formula}")),
                                )
                            } else {
                                parsed_val
                            };
                            grid.entry(cell_row).or_default().insert(cell_col, stored);
                            max_cols = max_cols.max(cell_col + 1);
                        }
                    }
                }
                "row" => {
                    current_row = current_row.saturating_add(1);
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(error) => return Err(format!("could not parse worksheet XML: {error}")),
            _ => {}
        }
    }

    let Some((&last_row, _)) = grid.iter().next_back() else {
        return Ok((Vec::new(), formulas, 0));
    };
    let row_count = last_row
        .checked_add(1)
        .ok_or_else(|| "worksheet row index overflow".to_owned())?;
    if row_count > MAX_ROWS_PER_SHEET {
        return Err(format!(
            "worksheet row count {row_count} exceeds maximum supported row limit ({MAX_ROWS_PER_SHEET})"
        ));
    }
    if row_count > *remaining_workbook_rows {
        return Err(format!(
            "XLSX workbook exceeds maximum cumulative row limit ({MAX_TOTAL_ROWS_PER_WORKBOOK} rows)"
        ));
    }
    let mut sheet_dense_cells = 0usize;
    for cols in grid.values() {
        let row_len = cols
            .keys()
            .next_back()
            .map_or(0, |c| c.saturating_add(1))
            .min(MAX_COLS_PER_ROW);
        sheet_dense_cells = sheet_dense_cells
            .checked_add(row_len)
            .ok_or_else(|| "worksheet materialized cell count overflow".to_owned())?;
        if sheet_dense_cells > MAX_MATERIALIZED_CELLS_PER_SHEET
            || sheet_dense_cells > *remaining_workbook_cells
        {
            return Err(format!(
                "XLSX workbook exceeds maximum materialized cell limit ({MAX_MATERIALIZED_CELLS_PER_WORKBOOK} cells)"
            ));
        }
    }
    *remaining_workbook_rows = remaining_workbook_rows.saturating_sub(row_count);
    *remaining_workbook_cells = remaining_workbook_cells.saturating_sub(sheet_dense_cells);
    let mut rows = Vec::new();
    rows.try_reserve_exact(row_count)
        .map_err(|_| "worksheet allocation exceeded available memory".to_owned())?;
    for row_idx in 0..=last_row {
        if let Some(cols) = grid.get(&row_idx) {
            let row_len = cols
                .keys()
                .next_back()
                .map_or(0, |c| c.saturating_add(1))
                .min(MAX_COLS_PER_ROW);
            let mut row = Vec::new();
            row.try_reserve_exact(row_len)
                .map_err(|_| "worksheet row allocation exceeded available memory".to_owned())?;
            row.resize(row_len, Value::Null);
            for (&col_idx, val) in cols {
                if let Some(slot) = row.get_mut(col_idx) {
                    *slot = val.clone();
                }
            }
            rows.push(row);
        } else {
            rows.push(Vec::new());
        }
    }
    Ok((rows, formulas, max_cols))
}

fn decode_cell_value(
    cell_type: &str,
    raw_value: &str,
    inline_text: &str,
    shared_strings: &[String],
) -> Value {
    match cell_type {
        "s" => raw_value
            .trim()
            .parse::<usize>()
            .ok()
            .and_then(|idx| shared_strings.get(idx))
            .map_or(Value::Null, |s| Value::String(s.clone())),
        "inlineStr" => Value::String(inline_text.to_owned()),
        "str" | "e" | "d" => {
            if raw_value.is_empty() {
                Value::Null
            } else {
                Value::String(raw_value.to_owned())
            }
        }
        "b" => Value::Bool(raw_value.trim() == "1" || raw_value.eq_ignore_ascii_case("true")),
        _ => {
            let trimmed = raw_value.trim();
            if trimmed.is_empty() {
                Value::Null
            } else if let Ok(int) = trimmed.parse::<i64>() {
                Value::Number(int.into())
            } else if let Ok(float) = trimmed.parse::<f64>() {
                serde_json::Number::from_f64(float)
                    .map(Value::Number)
                    .unwrap_or_else(|| Value::String(trimmed.to_owned()))
            } else {
                Value::String(trimmed.to_owned())
            }
        }
    }
}

pub fn write_xlsx(path: &Path, request: &XlsxWriteRequest) -> Result<XlsxWriteResult, String> {
    if request.sheets.is_empty() {
        return Err("XLSX write requires at least one sheet".into());
    }
    let mut final_sheets: Vec<WriteSheet> = Vec::new();
    if request.mode == XlsxWriteMode::Update && path.is_file() {
        let mut zip = ZipArchive::open(path)?;
        let existing = parse_all_sheets(&mut zip)?;
        for sheet in existing {
            final_sheets.push(parsed_to_write_sheet(sheet));
        }
    }

    for input in &request.sheets {
        let built = input_to_write_sheet(input)?;
        if request.mode == XlsxWriteMode::Update {
            if let Some(pos) = final_sheets
                .iter()
                .position(|s| s.name.eq_ignore_ascii_case(&built.name))
            {
                if let Some(slot) = final_sheets.get_mut(pos) {
                    *slot = built;
                }
                continue;
            }
        }
        if final_sheets
            .iter()
            .any(|s| s.name.eq_ignore_ascii_case(&built.name))
        {
            return Err(format!("duplicate sheet name '{}'", built.name));
        }
        final_sheets.push(built);
    }

    let mut infos = Vec::with_capacity(final_sheets.len());
    for (index, sheet) in final_sheets.iter().enumerate() {
        let cols = sheet.rows.iter().map(Vec::len).max().unwrap_or(0);
        infos.push(XlsxSheetInfo {
            name: sheet.name.clone(),
            index,
            rows: sheet.rows.len(),
            cols,
        });
    }

    let bytes = build_xlsx_bytes(&final_sheets, request.author.as_deref())?;
    sikemux_process::files::write_atomic(path, &bytes, false)
        .map_err(|error| format!("could not write {}: {error}", path.display()))?;

    Ok(XlsxWriteResult {
        path: path.to_string_lossy().into_owned(),
        format: "xlsx",
        bytes: bytes.len(),
        sheets: infos,
    })
}

fn parsed_to_write_sheet(sheet: ParsedSheet) -> WriteSheet {
    let mut rows = Vec::with_capacity(sheet.rows.len());
    for (row_idx, row) in sheet.rows.into_iter().enumerate() {
        let mut out_row = Vec::with_capacity(row.len());
        for (col_idx, value) in row.into_iter().enumerate() {
            let coord = format_cell_ref(row_idx, col_idx);
            let formula = sheet
                .formulas
                .get(&coord)
                .map(|f| f.trim_start_matches('=').to_owned());
            let clean_value =
                if formula.is_some() && value.as_str().is_some_and(|s| s.starts_with('=')) {
                    Value::Null
                } else {
                    value
                };
            out_row.push(WriteCell {
                value: clean_value,
                formula,
                bold: false,
                format: XlsxCellFormat::General,
                header: false,
            });
        }
        rows.push(out_row);
    }
    WriteSheet {
        name: sanitize_sheet_name(&sheet.name),
        rows,
        column_widths: Vec::new(),
        freeze_header: false,
    }
}

fn input_to_write_sheet(input: &XlsxSheetInput) -> Result<WriteSheet, String> {
    let name = sanitize_sheet_name(&input.name);
    if name.is_empty() {
        return Err("sheet name cannot be empty".into());
    }
    let has_headers = !input.headers.is_empty();
    let mut rows = Vec::with_capacity(input.rows.len() + usize::from(has_headers));
    if has_headers {
        rows.push(
            input
                .headers
                .iter()
                .map(|text| WriteCell {
                    value: Value::String(text.clone()),
                    formula: None,
                    bold: true,
                    format: XlsxCellFormat::Text,
                    header: true,
                })
                .collect(),
        );
    }
    for row in &input.rows {
        rows.push(row.iter().cloned().map(XlsxCellInput::into_cell).collect());
    }
    Ok(WriteSheet {
        name,
        rows,
        column_widths: input.column_widths.clone(),
        freeze_header: input.freeze_header.unwrap_or(has_headers),
    })
}

fn sanitize_sheet_name(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|c| match c {
            '\\' | '/' | '?' | '*' | '[' | ']' | ':' => '_',
            c if c.is_control() => ' ',
            other => other,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('\'');
    trimmed.chars().take(31).collect()
}

struct SharedStringTable {
    strings: Vec<String>,
    lookup: HashMap<String, usize>,
}

impl SharedStringTable {
    fn new() -> Self {
        Self {
            strings: Vec::new(),
            lookup: HashMap::new(),
        }
    }

    fn intern(&mut self, text: &str) -> usize {
        if let Some(&idx) = self.lookup.get(text) {
            return idx;
        }
        let idx = self.strings.len();
        self.strings.push(text.to_owned());
        self.lookup.insert(text.to_owned(), idx);
        idx
    }

    fn to_xml(&self) -> String {
        let mut xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="{}" uniqueCount="{}">"#,
            self.strings.len(),
            self.strings.len()
        );
        for s in &self.strings {
            let preserve = s.starts_with(' ') || s.ends_with(' ') || s.contains('\n');
            if preserve {
                xml.push_str("<si><t xml:space=\"preserve\">");
            } else {
                xml.push_str("<si><t>");
            }
            xml.push_str(&escape_xml(s));
            xml.push_str("</t></si>");
        }
        xml.push_str("</sst>");
        xml
    }
}

fn style_index_for(cell: &WriteCell) -> usize {
    if cell.header {
        return 1;
    }
    match (cell.bold, cell.format) {
        (false, XlsxCellFormat::General | XlsxCellFormat::Text) => 0,
        (true, XlsxCellFormat::General | XlsxCellFormat::Text) => 2,
        (false, XlsxCellFormat::Currency) => 3,
        (false, XlsxCellFormat::Percent) => 4,
        (false, XlsxCellFormat::Integer) => 5,
        (false, XlsxCellFormat::Decimal) => 6,
        (false, XlsxCellFormat::Date) => 7,
        (true, XlsxCellFormat::Currency) => 8,
        (true, XlsxCellFormat::Percent) => 9,
        (true, XlsxCellFormat::Integer) => 10,
        (true, XlsxCellFormat::Decimal) => 11,
        (true, XlsxCellFormat::Date) => 12,
    }
}

fn build_styles_xml() -> &'static str {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <numFmts count="3">
    <numFmt numFmtId="164" formatCode="$#,##0.00"/>
    <numFmt numFmtId="165" formatCode="0.0%"/>
    <numFmt numFmtId="166" formatCode="yyyy-mm-dd"/>
  </numFmts>
  <fonts count="2">
    <font><sz val="11"/><name val="Calibri"/></font>
    <font><b/><sz val="11"/><name val="Calibri"/></font>
  </fonts>
  <fills count="3">
    <fill><patternFill patternType="none"/></fill>
    <fill><patternFill patternType="gray125"/></fill>
    <fill><patternFill patternType="solid"><fgColor rgb="FFF1F5F9"/><bgColor indexed="64"/></patternFill></fill>
  </fills>
  <borders count="2">
    <border><left/><right/><top/><bottom/><diagonal/></border>
    <border><left/><right/><top/><bottom style="thin"><color rgb="FFCBD5E1"/></bottom><diagonal/></border>
  </borders>
  <cellStyleXfs count="1">
    <xf numFmtId="0" fontId="0" fillId="0" borderId="0"/>
  </cellStyleXfs>
  <cellXfs count="13">
    <xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/>
    <xf numFmtId="0" fontId="1" fillId="2" borderId="1" xfId="0" applyFont="1" applyFill="1" applyBorder="1"/>
    <xf numFmtId="0" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1"/>
    <xf numFmtId="164" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>
    <xf numFmtId="165" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>
    <xf numFmtId="3" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>
    <xf numFmtId="4" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>
    <xf numFmtId="166" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>
    <xf numFmtId="164" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1" applyNumberFormat="1"/>
    <xf numFmtId="165" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1" applyNumberFormat="1"/>
    <xf numFmtId="3" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1" applyNumberFormat="1"/>
    <xf numFmtId="4" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1" applyNumberFormat="1"/>
    <xf numFmtId="166" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1" applyNumberFormat="1"/>
  </cellXfs>
</styleSheet>"#
}

fn build_xlsx_bytes(sheets: &[WriteSheet], author: Option<&str>) -> Result<Vec<u8>, String> {
    let mut sst = SharedStringTable::new();
    let mut zip = ZipBuilder::new();

    let mut content_types = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>
  <Override PartName="/xl/sharedStrings.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml"/>
  <Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/>
  <Override PartName="/docProps/app.xml" ContentType="application/vnd.openxmlformats-officedocument.extended-properties+xml"/>"#,
    );
    let mut workbook_xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>"#,
    );
    let mut workbook_rels = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    );

    for (idx, sheet) in sheets.iter().enumerate() {
        let sheet_num = idx + 1;
        content_types.push_str(&format!(
            "\n  <Override PartName=\"/xl/worksheets/sheet{sheet_num}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>"
        ));
        workbook_xml.push_str(&format!(
            "\n    <sheet name=\"{}\" sheetId=\"{sheet_num}\" r:id=\"rId{sheet_num}\"/>",
            escape_xml(&sheet.name)
        ));
        workbook_rels.push_str(&format!(
            "\n  <Relationship Id=\"rId{sheet_num}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet{sheet_num}.xml\"/>"
        ));
        let sheet_xml = build_worksheet_xml(sheet, &mut sst);
        zip.add_entry(
            format!("xl/worksheets/sheet{sheet_num}.xml"),
            sheet_xml.into_bytes(),
        );
    }

    let styles_rid = sheets.len() + 1;
    let sst_rid = sheets.len() + 2;
    workbook_rels.push_str(&format!(
        "\n  <Relationship Id=\"rId{styles_rid}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>"
    ));
    workbook_rels.push_str(&format!(
        "\n  <Relationship Id=\"rId{sst_rid}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings\" Target=\"sharedStrings.xml\"/>"
    ));
    workbook_rels.push_str("\n</Relationships>");
    workbook_xml.push_str("\n  </sheets>\n</workbook>");
    content_types.push_str("\n</Types>");

    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties" Target="docProps/app.xml"/>
</Relationships>"#;

    let creator = escape_xml(author.unwrap_or("Sikemux"));
    let core_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/">
  <dc:creator>{creator}</dc:creator>
</cp:coreProperties>"#
    );
    let app_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties">
  <Application>Sikemux</Application>
</Properties>"#;

    zip.add_entry("[Content_Types].xml", content_types.into_bytes());
    zip.add_entry("_rels/.rels", root_rels.as_bytes().to_vec());
    zip.add_entry("docProps/core.xml", core_xml.into_bytes());
    zip.add_entry("docProps/app.xml", app_xml.as_bytes().to_vec());
    zip.add_entry("xl/workbook.xml", workbook_xml.into_bytes());
    zip.add_entry("xl/_rels/workbook.xml.rels", workbook_rels.into_bytes());
    zip.add_entry("xl/styles.xml", build_styles_xml().as_bytes().to_vec());
    zip.add_entry("xl/sharedStrings.xml", sst.to_xml().into_bytes());

    zip.finish_bytes()
}

fn build_worksheet_xml(sheet: &WriteSheet, sst: &mut SharedStringTable) -> String {
    let max_cols = sheet.rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">"#,
    );

    if !sheet.rows.is_empty() && max_cols > 0 {
        let last_ref = format_cell_ref(sheet.rows.len() - 1, max_cols - 1);
        xml.push_str(&format!("\n  <dimension ref=\"A1:{last_ref}\"/>"));
    }

    if sheet.freeze_header && !sheet.rows.is_empty() {
        xml.push_str(
            "\n  <sheetViews><sheetView workbookViewId=\"0\"><pane ySplit=\"1\" topLeftCell=\"A2\" activePane=\"bottomLeft\" state=\"frozen\"/></sheetView></sheetViews>",
        );
    } else {
        xml.push_str("\n  <sheetViews><sheetView workbookViewId=\"0\"/></sheetViews>");
    }

    if max_cols > 0 {
        let mut widths = vec![10.0_f64; max_cols];
        for row in &sheet.rows {
            for (col_idx, cell) in row.iter().enumerate() {
                if let Some(slot) = widths.get_mut(col_idx) {
                    let len = match &cell.value {
                        Value::String(s) => s.chars().count(),
                        Value::Number(n) => n.to_string().len() + 2,
                        Value::Bool(_) => 6,
                        _ => cell.formula.as_deref().map_or(0, str::len),
                    };
                    let desired = (len as f64 + 3.0).clamp(10.0, 48.0);
                    if desired > *slot {
                        *slot = desired;
                    }
                }
            }
        }
        for (col_idx, &override_w) in sheet.column_widths.iter().enumerate() {
            if let Some(slot) = widths.get_mut(col_idx) {
                if override_w.is_finite() && override_w > 0.0 {
                    *slot = override_w.clamp(4.0, 120.0);
                }
            }
        }
        xml.push_str("\n  <cols>");
        for (idx, w) in widths.into_iter().enumerate() {
            let col = idx + 1;
            xml.push_str(&format!(
                "<col min=\"{col}\" max=\"{col}\" width=\"{w:.1}\" customWidth=\"1\"/>"
            ));
        }
        xml.push_str("</cols>");
    }

    xml.push_str("\n  <sheetData>");
    for (row_idx, row) in sheet.rows.iter().enumerate() {
        let r = row_idx + 1;
        xml.push_str(&format!("\n    <row r=\"{r}\">"));
        for (col_idx, cell) in row.iter().enumerate() {
            let coord = format_cell_ref(row_idx, col_idx);
            let style = style_index_for(cell);
            let style_attr = if style > 0 {
                format!(" s=\"{style}\"")
            } else {
                String::new()
            };

            if let Some(formula) = cell.formula.as_deref() {
                let f_escaped = escape_xml(formula);
                match &cell.value {
                    Value::Number(n) => {
                        xml.push_str(&format!(
                            "<c r=\"{coord}\"{style_attr}><f>{f_escaped}</f><v>{n}</v></c>"
                        ));
                    }
                    Value::String(s) if !s.is_empty() => {
                        xml.push_str(&format!(
                            "<c r=\"{coord}\"{style_attr} t=\"str\"><f>{f_escaped}</f><v>{}</v></c>",
                            escape_xml(s)
                        ));
                    }
                    Value::Bool(b) => {
                        xml.push_str(&format!(
                            "<c r=\"{coord}\"{style_attr} t=\"b\"><f>{f_escaped}</f><v>{}</v></c>",
                            u8::from(*b)
                        ));
                    }
                    _ => {
                        xml.push_str(&format!(
                            "<c r=\"{coord}\"{style_attr}><f>{f_escaped}</f></c>"
                        ));
                    }
                }
                continue;
            }

            match &cell.value {
                Value::Null => {
                    if style > 0 {
                        xml.push_str(&format!("<c r=\"{coord}\"{style_attr}/>"));
                    }
                }
                Value::Bool(b) => {
                    xml.push_str(&format!(
                        "<c r=\"{coord}\"{style_attr} t=\"b\"><v>{}</v></c>",
                        u8::from(*b)
                    ));
                }
                Value::Number(n) => {
                    xml.push_str(&format!("<c r=\"{coord}\"{style_attr}><v>{n}</v></c>"));
                }
                Value::String(s) => {
                    let sst_idx = sst.intern(s);
                    xml.push_str(&format!(
                        "<c r=\"{coord}\"{style_attr} t=\"s\"><v>{sst_idx}</v></c>"
                    ));
                }
                other => {
                    let sst_idx = sst.intern(&other.to_string());
                    xml.push_str(&format!(
                        "<c r=\"{coord}\"{style_attr} t=\"s\"><v>{sst_idx}</v></c>"
                    ));
                }
            }
        }
        xml.push_str("</row>");
    }
    xml.push_str("\n  </sheetData>\n</worksheet>");
    xml
}

pub(crate) fn parse_cell_ref(coord: &str) -> Option<(usize, usize)> {
    let mut col: usize = 0;
    let mut saw_col = false;
    let mut digit_start = None;
    for (idx, b) in coord.bytes().enumerate() {
        if b.is_ascii_alphabetic() {
            if digit_start.is_some() {
                return None;
            }
            saw_col = true;
            let val = (b.to_ascii_uppercase() - b'A') as usize + 1;
            col = col.checked_mul(26)?.checked_add(val)?;
        } else if b.is_ascii_digit() {
            if digit_start.is_none() {
                digit_start = Some(idx);
            }
        } else {
            return None;
        }
    }
    if !saw_col {
        return None;
    }
    let digits = coord.get(digit_start?..)?;
    let row = digits.parse::<usize>().ok()?.checked_sub(1)?;
    let col = col.checked_sub(1)?;
    Some((row, col))
}

pub(crate) fn format_cell_ref(row: usize, col: usize) -> String {
    let mut letters = Vec::new();
    let mut n = col + 1;
    while n > 0 {
        let rem = (n - 1) % 26;
        letters.push((b'A' + rem as u8) as char);
        n = (n - 1) / 26;
    }
    letters.reverse();
    let col_str: String = letters.into_iter().collect();
    format!("{col_str}{}", row + 1)
}
