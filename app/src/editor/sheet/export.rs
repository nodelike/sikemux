//! A sheet written out for somewhere else: as a Markdown table, and as comma separated text.

use super::grid::{Grid, Row, RowKind};

/// The sheet as a Markdown table, its first row of cells as the table's header.
pub(super) fn markdown(grid: &Grid) -> String {
    let mut table = String::new();
    let mut cells = grid
        .rows()
        .filter(|row| matches!(row.kind, RowKind::Cells | RowKind::Names));
    let line = |table: &mut String, row: Row| {
        for column in 0..grid.columns {
            let text = grid.text_of(row, column).unwrap_or_default();
            let text = text.replace('|', "\\|").replace(['\r', '\n'], " ");
            *table += "| ";
            *table += text.trim();
            table.push(' ');
        }
        *table += "|\n";
    };
    let Some(first) = cells.next() else {
        return table;
    };
    line(&mut table, first);
    table += &"| --- ".repeat(grid.columns);
    table += "|\n";
    for row in cells {
        line(&mut table, row);
    }
    table
}

/// The sheet as comma separated text, a field quoted where it holds a comma, a quote or
/// a line break.
pub(super) fn csv(grid: &Grid) -> String {
    let mut text = String::new();
    for row in grid.rows() {
        if row.kind == RowKind::Comment {
            text += grid.comment(row);
        }
        let cells = match row.kind {
            RowKind::Cells | RowKind::Names => row.count as usize,
            RowKind::Comment | RowKind::Blank => 0,
        };
        for column in 0..cells {
            if column > 0 {
                text.push(',');
            }
            let field = grid.text_of(row, column).unwrap_or_default();
            if field.contains([',', '"', '\n', '\r']) {
                text.push('"');
                text += &field.replace('"', "\"\"");
                text.push('"');
            } else {
                text += &field;
            }
        }
        text.push('\n');
    }
    text
}
