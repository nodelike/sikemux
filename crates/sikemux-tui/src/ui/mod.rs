//! Top-level 3-width Aura Noir shell renderer mirroring the Mac GUI:
//! - Wide (`>= 130`): Left Workspace Rail (`HOSTS` + `PROJECTS` tree) | Center Chat | Right `AGENTS | FILES` Rail.
//! - Medium (`85..129`): Center Chat + switchable side rail (Right `AGENTS | FILES` default, or Left Workspace Rail when focused).
//! - Narrow (`< 85`): Top tab strip (`1 Projects · 2 Chat · 3 Agents · 4 Files`).

pub mod agents;
pub mod asks;
pub mod composer;
pub mod files;
pub mod overlays;
pub mod rail;
pub(crate) mod rhythm;
pub mod transcript;

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use sikemux_view::inbox::AgentShown;

use crate::graphics::{BrandMark, Slot};
use crate::store::{
    AppState, ConnectionState, FocusPane, LayoutTier, NarrowTab, RightTab, UiRects,
};
use crate::text::{clear_clipped_wide_cells, display_width, truncate_ellipsis};
use crate::theme::TuiTheme;

/// The widest the chat's reading column gets, as the Mac app caps its own.
const READING_COLS: u16 = 98;
/// How far the transcript's text sits inside the column: the composer's border hangs just
/// outside the text, as the Mac app's composer is a little wider than its rows.
pub(crate) const TEXT_INSET: u16 = 2;

/// The centered column the transcript, the ask dock and the composer share.
pub(crate) fn reading_column(area: Rect) -> Rect {
    let width = area.width.saturating_sub(2).min(READING_COLS);
    Rect {
        x: area.x.saturating_add(area.width.saturating_sub(width) / 2),
        width,
        ..area
    }
}

/// Key hints, most useful first, as many whole ones as fit in `budget` cells.
pub(crate) fn hint_spans(
    hints: &[(&str, &str)],
    budget: usize,
    t: &TuiTheme,
) -> Vec<Span<'static>> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut used = 0usize;
    for (key, what) in hints {
        let separator = if spans.is_empty() { 0 } else { 3 };
        let width = display_width(key) + 1 + display_width(what);
        if used + separator + width > budget {
            break;
        }
        if separator > 0 {
            spans.push(Span::styled(" · ", t.hairline()));
        }
        spans.push(Span::styled((*key).to_owned(), t.secondary()));
        spans.push(Span::styled(format!(" {what}"), t.muted()));
        used += separator + width;
    }
    spans
}

/// A brand's mark for `slot` on `ground`: its picture where the terminal draws pictures, else
/// its glyph. In a row the two take the same three cells, so the row lays out alike.
pub(crate) fn brand_mark(
    state: &AppState,
    mark: BrandMark,
    slot: Slot,
    ground: Style,
) -> Span<'static> {
    let t = &state.theme;
    let bg = ground.bg.unwrap_or(Color::Reset);
    (state.graphics.brand_span(mark, t.dark, slot, bg)).unwrap_or_else(|| {
        let glyph = mark.glyph();
        let text = match slot {
            Slot::Row => format!(" {glyph} "),
            Slot::Line => format!("{glyph} "),
        };
        Span::styled(text, ground.fg(t.mark_ink(mark)))
    })
}

/// An agent's mark as every list draws it: Sikemux's for the chief, the face it wears, else
/// its harness's.
pub(crate) fn agent_mark(
    state: &AppState,
    agent: &AgentShown,
    slot: Slot,
    ground: Style,
) -> Span<'static> {
    let t = &state.theme;
    let bg = ground.bg.unwrap_or(Color::Reset);
    let face = state.agent_face(agent);
    (state.graphics.agent_span(agent, face, t.dark, slot, bg)).unwrap_or_else(|| {
        let mark = match agent.chief {
            true => BrandMark::Sikemux,
            false => BrandMark::from_provider(&agent.cli),
        };
        brand_mark(state, mark, slot, ground)
    })
}

/// The mark of the agent `id` when it is one this place lists, else that of its harness `cli`.
pub(crate) fn mark_of(state: &AppState, id: &str, cli: &str, slot: Slot) -> Span<'static> {
    match state.agent_shown(id) {
        Some(agent) => agent_mark(state, agent, slot, Style::default()),
        None => brand_mark(state, BrandMark::from_provider(cli), slot, Style::default()),
    }
}

