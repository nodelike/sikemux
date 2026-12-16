//! Files Changed + structured Diff viewer powered by `git.status`, `git.diff`/`DiffRow`,
//! `changeOwners`, and `agentReview`.

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use sikemux_git::diff::{ROW_ADDED, ROW_DELETED, ROW_HIDDEN};
use sikemux_git::status::GitChange;

use crate::store::{AppState, FocusPane};
use crate::text::{display_width, truncate_ellipsis, truncate_start};
use crate::ui::rhythm::{LineKind, RailLine, Rhythm};

pub fn render_files(frame: &mut Frame<'_>, area: Rect, state: &mut AppState, show_title: bool) {
    state.ui_rects.files_list_area = Rect::default();
    state.ui_rects.files_row_indices.clear();
    if area.width < 12 || area.height < 4 {
        return;
    }
    let focused = state.focus == FocusPane::RightRail;
    let width = area.width as usize;

    if state.place().git_status.is_none() {
        let t = &state.theme;
        let mut lines = Vec::new();
        if show_title {
            lines.push(header_line("FILES", width, focused, t));
        }
        lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled("No repository selected", t.muted()),
        ]));
        frame.render_widget(Paragraph::new(lines), area);
        return;
    }

    let lines = file_lines(state, width, focused, show_title);
    let most = ((area.height as usize) * 38 / 100)
        .clamp(4, 16)
        .min(area.height.saturating_sub(3) as usize);
    let needs =
        |rhythm: Rhythm| rhythm.lead() as usize + rhythm.height(&lines) + rhythm.above_label();
    let rhythm = Rhythm::roomiest(|rhythm| needs(rhythm) <= most);
    let lead = rhythm.lead() as usize;
    let list_h = needs(rhythm).min(most);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(list_h as u16),
            Constraint::Length(1),
            Constraint::Min(3),
        ])
        .split(area);

    let (Some(&list_area), Some(&sep_area), Some(&diff_area)) =
        (chunks.first(), chunks.get(1), chunks.get(2))
    else {
        return;
    };

    let laid = rhythm.lay(lines, 1, list_h - lead.min(list_h), state.file_selected);
    let mut shown = vec![Line::default(); lead];
    shown.extend(laid.lines);
    state.ui_rects.files_list_area = list_area;
    state.ui_rects.files_row_indices = vec![None; lead];
    state.ui_rects.files_row_indices.extend(laid.rows);
    frame.render_widget(Paragraph::new(shown), list_area);

    let t = &state.theme;
    // Hairline separator with selected file name
    let diff_title = state.place().selected_file.as_deref().unwrap_or("Diff");
    frame.render_widget(
        Paragraph::new(header_line(
            &truncate_start(diff_title, width.saturating_sub(4)),
            width,
            false,
            t,
        )),
        sep_area,
    );

    let diff_rows = &state.place().file_diff;
    let mut dlines = Vec::new();
    let view_h = diff_area.height as usize;

    if diff_rows.is_empty() {
        dlines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled("Select a file to inspect its diff", t.muted()),
        ]));
    } else {
        let max_scroll = diff_rows.len().saturating_sub(view_h);
        let scroll = state.place().diff_scroll.min(max_scroll);
        let code_budget = width.saturating_sub(8).max(6);
        for row in diff_rows.iter().skip(scroll).take(view_h) {
            if row.0 == ROW_HIDDEN {
                let msg = format!("  ··· {} unchanged lines ···", row.1);
                dlines.push(Line::from(Span::styled(
                    truncate_ellipsis(&msg, width),
                    t.muted(),
                )));
                continue;
            }
            let (sign, sign_fg, text_fg, ground) = match row.0 {
                ROW_ADDED => ("+ ", t.git_add, t.text_primary, t.tint_add),
                ROW_DELETED => ("- ", t.git_del, t.text_secondary, t.tint_del),
                _ => ("  ", t.text_tertiary, t.text_secondary, Color::Reset),
            };
            let on = Style::default().bg(ground);
            let text = truncate_ellipsis(&row.2, code_budget);
            let pad = width.saturating_sub(7 + display_width(&text));
            dlines.push(Line::from(vec![
                Span::styled(format!("{:>4} ", row.1), on.patch(t.faint())),
                Span::styled(sign, on.fg(sign_fg).add_modifier(Modifier::BOLD)),
                Span::styled(text, on.fg(text_fg)),
                Span::styled(" ".repeat(pad), on),
            ]));
        }
    }
    frame.render_widget(Paragraph::new(dlines), diff_area);
}

