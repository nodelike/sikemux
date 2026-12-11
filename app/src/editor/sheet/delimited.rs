//! Comma and tab separated text read as a grid. A quoted field keeps its delimiters and
//! line breaks, a line starting with `#` is a comment, and rows hold any number of fields.

use std::ops::Range;

use super::grid::{Builder, Grid, Row, RowKind};

/// How many lines a `.csv` file's delimiter is guessed from.
const GUESSED_LINES: usize = 20;

pub(crate) fn delimiter(extension: &str, text: &str) -> u8 {
    if matches!(extension, "tsv" | "tab") {
        return b'\t';
    }
    let (mut commas, mut semicolons, mut tabs) = (0usize, 0usize, 0usize);
    let (mut quoted, mut lines) = (false, 0);
    for &byte in text.as_bytes() {
        match byte {
            b'"' => quoted = !quoted,
            b'\n' if !quoted => {
                lines += 1;
                if lines == GUESSED_LINES {
                    break;
                }
            }
            b',' if !quoted => commas += 1,
            b';' if !quoted => semicolons += 1,
            b'\t' if !quoted => tabs += 1,
            _ => {}
        }
    }
    if semicolons > commas && semicolons >= tabs {
        b';'
    } else if tabs > commas {
        b'\t'
    } else {
        b','
    }
}

/// Reads `text` as a grid, keeping the rows of names `names` when given.
pub(crate) fn parse(text: String, delimiter: u8, names: Option<Vec<usize>>) -> Grid {
    let mut built = Builder::default();
    built.names = names;
    read(text.as_bytes(), delimiter, &mut built);
    built.text = text;
    let mut grid = built.finish();
    grid.delimiter = Some(delimiter);
    grid
}

/// A change to a delimited text: what lies over `range` now, and what to put there.
pub(crate) struct Edit {
    pub range: Range<usize>,
    pub was: String,
    pub with: String,
    /// How long the text the change was made against is.
    pub len: usize,
}

/// The change to the grid's text that makes the cell read `value`, adding fields to a row
/// too short to hold it; none when nothing changes or the grid isn't delimited text.
pub(crate) fn edit(grid: &Grid, row: Row, column: usize, value: &str) -> Option<Edit> {
    let delimiter = grid.delimiter?;
    if !matches!(row.kind, RowKind::Cells | RowKind::Names) {
        return None;
    }
    if grid.text_of(row, column).unwrap_or_default() == value {
        return None;
    }
    let field = field(value, delimiter, column == 0, row.count <= 1);
    let (range, with) = match grid.field(row, column) {
        Some(range) => (range, field),
        None if value.is_empty() => return None,
        None => {
            let end = grid.field(row, (row.count as usize).checked_sub(1)?)?.end;
            let missing = column + 1 - row.count as usize;
            let delimiters = char::from(delimiter).to_string().repeat(missing);
            (end..end, delimiters + &field)
        }
    };
    let was = grid.raw(range.clone())?.to_owned();
    let len = grid.text_len();
    (was != with).then_some(Edit {
        range,
        was,
        with,
        len,
    })
}

/// The value written as a field, quoted as RFC 4180 has it when it holds the delimiter, a
/// quote or a line break. A row's first field is quoted too when it would make the row read
/// as a comment, and a row's only field when it would leave the line blank.
fn field(value: &str, delimiter: u8, first: bool, alone: bool) -> String {
    let needs_quotes = value
        .bytes()
        .any(|byte| byte == delimiter || matches!(byte, b'"' | b'\n' | b'\r'))
        || (first && value.trim_start().starts_with('#'))
        || (alone && value.trim().is_empty());
    if needs_quotes {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}

fn read(bytes: &[u8], delimiter: u8, built: &mut Builder) {
    let mut at = if bytes.starts_with(b"\xEF\xBB\xBF") {
        3
    } else {
        0
    };
    let mut line = 0u32;
    while at < bytes.len() {
        let line_end = find(bytes, at, b'\n').unwrap_or(bytes.len());
        let content_end = without_return(bytes, at, line_end);
        let content = bytes.get(at..content_end).unwrap_or_default();
        match content.iter().find(|byte| !byte.is_ascii_whitespace()) {
            None => built.row(line, at, RowKind::Blank),
            Some(b'#') => {
                built.cell(at, content_end, false);
                built.row(line, at, RowKind::Comment);
            }
            Some(_) => {
                let (next, lines) = fields(bytes, at, delimiter, built);
                built.row(line, at, RowKind::Cells);
                line += lines;
                at = next;
                continue;
            }
        }
        line += 1;
        at = line_end + 1;
    }
}

/// Reads the fields of the row starting at `at`, and returns where the next row starts and
/// how many lines this one took.
fn fields(bytes: &[u8], mut at: usize, delimiter: u8, built: &mut Builder) -> (usize, u32) {
    let len = bytes.len();
    let mut lines = 1;
    loop {
        if bytes.get(at) == Some(&b'"') {
            let start = at + 1;
            let mut doubled = false;
            let mut from = start;
            let end = loop {
                match find(bytes, from, b'"') {
                    None => break len,
                    Some(quote) if bytes.get(quote + 1) == Some(&b'"') => {
                        doubled = true;
                        from = quote + 2;
                    }
                    Some(quote) => break quote,
                }
            };
            let quoted = bytes.get(start..end).unwrap_or_default();
            lines += quoted.iter().filter(|&&byte| byte == b'\n').count() as u32;
            built.cell(start, end, doubled);
            at = field_end(bytes, (end + 1).min(len), delimiter);
        } else {
            let end = field_end(bytes, at, delimiter);
            let cell_end = if bytes.get(end) == Some(&delimiter) {
                end
            } else {
                without_return(bytes, at, end)
            };
            built.cell(at, cell_end, false);
            at = end;
        }
        match bytes.get(at) {
            Some(&byte) if byte == delimiter => at += 1,
            Some(_) => return (at + 1, lines),
            None => return (at, lines),
        }
    }
}

/// Where the field starting at `from` ends: at the next delimiter or line break.
fn field_end(bytes: &[u8], from: usize, delimiter: u8) -> usize {
    (bytes.get(from..).unwrap_or_default().iter())
        .position(|&byte| byte == delimiter || byte == b'\n')
        .map_or(bytes.len(), |ix| ix + from)
}

/// Where the text from `start` to `end` ends once a Windows line ending's `\r` is left off.
fn without_return(bytes: &[u8], start: usize, end: usize) -> usize {
    if end > start && bytes.get(end - 1) == Some(&b'\r') {
        end - 1
    } else {
        end
    }
}

fn find(bytes: &[u8], from: usize, needle: u8) -> Option<usize> {
    (bytes.get(from..)?.iter())
        .position(|&byte| byte == needle)
        .map(|ix| ix + from)
}
