//! Right Rail `AGENTS` tab mirroring the Mac GUI (`app/src/agents/mod.rs`):
//! project scope pills (`[<project>]` | `[All projects N]`), `@Chief` row (`Chief of staff`),
//! titled agent rows (`Title` left + `@name` right-aligned muted), subagent `└` tree nesting,
//! `PINNED` chats, and `RECENT` chats with relative ages (`39m`, `1h`, `1d`).

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use sikemux_wire::protocol::{AgentGroup, AgentStatus};

use crate::graphics::BrandMark;
use crate::store::{AppState, FocusPane, RightAgentRow};
use crate::text::{display_width, truncate_ellipsis};
use crate::theme::TuiTheme;
use crate::ui::rail::provider_mark;

pub fn render_agents_tab(frame: &mut Frame<'_>, area: Rect, state: &mut AppState) {
    state.ui_rects.scope_project_pill = Rect::default();
    state.ui_rects.scope_all_pill = Rect::default();
    state.ui_rects.agents_list_area = Rect::default();
    state.ui_rects.agents_row_indices.clear();

    if area.width < 12 || area.height < 4 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(2),
        ])
        .split(area);
    let (Some(&scope_area), Some(&list_area)) = (chunks.first(), chunks.get(2)) else {
        return;
    };

    render_scope_pills(frame, scope_area, state);
    render_agents_list(frame, list_area, state);
}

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