/// The changed files under the label that says which branch they are on.
fn file_lines(state: &AppState, width: usize, focused: bool, show_title: bool) -> Vec<RailLine> {
    let Some(status) = &state.place().git_status else {
        return Vec::new();
    };
    let t = &state.theme;
    let count = status.files.len();
    let ahead_str = if status.ahead > 0 {
        format!(" ↑{}", status.ahead)
    } else {
        String::new()
    };
    let branch_label = if show_title {
        format!(
            "FILES ({}{ahead_str} · {count})",
            truncate_ellipsis(&status.branch, 14)
        )
    } else {
        format!(
            "{}{ahead_str} · {count} changed",
            truncate_ellipsis(&status.branch, 16)
        )
    };
    let label = header_line(&branch_label, width, focused, t);
    let mut lines = vec![RailLine::new(label, LineKind::Label, None)];

    if status.files.is_empty() {
        let clean = Line::from(vec![
            Span::raw(" "),
            Span::styled("Working tree clean", Style::default().fg(t.live)),
        ]);
        lines.push(RailLine::new(clean, LineKind::Nested, None));
        return lines;
    }

    let owners = state.place().change_owners.as_ref();
    for (idx, file) in status.files.iter().enumerate() {
        let is_sel = idx == state.file_selected;
        let row_style = if is_sel {
            t.chosen_row()
        } else {
            Style::default()
        };
        let (badge, badge_color) = file_change_badge(file.index, file.worktree, t);
        let owner_tag = owners
            .and_then(|o| {
                let fo = o.files.iter().find(|f| f.path == file.path)?;
                let first_author = fo.lines.first().map(|r| r.author)?;
                o.authors.get(first_author).map(|a| format!(" @{}", a.name))
            })
            .unwrap_or_default();

        let owner_w = display_width(&owner_tag);
        let path_budget = width.saturating_sub(5 + owner_w).max(6);
        let shown_path = truncate_start(&file.path, path_budget);
        let pad = width.saturating_sub(4 + display_width(&shown_path) + owner_w);

        let line = Line::from(vec![
            Span::styled(" ", row_style),
            Span::styled(
                format!("{badge} "),
                row_style.fg(badge_color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                shown_path,
                row_style.fg(if is_sel {
                    t.text_primary
                } else {
                    t.text_secondary
                }),
            ),
            Span::styled(" ".repeat(pad), row_style),
            Span::styled(owner_tag, row_style.fg(t.accent)),
        ]);
        lines.push(RailLine::new(line, LineKind::Row, Some(idx)));
    }
    lines
}

fn file_change_badge(
    index: GitChange,
    worktree: GitChange,
    t: &crate::theme::TuiTheme,
) -> (&'static str, Color) {
    let eff = if worktree != GitChange::Unchanged {
        worktree
    } else {
        index
    };
    match eff {
        GitChange::Added | GitChange::Untracked => ("A", t.git_add),
        GitChange::Deleted => ("D", t.git_del),
        GitChange::Renamed | GitChange::Copied => ("R", t.accent),
        GitChange::Unmerged => ("!", t.danger),
        _ => ("M", t.git_mod),
    }
}

fn header_line(
    label: &str,
    width: usize,
    focused: bool,
    t: &crate::theme::TuiTheme,
) -> Line<'static> {
    let style = if focused {
        Style::default().fg(t.accent).add_modifier(Modifier::BOLD)
    } else {
        t.section_label()
    };
    let lw = display_width(label);
    let rule_w = width.saturating_sub(lw + 3);
    Line::from(vec![
        Span::raw(" "),
        Span::styled(label.to_owned(), style),
        Span::raw(" "),
        Span::styled("─".repeat(rule_w), t.hairline()),
    ])
}
