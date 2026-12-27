//! Left Workspace Rail mirroring the Mac GUI sidebar:
//! collapsible `HOSTS` section at top and collapsible `PROJECTS` tree below
//! (`Agents`, `Changes`, `Asks` children under expanded projects).

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use sikemux_calls::hosts::Reach;
use sikemux_view::workspace::{ProjectInfo, ProjectStanding};

use crate::store::{AppState, FocusPane, LeftRow, ProjectChildKind};
use crate::text::{display_width, truncate_ellipsis};
use crate::theme::TuiTheme;
use crate::ui::rhythm::{LineKind, RailLine, Rhythm};

pub fn render_workspace_rail(frame: &mut Frame<'_>, area: Rect, state: &mut AppState) {
    state.ui_rects.left_rail = area;
    state.ui_rects.left_row_indices.clear();
    if area.width < 10 || area.height < 4 {
        return;
    }

    let focused = state.focus == FocusPane::LeftRail;
    let width = area.width as usize;
    let rows = state.left_rows();
    let mut lines: Vec<RailLine> = Vec::with_capacity(rows.len() + 2);

    let t = &state.theme;
    let active_proj = state.place().active_project.as_deref();
    let total_agents = state.total_local_agents();
    let hosts_error = state.place().hosts_error.as_deref();
    let hosts = &state.place().hosts;

    for (idx, row) in rows.iter().enumerate() {
        let is_selected = focused && idx == state.left_selected;
        let row_bg = if is_selected {
            t.chosen_row()
        } else {
            Style::default()
        };

        match row {
            LeftRow::HostsHeader => {
                let chevron = if state.hosts_collapsed { "▸" } else { "▾" };
                let header = collapsible_header(chevron, "HOSTS", width, is_selected, focused, t);
                lines.push(RailLine::new(header, LineKind::Label, Some(idx)));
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
                let host = Line::from(vec![
                    Span::styled(" ", row_bg),
                    Span::styled("● ", row_bg.fg(t.live)),
                    Span::styled(
                        label,
                        row_bg.fg(t.text_primary).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(" ".repeat(gap), row_bg),
                    Span::styled(count_label, row_bg.fg(t.text_tertiary)),
                ]);
                lines.push(RailLine::new(host, LineKind::Row, Some(idx)));

                if hosts.is_empty() && hosts_error.is_some() {
                    let note = Line::from(vec![
                        Span::raw("   "),
                        Span::styled(
                            truncate_ellipsis("Linked hosts read-only", width.saturating_sub(4)),
                            t.muted(),
                        ),
                    ]);
                    lines.push(RailLine::new(note, LineKind::Nested, None));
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
                    let linked = Line::from(vec![
                        Span::styled(" ", row_bg),
                        Span::styled(format!("{dot} "), row_bg.fg(dot_fg)),
                        Span::styled(name, row_bg.fg(t.text_secondary)),
                        Span::styled(" ".repeat(gap), row_bg),
                        Span::styled(right, row_bg.fg(t.text_tertiary)),
                    ]);
                    lines.push(RailLine::new(linked, LineKind::Row, Some(idx)));
                }
            }
            LeftRow::ProjectsHeader => {
                let chevron = if state.projects_collapsed {
                    "▸"
                } else {
                    "▾"
                };
                let header =
                    collapsible_header(chevron, "PROJECTS", width, is_selected, focused, t);
                lines.push(RailLine::new(header, LineKind::Label, Some(idx)));

                if !state.projects_collapsed && state.visible_projects().is_empty() {
                    let note = Line::from(vec![
                        Span::raw("   "),
                        Span::styled("No projects yet", t.muted()),
                    ]);
                    lines.push(RailLine::new(note, LineKind::Nested, None));
                }
            }
            LeftRow::Project { project_id } => {
                if let Some(project) = state
                    .visible_projects()
                    .into_iter()
                    .find(|p| p.id == *project_id)
                {
                    let is_active = active_proj == Some(project.id.as_str());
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
                    let mark = org_mark(project, row_bg, t);
                    let mark_w = mark
                        .as_ref()
                        .map_or(0, |mark| 1 + display_width(&mark.content));
                    let left_fixed = 3 + mark_w;
                    let name_budget = width.saturating_sub(left_fixed + right_w).max(4);
                    let name = truncate_ellipsis(&project.name, name_budget);
                    let free = width.saturating_sub(left_fixed + display_width(&name) + right_w);
                    let repos = repo_count(project)
                        .filter(|repos| display_width(repos) <= free)
                        .unwrap_or_default();
                    let gap = free - display_width(&repos);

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

                    let opened = matches!(rows.get(idx + 1), Some(LeftRow::ProjectChild { .. }));
                    let kind = if opened {
                        LineKind::Parent
                    } else {
                        LineKind::Row
                    };
                    let mut spans = vec![
                        Span::styled(format!(" {dot} "), row_bg.fg(dot_fg)),
                        Span::styled(name, name_style),
                    ];
                    if let Some(mark) = mark {
                        spans.extend([Span::styled(" ", row_bg), mark]);
                    }
                    spans.extend([
                        Span::styled(repos, row_bg.fg(t.text_tertiary)),
                        Span::styled(" ".repeat(gap), row_bg),
                        Span::styled(right_meta, meta_style),
                    ]);
                    lines.push(RailLine::new(Line::from(spans), kind, Some(idx)));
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

                let prefix = format!(" {branch_glyph} {icon} ");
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

                let line = Line::from(vec![
                    Span::styled(format!(" {branch_glyph} "), row_bg.patch(t.guide())),
                    Span::styled(format!("{icon} "), row_bg.fg(icon_fg)),
                    Span::styled(shown, text_style),
                    Span::styled(" ".repeat(gap), row_bg),
                    Span::styled(badge, row_bg.fg(badge_fg)),
                ]);
                let stem = Line::from(Span::styled(" │", t.guide()));
                lines.push(RailLine::new(line, LineKind::Nested, Some(idx)).hanging_from(stem));
            }
        }
    }

    let height = area.height as usize;
    let rhythm =
        Rhythm::roomiest(|rhythm| rhythm.lead() as usize + rhythm.height(&lines) <= height);
    let lead = rhythm.lead() as usize;
    let laid = rhythm.lay(lines, 0, height - lead.min(height), state.left_selected);

    let mut shown = vec![Line::default(); lead];
    shown.extend(laid.lines);
    state.ui_rects.left_row_indices = vec![None; lead];
    state.ui_rects.left_row_indices.extend(laid.rows);

    frame.render_widget(Paragraph::new(shown), area);
}

/// The first letter of the org that holds the project, faint once the person's access is over.
fn org_mark(project: &ProjectInfo, row: Style, t: &TuiTheme) -> Option<Span<'static>> {
    let link = project.org_project.as_ref()?;
    let letter = link
        .org_name
        .as_deref()
        .and_then(|name| name.trim().chars().next())
        .map_or_else(|| "O".to_owned(), |first| first.to_uppercase().to_string());
    if t.no_color {
        return Some(Span::styled(format!("[{letter}]"), row));
    }
    let ink = if link.is_active() {
        t.text_primary
    } else {
        t.text_disabled
    };
    Some(Span::styled(
        format!(" {letter} "),
        row.bg(t.surface_chip).fg(ink),
    ))
}

fn repo_count(project: &ProjectInfo) -> Option<String> {
    let count = project.repos.len();
    (count > 1).then(|| format!(" {count} repos"))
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
