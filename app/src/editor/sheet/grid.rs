//! A table's cells as ranges of one text, with what drawing it needs: how wide each
//! column reads, which columns hold numbers, and which rows name the columns below them.

use std::borrow::Cow;
use std::ops::Range;

/// How many rows of each section the column widths and number columns are judged from.
const SAMPLED_ROWS: usize = 500;
/// The most characters a column is made wide enough for.
const WIDEST_CHARS: u32 = 40;
/// The most characters a cell draws; copying it still takes all of them.
const DRAWN_CHARS: usize = 400;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum RowKind {
    Cells,
    /// The names of the columns of the rows that follow it.
    Names,
    /// A line starting with `#`, kept whole.
    Comment,
    Blank,
}

#[derive(Clone, Copy)]
pub(crate) struct Row {
    /// The line the row starts on, counted from 0.
    pub line: u32,
    /// Where the row starts in the text.
    at: u32,
    first: u32,
    pub count: u32,
    pub kind: RowKind,
    /// Which block of rows it belongs to; each row of names starts a new one.
    section: u32,
}

#[derive(Clone, Copy)]
struct Span {
    start: u32,
    end: u32,
    /// Whether the cell was quoted and holds `""` for each quote in it.
    doubled_quotes: bool,
    look: Look,
}

/// How a workbook draws a cell beyond its text.
#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) struct Look(u16);

impl Look {
    pub const BOLD: Look = Look(1);
    pub const ITALIC: Look = Look(1 << 1);
    /// A rule over the cell, as over a total.
    pub const RULE_ABOVE: Look = Look(1 << 2);
    pub const RULE_BELOW: Look = Look(1 << 3);
    /// A number or a date, drawn at the right in digits of one width.
    pub const NUMBER: Look = Look(1 << 4);
    pub const NEGATIVE: Look = Look(1 << 5);
    pub const LEFT: Look = Look(1 << 6);
    pub const CENTER: Look = Look(1 << 7);
    pub const RIGHT: Look = Look(1 << 8);
    /// Filled with a colour of the workbook's, drawn as a raised band.
    pub const FILLED: Look = Look(1 << 9);
    const INDENT_SHIFT: u16 = 12;

    pub fn has(self, look: Look) -> bool {
        self.0 & look.0 != 0
    }

    pub fn with(self, look: Look) -> Look {
        Look(self.0 | look.0)
    }

    /// Set in from the left by so many of the workbook's steps, at most 15.
    pub fn indented(self, steps: u8) -> Look {
        Look(self.0 | (u16::from(steps.min(15)) << Self::INDENT_SHIFT))
    }

    pub fn indent(self) -> u16 {
        self.0 >> Self::INDENT_SHIFT
    }
}

#[derive(Default)]
pub(crate) struct Grid {
    text: String,
    spans: Vec<Span>,
    rows: Vec<Row>,
    pub columns: usize,
    /// The letter of the first column, counted from 0, for a sheet whose cells start
    /// further right.
    pub first_column: usize,
    /// For each column, how many characters it is made wide enough for.
    pub widths: Vec<u32>,
    /// For each section, which columns hold numbers.
    numeric: Vec<Vec<bool>>,
    /// Whether the first row names every column, and so is drawn as the table's header.
    pub named: bool,
    /// What separates the fields of the text the grid was read from; a workbook's sheet has none.
    pub delimiter: Option<u8>,
    /// The numbers a workbook's cells hold, each with which cell it is, in the cells' order.
    values: Vec<(u32, f64)>,
    /// What a workbook's cells are worked out from, each with which cell it is, in the cells' order.
    formulas: Vec<(u32, Box<str>)>,
}

#[derive(Default)]
pub(crate) struct Builder {
    pub text: String,
    /// The rows that name the columns below them, kept from an earlier reading of the text
    /// so that editing a cell doesn't change which rows are headers.
    pub names: Option<Vec<usize>>,
    spans: Vec<Span>,
    rows: Vec<Row>,
    first_of_row: u32,
    values: Vec<(u32, f64)>,
    formulas: Vec<(u32, Box<str>)>,
}

