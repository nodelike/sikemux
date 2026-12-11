//! Centered modal cards: New Chat, Quick Switcher, Find in Chat, Theme Picker, Help.

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Padding, Paragraph};
use ratatui::Frame;

use super::hint_spans;
use crate::store::{AppState, Overlay};
use crate::text::{display_width, truncate_ellipsis};
use crate::theme::{parse_color, TuiTheme};

const MOVE_HINTS: [(&str, &str); 3] = [("↑↓", "move"), ("Enter", "open"), ("Esc", "close")];

pub fn render_overlay(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    match &state.overlay {
        Overlay::None => {}
        Overlay::Help => render_help(frame, area, state),
        Overlay::NewChat {
            project_idx,
            launcher_idx,
            model_idx,
            field,
        } => render_new_chat(
            frame,
            area,
            state,
            *project_idx,
            *launcher_idx,
            *model_idx,
            *field,
        ),
        Overlay::QuickSwitch { query, selected } => {
            render_quick_switch(frame, area, state, query, *selected)
        }
        Overlay::ThemePicker { selected } => render_theme_picker(frame, area, state, *selected),
        Overlay::FindInChat { query } => render_find_in_chat(frame, area, state, query),
    }
}

/// How wide a modal's rows are when the terminal lets it be `max_w` cells wide.
fn row_width(area: Rect, max_w: u16) -> usize {
    modal_width(area, max_w).saturating_sub(4) as usize
}

fn modal_width(area: Rect, max_w: u16) -> u16 {
    max_w
        .min(area.width.saturating_sub(4))
        .max(24)
        .min(area.width)
}

/// Draws a modal card sized to its rows, with its key hints on the bottom edge.
fn render_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    title: &str,
    hints: &[(&str, &str)],
    max_w: u16,
    rows: Vec<Line<'static>>,
) -> Rect {
    let t = &state.theme;
    let width = modal_width(area, max_w);
    let roomy = rows.len() + 4 <= area.height.saturating_sub(2) as usize;
    let pad = u16::from(roomy);
    let height = (rows.len() as u16)
        .saturating_add(2 + pad * 2)
        .min(area.height);
    let rect = Rect {
        x: area.x + area.width.saturating_sub(width) / 2,
        y: area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    };
    frame.render_widget(Clear, rect);

    let fill = if t.no_color {
        Color::Reset
    } else {
        t.surface_overlay
    };
    let edge = if t.no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(t.accent_line)
    };
    let mut hint_line = hint_spans(hints, width.saturating_sub(6) as usize, t);
    if !hint_line.is_empty() {
        hint_line.insert(0, Span::raw(" "));
        hint_line.push(Span::raw(" "));
    }
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(edge.bg(fill))
        .style(Style::default().bg(fill).fg(t.text_primary))
        .title(Span::styled(
            format!(" {title} "),
            t.text().add_modifier(Modifier::BOLD),
        ))
        .title_bottom(Line::from(hint_line).right_aligned())
        .padding(Padding::new(1, 1, pad, pad));
    let inner = block.inner(rect);
    frame.render_widget(Paragraph::new(rows).block(block), rect);
    inner
}

/// A list row: `left` at the start, `right` at the end, filled across so a chosen row reads as one bar.
fn list_row(
    left: Vec<Span<'static>>,
    right: Vec<Span<'static>>,
    width: usize,
    chosen: bool,
    t: &TuiTheme,
) -> Line<'static> {
    let ground = if chosen {
        t.chosen_row()
    } else {
        Style::default()
    };
    let used = 2 + left
        .iter()
        .chain(right.iter())
        .map(|span| display_width(span.content.as_ref()))
        .sum::<usize>();
    let mut spans = vec![Span::styled(" ", ground)];
    spans.extend(left.into_iter().map(|span| on(span, ground)));
    spans.push(Span::styled(" ".repeat(width.saturating_sub(used)), ground));
    spans.extend(right.into_iter().map(|span| on(span, ground)));
    spans.push(Span::styled(" ", ground));
    Line::from(spans)
}