fn spans_width(spans: &[Span<'_>]) -> usize {
    spans
        .iter()
        .map(|span| display_width(span.content.as_ref()))
        .sum()
}

/// Draws the entire TUI frame and updates interactive layout rects and transcript row heights.
pub fn draw(frame: &mut Frame<'_>, state: &mut AppState) {
    let area = frame.area();
    state.last_size = (area.width, area.height);
    state.ui_rects = UiRects::default();
    if area.width < 20 || area.height < 8 {
        let msg = Paragraph::new("Terminal too small (need >= 20x8)");
        frame.render_widget(msg, area);
        return;
    }

    let tier = LayoutTier::of_width(area.width);
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(4),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(area);

    let (Some(&top_bar), Some(&top_rule), Some(&body), Some(&bot_rule), Some(&footer)) = (
        outer.first(),
        outer.get(1),
        outer.get(2),
        outer.get(3),
        outer.get(4),
    ) else {
        return;
    };

    render_top_bar(frame, top_bar, state, tier);
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "─".repeat(top_rule.width as usize),
            state.theme.hairline(),
        ))),
        top_rule,
    );

    match tier {
        LayoutTier::Wide => render_wide_body(frame, body, state),
        LayoutTier::Medium => render_medium_body(frame, body, state),
        LayoutTier::Narrow => render_narrow_body(frame, body, state),
    }

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "─".repeat(bot_rule.width as usize),
            state.theme.hairline(),
        ))),
        bot_rule,
    );
    render_footer(frame, footer, state, tier);

    overlays::render_overlay(frame, area, state);

    // Day-1 Rule 4: guard right-edge wide glyphs across the whole frame buffer.
    clear_clipped_wide_cells(frame.buffer_mut(), area);
}

fn render_top_bar(frame: &mut Frame<'_>, area: Rect, state: &AppState, tier: LayoutTier) {
    let t = &state.theme;
    let width = area.width as usize;

    if tier == LayoutTier::Narrow {
        let tabs = [
            (NarrowTab::Projects, "1 Projects"),
            (NarrowTab::Chat, "2 Chat"),
            (NarrowTab::Agents, "3 Agents"),
            (NarrowTab::Files, "4 Files"),
        ];
        let mut spans = vec![Span::raw(" ")];
        for (idx, (tab, label)) in tabs.iter().enumerate() {
            if idx > 0 {
                spans.push(Span::styled(" · ", t.hairline()));
            }
            let style = if state.narrow_tab == *tab {
                Style::default().fg(t.accent).add_modifier(Modifier::BOLD)
            } else {
                t.muted()
            };
            spans.push(Span::styled((*label).to_owned(), style));
        }
        let open_asks = state.total_open_asks();
        if open_asks > 0 {
            spans.push(Span::styled(
                format!("  !{open_asks}"),
                Style::default().fg(t.warn).add_modifier(Modifier::BOLD),
            ));
        }
        frame.render_widget(Paragraph::new(Line::from(spans)), area);
        return;
    }

    let mut left = vec![brand_mark(
        state,
        BrandMark::Sikemux,
        Slot::Row,
        Style::default(),
    )];
    left.push(Span::styled(
        "sikemux",
        Style::default()
            .fg(t.text_primary)
            .add_modifier(Modifier::BOLD),
    ));

    if let Some(proj) = state.active_project_info() {
        left.push(Span::styled("  ·  ", t.hairline()));
        left.push(Span::styled(proj.name.clone(), t.secondary()));
        if let Some(git) = &proj.git {
            let dirty = if git.dirty { "*" } else { "" };
            left.push(Span::styled(format!(" ({}{dirty})", git.branch), t.muted()));
        }
    }

    let open_asks = state.total_open_asks();
    if open_asks > 0 {
        left.push(Span::styled(
            format!("   ! {open_asks} waiting"),
            Style::default().fg(t.warn).add_modifier(Modifier::BOLD),
        ));
    }

    let mut right = Vec::new();
    if let Some(load) = state.device_view().and_then(|v| v.load.as_ref()) {
        if tier == LayoutTier::Wide {
            right.push(Span::styled(format!("CPU {}%  ", load.cpu), t.muted()));
        }
    }
    match &state.place().connection {
        ConnectionState::Connected { version, .. } => {
            right.push(Span::styled("● ", Style::default().fg(t.live)));
            right.push(Span::styled(format!("local v{version} "), t.muted()));
        }
        ConnectionState::Connecting { .. } => {
            right.push(Span::styled("◐ ", Style::default().fg(t.warn)));
            right.push(Span::styled("connecting ", t.muted()));
        }
        ConnectionState::Reconnecting { .. } => {
            right.push(Span::styled("○ ", Style::default().fg(t.danger)));
            right.push(Span::styled("reconnecting ", t.muted()));
        }
    }

    let left_w: usize = left.iter().map(|s| display_width(s.content.as_ref())).sum();
    let right_w: usize = right
        .iter()
        .map(|s| display_width(s.content.as_ref()))
        .sum();
    let gap = width.saturating_sub(left_w + right_w);
    let mut full = left;
    if gap > 0 {
        full.push(Span::raw(" ".repeat(gap)));
    }
    full.extend(right);
    frame.render_widget(Paragraph::new(Line::from(full)), area);
}