impl Builder {
    pub fn cell(&mut self, start: usize, end: usize, doubled_quotes: bool) {
        self.spans.push(Span {
            start: start as u32,
            end: end as u32,
            doubled_quotes,
            look: Look::default(),
        });
    }

    /// Draws the cell just added as the workbook does.
    pub fn look(&mut self, look: Look) {
        if let Some(span) = self.spans.last_mut() {
            span.look = look;
        }
    }

    /// Keeps the number the cell just added holds, which its text may round.
    pub fn value(&mut self, value: f64) {
        if let Some(last) = self.spans.len().checked_sub(1) {
            self.values.push((last as u32, value));
        }
    }

    /// Keeps what the cell just added is worked out from.
    pub fn formula(&mut self, formula: &str) {
        if let Some(last) = self.spans.len().checked_sub(1) {
            self.formulas.push((last as u32, formula.into()));
        }
    }

    /// Ends a row holding the cells added since the last one.
    pub fn row(&mut self, line: u32, at: usize, kind: RowKind) {
        let count = self.spans.len() as u32 - self.first_of_row;
        self.rows.push(Row {
            line,
            at: at as u32,
            first: self.first_of_row,
            count,
            kind,
            section: 0,
        });
        self.first_of_row = self.spans.len() as u32;
    }

    pub fn finish(self) -> Grid {
        let mut grid = Grid {
            text: self.text,
            spans: self.spans,
            rows: self.rows,
            values: self.values,
            formulas: self.formulas,
            ..Grid::default()
        };
        grid.columns = (grid.rows.iter())
            .filter(|row| row.kind == RowKind::Cells)
            .map(|row| row.count as usize)
            .max()
            .unwrap_or(0);
        let names: Vec<usize> = match self.names {
            Some(names) => (names.into_iter())
                .filter(|&ix| {
                    grid.rows
                        .get(ix)
                        .is_some_and(|row| row.kind == RowKind::Cells)
                })
                .collect(),
            None => (0..grid.rows.len())
                .filter(|&ix| grid.names_columns(ix))
                .collect(),
        };
        for &ix in &names {
            if let Some(row) = grid.rows.get_mut(ix) {
                row.kind = RowKind::Names;
            }
        }
        grid.named = names == [0];
        let mut section = 0;
        for row in &mut grid.rows {
            if row.kind == RowKind::Names {
                section += 1;
            }
            row.section = section;
        }
        grid.judge_columns();
        grid
    }
}

impl Grid {
    /// Every row of the sheet, with the one drawn as the table's header.
    pub fn rows_len(&self) -> usize {
        self.rows.len()
    }

