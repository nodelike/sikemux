//! A spreadsheet workbook's sheets, read with calamine: Excel's, OpenDocument's.

use std::fmt::Write as _;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::{Arc, Mutex};

use calamine::{open_workbook_auto, Data, Range, Reader, Sheets};
use chrono::Timelike as _;

use super::grid::{Builder, Grid, RowKind};

/// The most cells of a sheet the table holds; rows past them are left out.
const MOST_CELLS: usize = 2_000_000;

/// An open workbook, kept so that showing another of its sheets doesn't read it again.
pub(crate) type Workbook = Arc<Mutex<Sheets<BufReader<File>>>>;

pub(crate) struct Opened {
    pub book: Workbook,
    pub names: Vec<String>,
    /// Which sheet is shown, counted from 0.
    pub shown: usize,
    pub grid: Grid,
}

/// Opens the workbook at `path` on its sheet `shown`, or its first when it has fewer.
pub(crate) fn open(path: &Path, shown: usize) -> Result<Opened, String> {
    let book = open_workbook_auto(path).map_err(|error| error.to_string())?;
    let names = book.sheet_names();
    let shown = if shown < names.len() { shown } else { 0 };
    let book = Arc::new(Mutex::new(book));
    let grid = match names.get(shown) {
        Some(name) => sheet(&book, name)?,
        None => Grid::default(),
    };
    Ok(Opened {
        book,
        names,
        shown,
        grid,
    })
}

pub(crate) fn sheet(book: &Workbook, name: &str) -> Result<Grid, String> {
    let mut book = book.lock().map_err(|error| error.to_string())?;
    let range = book
        .worksheet_range(name)
        .map_err(|error| error.to_string())?;
    Ok(grid(&range))
}

/// A grid of one line saying `why`, for a sheet that cannot be shown.
pub(crate) fn note(why: String) -> Grid {
    let mut built = Builder::default();
    built.text = why;
    built.cell(0, built.text.len(), false);
    built.row(0, 0, RowKind::Comment);
    built.finish()
}

fn grid(range: &Range<Data>) -> Grid {
    let (top, left) = range.start().unwrap_or((0, 0));
    let width = range.width().max(1);
    let kept = MOST_CELLS / width;
    let mut built = Builder::default();
    for (ix, row) in range.rows().take(kept).enumerate() {
        let line = top + ix as u32;
        let at = built.text.len();
        let Some(last) = row.iter().rposition(|cell| *cell != Data::Empty) else {
            built.row(line, at, RowKind::Blank);
            continue;
        };
        for cell in row.iter().take(last + 1) {
            let start = built.text.len();
            write_cell(&mut built.text, cell);
            built.cell(start, built.text.len(), false);
        }
        built.row(line, at, RowKind::Cells);
    }
    if range.height() > kept {
        let at = built.text.len();
        built.text += &t!("Only the first {count} rows are shown.", count = kept);
        built.cell(at, built.text.len(), false);
        built.row(top + kept as u32, at, RowKind::Comment);
    }
    let mut grid = built.finish();
    grid.first_column = left as usize;
    grid
}

/// Writes the cell as Excel shows it by default: whole numbers without a point, dates
/// as dates.
fn write_cell(text: &mut String, cell: &Data) {
    let _ = match cell {
        Data::Float(number) if number.fract() == 0. && number.abs() < 1e15 => {
            write!(text, "{}", *number as i64)
        }
        Data::Bool(true) => write!(text, "TRUE"),
        Data::Bool(false) => write!(text, "FALSE"),
        Data::DateTime(when) if when.is_duration() => match when.as_duration() {
            Some(span) => {
                let sign = if span.num_seconds() < 0 { "-" } else { "" };
                let seconds = span.num_seconds().unsigned_abs();
                write!(
                    text,
                    "{sign}{}:{:02}:{:02}",
                    seconds / 3600,
                    seconds / 60 % 60,
                    seconds % 60
                )
            }
            None => write!(text, "{when}"),
        },
        Data::DateTime(when) => match when.as_datetime() {
            Some(at) if at.time() == chrono::NaiveTime::MIN => {
                write!(text, "{}", at.format("%Y-%m-%d"))
            }
            Some(at) if at.time().second() == 0 => write!(text, "{}", at.format("%Y-%m-%d %H:%M")),
            Some(at) => write!(text, "{}", at.format("%Y-%m-%d %H:%M:%S")),
            None => write!(text, "{when}"),
        },
        cell => write!(text, "{cell}"),
    };
}
