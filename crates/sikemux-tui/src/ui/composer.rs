//! Floating multi-line composer: a rounded card that takes the accent while it has focus,
//! atomic `@mention` and `[Pasted N lines]` chips, an inline `@` autocomplete list above it,
//! and a quiet row of keys beneath.

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::composer::ComposerAtom;
use crate::graphics::BrandMark;
use crate::store::{AppState, FocusPane};
use crate::text::{display_width, truncate_ellipsis};
use crate::ui::hint_spans;
use crate::ui::rail::provider_mark;

/// Cells left for typing inside a card `card_w` wide: its border, a space and the prompt on the
/// left, a space and the border on the right.
fn inner_width(card_w: usize) -> usize {
    card_w.saturating_sub(6).max(8)
}

pub fn desired_height(state: &AppState, width: u16) -> u16 {
    let inner_w = inner_width(width as usize);
    let visual_lines = layout_composer_lines(state, inner_w).0.len().clamp(1, 5);
    let mention_rows = state
        .composer
        .active_mention()
        .map(|m| state.mention_candidates(&m.query).len().min(5))
        .filter(|&n| n > 0)
        .map(|n| n + 1)
        .unwrap_or(0);
    (3 + visual_lines + mention_rows) as u16
}

pub fn render_composer(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    if area.height < 4 || area.width < 14 {
        return;
    }
    let t = &state.theme;
    let focused = state.focus == FocusPane::Composer;
    let busy = state.active_agent_busy();
    let card_w = area.width as usize;
    let inner_w = inner_width(card_w);
    let field_w = card_w.saturating_sub(2);

    let border = if t.no_color {
        if focused {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().add_modifier(Modifier::DIM)
        }
    } else if focused {
        Style::default().fg(t.accent_line)
    } else {
        t.outline()
    };

    let mut lines: Vec<Line<'static>> = Vec::new();

    if let Some(active) = state.composer.active_mention() {
        let candidates = state.mention_candidates(&active.query);
        if !candidates.is_empty() {
            let ground = Style::default().bg(t.surface_code);
            let hint_text = if card_w >= 38 {
                "↑↓ move · Tab insert · Esc close "
            } else {
                "Tab insert "
            };
            let title_text = " Mention";
            let gap = card_w.saturating_sub(display_width(title_text) + display_width(hint_text));
            lines.push(Line::from(vec![
                Span::styled(title_text.to_owned(), ground.patch(t.secondary())),
                Span::styled(" ".repeat(gap), ground),
                Span::styled(hint_text.to_owned(), ground.patch(t.muted())),
            ]));

            for (idx, cand) in candidates.iter().take(5).enumerate() {
                let is_sel = idx == state.composer.mention_selected;
                let row = if !is_sel {
                    ground
                } else if t.no_color {
                    Style::default().add_modifier(Modifier::REVERSED)
                } else {
                    Style::default().bg(t.surface_chip)
                };
                let label = truncate_ellipsis(&cand.label, card_w / 2);
                let sub_budget = card_w.saturating_sub(display_width(&label) + 5);
                let sub = truncate_ellipsis(&cand.subtitle, sub_budget);
                let used = 1 + display_width(&label) + 2 + display_width(&sub);
                let label_style = if is_sel {
                    row.patch(t.text()).add_modifier(Modifier::BOLD)
                } else {
                    row.patch(t.secondary())
                };
                lines.push(Line::from(vec![
                    Span::styled(" ", row),
                    Span::styled(label, label_style),
                    Span::styled("  ", row),
                    Span::styled(sub, row.patch(t.muted())),
                    Span::styled(" ".repeat(card_w.saturating_sub(used)), row),
                ]));
            }
        }
    }

    lines.push(Line::from(Span::styled(
        format!("╭{}╮", "─".repeat(field_w)),
        border,
    )));

    let input_top_y = area.y.saturating_add(lines.len() as u16);
    let (visual_lines, cursor_pos) = layout_composer_lines(state, inner_w);
    let total_visual_lines = visual_lines.len();
    let max_input_lines = area
        .height
        .saturating_sub(lines.len() as u16 + 2)
        .clamp(1, 5) as usize;
    let scroll = cursor_pos
        .1
        .saturating_sub(max_input_lines.saturating_sub(1));

    let prompt_style = if t.no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else if focused {
        Style::default()
            .fg(if busy { t.live } else { t.accent })
            .add_modifier(Modifier::BOLD)
    } else {
        t.muted()
    };
    let field_row = |mut body: Vec<Span<'static>>| -> Line<'static> {
        let used: usize = body.iter().map(|s| display_width(s.content.as_ref())).sum();
        let mut spans = vec![Span::styled("│", border), Span::raw(" ")];
        spans.append(&mut body);
        spans.push(Span::raw(" ".repeat(field_w.saturating_sub(used + 1))));
        spans.push(Span::styled("│", border));
        Line::from(spans)
    };

    if state.composer.is_empty() {
        let target = state
            .active_agent_shown()
            .and_then(|a| a.name.as_deref())
            .map(|n| {
                if n.starts_with('@') {
                    n.to_owned()
                } else {
                    format!("@{n}")
                }
            })
            .unwrap_or_else(|| "agent".to_owned());
        let placeholder = if busy {
            format!("Steer {target} or queue a follow-up…")
        } else {
            format!("Message {target}…")
        };
        lines.push(field_row(vec![
            Span::styled("› ", prompt_style),
            Span::styled(truncate_ellipsis(&placeholder, inner_w), t.muted()),
        ]));
    } else {
        for (line_idx, mut row_spans) in visual_lines
            .into_iter()
            .skip(scroll)
            .take(max_input_lines)
            .enumerate()
        {
            let mut body = vec![if line_idx == 0 && scroll == 0 {
                Span::styled("› ", prompt_style)
            } else {
                Span::raw("  ")
            }];
            body.append(&mut row_spans);
            lines.push(field_row(body));
        }
    }

    lines.push(Line::from(Span::styled(
        format!("╰{}╯", "─".repeat(field_w)),
        border,
    )));
    lines.push(render_outside_meta_row(
        state,
        card_w,
        busy,
        total_visual_lines,
    ));

    frame.render_widget(Paragraph::new(lines), area);

    if focused && matches!(state.overlay, crate::store::Overlay::None) {
        let vis_row = cursor_pos.1.saturating_sub(scroll);
        if vis_row < max_input_lines {
            let cx = area
                .x
                .saturating_add(4)
                .saturating_add(cursor_pos.0.min(inner_w.saturating_sub(1)) as u16);
            let cy = input_top_y.saturating_add(vis_row as u16);
            if cy < area.y.saturating_add(area.height) {
                frame.set_cursor_position((cx, cy));
            }
        }
    }
}

