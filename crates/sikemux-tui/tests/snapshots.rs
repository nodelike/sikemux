#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration test helpers"
)]

mod support;

use ratatui::backend::TestBackend;
use ratatui::Terminal;
use sikemux_tui::demo::demo_state;
use sikemux_tui::store::{FocusPane, NarrowTab, RightTab};
use sikemux_tui::ui;
use support::{render_via_vt100, screen_text};

#[test]
fn snapshot_wide_160x48() {
    let mut state = demo_state();
    state.right_tab = RightTab::Agents;
    state.focus = FocusPane::Composer;
    let parser = render_via_vt100(&mut state, 160, 48);
    let text = screen_text(&parser);
    assert!(text.contains("HOSTS"));
    assert!(text.contains("This host"));
    assert!(text.contains("PROJECTS"));
    assert!(text.contains("AGENTS (3)"));
    assert!(text.contains("FILES (4)"));
    assert!(text.contains("All projects 4"));
    assert!(text.contains("@Chief"));
    assert!(text.contains("Chief of staff"));
    assert!(text.contains("Sikemux TUI"));
    assert!(text.contains("@CLI"));
    assert!(text.contains("PINNED"));
    assert!(text.contains("RECENT"));
    assert!(text.contains("39m"));
    assert!(text.contains("Confirm trusting signed sikemux-tui"));
    insta::assert_snapshot!("wide_160x48", text);
}

#[test]
fn snapshot_medium_100x36() {
    let mut state = demo_state();
    state.right_tab = RightTab::Agents;
    state.focus = FocusPane::Composer;
    let parser = render_via_vt100(&mut state, 100, 36);
    let text = screen_text(&parser);
    assert!(text.contains("AGENTS (3)"));
    assert!(text.contains("FILES (4)"));
    assert!(text.contains("Sikemux TUI"));
    assert!(text.contains("fn tui_identity"));
    insta::assert_snapshot!("medium_100x36", text);
}

#[test]
fn snapshot_narrow_60x28_chat() {
    let mut state = demo_state();
    state.narrow_tab = NarrowTab::Chat;
    state.focus = FocusPane::Composer;
    let parser = render_via_vt100(&mut state, 60, 28);
    let text = screen_text(&parser);
    assert!(text.contains("1 Projects"));
    assert!(text.contains("2 Chat"));
    assert!(text.contains("3 Agents"));
    assert!(text.contains("4 Files"));
    insta::assert_snapshot!("narrow_60x28_chat", text);
}

#[test]
fn snapshot_narrow_60x28_projects() {
    let mut state = demo_state();
    state.narrow_tab = NarrowTab::Projects;
    state.focus = FocusPane::LeftRail;
    let parser = render_via_vt100(&mut state, 60, 28);
    let text = screen_text(&parser);
    assert!(text.contains("HOSTS"));
    assert!(text.contains("PROJECTS"));
    assert!(text.contains("Changes"));
    insta::assert_snapshot!("narrow_60x28_projects", text);
}

#[test]
fn snapshot_wide_160x48_files_and_composer_pills() {
    let mut state = demo_state();
    state.right_tab = RightTab::Files;
    state.focus = FocusPane::Composer;
    let big_paste = (1..=14)
        .map(|i| format!("log line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    state.composer.insert_text("review ");
    state.composer.insert_paste(&big_paste);
    state.composer.insert_text(" with @ch");
    let parser = render_via_vt100(&mut state, 160, 48);
    let text = screen_text(&parser);
    assert!(text.contains("[Pasted 14 lines]"));
    assert!(text.contains("@Chief"));
    assert!(text.contains("HOSTS"));
    assert!(text.contains("Mac Studio"));
    assert!(text.contains("main ↑2 · 4 changed"));
    insta::assert_snapshot!("wide_160x48_files_pills", text);
}

#[test]
fn testbackend_resize_sequence_preserves_anchor_without_panic() {
    let mut state = demo_state();
    for (w, h) in [(160u16, 48u16), (100, 36), (60, 28), (40, 16), (160, 48)] {
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        terminal
            .draw(|frame| ui::draw(frame, &mut state))
            .expect("draw");
    }
}
