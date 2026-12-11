//! Right Rail `AGENTS` tab mirroring the Mac GUI (`app/src/agents/mod.rs`):
//! project scope pills (`[<project>]` | `[All projects N]`), `@Chief` row (`Chief of staff`),
//! titled agent rows (`Title` left + `@name` right-aligned muted), subagent `└` tree nesting,
//! `PINNED` chats, and `RECENT` chats with relative ages (`39m`, `1h`, `1d`).

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use sikemux_wire::protocol::{AgentGroup, AgentStatus};

use crate::graphics::{BrandMark, Slot};
use crate::store::{AppState, FocusPane, RightAgentRow};
use crate::text::{display_width, truncate_ellipsis};
use crate::theme::TuiTheme;
use crate::ui::rhythm::{LineKind, RailLine, Rhythm};
use crate::ui::{agent_mark, brand_mark};

pub fn render_agents_tab(frame: &mut Frame<'_>, area: Rect, state: &mut AppState) {
    state.ui_rects.scope_project_pill = Rect::default();
    state.ui_rects.scope_all_pill = Rect::default();
    state.ui_rects.agents_list_area = Rect::default();
    state.ui_rects.agents_row_indices.clear();

    if area.width < 12 || area.height < 4 {
        return;
    }

    let lines = agent_lines(state, area.width as usize);
    let height = area.height as usize;
    let rhythm = Rhythm::roomiest(|rhythm| {
        rhythm.lead() as usize + SCOPE_LINES + rhythm.height(&lines) <= height
    });
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(rhythm.lead()),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(2),
        ])
        .split(area);
    let (Some(&scope_area), Some(&list_area)) = (chunks.get(1), chunks.get(3)) else {
        return;
    };

    render_scope_pills(frame, scope_area, state);
    state.ui_rects.agents_list_area = list_area;
    if lines.is_empty() {
        let empty = Line::from(vec![
            Span::raw(" "),
            Span::styled("No agents in this scope (press n)", state.theme.muted()),
        ]);
        frame.render_widget(Paragraph::new(empty), list_area);
        return;
    }
    let laid = rhythm.lay(lines, 0, list_area.height as usize, state.agent_selected);
    state.ui_rects.agents_row_indices = laid.rows;
    frame.render_widget(Paragraph::new(laid.lines), list_area);
}

/// The scope pills and the blank line under them.
const SCOPE_LINES: usize = 2;

