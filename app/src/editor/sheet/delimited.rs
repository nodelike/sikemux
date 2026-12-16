//! Comma and tab separated text read as a grid. A quoted field keeps its delimiters and
//! line breaks, a line starting with `#` is a comment, and rows hold any number of fields.

use std::ops::Range;

use super::grid::{Builder, Grid, Row, RowKind};

/// How many lines a `.csv` file's delimiter is guessed from.
const GUESSED_LINES: usize = 20;

/// The delimiter of a `.csv` file: of commas, tabs and semicolons, the one most of its first
/// rows hold the same number of, so that decimal commas in a semicolon file don't win.
pub(crate) fn delimiter(extension: &str, text: &str) -> u8 {
    const CANDIDATES: [u8; 3] = *b",\t;";
    if matches!(extension, "tsv" | "tab") {
        return b'\t';
    }
    let bytes = text
        .as_bytes()
        .strip_prefix(b"\xEF\xBB\xBF")
        .unwrap_or(text.as_bytes());
    let mut rows: Vec<[usize; 3]> = Vec::new();
    let mut counts = [0usize; 3];
    let (mut quoted, mut at_field_start, mut comment, mut first) = (false, true, false, None);
    let mut i = 0;
    while i <= bytes.len() {
        let byte = bytes.get(i).copied().unwrap_or(b'\n');
        i += 1;
        if byte == b'\n' && !quoted {
            if !comment && first.is_some() {
                rows.push(counts);
                if rows.len() == GUESSED_LINES {
                    break;
                }
            }
            (counts, at_field_start, comment, first) = ([0; 3], true, false, None);
            continue;
        }
        if comment {
            continue;
        }
        if quoted {
            if byte == b'"' {
                if bytes.get(i) == Some(&b'"') {
                    i += 1;
                } else {
                    quoted = false;
                }
            }
            continue;
        }
        if first.is_none() && (byte == b'\t' || !byte.is_ascii_whitespace()) {
            first = Some(byte);
            if byte == b'#' {
                comment = true;
                continue;
            }
        }
        if byte == b'"' && at_field_start {
            quoted = true;
            at_field_start = false;
        } else if let Some(ix) = CANDIDATES.iter().position(|&candidate| candidate == byte) {
            if let Some(count) = counts.get_mut(ix) {
                *count += 1;
            }
            at_field_start = true;
        } else if byte != b'\r' {
            at_field_start = false;
        }
    }
    let mut best = (b',', (0, 0));
    for (ix, &candidate) in CANDIDATES.iter().enumerate() {
        let mut seen: Vec<(usize, usize)> = Vec::new();
        for row in &rows {
            let count = row.get(ix).copied().unwrap_or(0);
            match seen.iter_mut().find(|(seen, _)| *seen == count) {
                Some((_, times)) => *times += 1,
                None => seen.push((count, 1)),
            }
        }
        let steadiest = (seen.into_iter())
            .filter(|(count, _)| *count > 0)
            .map(|(count, times)| (times, count))
            .max()
            .unwrap_or((0, 0));
        if steadiest > best.1 {
            best = (candidate, steadiest);
        }
    }
    best.0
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
        let first =
            (content.iter()).find(|&&byte| byte == delimiter || !byte.is_ascii_whitespace());
        match first {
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
