//! A spreadsheet workbook's sheets, read with calamine: Excel's, OpenDocument's.

use std::fmt::Write as _;
use std::path::Path;

use calamine::{open_workbook_auto, Data, Range, Reader};

use super::grid::{Builder, Grid, RowKind};

pub(crate) struct Opened {
    pub names: Vec<String>,
    /// Which sheet is shown, counted from 0.
    pub shown: usize,
    pub grid: Grid,
}

/// Opens the workbook at `path` on its sheet `shown`, or its first when it has fewer.
pub(crate) fn open(path: &Path, shown: usize) -> Result<Opened, String> {
    let mut book = open_workbook_auto(path).map_err(|error| error.to_string())?;
    let names = book.sheet_names();
    let shown = if shown < names.len() { shown } else { 0 };
    let grid = match names.get(shown) {
        Some(name) => grid(
            &book
                .worksheet_range(name)
                .map_err(|error| error.to_string())?,
        ),
        None => Grid::default(),
    };
    Ok(Opened { names, shown, grid })
}

/// The cells of the sheet `name`, or none when it cannot be read.
pub(crate) fn sheet(path: &Path, name: &str) -> Grid {
    open_workbook_auto(path)
        .ok()
        .and_then(|mut book| book.worksheet_range(name).ok())
        .map_or_else(Grid::default, |range| grid(&range))
}

fn grid(range: &Range<Data>) -> Grid {
    let (top, left) = range.start().unwrap_or((0, 0));
    let mut built = Builder::default();
    for (ix, row) in range.rows().enumerate() {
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
                let seconds = span.num_seconds();
                write!(
                    text,
                    "{}:{:02}:{:02}",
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
            Some(at) => write!(text, "{}", at.format("%Y-%m-%d %H:%M")),
            None => write!(text, "{when}"),
        },
        cell => write!(text, "{cell}"),
    };
}