fn render_scope_pills(frame: &mut Frame<'_>, area: Rect, state: &mut AppState) {
    let t = &state.theme;
    let width = area.width as usize;
    let total_all = state.total_local_agents();
    let proj_name = state.active_project_name();

    let all_label = if total_all > 0 {
        format!(" All projects {total_all} ")
    } else {
        " All projects ".to_owned()
    };
    let all_w = display_width(&all_label);
    let proj_budget = width.saturating_sub(all_w + 6).max(6);
    let proj_label = format!(" {} ", truncate_ellipsis(&proj_name, proj_budget));
    let proj_w = display_width(&proj_label);

    let proj_active = !state.all_projects;
    let active_pill = t.chosen_row().fg(t.accent).add_modifier(Modifier::BOLD);
    let inactive_pill = t.muted();

    let proj_x = area.x.saturating_add(1);
    let all_x = proj_x.saturating_add(proj_w as u16).saturating_add(1);
    state.ui_rects.scope_project_pill = Rect {
        x: proj_x,
        y: area.y,
        width: proj_w as u16,
        height: 1,
    };
    state.ui_rects.scope_all_pill = Rect {
        x: all_x,
        y: area.y,
        width: (all_w as u16).min(area.x.saturating_add(area.width).saturating_sub(all_x)),
        height: 1,
    };

    let line = Line::from(vec![
        Span::raw(" "),
        Span::styled(
            proj_label,
            if proj_active {
                active_pill
            } else {
                inactive_pill
            },
        ),
        Span::raw(" "),
        Span::styled(
            all_label,
            if !proj_active {
                active_pill
            } else {
                inactive_pill
            },
        ),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

/// The list's lines in order: the agents with the ones they lead nested under them, then the
/// pinned chats and the recent ones under their labels.
fn agent_lines(state: &AppState, width: usize) -> Vec<RailLine> {
    let focused = state.focus == FocusPane::RightRail;
    let rows = state.right_agent_rows();
    let t = &state.theme;

    let active_id = state.place().active_agent.as_deref();
    let show_project = state.all_projects;

    let mut lines: Vec<RailLine> = Vec::with_capacity(rows.len() + 2);

    let mut printed_pinned_header = false;
    let mut printed_recent_header = false;

    for (idx, row) in rows.iter().enumerate() {
        let is_selected = focused && idx == state.agent_selected;

        match row {
            RightAgentRow::Agent {
                agent,
                depth,
                ask_count,
            } => {
                let is_active = active_id == Some(agent.agent_id.as_str());
                let row_style = if is_selected || is_active {
                    t.chosen_row()
                } else {
                    Style::default()
                };

                let guides = tree_guides(&rows, idx, *depth);
                let mark = agent_mark(state, agent, Slot::Row, row_style);

                let status_opt =
                    agent_status_glyph(agent.group, agent.status, agent.failed, *ask_count > 0, t);

                let handle = agent.name.as_deref().map(|n| {
                    if n.starts_with('@') {
                        n.to_owned()
                    } else {
                        format!("@{n}")
                    }
                });

                // Mirror `app/src/agents/mod.rs`:
                // - Chief row: `@Chief` left + `Chief of staff` (or project name) right-aligned muted.
                // - Titled agent: title left + `@handle` right-aligned muted.
                // - Untitled agent: `@handle` left + optional project right-aligned muted.
                let (primary, trailing_meta) = if agent.chief {
                    let right = if show_project {
                        agent
                            .project_name
                            .clone()
                            .unwrap_or_else(|| "Chief of staff".to_owned())
                    } else {
                        "Chief of staff".to_owned()
                    };
                    (handle.unwrap_or_else(|| "@Chief".to_owned()), right)
                } else if agent.titled && !agent.title.trim().is_empty() {
                    let right = match (handle, show_project, agent.project_name.as_deref()) {
                        (Some(h), true, Some(p)) if *depth == 0 => format!("{p} · {h}"),
                        (Some(h), _, _) => h,
                        (None, true, Some(p)) if *depth == 0 => p.to_owned(),
                        _ => String::new(),
                    };
                    (agent.title.clone(), right)
                } else {
                    let left = handle.unwrap_or_else(|| agent.title.clone());
                    let right = if show_project && *depth == 0 {
                        agent.project_name.clone().unwrap_or_default()
                    } else {
                        String::new()
                    };
                    (left, right)
                };

                let badge = if *ask_count > 0 {
                    format!(" ?{ask_count}")
                } else if agent.unread {
                    " •".to_owned()
                } else {
                    String::new()
                };

                let badge_w = display_width(&badge);
                let max_meta = if agent.chief {
                    (width * 55 / 100).max(16)
                } else {
                    (width * 42 / 100).max(8)
                }
                .saturating_sub(badge_w);
                let meta = if trailing_meta.is_empty() {
                    String::new()
                } else {
                    format!(" {}", truncate_ellipsis(&trailing_meta, max_meta))
                };

                let status_w = if status_opt.is_some() { 2 } else { 0 };
                let left_fixed =
                    display_width(&guides) + display_width(mark.content.as_ref()) + status_w;
                let right_w = display_width(&meta) + badge_w + 1;
                let primary_budget = width.saturating_sub(left_fixed + right_w).max(5);
                let clipped_primary = truncate_ellipsis(&primary, primary_budget);
                let used = left_fixed + display_width(&clipped_primary) + right_w;
                let gap = width.saturating_sub(used);

                let primary_style = if is_active {
                    row_style.fg(t.text_primary).add_modifier(Modifier::BOLD)
                } else if agent.unread || *ask_count > 0 || agent.chief {
                    row_style.fg(t.text_primary)
                } else {
                    row_style.fg(t.text_secondary)
                };
                let badge_style = if *ask_count > 0 {
                    row_style.fg(t.warn).add_modifier(Modifier::BOLD)
                } else {
                    row_style.fg(t.text_tertiary)
                };

                let leads = matches!(
                    rows.get(idx + 1),
                    Some(RightAgentRow::Agent { depth: below, .. }) if below > depth
                );
                let kind = match (*depth, leads) {
                    (0, true) => LineKind::Parent,
                    (0, false) => LineKind::Row,
                    _ => LineKind::Nested,
                };
                let stem = Line::from(Span::styled(guides.replace(['├', '└'], "│"), t.guide()));

                let mut spans = vec![Span::styled(guides, row_style.patch(t.guide())), mark];
                if let Some((sg, sc)) = status_opt {
                    spans.push(Span::styled(format!("{sg} "), row_style.fg(sc)));
                }
                spans.push(Span::styled(clipped_primary, primary_style));
                spans.push(Span::styled(" ".repeat(gap), row_style));
                spans.push(Span::styled(meta, row_style.fg(t.text_tertiary)));
                spans.push(Span::styled(format!("{badge} "), badge_style));

                lines.push(RailLine::new(Line::from(spans), kind, Some(idx)).hanging_from(stem));
            }
            RightAgentRow::Pinned { recent } => {
                if !printed_pinned_header {
                    printed_pinned_header = true;
                    let label = subsection_header("PINNED", width, t);
                    lines.push(RailLine::new(label, LineKind::Label, None));
                }
                let row_style = if is_selected {
                    t.chosen_row()
                } else {
                    Style::default()
                };
                let mark = brand_mark(
                    state,
                    BrandMark::from_provider(&recent.provider),
                    Slot::Row,
                    row_style,
                );
                let prefix_w = display_width(mark.content.as_ref());
                let right = " ★ ".to_owned();
                let right_w = display_width(&right);
                let title_budget = width.saturating_sub(prefix_w + right_w).max(5);
                let title = truncate_ellipsis(&recent.title, title_budget);
                let gap = width.saturating_sub(prefix_w + display_width(&title) + right_w);

                let mut spans = vec![mark];
                spans.push(Span::styled(
                    title,
                    row_style.fg(if is_selected {
                        t.text_primary
                    } else {
                        t.text_secondary
                    }),
                ));
                spans.push(Span::styled(" ".repeat(gap), row_style));
                spans.push(Span::styled(right, row_style.fg(t.text_tertiary)));
                lines.push(RailLine::new(Line::from(spans), LineKind::Row, Some(idx)));
            }
            RightAgentRow::Recent { recent } => {
                if !printed_recent_header {
                    printed_recent_header = true;
                    let label = subsection_header("RECENT", width, t);
                    lines.push(RailLine::new(label, LineKind::Label, None));
                }
                let row_style = if is_selected {
                    t.chosen_row()
                } else {
                    Style::default()
                };
                let mark = brand_mark(
                    state,
                    BrandMark::from_provider(&recent.provider),
                    Slot::Row,
                    row_style,
                );
                let prefix_w = display_width(mark.content.as_ref());
                let age = format!(" {} ", state.format_age(recent.active_at));
                let right_w = display_width(&age);
                let title_budget = width.saturating_sub(prefix_w + right_w).max(5);
                let title = truncate_ellipsis(&recent.title, title_budget);
                let gap = width.saturating_sub(prefix_w + display_width(&title) + right_w);

                let mut spans = vec![mark];
                spans.push(Span::styled(
                    title,
                    row_style.fg(if is_selected {
                        t.text_primary
                    } else {
                        t.text_tertiary
                    }),
                ));
                spans.push(Span::styled(" ".repeat(gap), row_style));
                spans.push(Span::styled(age, row_style.fg(t.text_tertiary)));
                lines.push(RailLine::new(Line::from(spans), LineKind::Row, Some(idx)));
            }
        }
    }

    lines
}

/// The cells before an agent's mark: each level's guide sits in the column its parent's mark
/// is centred on, so the stem runs down from the middle of that mark.
fn tree_guides(rows: &[RightAgentRow], idx: usize, depth: usize) -> String {
    let mut out = String::new();
    for level in 1..=depth {
        let more = rows
            .iter()
            .skip(idx + 1)
            .map_while(|row| match row {
                RightAgentRow::Agent { depth, .. } => Some(*depth),
                _ => None,
            })
            .find(|&below| below <= level)
            == Some(level);
        out.push_str(match (level == depth, more) {
            (true, true) => " ├",
            (true, false) => " └",
            (false, true) => " │",
            (false, false) => "  ",
        });
    }
    out
}

fn subsection_header(label: &str, width: usize, t: &TuiTheme) -> Line<'static> {
    let lw = display_width(label);
    let rule_w = width.saturating_sub(lw + 3);
    Line::from(vec![
        Span::raw(" "),
        Span::styled(label.to_owned(), t.section_label()),
        Span::raw(" "),
        Span::styled("─".repeat(rule_w), t.hairline()),
    ])
}

fn agent_status_glyph(
    group: AgentGroup,
    status: AgentStatus,
    failed: bool,
    has_ask: bool,
    t: &TuiTheme,
) -> Option<(&'static str, ratatui::style::Color)> {
    if has_ask || group == AgentGroup::Blocked || status == AgentStatus::Blocked {
        Some(("!", t.warn))
    } else if failed {
        Some(("×", t.danger))
    } else if group == AgentGroup::Working || status == AgentStatus::Working {
        Some(("●", t.live))
    } else {
        None
    }
}