fn on(span: Span<'static>, ground: Style) -> Span<'static> {
    let style = ground.patch(span.style);
    span.style(style)
}

fn render_help(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let t = &state.theme;
    let keys = [
        ("Tab  Shift+Tab", "Move focus between panes"),
        ("1 2 3 4", "Switch view on a narrow screen"),
        ("j k  ↑ ↓", "Move in a list, scroll the chat"),
        ("← →  Space", "Fold or open HOSTS or PROJECTS"),
        ("Enter", "Open the row, send the message"),
        ("Shift+Enter", "New line (Alt+Enter too)"),
        ("Alt+S", "Steer a busy agent mid-turn"),
        ("Esc", "Close, or stop a busy turn"),
        ("g  [ ]", "Agents or files in the right rail"),
        ("a", "This project's agents, or all"),
        ("n", "New chat"),
        ("Ctrl+K", "Switch agent"),
        ("/", "Find in this chat"),
        ("f", "Open or fold the work in a turn"),
        ("p", "Load earlier messages"),
        ("y", "Copy the latest reply"),
        ("t", "Change theme"),
        ("Ctrl+Q", "Quit"),
    ];
    let width = row_width(area, 58);
    let key_w = keys
        .iter()
        .map(|(key, _)| display_width(key))
        .max()
        .unwrap_or(0)
        + 3;
    let what_w = width.saturating_sub(key_w + 2).max(8);
    let rows = keys
        .iter()
        .map(|(key, what)| {
            Line::from(vec![
                Span::styled(
                    format!(" {key:<key_w$}"),
                    if t.no_color {
                        Style::default().add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(t.accent)
                    },
                ),
                Span::styled(truncate_ellipsis(what, what_w), t.secondary()),
            ])
        })
        .collect();
    render_modal(
        frame,
        area,
        state,
        "Keyboard shortcuts",
        &[("Esc", "close")],
        58,
        rows,
    );
}

fn render_new_chat(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    project_idx: usize,
    launcher_idx: usize,
    model_idx: usize,
    field: usize,
) {
    let t = &state.theme;
    let projects = state.visible_projects();
    let project_name = projects
        .get(project_idx)
        .map(|p| p.name.as_str())
        .unwrap_or("No projects");

    let launchers = state
        .device_view()
        .map(|v| v.workspace.launchers.as_slice())
        .unwrap_or(&[]);
    let launcher = launchers.get(launcher_idx);
    let launcher_label = launcher.map(|l| l.label.as_str()).unwrap_or("Default");
    let model_label = launcher
        .and_then(|l| l.model.as_ref())
        .and_then(|m| m.choices.get(model_idx))
        .map(|c| c.label.as_str())
        .unwrap_or("Default model");

    let width = row_width(area, 56);
    let value_w = width.saturating_sub(18).max(6);
    let row = |idx: usize, label: &str, value: &str| {
        let active = field == idx;
        let arrow = if active { t.secondary() } else { t.faint() };
        let name = if active {
            t.text().add_modifier(Modifier::BOLD)
        } else {
            t.text()
        };
        list_row(
            vec![
                Span::styled(
                    format!("{label:<10}"),
                    if active { t.text() } else { t.muted() },
                ),
                Span::styled("‹ ", arrow),
                Span::styled(truncate_ellipsis(value, value_w), name),
                Span::styled(" ›", arrow),
            ],
            Vec::new(),
            width,
            active,
            t,
        )
    };
    let rows = vec![
        row(0, "Project", project_name),
        row(1, "Agent", launcher_label),
        row(2, "Model", model_label),
    ];
    render_modal(
        frame,
        area,
        state,
        "New chat",
        &[
            ("Enter", "start"),
            ("↑↓", "field"),
            ("←→", "choose"),
            ("Esc", "cancel"),
        ],
        56,
        rows,
    );
}

/// The row a query is typed on, and how far along it the cursor sits.
fn query_row(
    prompt: &str,
    query: &str,
    placeholder: &str,
    note: Option<String>,
    width: usize,
    t: &TuiTheme,
) -> (Line<'static>, u16) {
    let note_w = note.as_deref().map_or(0, |note| display_width(note) + 2);
    let shown = truncate_ellipsis(query, width.saturating_sub(5 + note_w));
    let cursor = (3 + display_width(&shown)) as u16;
    let typed = if query.is_empty() {
        Span::styled(placeholder.to_owned(), t.faint())
    } else {
        Span::styled(shown, t.text())
    };
    let row = list_row(
        vec![
            Span::styled(format!("{prompt} "), Style::default().fg(t.accent)),
            typed,
        ],
        note.map(|note| Span::styled(note, t.muted()))
            .into_iter()
            .collect(),
        width,
        false,
        t,
    );
    (row, cursor)
}

fn render_quick_switch(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    query: &str,
    selected: usize,
) {
    let t = &state.theme;
    let needle = query.to_ascii_lowercase();
    let width = row_width(area, 60);

    let mut items: Vec<(String, String)> = Vec::new();
    if let Some(view) = state.device_view() {
        for a in view.inbox.agents.iter().chain(view.inbox.kept.iter()) {
            let name = a.name.as_deref().unwrap_or(a.title.as_str());
            let label = format!("@{name}");
            if needle.is_empty()
                || label.to_ascii_lowercase().contains(&needle)
                || a.title.to_ascii_lowercase().contains(&needle)
            {
                items.push((label, format!("{} · {}", a.cli, a.label)));
            }
        }
    }

    let (typing, cursor) = query_row("›", query, "Filter agents", None, width, t);
    let mut rows = vec![
        typing,
        Line::from(Span::styled("─".repeat(width), t.hairline())),
    ];
    if items.is_empty() {
        rows.push(list_row(
            vec![Span::styled("No agent matches", t.muted())],
            Vec::new(),
            width,
            false,
            t,
        ));
    }
    let half = width.saturating_sub(4) / 2;
    for (idx, (label, meta)) in items.iter().take(9).enumerate() {
        let chosen = idx == selected;
        let name = if chosen {
            t.text().add_modifier(Modifier::BOLD)
        } else {
            t.text()
        };
        rows.push(list_row(
            vec![Span::styled(truncate_ellipsis(label, half), name)],
            vec![Span::styled(truncate_ellipsis(meta, half), t.muted())],
            width,
            chosen,
            t,
        ));
    }

    let inner = render_modal(frame, area, state, "Switch agent", &MOVE_HINTS, 60, rows);
    frame.set_cursor_position((inner.x.saturating_add(cursor), inner.y));
}

fn render_theme_picker(frame: &mut Frame<'_>, area: Rect, state: &AppState, selected: usize) {
    let t = &state.theme;
    let themes = &state.place().themes;
    let width = row_width(area, 48);
    let max_rows = (area.height.saturating_sub(8) as usize).clamp(1, 12);
    let offset = selected.saturating_sub(max_rows.saturating_sub(1));
    let mut rows: Vec<Line<'static>> = themes
        .iter()
        .enumerate()
        .skip(offset)
        .take(max_rows)
        .map(|(idx, theme)| {
            let chosen = idx == selected;
            let current = theme.name == t.theme_name;
            let dot = parse_color(&theme.acc, (0, 0, 0))
                .filter(|_| !t.no_color)
                .map_or_else(Style::default, |color| Style::default().fg(color));
            let name = if chosen {
                t.text().add_modifier(Modifier::BOLD)
            } else {
                t.text()
            };
            let mode = if theme.dark { "dark" } else { "light" };
            list_row(
                vec![
                    Span::styled("● ", dot),
                    Span::styled(
                        truncate_ellipsis(&theme.name, width.saturating_sub(20)),
                        name,
                    ),
                ],
                vec![Span::styled(
                    if current {
                        format!("in use · {mode}")
                    } else {
                        mode.to_owned()
                    },
                    t.muted(),
                )],
                width,
                chosen,
                t,
            )
        })
        .collect();
    if rows.is_empty() {
        rows.push(list_row(
            vec![Span::styled("No themes loaded", t.muted())],
            Vec::new(),
            width,
            false,
            t,
        ));
    }
    render_modal(
        frame,
        area,
        state,
        "Themes",
        &[("↑↓", "move"), ("Enter", "apply"), ("Esc", "close")],
        48,
        rows,
    );
}

fn render_find_in_chat(frame: &mut Frame<'_>, area: Rect, state: &AppState, query: &str) {
    let t = &state.theme;
    let width = row_width(area, 52);
    let hits = state.active_chat().map_or(0, |chat| chat.find_rows.len());
    let note = match hits {
        0 => None,
        1 => Some("1 match".to_owned()),
        many => Some(format!("{many} matches")),
    };
    let (typing, cursor) = query_row("/", query, "Find in this chat", note, width, t);
    let inner = render_modal(
        frame,
        area,
        state,
        "Find in chat",
        &[("Enter", "search"), ("Esc", "close")],
        52,
        vec![typing],
    );
    frame.set_cursor_position((inner.x.saturating_add(cursor), inner.y));
}
