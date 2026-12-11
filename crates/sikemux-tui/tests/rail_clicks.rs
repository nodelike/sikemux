#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration test helpers"
)]

use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;
use sikemux_tui::app::handle_mouse;
use sikemux_tui::demo::demo_state;
use sikemux_tui::store::{AppState, FocusPane, NarrowTab, RightTab};
use sikemux_tui::ui;
use tokio::sync::mpsc;

/// Tall enough for a blank line between every row, then each step down to a list that scrolls,
/// then the medium and narrow layouts.
const SIZES: [(u16, u16); 9] = [
    (217, 62),
    (160, 48),
    (160, 28),
    (160, 24),
    (160, 20),
    (160, 14),
    (100, 36),
    (60, 28),
    (60, 14),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum List {
    Left,
    Agents,
    Files,
}

impl List {
    /// What the demo draws on each row, in row order.
    fn labels(self) -> &'static [&'static str] {
        match self {
            Self::Left => &[
                "HOSTS",
                "This host",
                "Mac Studio",
                "gpu-runner-01",
                "MacBook Air",
                "PROJECTS",
                "sikemux",
                "Agents",
                "Changes",
                "Asks",
                "sikemux-front",
                "benchnode",
            ],
            Self::Agents => &[
                "@Chief",
                "Sikemux TUI",
                "Process GitHub",
                "Release notes",
                "Mobile Story Deck",
                "Story Deck Round 2",
                "Audit local_peer",
                "Compare terminal",
            ],
            Self::Files => &["terminal.rs", "local_peer.rs", "text.rs", "transcript.rs"],
        }
    }

    fn selected(self, state: &AppState) -> usize {
        match self {
            Self::Left => state.left_selected,
            Self::Agents => state.agent_selected,
            Self::Files => state.file_selected,
        }
    }

    fn hits(self, state: &AppState) -> (Rect, &[Option<usize>]) {
        let rects = &state.ui_rects;
        match self {
            Self::Left => (rects.left_rail, &rects.left_row_indices),
            Self::Agents => (rects.agents_list_area, &rects.agents_row_indices),
            Self::Files => (rects.files_list_area, &rects.files_row_indices),
        }
    }
}

/// The demo drawn at one size with `list` on screen, and the text of each line of that list.
fn drawn(list: List, (cols, rows): (u16, u16), selected: Option<usize>) -> (AppState, Vec<String>) {
    let mut state = demo_state();
    match list {
        List::Left => {
            state.narrow_tab = NarrowTab::Projects;
            state.focus = FocusPane::LeftRail;
            state.left_selected = selected.unwrap_or(state.left_selected);
        }
        List::Agents => {
            state.narrow_tab = NarrowTab::Agents;
            state.right_tab = RightTab::Agents;
            state.focus = FocusPane::RightRail;
            state.agent_selected = selected.unwrap_or(state.agent_selected);
        }
        List::Files => {
            state.narrow_tab = NarrowTab::Files;
            state.right_tab = RightTab::Files;
            state.focus = FocusPane::RightRail;
            state.file_selected = selected.unwrap_or(state.file_selected);
        }
    }
    let mut terminal = Terminal::new(TestBackend::new(cols, rows)).expect("test terminal");
    terminal
        .draw(|frame| ui::draw(frame, &mut state))
        .expect("draw");
    let buffer = terminal.backend().buffer();
    let (area, _) = list.hits(&state);
    let lines = (area.top()..area.bottom())
        .map(|y| {
            (area.left()..area.right())
                .filter_map(|x| buffer.cell((x, y)))
                .map(|cell| cell.symbol())
                .collect()
        })
        .collect();
    (state, lines)
}

/// The row whose label `line` shows. The longest label wins, so "sikemux-front" is not "sikemux".
fn row_named(line: &str, labels: &[&str]) -> Option<usize> {
    (0..labels.len())
        .filter(|row| line.contains(labels[*row]))
        .max_by_key(|row| labels[*row].len())
}

fn click(state: &mut AppState, column: u16, row: u16) {
    let (actions, _replies) = mpsc::unbounded_channel();
    let press = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    };
    handle_mouse(state, press, &actions);
}

fn every_list_and_size() -> impl Iterator<Item = (List, (u16, u16))> {
    [List::Left, List::Agents, List::Files]
        .into_iter()
        .flat_map(|list| SIZES.map(|size| (list, size)))
}

#[test]
fn a_line_is_clickable_exactly_when_it_shows_a_row() {
    for (list, size) in every_list_and_size() {
        for selected in 0..list.labels().len() {
            let (state, lines) = drawn(list, size, Some(selected));
            let (_, rows) = list.hits(&state);
            assert!(!lines.is_empty(), "{list:?} is not drawn at {size:?}");
            for (y, line) in lines.iter().enumerate() {
                assert_eq!(
                    rows.get(y).copied().flatten(),
                    row_named(line, list.labels()),
                    "{list:?} at {size:?}, row {selected} chosen, line {y}: {line:?}"
                );
            }
            assert!(
                rows.contains(&Some(selected)),
                "{list:?} at {size:?} scrolled its chosen row {selected} off screen"
            );
        }
    }
}

#[test]
fn a_click_chooses_the_row_under_it_and_a_blank_line_chooses_nothing() {
    for (list, size) in every_list_and_size() {
        let (state, lines) = drawn(list, size, None);
        let (area, _) = list.hits(&state);
        for y in 0..lines.len() {
            for column in [area.left(), area.right() - 1] {
                let (mut state, _) = drawn(list, size, None);
                let before = list.selected(&state);
                let left_rows = state.left_rows();
                let (_, rows) = list.hits(&state);
                let under = rows.get(y).copied().flatten();
                click(&mut state, column, area.top() + y as u16);
                let wanted = under.unwrap_or(before);
                let at = format!("{list:?} at {size:?}, line {y}, column {column}");
                if list == List::Left {
                    assert_eq!(
                        state.left_rows().get(state.left_selected),
                        left_rows.get(wanted),
                        "{at}"
                    );
                } else {
                    assert_eq!(list.selected(&state), wanted, "{at}");
                }
            }
        }
    }
}

#[test]
fn a_tall_terminal_shows_every_row_with_room_between() {
    for list in [List::Left, List::Agents, List::Files] {
        for size in [(217, 62), (160, 48)] {
            let (state, _) = drawn(list, size, None);
            let (_, rows) = list.hits(&state);
            let shown: Vec<usize> = rows.iter().flatten().copied().collect();
            assert_eq!(
                shown,
                (0..list.labels().len()).collect::<Vec<_>>(),
                "{list:?} at {size:?}"
            );
            let touching = rows
                .windows(2)
                .filter(|pair| pair[0].is_some() && pair[1].is_some())
                .count();
            assert_eq!(touching, 0, "{list:?} at {size:?}");
        }
    }
}
