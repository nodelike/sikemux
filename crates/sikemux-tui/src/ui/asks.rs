//! Inline Questions (`PersonCall`) and tool Permission (`Attention`) dock sitting right above
//! the composer so the person can answer with single keypresses (`1..N`, `a`/`A`/`d`, `s`, `x`).

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::graphics::BrandMark;
use crate::markdown::{self, Prose};
use crate::store::{AppState, FocusPane};
use crate::text::{display_width, truncate_ellipsis, wrap_clamped};
use crate::theme::TuiTheme;

/// Computes how many rows the inline ask/permission dock needs (`0` when nothing is waiting).
pub fn desired_height(state: &AppState, width: u16) -> u16 {
    let card_w = width as usize;
    if let Some(attn) = state.active_attentions().first() {
        let cmd_lines = attn
            .choices
            .command
            .as_deref()
            .map_or(0, |cmd| command_rows(cmd, card_w).len());
        return (4 + cmd_lines) as u16;
    }
    if let Some(call) = state.active_calls().first() {
        let question = question_rows(&call.question, card_w, &state.theme).len();
        let options = call.options.len().min(4);
        let against = call.against.as_deref().map_or(0, |against| {
            against_rows(against, card_w, &state.theme).len()
        });
        return (4 + question + options + against + usize::from(call.tab.is_some())) as u16;
    }
    0
}

fn inner_width(card_w: usize) -> usize {
    card_w.saturating_sub(7).max(10)
}

fn command_rows(command: &str, card_w: usize) -> Vec<String> {
    wrap_clamped(command, inner_width(card_w), 2)
}

fn question_rows(question: &str, card_w: usize, theme: &TuiTheme) -> Vec<Line<'static>> {
    prose_rows(question, inner_width(card_w), 3, false, theme)
}

fn against_rows(against: &str, card_w: usize, theme: &TuiTheme) -> Vec<Line<'static>> {
    prose_rows(against, card_w.saturating_sub(15).max(10), 2, true, theme)
}

/// What an agent wrote, as one flowing paragraph with its bold and code drawn, kept to
/// `max_rows`; text left over ends the last row in "…".
fn prose_rows(
    text: &str,
    width: usize,
    max_rows: usize,
    quiet: bool,
    theme: &TuiTheme,
) -> Vec<Line<'static>> {
    let flowed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let prose = Prose {
        theme,
        quiet,
        named: &[],
    };
    let mut rows = markdown::render_markdown(&flowed, width.saturating_sub(1), prose);
    if rows.len() > max_rows {
        rows.truncate(max_rows);
        if let Some(last) = rows.last_mut() {
            last.spans.push(Span::styled("…", theme.muted()));
        }
    }
    rows
}