/// The rails' widths in the wide layout, left then right, and the room each keeps clear beside
/// the line that parts it from the chat. They take the Mac app's widths and its room once the
/// chat keeps its whole reading column between them.
fn wide_rails(width: u16) -> (u16, u16, u16) {
    const LEFT: u16 = 32;
    const RIGHT: u16 = 42;
    if width >= LEFT + RIGHT + READING_COLS + 4 {
        (LEFT, RIGHT, 1)
    } else {
        (28, 40.min(width / 3), 0)
    }
}

fn render_wide_body(frame: &mut Frame<'_>, area: Rect, state: &mut AppState) {
    let (left_w, right_w, clear) = wide_rails(area.width);
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Length(left_w),
            Constraint::Length(1),
            Constraint::Min(48),
            Constraint::Length(1),
            Constraint::Length(right_w),
        ])
        .split(area);
    if let (Some(&left), Some(&d1), Some(&center), Some(&d2), Some(&right)) = (
        cols.first(),
        cols.get(1),
        cols.get(2),
        cols.get(3),
        cols.get(4),
    ) {
        let left = Rect {
            width: left.width.saturating_sub(clear),
            ..left
        };
        rail::render_workspace_rail(frame, left, state);
        render_vertical_hairline(frame, d1, state);
        render_center_stage(frame, center, state);
        render_vertical_hairline(frame, d2, state);
        render_right_rail(frame, right, state, clear);
    }
}

fn render_medium_body(frame: &mut Frame<'_>, area: Rect, state: &mut AppState) {
    if state.focus == FocusPane::LeftRail {
        let left_w: u16 = 28;
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Length(left_w),
                Constraint::Length(1),
                Constraint::Min(48),
            ])
            .split(area);
        if let (Some(&left), Some(&d1), Some(&center)) = (cols.first(), cols.get(1), cols.get(2)) {
            rail::render_workspace_rail(frame, left, state);
            render_vertical_hairline(frame, d1, state);
            render_center_stage(frame, center, state);
        }
    } else {
        let right_w: u16 = 34.min(area.width * 38 / 100);
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Min(48),
                Constraint::Length(1),
                Constraint::Length(right_w),
            ])
            .split(area);
        if let (Some(&center), Some(&d1), Some(&right)) = (cols.first(), cols.get(1), cols.get(2)) {
            render_center_stage(frame, center, state);
            render_vertical_hairline(frame, d1, state);
            render_right_rail(frame, right, state, 0);
        }
    }
}

fn render_narrow_body(frame: &mut Frame<'_>, area: Rect, state: &mut AppState) {
    match state.narrow_tab {
        NarrowTab::Projects => rail::render_workspace_rail(frame, area, state),
        NarrowTab::Chat => render_center_stage(frame, area, state),
        NarrowTab::Agents => agents::render_agents_tab(frame, area, state),
        NarrowTab::Files => files::render_files(frame, area, state, true),
    }
}

fn render_center_stage(frame: &mut Frame<'_>, area: Rect, state: &mut AppState) {
    if area.height < 5 || area.width < 12 {
        return;
    }
    let column = reading_column(area);
    let ask_h = asks::desired_height(state, column.width);
    let comp_h = composer::desired_height(state, column.width).min(area.height.saturating_sub(3));
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(2),
            Constraint::Length(ask_h),
            Constraint::Length(comp_h),
        ])
        .split(area);

    let (Some(&hdr), Some(&hdr_rule), Some(&trans_area), Some(&ask_area), Some(&comp_area)) = (
        rows.first(),
        rows.get(1),
        rows.get(2),
        rows.get(3),
        rows.get(4),
    ) else {
        return;
    };

    state.ui_rects.center_transcript = trans_area;
    state.ui_rects.composer_area = comp_area;

    render_chat_header(frame, hdr, state);
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            "─".repeat(hdr_rule.width as usize),
            state.theme.hairline(),
        ))),
        hdr_rule,
    );

    let rendered = transcript::render_transcript(frame, trans_area, state);
    state.last_transcript_heights = rendered.row_heights;
    state.last_transcript_viewport = rendered.viewport_height;

    let in_column = |row: Rect| Rect {
        x: column.x,
        width: column.width,
        ..row
    };
    if ask_h > 0 {
        asks::render_ask_dock(frame, in_column(ask_area), state);
    }
    composer::render_composer(frame, in_column(comp_area), state);
}

