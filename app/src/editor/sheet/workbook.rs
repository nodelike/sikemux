//! A spreadsheet workbook's sheets, read with calamine: Excel's, OpenDocument's.

use std::fmt::Write as _;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::{Arc, Mutex};

use calamine::{
    open_workbook_auto, Data, HorizontalAlignment, Range, Reader, Sheets, Style, StyleRange,
};
use chrono::Timelike as _;

use super::format;
use super::grid::{Builder, Grid, Look, RowKind};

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
    let formulas = book.worksheet_formula(name).ok();
    let styles = book.worksheet_style(name).ok();
    Ok(grid(&range, formulas.as_ref(), styles.as_ref()))
}

/// A grid of one line saying `why`, for a sheet that cannot be shown.
pub(crate) fn note(why: String) -> Grid {
    let mut built = Builder::default();
    built.text = why;
    built.cell(0, built.text.len(), false);
    built.row(0, 0, RowKind::Comment);
    built.finish()
}

fn grid(
    range: &Range<Data>,
    formulas: Option<&Range<String>>,
    styles: Option<&StyleRange>,
) -> Grid {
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
        for (column, cell) in row.iter().take(last + 1).enumerate() {
            let place = (line, left + column as u32);
            let style = styles.and_then(|styles| styles.get(place));
            let start = built.text.len();
            write_cell(&mut built.text, cell, style);
            built.cell(start, built.text.len(), false);
            built.look(look(cell, style));
            match cell {
                Data::Float(number) => built.value(*number),
                Data::Int(number) => built.value(*number as f64),
                _ => {}
            }
            let formula = formulas.and_then(|formulas| formulas.get_value(place));
            if let Some(formula) = formula.filter(|formula| !formula.is_empty()) {
                built.formula(formula);
            }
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

/// How the sheet draws the cell: its weight, its rules and its side, and a number's own.
fn look(cell: &Data, style: Option<&Style>) -> Look {
    let mut look = Look::default();
    match cell {
        Data::Float(number) if *number < 0. => look = look.with(Look::NUMBER).with(Look::NEGATIVE),
        Data::Int(number) if *number < 0 => look = look.with(Look::NUMBER).with(Look::NEGATIVE),
        Data::Float(_) | Data::Int(_) | Data::DateTime(_) => look = look.with(Look::NUMBER),
        Data::Bool(_) => look = look.with(Look::CENTER),
        _ => {}
    }
    let Some(style) = style else {
        return look;
    };
    if let Some(font) = &style.font {
        if font.is_bold() {
            look = look.with(Look::BOLD);
        }
        if font.is_italic() {
            look = look.with(Look::ITALIC);
        }
    }
    if let Some(borders) = &style.borders {
        if borders.top.is_visible() {
            look = look.with(Look::RULE_ABOVE);
        }
        if borders.bottom.is_visible() {
            look = look.with(Look::RULE_BELOW);
        }
    }
    if (style.fill.as_ref()).is_some_and(|fill| {
        fill.is_visible() && fill.get_color().is_some_and(|colour| !colour.is_white())
    }) {
        look = look.with(Look::FILLED);
    }
    if let Some(alignment) = &style.alignment {
        look = match alignment.horizontal {
            HorizontalAlignment::Left => look.with(Look::LEFT),
            HorizontalAlignment::Center | HorizontalAlignment::CenterContinuous => {
                look.with(Look::CENTER)
            }
            HorizontalAlignment::Right => look.with(Look::RIGHT),
            _ => look,
        };
        look = look.indented(alignment.indent.unwrap_or(0));
    }
    look
}

/// Writes the cell as its sheet's format shows it, and without one as Excel does by
/// default: whole numbers without a point, dates as dates.
fn write_cell(text: &mut String, cell: &Data, style: Option<&Style>) {
    let code = style
        .and_then(|style| style.number_format.as_ref())
        .map(|format| format.format_code.as_str());
    let formatted = match (cell, code) {
        (Data::Float(number), Some(code)) => format::number(text, *number, code),
        (Data::Int(number), Some(code)) => format::number(text, *number as f64, code),
        (Data::DateTime(when), Some(code)) if !when.is_duration() => when
            .as_datetime()
            .is_some_and(|at| format::date(text, at, code)),
        _ => false,
    };
    if formatted {
        return;
    }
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