fn render_outside_meta_row(
    state: &AppState,
    card_w: usize,
    busy: bool,
    total_visual_lines: usize,
) -> Line<'static> {
    let t = &state.theme;
    let usable_w = card_w.saturating_sub(4);

    let mut right: Vec<Span<'static>> = Vec::new();
    if total_visual_lines > 1 {
        right.push(Span::styled(
            format!("{total_visual_lines} lines"),
            t.muted(),
        ));
    } else if let Some(agent) = state.active_agent_shown() {
        let model = state
            .active_chat_info()
            .and_then(|c| c.model.as_deref())
            .unwrap_or(&agent.cli);
        if let Some(icon) =
            state
                .graphics
                .brand_span(BrandMark::from_provider(&agent.cli), t.dark, Color::Reset)
        {
            right.push(icon);
            right.push(Span::raw(" "));
        } else {
            right.push(Span::styled(
                format!("{} ", provider_mark(&agent.cli)),
                Style::default().fg(t.brand_color(&agent.cli)),
            ));
        }
        right.push(Span::styled(model.to_owned(), t.muted()));
    }
    let width_of = |spans: &[Span<'static>]| -> usize {
        spans
            .iter()
            .map(|s| display_width(s.content.as_ref()))
            .sum()
    };
    let mut right_w = width_of(&right);
    if right_w + 12 > usable_w {
        right.clear();
        right_w = 0;
    }

    let mut left: Vec<Span<'static>> = Vec::new();
    let hints: &[(&str, &str)] = if busy {
        left.push(Span::styled("● ", Style::default().fg(t.live)));
        left.push(Span::styled("Working   ", t.secondary()));
        &[("Enter", "queue"), ("Esc", "stop"), ("Alt+S", "steer")]
    } else {
        &[
            ("Enter", "send"),
            ("@", "mention"),
            ("Shift+Enter", "newline"),
        ]
    };
    let lead_w = width_of(&left);
    let budget = usable_w.saturating_sub(lead_w + right_w + usize::from(right_w > 0) * 3);
    left.extend(hint_spans(hints, budget, t));

    let gap = usable_w.saturating_sub(width_of(&left) + right_w);
    let mut spans = vec![Span::raw("  ")];
    spans.extend(left);
    spans.push(Span::raw(" ".repeat(gap)));
    spans.extend(right);
    Line::from(spans)
}

fn layout_composer_lines(
    state: &AppState,
    inner_w: usize,
) -> (Vec<Vec<Span<'static>>>, (usize, usize)) {
    let t = &state.theme;
    let typed = t.text();
    let chip = if t.no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(t.text_primary).bg(t.surface_chip)
    };

    let mut rows: Vec<Vec<Span<'static>>> = vec![Vec::new()];
    let mut col = 0usize;
    let mut cursor_xy = (0usize, 0usize);
    let cursor_idx = state.composer.cursor();

    for (idx, atom) in state.composer.atoms().iter().enumerate() {
        if idx == cursor_idx {
            cursor_xy = (col, rows.len().saturating_sub(1));
        }
        match atom {
            ComposerAtom::Newline => {
                rows.push(Vec::new());
                col = 0;
            }
            ComposerAtom::Grapheme(g) => {
                let w = display_width(g);
                if col > 0 && col.saturating_add(w) > inner_w {
                    rows.push(Vec::new());
                    col = 0;
                }
                if let Some(last_row) = rows.last_mut() {
                    last_row.push(Span::styled(g.clone(), typed));
                }
                col = col.saturating_add(w);
            }
            ComposerAtom::Mention { label, .. } => {
                let w = display_width(label);
                if col > 0 && col.saturating_add(w) > inner_w {
                    rows.push(Vec::new());
                    col = 0;
                }
                if let Some(last_row) = rows.last_mut() {
                    last_row.push(Span::styled(label.clone(), chip));
                }
                col = col.saturating_add(w);
            }
            ComposerAtom::Paste { label, .. } => {
                let w = display_width(label);
                if col > 0 && col.saturating_add(w) > inner_w {
                    rows.push(Vec::new());
                    col = 0;
                }
                if let Some(last_row) = rows.last_mut() {
                    last_row.push(Span::styled(label.clone(), chip));
                }
                col = col.saturating_add(w);
            }
        }
    }
    if cursor_idx >= state.composer.atoms().len() {
        cursor_xy = (col, rows.len().saturating_sub(1));
    }
    (rows, cursor_xy)
}
