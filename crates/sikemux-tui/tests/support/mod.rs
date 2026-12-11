#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    dead_code,
    reason = "test and capture helpers"
)]

use std::num::NonZeroU16;

use ratatui::backend::{Backend, CrosstermBackend, TestBackend};
use ratatui::Terminal;
use sikemux_tui::backend::WidthSafeBackend;
use sikemux_tui::demo::demo_state;
use sikemux_tui::store::AppState;
use sikemux_tui::ui;

/// The demo chat with the person's first message swapped for three lines holding emoji that
/// terminals size differently.
pub fn chat_with_emoji_bubble() -> AppState {
    let mut state = demo_state();
    let chat = state.active_chat_mut().expect("demo chat");
    let row = chat.view.rows.first_mut().expect("first message");
    let mut span = row.spans.swap_remove(1);
    span.text = "Deploy went fine ☁️ on the first try.\nNow make the terminal app just as calm ⚠️ and keep it readable.\nThanks ❤️".into();
    row.spans = vec![span];
    chat.bump();
    state
}

/// Scrolls the transcript by `delta` rows, as the wheel and the arrow keys do.
pub fn scroll(state: &mut AppState, delta: isize) {
    let heights = state.last_transcript_heights.clone();
    let viewport = state.last_transcript_viewport;
    state
        .active_chat_mut()
        .expect("demo chat")
        .scroll_by(delta, &heights, viewport);
}

/// Draws `state`, writes every cell as the ANSI bytes a real terminal would be sent, and reads
/// them back with `vt100`, so what is checked is what a terminal shows.
pub fn render_via_vt100(state: &mut AppState, cols: u16, rows: u16) -> vt100::Parser {
    let mut terminal = Terminal::new(TestBackend::new(cols, rows)).expect("test terminal");
    terminal.draw(|frame| ui::draw(frame, state)).expect("draw");
    let buffer = terminal.backend().buffer().clone();

    let mut ansi_bytes: Vec<u8> = Vec::with_capacity(32 * 1024);
    {
        let mut out = WidthSafeBackend::new(CrosstermBackend::new(&mut ansi_bytes));
        let mut cells = Vec::with_capacity((cols as usize) * (rows as usize));
        for y in 0..rows {
            let mut x = 0u16;
            while x < cols {
                if let Some(cell) = buffer.cell((x, y)) {
                    let w = sikemux_tui::text::display_width(cell.symbol()).max(1) as u16;
                    cells.push((x, y, cell));
                    x = x.saturating_add(w);
                } else {
                    x = x.saturating_add(1);
                }
            }
        }
        out.draw(cells.into_iter()).expect("crossterm ansi encode");
        out.flush().expect("flush");
    }
    let mut parser = vt100::Parser::new(
        NonZeroU16::new(rows).unwrap(),
        NonZeroU16::new(cols).unwrap(),
        0,
    );
    parser.process(&ansi_bytes);
    parser
}

pub fn screen_text(parser: &vt100::Parser) -> String {
    let screen = parser.screen();
    let (rows, cols) = screen.size();
    let (rows, cols) = (rows.get(), cols.get());
    let mut out = String::new();
    for r in 0..rows {
        let mut line = String::new();
        for c in 0..cols {
            if let Some(cell) = screen.cell(r, c) {
                if cell.is_wide_continuation() {
                    continue;
                }
                let txt = cell.contents();
                if txt.is_empty() {
                    line.push(' ');
                } else {
                    line.push_str(txt);
                }
            }
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

/// The screen as a grid of cells with their colours, for `scripts/tui-shots.py` to draw.
pub fn grid_json(name: &str, parser: &vt100::Parser) -> serde_json::Value {
    let screen = parser.screen();
    let (rows, cols) = screen.size();
    let (rows, cols) = (rows.get(), cols.get());
    let mut grid_rows = Vec::with_capacity(rows as usize);
    for r in 0..rows {
        let mut cells = Vec::with_capacity(cols as usize);
        for c in 0..cols {
            if let Some(cell) = screen.cell(r, c) {
                cells.push(serde_json::json!({
                    "s": cell.contents(),
                    "w": cell.is_wide(),
                    "wc": cell.is_wide_continuation(),
                    "fg": color_to_rgb(cell.fgcolor()),
                    "bg": color_to_rgb(cell.bgcolor()),
                    "b": cell.bold(),
                    "i": cell.italic(),
                    "u": cell.underline(),
                    "d": cell.dim(),
                }));
            }
        }
        grid_rows.push(cells);
    }
    serde_json::json!({
        "name": name,
        "cols": cols,
        "rows": rows,
        "grid": grid_rows,
    })
}

fn color_to_rgb(color: vt100::Color) -> Option<[u8; 3]> {
    match color {
        vt100::Color::Rgb(r, g, b) => Some([r, g, b]),
        _ => None,
    }
}