fn render_agents_list(frame: &mut Frame<'_>, area: Rect, state: &mut AppState) {
    state.ui_rects.agents_list_area = area;
    let focused = state.focus == FocusPane::RightRail;
    let width = area.width as usize;
    let rows = state.right_agent_rows();
    let max_lines = area.height as usize;

    let t = &state.theme;
    if rows.is_empty() {
        let lines = vec![
            Line::default(),
            Line::from(vec![
                Span::raw(" "),
                Span::styled("No agents in this scope (press n)", t.muted()),
            ]),
        ];
        frame.render_widget(Paragraph::new(lines), area);
        return;
    }

    let active_id = state.place().active_agent.as_deref();
    let show_project = state.all_projects;

    let mut visual_lines: Vec<Line<'static>> = Vec::with_capacity(rows.len() + 6);
    let mut visual_row_map: Vec<Option<usize>> = Vec::with_capacity(rows.len() + 6);
    let mut selected_visual_line: usize = 0;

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
                if idx == state.agent_selected {
                    selected_visual_line = visual_lines.len();
                }
                let is_active = active_id == Some(agent.agent_id.as_str());
                let row_style = if is_selected || is_active {
                    t.chosen_row()
                } else {
                    Style::default()
                };

                let indent = tree_guides(&rows, idx, *depth);
                let row_bg = row_style.bg.unwrap_or(Color::Reset);
                let gfx_icon = state.graphics.agent_span(
                    agent,
                    state.agent_face(agent),
                    state.face_style_on(),
                    t.dark,
                    row_bg,
                );
                let mark_w = if gfx_icon.is_some() {
                    usize::from(state.graphics.icon_cols()) + 1
                } else {
                    2
                };

                let (mark, mark_fg) = if agent.chief {
                    ("◆", t.accent)
                } else {
                    (provider_mark(&agent.cli), t.brand_color(&agent.cli))
                };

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
                let left_fixed = display_width(&indent) + mark_w + status_w;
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

                let mut spans = vec![Span::styled(indent, row_style.patch(t.guide()))];
                if let Some(icon) = gfx_icon {
                    spans.push(icon);
                    spans.push(Span::styled(" ", row_style));
                } else {
                    spans.push(Span::styled(format!("{mark} "), row_style.fg(mark_fg)));
                }
                if let Some((sg, sc)) = status_opt {
                    spans.push(Span::styled(format!("{sg} "), row_style.fg(sc)));
                }
                spans.push(Span::styled(clipped_primary, primary_style));
                spans.push(Span::styled(" ".repeat(gap), row_style));
                spans.push(Span::styled(meta, row_style.fg(t.text_tertiary)));
                spans.push(Span::styled(format!("{badge} "), badge_style));

                visual_lines.push(Line::from(spans));
                visual_row_map.push(Some(idx));
            }
            RightAgentRow::Pinned { recent } => {
                if !printed_pinned_header {
                    printed_pinned_header = true;
                    if !visual_lines.is_empty() {
                        visual_lines.push(Line::default());
                        visual_row_map.push(None);
                    }
                    visual_lines.push(subsection_header("PINNED", width, t));
                    visual_row_map.push(None);
                }
                if idx == state.agent_selected {
                    selected_visual_line = visual_lines.len();
                }
                let row_style = if is_selected {
                    t.chosen_row()
                } else {
                    Style::default()
                };
                let row_bg = row_style.bg.unwrap_or(Color::Reset);
                let gfx_icon = state.graphics.brand_span(
                    BrandMark::from_provider(&recent.provider),
                    t.dark,
                    row_bg,
                );
                let prefix_w = if gfx_icon.is_some() {
                    usize::from(state.graphics.icon_cols()) + 2
                } else {
                    3
                };
                let mark = provider_mark(&recent.provider);
                let brand_fg = t.brand_color(&recent.provider);
                let right = " ★ ".to_owned();
                let right_w = display_width(&right);
                let title_budget = width.saturating_sub(prefix_w + right_w).max(5);
                let title = truncate_ellipsis(&recent.title, title_budget);
                let gap = width.saturating_sub(prefix_w + display_width(&title) + right_w);

                let mut spans = vec![Span::styled(" ", row_style)];
                if let Some(icon) = gfx_icon {
                    spans.push(icon);
                    spans.push(Span::styled(" ", row_style));
                } else {
                    spans.push(Span::styled(format!("{mark} "), row_style.fg(brand_fg)));
                }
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
                visual_lines.push(Line::from(spans));
                visual_row_map.push(Some(idx));
            }
            RightAgentRow::Recent { recent } => {
                if !printed_recent_header {
                    printed_recent_header = true;
                    if !visual_lines.is_empty() {
                        visual_lines.push(Line::default());
                        visual_row_map.push(None);
                    }
                    visual_lines.push(subsection_header("RECENT", width, t));
                    visual_row_map.push(None);
                }
                if idx == state.agent_selected {
                    selected_visual_line = visual_lines.len();
                }
                let row_style = if is_selected {
                    t.chosen_row()
                } else {
                    Style::default()
                };
                let row_bg = row_style.bg.unwrap_or(Color::Reset);
                let gfx_icon = state.graphics.brand_span(
                    BrandMark::from_provider(&recent.provider),
                    t.dark,
                    row_bg,
                );
                let prefix_w = if gfx_icon.is_some() {
                    usize::from(state.graphics.icon_cols()) + 2
                } else {
                    3
                };
                let mark = provider_mark(&recent.provider);
                let brand_fg = t.brand_color(&recent.provider);
                let age = format!(" {} ", state.format_age(recent.active_at));
                let right_w = display_width(&age);
                let title_budget = width.saturating_sub(prefix_w + right_w).max(5);
                let title = truncate_ellipsis(&recent.title, title_budget);
                let gap = width.saturating_sub(prefix_w + display_width(&title) + right_w);

                let mut spans = vec![Span::styled(" ", row_style)];
                if let Some(icon) = gfx_icon {
                    spans.push(icon);
                    spans.push(Span::styled(" ", row_style));
                } else {
                    spans.push(Span::styled(format!("{mark} "), row_style.fg(brand_fg)));
                }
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
                visual_lines.push(Line::from(spans));
                visual_row_map.push(Some(idx));
            }
        }
    }

    let scroll = if selected_visual_line >= max_lines {
        selected_visual_line.saturating_sub(max_lines.saturating_sub(1))
    } else {
        0
    };
    let visible: Vec<Line<'static>> = visual_lines
        .into_iter()
        .skip(scroll)
        .take(max_lines)
        .collect();
    state.ui_rects.agents_row_indices = visual_row_map
        .into_iter()
        .skip(scroll)
        .take(max_lines)
        .collect();

    frame.render_widget(Paragraph::new(visible), area);
}

/// The cells before an agent's mark: each level's guide sits under its parent's mark.
fn tree_guides(rows: &[RightAgentRow], idx: usize, depth: usize) -> String {
    let mut out = String::from(" ");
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
            (true, true) => "├ ",
            (true, false) => "└ ",
            (false, true) => "│ ",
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