    pub fn rows(&self) -> impl Iterator<Item = Row> + '_ {
        self.rows.iter().copied()
    }

    /// The rows the table draws under its header.
    pub fn body_len(&self) -> usize {
        self.rows.len() - usize::from(self.named)
    }

    pub fn row(&self, body_ix: usize) -> Option<Row> {
        self.rows.get(body_ix + usize::from(self.named)).copied()
    }

    /// The name the first row gives the column, when it names them.
    pub fn name(&self, column: usize) -> Option<Cow<'_, str>> {
        let first = self.rows.first().filter(|_| self.named)?;
        self.text_of(*first, column)
    }

    /// The cell's whole text, with a quoted cell's doubled quotes made single.
    pub fn text_of(&self, row: Row, column: usize) -> Option<Cow<'_, str>> {
        let span = self.span(row, column)?;
        let text = self.slice(span);
        Some(if span.doubled_quotes {
            Cow::Owned(text.replace("\"\"", "\""))
        } else {
            Cow::Borrowed(text)
        })
    }

    /// The cell as one line to draw: line breaks shown as ⏎ and long text cut short.
    pub fn drawn(&self, row: Row, column: usize) -> Option<String> {
        let text = self.text_of(row, column)?;
        if text.is_empty() {
            return None;
        }
        let mut drawn = String::with_capacity(text.len().min(DRAWN_CHARS + 4));
        for (ix, character) in text.chars().enumerate() {
            if ix == DRAWN_CHARS {
                drawn.push('…');
                break;
            }
            match character {
                '\r' => {}
                '\n' => drawn.push('⏎'),
                '\t' => drawn.push(' '),
                character => drawn.push(character),
            }
        }
        Some(drawn)
    }

    /// Whether the cell is drawn as a number: a workbook's own numbers, and in a text file
    /// the columns that hold numbers in the row's section.
    pub fn numeric(&self, row: Row, column: usize) -> bool {
        if self.delimiter.is_none() {
            return self.look(row, column).has(Look::NUMBER);
        }
        (self.numeric.get(row.section as usize))
            .and_then(|section| section.get(column))
            .is_some_and(|&numeric| numeric)
    }

    pub fn look(&self, row: Row, column: usize) -> Look {
        self.span(row, column)
            .map_or(Look::default(), |span| span.look)
    }

    /// The number the cell holds: a workbook's own, or the one a text file's cell reads as.
    pub fn value(&self, row: Row, column: usize) -> Option<f64> {
        if self.delimiter.is_some() {
            return number(&self.text_of(row, column)?);
        }
        let cell = self.cell_ix(row, column)?;
        let found = self.values.binary_search_by_key(&cell, |(cell, _)| *cell);
        Some(self.values.get(found.ok()?)?.1)
    }

    /// What a workbook's cell is worked out from, without its leading `=`.
    pub fn formula(&self, row: Row, column: usize) -> Option<&str> {
        let cell = self.cell_ix(row, column)?;
        let found = self.formulas.binary_search_by_key(&cell, |(cell, _)| *cell);
        Some(&*self.formulas.get(found.ok()?)?.1)
    }

    /// The cells under the header whose text holds `query`, whatever its case, each as its
    /// row and column, in reading order.
    pub fn find(&self, query: &str) -> Vec<(u32, u32)> {
        let query = query.to_lowercase();
        let mut found = Vec::new();
        if query.is_empty() {
            return found;
        }
        for body_ix in 0..self.body_len() {
            let Some(row) = self.row(body_ix) else {
                continue;
            };
            if !matches!(row.kind, RowKind::Cells | RowKind::Names) {
                continue;
            }
            for column in 0..row.count as usize {
                let holds = self
                    .text_of(row, column)
                    .is_some_and(|text| holds(&text, &query));
                if holds {
                    found.push((body_ix as u32, column as u32));
                }
            }
        }
        found
    }

    /// Whether the header's column holds numbers in the rows it names.
    pub fn header_numeric(&self, column: usize) -> bool {
        self.named
            && self
                .rows
                .first()
                .is_some_and(|&row| self.numeric(row, column))
    }

    pub fn comment(&self, row: Row) -> &str {
        self.span(row, 0).map_or("", |span| self.slice(span))
    }

    /// The line and character a cell's text starts at in the file, both counted from 0.
    pub fn place(&self, row: Row, column: usize) -> (u32, Option<u32>) {
        let Some(span) = self.span(row, column) else {
            return (row.line, None);
        };
        let before = (self.text)
            .get(row.at as usize..span.start as usize)
            .unwrap_or_default();
        let breaks = before.matches('\n').count() as u32;
        let line = before.rsplit('\n').next().unwrap_or_default();
        let column = line.chars().count() as u32;
        (row.line + breaks, Some(column))
    }

    /// The row's cells joined by tabs, as a spreadsheet pastes them.
    pub fn row_as_tsv(&self, row: Row) -> String {
        if row.kind == RowKind::Comment {
            return self.comment(row).to_owned();
        }
        (0..row.count as usize)
            .map(|column| self.text_of(row, column).unwrap_or_default())
            .collect::<Vec<_>>()
            .join("\t")
    }

    /// Where the cell's field lies in the text, with its quotes when it has them.
    pub fn field(&self, row: Row, column: usize) -> Option<Range<usize>> {
        let span = self.span(row, column)?;
        let (start, end) = (span.start as usize, span.end as usize);
        let bytes = self.text.as_bytes();
        let quoted = start > row.at as usize && bytes.get(start - 1) == Some(&b'"');
        if !quoted {
            return Some(start..end);
        }
        Some(start - 1..end + usize::from(bytes.get(end) == Some(&b'"')))
    }

    pub fn raw(&self, range: Range<usize>) -> Option<&str> {
        self.text.get(range)
    }

    pub fn text_len(&self) -> usize {
        self.text.len()
    }

    pub fn names(&self) -> Vec<usize> {
        (self.rows.iter().enumerate())
            .filter(|(_, row)| row.kind == RowKind::Names)
            .map(|(ix, _)| ix)
            .collect()
    }

    fn cell_ix(&self, row: Row, column: usize) -> Option<u32> {
        (column < row.count as usize).then(|| row.first + column as u32)
    }

    fn span(&self, row: Row, column: usize) -> Option<Span> {
        self.spans.get(self.cell_ix(row, column)? as usize).copied()
    }

    fn slice(&self, span: Span) -> &str {
        self.text
            .get(span.start as usize..span.end as usize)
            .unwrap_or_default()
    }

    /// Whether the row at `ix` starts a block of rows and names its columns: words only,
    /// over a row that holds a number.
    fn names_columns(&self, ix: usize) -> bool {
        let (Some(&row), Some(next)) = (self.rows.get(ix), self.rows.get(ix + 1)) else {
            return false;
        };
        let above = ix.checked_sub(1).and_then(|above| self.rows.get(above));
        let starts_block =
            above.is_none_or(|above| matches!(above.kind, RowKind::Comment | RowKind::Blank));
        if !starts_block || row.kind != RowKind::Cells || next.kind != RowKind::Cells {
            return false;
        }
        let cells = |row: Row| (0..row.count as usize).filter_map(move |c| self.text_of(row, c));
        let words = cells(row).filter(|cell| !cell.trim().is_empty()).count();
        words >= 2
            && !cells(row).any(|cell| is_number(&cell))
            && cells(*next).any(|cell| is_number(&cell))
    }

    fn judge_columns(&mut self) {
        let sections = self.rows.last().map_or(0, |row| row.section as usize + 1);
        let mut widest = vec![0u32; self.columns];
        let mut sampled = vec![0usize; sections];
        let mut tallies = vec![vec![(0usize, 0usize); self.columns]; sections];
        for row in &self.rows {
            let section = row.section as usize;
            let (Some(sampled), Some(tally)) = (sampled.get_mut(section), tallies.get_mut(section))
            else {
                continue;
            };
            if !matches!(row.kind, RowKind::Cells | RowKind::Names) || *sampled == SAMPLED_ROWS {
                continue;
            }
            *sampled += 1;
            let columns = widest.iter_mut().zip(tally.iter_mut()).enumerate();
            for (column, (widest, (filled, numbers))) in columns.take(row.count as usize) {
                let Some(text) = self.text_of(*row, column) else {
                    continue;
                };
                let chars = text.chars().take(WIDEST_CHARS as usize).count() as u32;
                *widest = (*widest).max(chars);
                if row.kind == RowKind::Cells && !text.trim().is_empty() {
                    *filled += 1;
                    *numbers += usize::from(is_number(&text));
                }
            }
        }
        self.widths = widest;
        self.numeric = (tallies.into_iter())
            .map(|tally| {
                (tally.into_iter())
                    .map(|(filled, numbers)| filled > 0 && numbers * 10 >= filled * 8)
                    .collect()
            })
            .collect();
    }
}

/// Whether a cell reads as a number: an amount, a percentage or a price.
fn is_number(text: &str) -> bool {
    number(text).is_some()
}

/// The number a cell reads as, without its sign of money or per cent.
fn number(text: &str) -> Option<f64> {
    let text = text.trim();
    let text = text.strip_suffix('%').unwrap_or(text);
    let text = text.trim_start_matches(['$', '€', '£', '¥']);
    if !text.bytes().any(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if let Ok(number) = text.parse() {
        return Some(number);
    }
    text.contains(',')
        .then(|| text.replace(',', ""))
        .and_then(|plain| plain.parse().ok())
}

/// Whether `text` holds `query`, which is in lower case, whatever the text's case.
fn holds(text: &str, query: &str) -> bool {
    if text.is_ascii() {
        let (text, query) = (text.as_bytes(), query.as_bytes());
        return text
            .windows(query.len())
            .any(|window| window.eq_ignore_ascii_case(query));
    }
    text.to_lowercase().contains(query)
}