pub fn render_ask_dock(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    if area.height < 3 || area.width < 12 {
        return;
    }
    let t = &state.theme;
    let focused = state.focus == FocusPane::Ask;
    let card_w = area.width as usize;
    let fill_w = card_w.saturating_sub(2);
    let inner_w = inner_width(card_w);

    let rail_style = if t.no_color {
        if focused {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().add_modifier(Modifier::DIM)
        }
    } else if focused {
        Style::default().fg(t.warn)
    } else {
        t.outline()
    };
    let mut lines: Vec<Line<'static>> = vec![Line::from(Span::styled(
        format!("╭{}╮", "─".repeat(fill_w)),
        rail_style,
    ))];

    if let Some(attn) = state.active_attentions().first() {
        let title = attn
            .choices
            .title
            .as_deref()
            .unwrap_or("Permission required");
        lines.push(card_row(
            rail_style,
            vec![
                Span::styled(
                    " ! ",
                    Style::default().fg(t.warn).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    truncate_ellipsis(title, inner_w),
                    Style::default()
                        .fg(t.text_primary)
                        .add_modifier(Modifier::BOLD),
                ),
            ],
            fill_w,
            Color::Reset,
        ));
        if let Some(cmd) = &attn.choices.command {
            for line in command_rows(cmd, card_w) {
                lines.push(card_row(
                    rail_style,
                    vec![
                        Span::styled("   $ ", Style::default().fg(t.text_tertiary)),
                        Span::styled(line, Style::default().fg(t.text_secondary)),
                    ],
                    fill_w,
                    Color::Reset,
                ));
            }
        }
        lines.push(card_row(
            rail_style,
            vec![
                Span::styled("   ", Style::default()),
                Span::styled(
                    "[a] Allow once",
                    Style::default().fg(t.live).add_modifier(Modifier::BOLD),
                ),
                Span::styled("   ", Style::default()),
                Span::styled("[A] Always", Style::default().fg(t.accent)),
                Span::styled("   ", Style::default()),
                Span::styled("[d] Deny", Style::default().fg(t.danger)),
            ],
            fill_w,
            Color::Reset,
        ));
    } else if let Some(call) = state.active_calls().first() {
        let heading = call.name();
        let asker = format!("@{}", call.asker.name);
        lines.push(card_row(
            rail_style,
            vec![
                Span::styled(
                    " ? ",
                    Style::default().fg(t.warn).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("{asker} "),
                    Style::default()
                        .fg(t.mark_ink(BrandMark::from_provider(&call.asker.cli)))
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    truncate_ellipsis(heading, fill_w.saturating_sub(display_width(&asker) + 5)),
                    Style::default()
                        .fg(t.text_primary)
                        .add_modifier(Modifier::BOLD),
                ),
            ],
            fill_w,
            Color::Reset,
        ));
        for row in question_rows(&call.question, card_w, t) {
            let mut body = vec![Span::raw("   ")];
            body.extend(row.spans);
            lines.push(card_row(rail_style, body, fill_w, Color::Reset));
        }
        for (idx, opt) in call.options.iter().take(4).enumerate() {
            let is_pick = call.pick.as_deref() == Some(opt.id.as_str());
            let is_sel = focused && idx == state.ask_option_selected;
            let row_bg = if is_sel && !t.no_color {
                t.surface_chosen
            } else {
                Color::Reset
            };
            let num = idx + 1;
            let rec = if is_pick { " (recommended)" } else { "" };
            let label = truncate_ellipsis(&opt.label, fill_w.saturating_sub(rec.len() + 8));
            lines.push(card_row(
                rail_style,
                vec![
                    Span::styled(
                        format!("   [{num}] "),
                        Style::default()
                            .fg(t.accent)
                            .bg(row_bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(label, Style::default().fg(t.text_primary).bg(row_bg)),
                    Span::styled(rec.to_owned(), Style::default().fg(t.live).bg(row_bg)),
                ],
                fill_w,
                row_bg,
            ));
        }
        if let Some(against) = &call.against {
            for (idx, row) in against_rows(against, card_w, t).into_iter().enumerate() {
                let lead = if idx == 0 {
                    "   Against: "
                } else {
                    "            "
                };
                let mut body = vec![Span::styled(lead, Style::default().fg(t.text_tertiary))];
                body.extend(row.spans);
                lines.push(card_row(rail_style, body, fill_w, Color::Reset));
            }
        }
        if let Some(tab) = &call.tab {
            lines.push(card_row(
                rail_style,
                vec![
                    Span::styled("   Browser tab: ", Style::default().fg(t.accent)),
                    Span::styled(
                        truncate_ellipsis(&tab.url, fill_w.saturating_sub(17)),
                        Style::default().fg(t.text_secondary),
                    ),
                ],
                fill_w,
                Color::Reset,
            ));
        }
        let mut actions = vec![
            Span::styled("   ", Style::default()),
            Span::styled("1-4", Style::default().fg(t.accent)),
            Span::styled(" pick  ", Style::default().fg(t.text_tertiary)),
            Span::styled("s", Style::default().fg(t.accent)),
            Span::styled(" snooze 30m  ", Style::default().fg(t.text_tertiary)),
        ];
        if call.can_hand_back {
            actions.push(Span::styled("x", Style::default().fg(t.accent)));
            actions.push(Span::styled(
                " hand back",
                Style::default().fg(t.text_tertiary),
            ));
        }
        lines.push(card_row(rail_style, actions, fill_w, Color::Reset));
    }

    if lines.len() < area.height as usize {
        lines.push(Line::from(Span::styled(
            format!("╰{}╯", "─".repeat(fill_w)),
            rail_style,
        )));
    }

    frame.render_widget(Paragraph::new(lines), area);
}

fn card_row(
    edge: Style,
    mut body: Vec<Span<'static>>,
    fill_w: usize,
    ground: Color,
) -> Line<'static> {
    let used: usize = body.iter().map(|s| display_width(s.content.as_ref())).sum();
    body.push(Span::styled(
        " ".repeat(fill_w.saturating_sub(used)),
        Style::default().bg(ground),
    ));
    let mut spans = Vec::with_capacity(body.len() + 2);
    spans.push(Span::styled("│", edge));
    spans.append(&mut body);
    spans.push(Span::styled("│", edge));
    Line::from(spans)
}
