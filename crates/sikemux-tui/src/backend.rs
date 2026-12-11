//! Keeps a row aligned when terminals disagree on how many cells an emoji takes.

use std::io::{self, Write};

use ratatui::backend::{Backend, ClearType, WindowSize};
use ratatui::buffer::Cell;
use ratatui::layout::{Position, Size};

use crate::text::grapheme_width;

/// Sends a wide grapheme made of several codepoints, such as "☁️", so the row comes out the same
/// whether the terminal gives it one cell or two.
pub struct WidthSafeBackend<B>(B);

impl<B> WidthSafeBackend<B> {
    pub fn new(inner: B) -> Self {
        Self(inner)
    }
}

fn width_varies(cell: &Cell) -> bool {
    let symbol = cell.symbol();
    symbol.chars().nth(1).is_some() && grapheme_width(symbol) > 1
}

impl<B: Backend> Backend for WidthSafeBackend<B> {
    type Error = B::Error;

    fn draw<'a, I>(&mut self, content: I) -> Result<(), Self::Error>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        let cells: Vec<(u16, u16, &Cell)> = content.collect();
        let fills: Vec<Cell> = cells
            .iter()
            .filter(|(_, _, cell)| width_varies(cell))
            .map(|(_, _, cell)| {
                let mut fill = Cell::new(" ");
                fill.set_bg(cell.bg);
                fill
            })
            .collect();
        if fills.is_empty() {
            return self.0.draw(cells.into_iter());
        }

        // Sending the covered cells first makes the inner backend move the cursor before and
        // after the grapheme. Ratatui's own blank for a covered cell comes with no cursor move
        // and lands one cell late where the emoji took two, so it is dropped.
        let mut fills = fills.iter();
        let mut covered = None;
        let mut ordered = Vec::with_capacity(cells.len().saturating_add(fills.len()));
        for (x, y, cell) in cells {
            if covered.is_some_and(|(row, end)| row == y && x < end) {
                continue;
            }
            covered = None;
            if width_varies(cell) {
                if let Some(fill) = fills.next() {
                    let width = u16::try_from(grapheme_width(cell.symbol())).unwrap_or(u16::MAX);
                    let end = x.saturating_add(width);
                    ordered.extend((x.saturating_add(1)..end).map(|tail| (tail, y, fill)));
                    covered = Some((y, end));
                }
            }
            ordered.push((x, y, cell));
        }
        self.0.draw(ordered.into_iter())
    }

    fn append_lines(&mut self, n: u16) -> Result<(), Self::Error> {
        self.0.append_lines(n)
    }

    fn hide_cursor(&mut self) -> Result<(), Self::Error> {
        self.0.hide_cursor()
    }

    fn show_cursor(&mut self) -> Result<(), Self::Error> {
        self.0.show_cursor()
    }

    fn get_cursor_position(&mut self) -> Result<Position, Self::Error> {
        self.0.get_cursor_position()
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> Result<(), Self::Error> {
        self.0.set_cursor_position(position)
    }

    fn clear(&mut self) -> Result<(), Self::Error> {
        self.0.clear()
    }

    fn clear_region(&mut self, clear_type: ClearType) -> Result<(), Self::Error> {
        self.0.clear_region(clear_type)
    }

    fn size(&self) -> Result<Size, Self::Error> {
        self.0.size()
    }

    fn window_size(&mut self) -> Result<WindowSize, Self::Error> {
        self.0.window_size()
    }

    fn flush(&mut self) -> Result<(), Self::Error> {
        self.0.flush()
    }
}

impl<B: Write> Write for WidthSafeBackend<B> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}