fn render_chat_header(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let t = &state.theme;
    let width = area.width as usize;

    let Some(agent) = state.active_agent_shown() else {
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::raw(" "),
                Span::styled("No active chat", t.muted()),
            ])),
            area,
        );
        return;
    };

    let handle = agent
        .name
        .as_deref()
        .map(|n| {
            if n.starts_with('@') {
                n.to_owned()
            } else {
                format!("@{n}")
            }
        })
        .unwrap_or_else(|| agent.title.clone());

    let model_info = state
        .active_chat_info()
        .and_then(|c| c.model.as_deref())
        .unwrap_or(&agent.cli);
    let status_text = if agent.busy {
        "Working"
    } else if agent.failed {
        "Failed"
    } else {
        &agent.label
    };
    let status_fg = if agent.busy {
        t.live
    } else if agent.failed {
        t.danger
    } else {
        t.text_tertiary
    };

    let mark = agent_mark(state, agent, Slot::Row, Style::default());
    let prefix_w = display_width(mark.content.as_ref());

    let right_str = format!("{model_info} · {status_text} ");
    let right_w = display_width(&right_str);
    let title_budget = width.saturating_sub(prefix_w + display_width(&handle) + right_w + 5);
    let subtitle = if agent.titled && title_budget >= 8 && agent.title != handle {
        format!("  {}", truncate_ellipsis(&agent.title, title_budget))
    } else {
        String::new()
    };

    let left_w = prefix_w + display_width(&handle) + display_width(&subtitle);
    let gap = width.saturating_sub(left_w + right_w);

    let mut spans = vec![mark];
    spans.push(Span::styled(
        handle,
        Style::default()
            .fg(t.text_primary)
            .add_modifier(Modifier::BOLD),
    ));
    spans.push(Span::styled(subtitle, t.muted()));
    spans.push(Span::raw(" ".repeat(gap)));
    spans.push(Span::styled(format!("{model_info} · "), t.muted()));
    spans.push(Span::styled(
        format!("{status_text} "),
        Style::default().fg(status_fg),
    ));
    let line = Line::from(spans);
    frame.render_widget(Paragraph::new(line), area);
}

/// The right rail: its tabs over a rule the full width of `area`, then the chosen tab's list,
/// the tabs and the list keeping `clear` cells free on their left.
fn render_right_rail(frame: &mut Frame<'_>, area: Rect, state: &mut AppState, clear: u16) {
    state.ui_rects.right_rail = area;
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(3),
        ])
        .split(area);
    let (Some(&tab_bar), Some(&tab_rule), Some(&content)) =
        (chunks.first(), chunks.get(1), chunks.get(2))
    else {
        return;
    };
    let inset = |row: Rect| Rect {
        x: row.x.saturating_add(clear),
        width: row.width.saturating_sub(clear),
        ..row
    };
    let (tab_bar, content) = (inset(tab_bar), inset(content));

    let agent_count = state.scoped_agent_count();
    let file_count = state
        .place()
        .git_status
        .as_ref()
        .map(|s| s.files.len())
        .unwrap_or(0);
    let agents_label = format!("AGENTS ({agent_count})");
    let files_label = format!("FILES ({file_count})");
    let agents_w = display_width(&agents_label);
    let files_w = display_width(&files_label);
    let sep = "   ";
    let sep_w = display_width(sep);

    let agents_x = tab_bar.x.saturating_add(1);
    let files_x = agents_x.saturating_add((agents_w + sep_w) as u16);
    state.ui_rects.right_tab_agents = Rect {
        x: agents_x,
        y: tab_bar.y,
        width: agents_w as u16,
        height: 1,
    };
    state.ui_rects.right_tab_files = Rect {
        x: files_x,
        y: tab_bar.y,
        width: files_w as u16,
        height: 1,
    };

    let t = &state.theme;
    let focused = state.focus == FocusPane::RightRail;
    let active_style = Style::default().fg(t.accent).add_modifier(Modifier::BOLD);
    let inactive_style = t.muted();
    let agents_style = if state.right_tab == RightTab::Agents {
        active_style
    } else {
        inactive_style
    };
    let files_style = if state.right_tab == RightTab::Files {
        active_style
    } else {
        inactive_style
    };

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::raw(" "),
            Span::styled(agents_label, agents_style),
            Span::raw(sep),
            Span::styled(files_label, files_style),
        ])),
        tab_bar,
    );

    // Subtle Aura Noir active-tab underline integrated into the hairline rule
    let rule_w = tab_rule.width as usize;
    let tabs_at = 1 + clear as usize;
    let (u_start, u_len) = match state.right_tab {
        RightTab::Agents => (tabs_at, agents_w),
        RightTab::Files => (tabs_at + agents_w + sep_w, files_w),
    };
    let pre = u_start.min(rule_w);
    let mid = u_len.min(rule_w.saturating_sub(pre));
    let post = rule_w.saturating_sub(pre + mid);
    let bar_fg = if focused { t.accent } else { t.outline };
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("─".repeat(pre), t.hairline()),
            Span::styled("━".repeat(mid), Style::default().fg(bar_fg)),
            Span::styled("─".repeat(post), t.hairline()),
        ])),
        tab_rule,
    );

    match state.right_tab {
        RightTab::Agents => agents::render_agents_tab(frame, content, state),
        RightTab::Files => files::render_files(frame, content, state, false),
    }
}

