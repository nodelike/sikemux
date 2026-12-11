//! Left Workspace Rail mirroring the Mac GUI sidebar:
//! collapsible `HOSTS` section at top and collapsible `PROJECTS` tree below
//! (`Agents`, `Changes`, `Asks` children under expanded projects).

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use sikemux_calls::hosts::Reach;
use sikemux_view::workspace::ProjectStanding;

use crate::store::{AppState, FocusPane, LeftRow, ProjectChildKind};
use crate::text::{display_width, truncate_ellipsis};
use crate::theme::TuiTheme;

pub fn render_workspace_rail(frame: &mut Frame<'_>, area: Rect, state: &mut AppState) {
    state.ui_rects.left_rail = area;
    state.ui_rects.left_row_indices.clear();
    if area.width < 10 || area.height < 4 {
        return;
    }

    let focused = state.focus == FocusPane::LeftRail;
    let width = area.width as usize;
    let rows = state.left_rows();
    let max_lines = area.height as usize;

    // Build visual lines alongside a parallel selectable-row index map so clicks & scrolling
    // stay 1:1 even when spacers or quiet status lines are inserted.
    let mut visual_lines: Vec<Line<'static>> = Vec::with_capacity(rows.len() + 4);
    let mut visual_row_map: Vec<Option<usize>> = Vec::with_capacity(rows.len() + 4);
    let mut selected_visual_line: usize = 0;

    let t = &state.theme;
    let active_proj = state.place().active_project.as_deref();
    let total_agents = state.total_local_agents();
    let hosts_error = state.place().hosts_error.as_deref();
    let hosts = &state.place().hosts;

    for (idx, row) in rows.iter().enumerate() {
        let is_selected = focused && idx == state.left_selected;
        if idx == state.left_selected {
            selected_visual_line = visual_lines.len();
        }
        let row_bg = if is_selected {
            t.chosen_row()
        } else {
            Style::default()
        };

        match row {
            LeftRow::HostsHeader => {
                let chevron = if state.hosts_collapsed { "▸" } else { "▾" };
                visual_lines.push(collapsible_header(
                    chevron,
                    "HOSTS",
                    width,
                    is_selected,
                    focused,
                    t,
                ));
                visual_row_map.push(Some(idx));
            }
            LeftRow::ThisHost => {
                let count_label = if total_agents == 1 {
                    " 1 agent ".to_owned()
                } else {
                    format!(" {total_agents} agents ")
                };
                let right_w = display_width(&count_label);
                let name_budget = width.saturating_sub(4 + right_w).max(4);
                let label = truncate_ellipsis("This host", name_budget);
                let gap = width.saturating_sub(3 + display_width(&label) + right_w);
                visual_lines.push(Line::from(vec![
                    Span::styled(" ", row_bg),
                    Span::styled("● ", row_bg.fg(t.live)),
                    Span::styled(
                        label,
                        row_bg.fg(t.text_primary).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(" ".repeat(gap), row_bg),
                    Span::styled(count_label, row_bg.fg(t.text_tertiary)),
                ]));
                visual_row_map.push(Some(idx));

                if hosts.is_empty() && hosts_error.is_some() {
                    visual_lines.push(Line::from(vec![
                        Span::raw("   "),
                        Span::styled(
                            truncate_ellipsis("Linked hosts read-only", width.saturating_sub(4)),
                            t.muted(),
                        ),
                    ]));
                    visual_row_map.push(None);
                }
            }
            LeftRow::LinkedHost { index } => {
                if let Some(host) = hosts.get(*index) {
                    let (dot, dot_fg, reach_txt) = match host.reach {
                        Reach::Connected => ("●", t.live, "on"),
                        Reach::Connecting => ("◐", t.warn, "…"),
                        Reach::Away => ("○", t.text_tertiary, "away"),
                        Reach::Failed => ("×", t.danger, "err"),
                    };
                    let right = format!(" {reach_txt} ");
                    let right_w = display_width(&right);
                    let name_budget = width.saturating_sub(4 + right_w).max(4);
                    let name = truncate_ellipsis(&host.name, name_budget);
                    let gap = width.saturating_sub(3 + display_width(&name) + right_w);
                    visual_lines.push(Line::from(vec![
                        Span::styled(" ", row_bg),
                        Span::styled(format!("{dot} "), row_bg.fg(dot_fg)),
                        Span::styled(name, row_bg.fg(t.text_secondary)),
                        Span::styled(" ".repeat(gap), row_bg),
                        Span::styled(right, row_bg.fg(t.text_tertiary)),
                    ]));
                    visual_row_map.push(Some(idx));
                }
            }
            LeftRow::ProjectsHeader => {
                if !visual_lines.is_empty() {
                    visual_lines.push(Line::default());
                    visual_row_map.push(None);
                    if idx == state.left_selected {
                        selected_visual_line = visual_lines.len();
                    }
                }
                let chevron = if state.projects_collapsed {
                    "▸"
                } else {
                    "▾"
                };
                visual_lines.push(collapsible_header(
                    chevron,
                    "PROJECTS",
                    width,
                    is_selected,
                    focused,
                    t,
                ));
                visual_row_map.push(Some(idx));

                if !state.projects_collapsed && state.visible_projects().is_empty() {
                    visual_lines.push(Line::from(vec![
                        Span::raw("  "),
                        Span::styled("No projects yet", t.muted()),
                    ]));
                    visual_row_map.push(None);
                }
            }
            LeftRow::Project { project_id } => {
                if let Some(project) = state
                    .visible_projects()
                    .into_iter()
                    .find(|p| p.id == *project_id)
                {
                    let is_active = active_proj == Some(project.id.as_str());
                    let is_expanded = state.expanded_projects.contains(&project.id);
                    let chevron = if is_expanded { "▾" } else { "▸" };
                    let (dot, dot_fg) = match project.standing {
                        ProjectStanding::NeedsYou => ("●", t.warn),
                        ProjectStanding::AtWork => ("●", t.live),
                        _ => ("◦", t.text_tertiary),
                    };

                    let open_asks = state
                        .project_open_asks(&project.id)
                        .max(project.calls as usize);
                    let agent_count = state
                        .project_agent_count(&project.id)
                        .max(project.agents as usize);
                    let right_meta = if open_asks > 0 {
                        format!(" !{open_asks} ")
                    } else if agent_count > 0 {
                        format!(" {agent_count} ")
                    } else {
                        " ".to_owned()
                    };
                    let right_w = display_width(&right_meta);
                    let left_fixed = 5; // " ▾ ● "
                    let name_budget = width.saturating_sub(left_fixed + right_w).max(4);
                    let name = truncate_ellipsis(&project.name, name_budget);
                    let gap = width.saturating_sub(left_fixed + display_width(&name) + right_w);

                    let name_style = if is_active {
                        row_bg.fg(t.text_primary).add_modifier(Modifier::BOLD)
                    } else {
                        row_bg.fg(t.text_secondary)
                    };
                    let meta_style = if open_asks > 0 {
                        row_bg.fg(t.warn).add_modifier(Modifier::BOLD)
                    } else if is_active {
                        row_bg.fg(t.accent)
                    } else {
                        row_bg.fg(t.text_tertiary)
                    };
                    let chevron_fg = if is_active { t.accent } else { t.text_tertiary };

                    visual_lines.push(Line::from(vec![
                        Span::styled(" ", row_bg),
                        Span::styled(format!("{chevron} "), row_bg.fg(chevron_fg)),
                        Span::styled(format!("{dot} "), row_bg.fg(dot_fg)),
                        Span::styled(name, name_style),
                        Span::styled(" ".repeat(gap), row_bg),
                        Span::styled(right_meta, meta_style),
                    ]));
                    visual_row_map.push(Some(idx));
                }
            }
            LeftRow::ProjectChild { project_id, kind } => {
                let project = state
                    .visible_projects()
                    .into_iter()
                    .find(|p| p.id == *project_id);
                let is_last_child = rows
                    .get(idx + 1)
                    .is_none_or(|next| !matches!(next, LeftRow::ProjectChild { .. }));
                let branch_glyph = if is_last_child { "└" } else { "├" };

                let (icon, label, badge, badge_fg, highlighted) = match kind {
                    ProjectChildKind::Agents => {
                        let count = project
                            .map(|p| state.project_agent_count(&p.id).max(p.agents as usize))
                            .unwrap_or(0);
                        let badge = if count > 0 {
                            format!(" {count} ")
                        } else {
                            " ".to_owned()
                        };
                        let active_here = active_proj == Some(project_id.as_str())
                            && state.right_tab == crate::store::RightTab::Agents
                            && !state.all_projects;
                        ("◎", "Agents", badge, t.text_tertiary, active_here)
                    }
                    ProjectChildKind::Changes => {
                        let (files, ahead) = project
                            .and_then(|p| p.git.as_ref())
                            .map(|g| (g.files, g.ahead))
                            .unwrap_or((0, 0));
                        let badge = match (files, ahead) {
                            (0, 0) => " ".to_owned(),
                            (f, 0) => format!(" {f} "),
                            (0, a) => format!(" ↑{a} "),
                            (f, a) => format!(" {f} ↑{a} "),
                        };
                        let fg = if files > 0 {
                            t.git_mod
                        } else {
                            t.text_tertiary
                        };
                        let active_here = active_proj == Some(project_id.as_str())
                            && state.right_tab == crate::store::RightTab::Files;
                        ("±", "Changes", badge, fg, active_here)
                    }
                    ProjectChildKind::Asks => {
                        let asks = project
                            .map(|p| state.project_open_asks(&p.id).max(p.calls as usize))
                            .unwrap_or(0);
                        let badge = if asks > 0 {
                            format!(" {asks} ")
                        } else {
                            " ".to_owned()
                        };
                        ("!", "Asks", badge, t.warn, false)
                    }
                };

                let prefix = format!("   {branch_glyph} {icon} ");
                let left_fixed = display_width(&prefix);
                let right_w = display_width(&badge);
                let label_budget = width.saturating_sub(left_fixed + right_w).max(4);
                let shown = truncate_ellipsis(label, label_budget);
                let gap = width.saturating_sub(left_fixed + display_width(&shown) + right_w);

                let text_style = if highlighted {
                    row_bg.fg(t.accent).add_modifier(Modifier::BOLD)
                } else if is_selected {
                    row_bg.fg(t.text_primary)
                } else {
                    row_bg.fg(t.text_secondary)
                };
                let icon_fg = if highlighted {
                    t.accent
                } else if matches!(kind, ProjectChildKind::Asks) {
                    t.warn
                } else {
                    t.text_tertiary
                };

                visual_lines.push(Line::from(vec![
                    Span::styled(format!("   {branch_glyph} "), row_bg.patch(t.guide())),
                    Span::styled(format!("{icon} "), row_bg.fg(icon_fg)),
                    Span::styled(shown, text_style),
                    Span::styled(" ".repeat(gap), row_bg),
                    Span::styled(badge, row_bg.fg(badge_fg)),
                ]));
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
    state.ui_rects.left_row_indices = visual_row_map
        .into_iter()
        .skip(scroll)
        .take(max_lines)
        .collect();

    frame.render_widget(Paragraph::new(visible), area);
}

fn collapsible_header(
    chevron: &str,
    label: &str,
    width: usize,
    is_selected: bool,
    focused: bool,
    t: &TuiTheme,
) -> Line<'static> {
    let row_bg = if is_selected {
        t.chosen_row()
    } else {
        Style::default()
    };
    let label_style = if is_selected || focused {
        row_bg.fg(t.accent).add_modifier(Modifier::BOLD)
    } else {
        row_bg.fg(t.text_tertiary).add_modifier(Modifier::BOLD)
    };
    let prefix = format!(" {chevron} {label} ");
    let pw = display_width(&prefix);
    let rule_w = width.saturating_sub(pw);
    Line::from(vec![
        Span::styled(format!(" {chevron} "), row_bg.fg(t.text_tertiary)),
        Span::styled(label.to_owned(), label_style),
        Span::styled(" ", row_bg),
        Span::styled("─".repeat(rule_w), row_bg.patch(t.hairline())),
    ])
}

pub fn provider_mark(provider: &str) -> &'static str {
    let lower = provider.to_ascii_lowercase();
    if lower.contains("claude") {
        "✦"
    } else if lower.contains("codex") || lower.contains("openai") {
        "◈"
    } else if lower.contains("gemini") || lower.contains("antigravity") {
        "◆"
    } else if lower.contains("opencode") {
        "◇"
    } else if lower.contains("hermes") {
        "▲"
    } else {
        "●"
    }
}
