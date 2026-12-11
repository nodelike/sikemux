#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration test helpers"
)]

mod support;

use std::cell::RefCell;
use std::io::{self, Write};
use std::rc::Rc;

use ratatui::backend::CrosstermBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::{Terminal, TerminalOptions, Viewport};
use sikemux_tui::backend::WidthSafeBackend;
use sikemux_tui::text::display_width;
use sikemux_tui::ui;
use support::{chat_with_emoji_bubble, scroll};
use unicode_width::UnicodeWidthChar;

const COLS: u16 = 160;
const ROWS: u16 = 48;

/// How many cells the terminal gives an emoji written as a narrow symbol plus U+FE0F, such as
/// "☁️". Ghostty, kitty and WezTerm give two; Alacritty and VS Code's terminal give one.
#[derive(Clone, Copy, Debug, PartialEq)]
enum EmojiCells {
    One,
    Two,
}

#[derive(Clone)]
struct Shown {
    symbol: String,
    bg: Color,
    wide: bool,
}

/// A terminal that knows only what a frame sends: cursor moves, colours and text.
struct Screen {
    cells: Vec<Shown>,
    x: usize,
    y: usize,
    bg: Color,
    last: Option<usize>,
    emoji: EmojiCells,
}

impl Screen {
    fn new(emoji: EmojiCells) -> Self {
        let blank = Shown {
            symbol: " ".into(),
            bg: Color::Reset,
            wide: false,
        };
        Self {
            cells: vec![blank; COLS as usize * ROWS as usize],
            x: 0,
            y: 0,
            bg: Color::Reset,
            last: None,
            emoji,
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        let text = std::str::from_utf8(bytes).expect("utf8");
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            if c != '\u{1b}' {
                self.print(c);
                continue;
            }
            assert_eq!(chars.next(), Some('['), "only CSI sequences are sent");
            let mut params = String::new();
            let end = loop {
                match chars.next().expect("sequence ends") {
                    end @ '\u{40}'..='\u{7e}' => break end,
                    param => params.push(param),
                }
            };
            match end {
                'H' => self.move_to(&params),
                'm' => self.colour(&params),
                _ => {}
            }
        }
    }

    fn move_to(&mut self, params: &str) {
        let mut at = params.split(';').map(|n| n.parse::<usize>().unwrap_or(1));
        self.y = at.next().unwrap_or(1) - 1;
        self.x = at.next().unwrap_or(1) - 1;
        self.last = None;
    }

    fn colour(&mut self, params: &str) {
        let mut codes = params.split(';');
        while let Some(code) = codes.next() {
            match code {
                "" | "0" | "49" => self.bg = Color::Reset,
                "38" | "48" | "58" => {
                    let mut number =
                        || codes.next().and_then(|n| n.parse::<u8>().ok()).unwrap_or(0);
                    let colour = match number() {
                        2 => Color::Rgb(number(), number(), number()),
                        _ => Color::Indexed(number()),
                    };
                    if code == "48" {
                        self.bg = colour;
                    }
                }
                _ => {}
            }
        }
    }

    fn print(&mut self, c: char) {
        if c == '\u{fe0f}' {
            let Some(at) = self.last else { return };
            self.cells[at].symbol.push(c);
            if self.emoji == EmojiCells::Two && !self.cells[at].wide {
                self.cells[at].wide = true;
                self.put_tail(at + 1);
                self.x += 1;
            }
            return;
        }
        let width = c.width().unwrap_or(0);
        if width == 0 {
            if let Some(at) = self.last {
                self.cells[at].symbol.push(c);
            }
            return;
        }
        if self.x + width > COLS as usize {
            return;
        }
        let at = self.y * COLS as usize + self.x;
        self.overwrite(at);
        self.cells[at] = Shown {
            symbol: c.to_string(),
            bg: self.bg,
            wide: width == 2,
        };
        if width == 2 {
            self.put_tail(at + 1);
        }
        self.x += width;
        self.last = Some(at);
    }

    /// Writing over half of a wide character blanks its other half, as terminals do.
    fn overwrite(&mut self, at: usize) {
        if self.cells[at].symbol.is_empty() && at > 0 {
            self.cells[at - 1].symbol = " ".into();
            self.cells[at - 1].wide = false;
        }
        if self.cells[at].wide {
            if let Some(tail) = self.cells.get_mut(at + 1) {
                tail.symbol = " ".into();
            }
        }
    }

    fn put_tail(&mut self, at: usize) {
        self.overwrite(at);
        self.cells[at] = Shown {
            symbol: String::new(),
            bg: self.cells[at - 1].bg,
            wide: false,
        };
    }

    /// Every place where the screen differs from what was drawn into `frame`.
    fn differences(&self, frame: &Buffer) -> Vec<String> {
        let mut found = Vec::new();
        for y in 0..ROWS {
            let mut x = 0;
            while x < COLS {
                let drawn = &frame[(x, y)];
                let width = display_width(drawn.symbol()).max(1);
                let at = y as usize * COLS as usize + x as usize;
                let shown = &self.cells[at];
                let ground_matches = self.cells[at..at + width]
                    .iter()
                    .all(|cell| cell.bg == drawn.bg);
                if shown.symbol != drawn.symbol() || !ground_matches {
                    found.push(format!(
                        "({x},{y}) drew {:?} on {:?}, the screen has {:?} on {:?}",
                        drawn.symbol(),
                        drawn.bg,
                        shown.symbol,
                        shown.bg
                    ));
                }
                x += width as u16;
            }
        }
        found
    }
}

#[derive(Clone, Default)]
struct Sent(Rc<RefCell<Vec<u8>>>);

impl Write for Sent {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn scrolled_frames_match_the_screen(emoji: EmojiCells) {
    let sent = Sent::default();
    let mut terminal = Terminal::with_options(
        WidthSafeBackend::new(CrosstermBackend::new(sent.clone())),
        TerminalOptions {
            viewport: Viewport::Fixed(Rect::new(0, 0, COLS, ROWS)),
        },
    )
    .expect("terminal");
    let mut screen = Screen::new(emoji);
    let mut state = chat_with_emoji_bubble();

    let steps = std::iter::once(0)
        .chain(std::iter::repeat_n(-3, 30))
        .chain(std::iter::repeat_n(3, 30))
        .chain(std::iter::repeat_n(-1, 40))
        .chain(std::iter::repeat_n(2, 20));
    let mut cloud_frames = 0;
    for (frame, delta) in steps.enumerate() {
        scroll(&mut state, delta);
        let drawn = terminal
            .draw(|f| ui::draw(f, &mut state))
            .expect("draw")
            .buffer
            .clone();
        screen.feed(&std::mem::take(&mut *sent.0.borrow_mut()));
        if drawn.content.iter().any(|cell| cell.symbol() == "☁️") {
            cloud_frames += 1;
        }
        let differences = screen.differences(&drawn);
        assert!(
            differences.is_empty(),
            "frame {frame} (scrolled {delta}): {} cells differ, first: {:#?}",
            differences.len(),
            differences.iter().take(8).collect::<Vec<_>>()
        );
    }
    assert!(
        cloud_frames > 20,
        "the bubble was on screen in only {cloud_frames} frames"
    );
}

#[test]
fn scrolling_an_emoji_bubble_leaves_nothing_behind_where_emoji_take_two_cells() {
    scrolled_frames_match_the_screen(EmojiCells::Two);
}

#[test]
fn scrolling_an_emoji_bubble_leaves_nothing_behind_where_emoji_take_one_cell() {
    scrolled_frames_match_the_screen(EmojiCells::One);
}
