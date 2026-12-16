//! Keeps a row aligned when terminals disagree on how many cells an emoji takes,
//! and flushes queued Kitty Graphics uploads right before placeholder cells draw.

use std::io::{self, Write};
use std::sync::{Arc, Mutex};

use ratatui::backend::{Backend, ClearType, WindowSize};
use ratatui::buffer::Cell;
use ratatui::layout::{Position, Size};

use crate::graphics::PLACEHOLDER;
use crate::text::grapheme_width;

/// Sends a wide grapheme made of several codepoints, such as "☁️", so the row comes out the same
/// whether the terminal gives it one cell or two. Also flushes any pending Kitty Graphics APC
/// uploads immediately before the cells that reference them.
pub struct WidthSafeBackend<B> {
    inner: B,
    preamble: Option<Arc<Mutex<Vec<u8>>>>,
}

impl<B> WidthSafeBackend<B> {
    pub fn new(inner: B) -> Self {
        Self {
            inner,
            preamble: None,
        }
    }

    pub fn with_preamble(inner: B, preamble: Arc<Mutex<Vec<u8>>>) -> Self {
        Self {
            inner,
            preamble: Some(preamble),
        }
    }
}

fn width_varies(cell: &Cell) -> bool {
    let symbol = cell.symbol();
    if symbol.starts_with(PLACEHOLDER) {
        return false;
    }
    symbol.chars().nth(1).is_some() && grapheme_width(symbol) > 1
}

impl<B: Backend + Write> Backend for WidthSafeBackend<B> {
    type Error = B::Error;

    fn draw<'a, I>(&mut self, content: I) -> Result<(), Self::Error>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        if let Some(preamble) = &self.preamble {
            let pending = preamble
                .lock()
                .ok()
                .map(|mut guard| std::mem::take(&mut *guard))
                .unwrap_or_default();
            if !pending.is_empty() {
                let _ = self.inner.write_all(&pending);
            }
        }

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
            return self.inner.draw(cells.into_iter());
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
        self.inner.draw(ordered.into_iter())
    }

    fn append_lines(&mut self, n: u16) -> Result<(), Self::Error> {
        self.inner.append_lines(n)
    }

    fn hide_cursor(&mut self) -> Result<(), Self::Error> {
        self.inner.hide_cursor()
    }

    fn show_cursor(&mut self) -> Result<(), Self::Error> {
        self.inner.show_cursor()
    }

    fn get_cursor_position(&mut self) -> Result<Position, Self::Error> {
        self.inner.get_cursor_position()
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> Result<(), Self::Error> {
        self.inner.set_cursor_position(position)
    }

    fn clear(&mut self) -> Result<(), Self::Error> {
        self.inner.clear()
    }

    fn clear_region(&mut self, clear_type: ClearType) -> Result<(), Self::Error> {
        self.inner.clear_region(clear_type)
    }

    fn size(&self) -> Result<Size, Self::Error> {
        self.inner.size()
    }

    fn window_size(&mut self) -> Result<WindowSize, Self::Error> {
        self.inner.window_size()
    }

    fn flush(&mut self) -> Result<(), Self::Error> {
        ratatui::backend::Backend::flush(&mut self.inner)
    }
}

impl<B: Write> Write for WidthSafeBackend<B> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.inner.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::CrosstermBackend;
    use ratatui::style::Color;

    #[test]
    fn placeholder_cells_bypass_wide_emoji_rewrite_and_flush_preamble_first() {
        let preamble = Arc::new(Mutex::new(b"\x1b_Ga=p,U=1,i=1,c=2,r=1,q=2;\x1b\\".to_vec()));
        let mut out: Vec<u8> = Vec::new();
        {
            let mut backend =
                WidthSafeBackend::with_preamble(CrosstermBackend::new(&mut out), preamble.clone());
            let mut c0 = Cell::new("\u{10EEEE}\u{0305}\u{0305}");
            c0.set_fg(Color::Rgb(0, 0, 1));
            let mut c1 = Cell::new("\u{10EEEE}\u{0305}\u{030D}");
            c1.set_fg(Color::Rgb(0, 0, 1));
            assert!(!width_varies(&c0));
            assert!(!width_varies(&c1));
            let res = backend.draw([(0, 0, &c0), (1, 0, &c1)].into_iter());
            assert!(res.is_ok());
        }
        let text = String::from_utf8_lossy(&out);
        let apc_pos = text.find("\x1b_Ga=p,U=1,i=1");
        let ph_pos = text.find('\u{10EEEE}');
        assert!(apc_pos.is_some());
        assert!(ph_pos.is_some());
        assert!(apc_pos < ph_pos);
        assert!(preamble.lock().map(|g| g.is_empty()).unwrap_or(false));
    }
}