fn render_vertical_hairline(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let lines: Vec<Line<'static>> = (0..area.height)
        .map(|_| Line::from(Span::styled("│", state.theme.hairline())))
        .collect();
    frame.render_widget(Paragraph::new(lines), area);
}

fn render_footer(frame: &mut Frame<'_>, area: Rect, state: &AppState, tier: LayoutTier) {
    let t = &state.theme;
    let width = area.width as usize;

    if let Some(toast) = state.active_toast() {
        let fg = if toast.is_error { t.danger } else { t.live };
        let glyph = if toast.is_error { "× " } else { "✓ " };
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::raw(" "),
                Span::styled(
                    glyph.to_owned(),
                    Style::default().fg(fg).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    truncate_ellipsis(&toast.text, width.saturating_sub(4)),
                    Style::default().fg(fg),
                ),
            ])),
            area,
        );
        return;
    }

    let focus_tag = match state.focus {
        FocusPane::LeftRail => "PROJECTS",
        FocusPane::Composer => "COMPOSE",
        FocusPane::Transcript => "READ",
        FocusPane::Ask => "ASK",
        FocusPane::RightRail => match state.right_tab {
            RightTab::Agents => "AGENTS",
            RightTab::Files => "FILES",
        },
    };
    let focus_pill = Span::styled(
        format!(" {focus_tag} "),
        t.chosen_row().fg(t.accent).add_modifier(Modifier::BOLD),
    );

    let mut left = vec![Span::raw(" ")];
    if tier != LayoutTier::Narrow {
        left.push(Span::styled("● ", Style::default().fg(t.live)));
        left.push(Span::styled("This host", t.secondary()));
        if let Some(proj) = state.active_project_info() {
            left.push(Span::styled(" / ", t.hairline()));
            left.push(Span::styled(proj.name.clone(), t.secondary()));
            if let Some(git) = &proj.git {
                left.push(Span::styled(" / ", t.hairline()));
                left.push(Span::styled(git.branch.clone(), t.muted()));
            }
        }
        left.push(Span::raw("  "));
    }
    left.push(focus_pill);

    let hints: &[(&str, &str)] = match tier {
        LayoutTier::Narrow => &[
            ("?", "help"),
            ("1-4", "views"),
            ("n", "new"),
            ("a", "scope"),
            ("^Q", "quit"),
        ],
        LayoutTier::Medium | LayoutTier::Wide => &[
            ("?", "help"),
            ("Tab", "focus"),
            ("^K", "switch"),
            ("n", "new"),
            ("g", "files"),
            ("a", "scope"),
            ("/", "find"),
            ("f", "folds"),
            ("y", "copy"),
        ],
    };

    let left_w = spans_width(&left);
    let shown = hint_spans(hints, width.saturating_sub(left_w + 3), t);
    let gap = width.saturating_sub(left_w + spans_width(&shown) + 1);

    let mut spans = left;
    spans.push(Span::raw(" ".repeat(gap)));
    spans.extend(shown);
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}
