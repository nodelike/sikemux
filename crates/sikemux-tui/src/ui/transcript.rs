//! The chat's reading column: prompts as right-aligned bubbles, replies as prose, and a
//! finished turn's work folded behind one quiet line. Virtualized, and anchored by row so a
//! resize never moves the reading position.

use std::collections::HashSet;

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use sikemux_view::chat::{
    AgentLetter, ChatActivity, ChatMessage, ChatPart, ChatRole, LetterKind, SentChipKind,
    SubagentState, TeamLine, ToolAction, ToolCall, ToolStatus, WorkFold,
};
use sikemux_view::turn::{TurnPhase, TurnWaitKind};

use crate::graphics::BrandMark;
use crate::markdown::{self, Prose};
use crate::store::chat::ChatStore;
use crate::store::{AppState, ConnectionState, FocusPane};
use crate::text::{
    clip_line, display_width, line_width, truncate_ellipsis, wrap_plain_adaptive, wrap_styled_runs,
    StyledRun,
};
use crate::theme::TuiTheme;
use crate::ui::rail::provider_mark;
use crate::ui::{reading_column, TEXT_INSET};

const QUIET_THOUGHT_LINES: usize = 3;
const NOTICE_LINES: usize = 2;

pub struct RenderedTranscript {
    pub row_heights: Vec<(String, usize)>,
    pub viewport_height: usize,
}

struct Look<'a> {
    state: &'a AppState,
    chat: &'a ChatStore,
    theme: &'a TuiTheme,
    width: usize,
    brand: BrandMark,
    mark: &'static str,
    mark_fg: Color,
}

struct Block {
    id: String,
    lines: Vec<Line<'static>>,
    find_hit: bool,
}

pub fn render_transcript(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
) -> RenderedTranscript {
    let viewport = area.height as usize;
    let nothing = || RenderedTranscript {
        row_heights: Vec::new(),
        viewport_height: viewport,
    };
    let column = reading_column(area);
    if column.width < 12 || area.height < 2 {
        return nothing();
    }
    let text_area = Rect {
        x: column.x.saturating_add(TEXT_INSET),
        width: column.width.saturating_sub(TEXT_INSET * 2),
        ..column
    };
    let width = text_area.width as usize;
    let t = &state.theme;

    let Some(chat) = state.active_chat() else {
        frame.render_widget(Paragraph::new(render_empty_state(state, width)), text_area);
        return nothing();
    };

    let (brand, mark, mark_fg) = match state.active_agent_shown() {
        Some(agent) if agent.chief => (BrandMark::Sikemux, "◆", t.accent),
        Some(agent) => (
            BrandMark::from_provider(&agent.cli),
            provider_mark(&agent.cli),
            t.brand_color(&agent.cli),
        ),
        None => (BrandMark::Agent, "●", t.accent),
    };
    let look = Look {
        state,
        chat,
        theme: t,
        width,
        brand,
        mark,
        mark_fg,
    };

    let mut blocks: Vec<Block> = Vec::new();

    if chat.view.older_before.is_some() {
        let label = if chat.loading_older {
            "Loading earlier turns…"
        } else {
            "↑ Earlier turns · p to load"
        };
        blocks.push(Block {
            id: "__older__".to_owned(),
            lines: vec![centered(label, width, t.muted()), Line::default()],
            find_hit: false,
        });
    }

    let mut seen_folds: HashSet<String> = HashSet::new();
    let find_hits: HashSet<&str> = chat.find_rows.iter().map(String::as_str).collect();
    let mut after_rows = false;
    for msg in &chat.view.rows {
        let (lines, rows_only) = match msg.role {
            ChatRole::User => (user_block(msg, &look, &mut seen_folds), false),
            ChatRole::Assistant => assistant_block(msg, &look, &mut seen_folds),
        };
        if lines.is_empty() {
            continue;
        }
        if rows_only && after_rows {
            if let Some(above) = blocks.last_mut() {
                above.lines.pop();
            }
        }
        after_rows = rows_only;
        blocks.push(Block {
            id: msg.id.clone(),
            lines,
            find_hit: find_hits.contains(msg.id.as_str()),
        });
    }

    if let Some(line) = status_line(&look) {
        blocks.push(Block {
            id: "__activity__".to_owned(),
            lines: vec![line, Line::default()],
            find_hit: false,
        });
    }

    if let Some(err) = &chat.view.head.error {
        let lines = wrap_plain_adaptive(err, width.saturating_sub(2))
            .into_iter()
            .enumerate()
            .map(|(idx, text)| {
                Line::from(vec![
                    Span::styled(
                        if idx == 0 { "× " } else { "  " }.to_owned(),
                        Style::default().fg(t.danger),
                    ),
                    Span::styled(text, Style::default().fg(t.danger)),
                ])
            })
            .collect();
        blocks.push(Block {
            id: "__error__".to_owned(),
            lines,
            find_hit: false,
        });
    }

    let row_heights: Vec<(String, usize)> = blocks
        .iter()
        .map(|block| (block.id.clone(), block.lines.len()))
        .collect();
    let total_lines: usize = row_heights.iter().map(|(_, h)| *h).sum();
    let top_line = chat.resolve_top_line(&row_heights, viewport);

    let mut visible: Vec<Line<'static>> = Vec::with_capacity(viewport);
    let mut find_marks: Vec<u16> = Vec::new();
    let mut cursor = 0usize;
    let end_line = top_line.saturating_add(viewport);
    for block in blocks {
        let block_end = cursor.saturating_add(block.lines.len());
        if block_end <= top_line {
            cursor = block_end;
            continue;
        }
        if cursor >= end_line {
            break;
        }
        if block.find_hit && cursor >= top_line {
            find_marks.push(cursor.saturating_sub(top_line) as u16);
        }
        let skip = top_line.saturating_sub(cursor);
        let take = end_line.saturating_sub(cursor.max(top_line));
        visible.extend(block.lines.into_iter().skip(skip).take(take));
        cursor = block_end;
    }

    frame.render_widget(Paragraph::new(visible), text_area);

    for offset in find_marks {
        if let Some(cell) = frame
            .buffer_mut()
            .cell_mut((column.x, area.y.saturating_add(offset)))
        {
            cell.set_symbol("★");
            cell.set_style(Style::default().fg(t.warn));
        }
    }

    if total_lines > viewport && area.width > 4 {
        let max_scroll = total_lines.saturating_sub(viewport).max(1);
        let thumb_y = area
            .y
            .saturating_add(((top_line * (viewport.saturating_sub(1))) / max_scroll) as u16);
        let x = area.x.saturating_add(area.width.saturating_sub(1));
        let style = if state.focus == FocusPane::Transcript {
            Style::default().fg(t.accent)
        } else {
            t.guide()
        };
        if let Some(cell) = frame.buffer_mut().cell_mut((x, thumb_y)) {
            cell.set_symbol("┃");
            cell.set_style(style);
        }
    }

    RenderedTranscript {
        row_heights,
        viewport_height: viewport,
    }
}

fn centered(text: &str, width: usize, style: Style) -> Line<'static> {
    let shown = truncate_ellipsis(text, width);
    let left = width.saturating_sub(display_width(&shown)) / 2;
    Line::from(vec![
        Span::raw(" ".repeat(left)),
        Span::styled(shown, style),
    ])
}

fn at_name(name: &str) -> String {
    if name.starts_with('@') {
        name.to_owned()
    } else {
        format!("@{name}")
    }
}

/// How long something took: milliseconds under a second, then a running clock to the second.
fn took(ms: u64) -> String {
    let seconds = (ms + 500) / 1000;
    match (ms, seconds) {
        (0..1000, _) => format!("{ms}ms"),
        (_, s) if s < 60 => format!("{s}s"),
        (_, s) if s < 3600 => format!("{}m {:02}s", s / 60, s % 60),
        (_, s) => format!("{}h {:02}m", s / 3600, s / 60 % 60),
    }
}

/// A reply's text without the lone dash some agents write between their tool calls.
fn tidy(text: &str) -> &str {
    let text = text.trim();
    let text = text.strip_suffix("\n-").unwrap_or(text).trim_end();
    if text == "-" {
        ""
    } else {
        text
    }
}

fn user_block(
    msg: &ChatMessage,
    look: &Look<'_>,
    seen: &mut HashSet<String>,
) -> Vec<Line<'static>> {
    if msg.team.is_some() || !msg.letters.is_empty() {
        return team_block(msg, look, seen);
    }
    let t = look.theme;
    let width = look.width;
    let ink = t.text();

    let code = if t.no_color {
        Style::default()
    } else {
        Style::default().fg(t.code_ink).bg(t.code_tint)
    };

    let mut runs: Vec<StyledRun> = Vec::new();
    if msg.spans.is_empty() {
        for path in &msg.attachments {
            let name = path.rsplit('/').next().unwrap_or(path);
            runs.extend(markdown::pill(
                &truncate_ellipsis(name, 24),
                t,
                Color::Reset,
            ));
            runs.push(StyledRun::new(" ", ink));
        }
        let text: Vec<&str> = msg
            .parts
            .iter()
            .filter_map(|part| match part {
                ChatPart::Text { text, .. } => Some(text.trim()),
                _ => None,
            })
            .collect();
        typed_runs(&text.join("\n"), ink, code, &mut runs);
    } else {
        let last = msg.spans.len().saturating_sub(1);
        for (idx, span) in msg.spans.iter().enumerate() {
            match &span.chip {
                Some(chip) => {
                    let label = match chip.kind {
                        SentChipKind::Image => chip.label.replace('#', ""),
                        _ => chip.label.clone(),
                    };
                    runs.extend(markdown::pill(&label, t, Color::Reset));
                }
                None => {
                    let text = match idx {
                        0 => span.text.trim_start(),
                        _ => span.text.as_str(),
                    };
                    let text = if idx == last { text.trim_end() } else { text };
                    typed_runs(text, ink, code, &mut runs);
                }
            }
        }
    }

    let widest = (width * 74 / 100).max(20).min(width);
    let wrapped = wrap_styled_runs(
        &runs,
        widest.saturating_sub(4).max(8),
        Vec::new(),
        Vec::new(),
    );
    let inner = wrapped.iter().map(line_width).max().unwrap_or(0).max(1);
    let bubble_w = (inner + 4).min(width);
    let left = " ".repeat(width.saturating_sub(bubble_w));

    let edge = t.bubble_edge();
    let border = |start: &str, end: &str| -> Line<'static> {
        Line::from(vec![
            Span::raw(left.clone()),
            Span::styled(
                format!("{start}{}{end}", "─".repeat(bubble_w.saturating_sub(2))),
                edge,
            ),
        ])
    };
    let mut out = Vec::with_capacity(wrapped.len() + 4);
    out.push(border("╭", "╮"));
    for line in wrapped {
        let rest = inner.saturating_sub(line_width(&line));
        let mut spans = vec![Span::raw(left.clone()), Span::styled("│ ", edge)];
        spans.extend(line.spans);
        spans.push(Span::styled(format!("{}│", " ".repeat(rest + 1)), edge));
        out.push(Line::from(spans));
    }
    out.push(border("╰", "╯"));

    if let Some(sent_at) = msg.sent_at {
        let clock = look.state.clock_time(sent_at);
        if !clock.is_empty() {
            let pad = width.saturating_sub(display_width(&clock) + 2);
            out.push(Line::from(vec![
                Span::raw(" ".repeat(pad)),
                Span::styled(clock, t.faint()),
            ]));
        }
    }
    out.push(Line::default());
    out
}

/// What the person typed, with anything between a pair of backticks drawn as code.
fn typed_runs(text: &str, ink: Style, code: Style, out: &mut Vec<StyledRun>) {
    if !text.matches('`').count().is_multiple_of(2) {
        out.push(StyledRun::new(text, ink));
        return;
    }
    for (idx, piece) in text.split('`').enumerate() {
        if !piece.is_empty() {
            out.push(StyledRun::new(piece, if idx % 2 == 1 { code } else { ink }));
        }
    }
}

/// Draws the one line a run of messages between agents folds to, the first time the run is
/// met, and says whether the run is folded shut.
fn team_head(
    msg: &ChatMessage,
    look: &Look<'_>,
    seen: &mut HashSet<String>,
    out: &mut Vec<Line<'static>>,
) -> bool {
    let Some(team) = &msg.team else {
        return false;
    };
    let open = look.chat.expanded_folds.contains(&team.id);
    if let Some(line) = &team.line {
        if seen.insert(format!("team:{}", team.id)) {
            out.push(team_line(line, open, look));
            if !open {
                out.push(Line::default());
            }
        }
    }
    !open
}

fn team_line(line: &TeamLine, open: bool, look: &Look<'_>) -> Line<'static> {
    let t = look.theme;
    let count = match line.messages {
        1 => "1 message".to_owned(),
        n => format!("{n} messages"),
    };
    let chevron = if open { "∨" } else { "›" };
    let tail = format!("  {count} {chevron}");
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut used = 0usize;
    match &line.latest {
        Some(said) => {
            let cli = line
                .agents
                .iter()
                .find(|agent| agent.agent_id == said.agent_id)
                .map_or("", |agent| agent.cli.as_str());
            let name = at_name(&said.name);
            used += 2 + display_width(&name) + 2;
            spans.push(Span::styled(
                format!("{} ", provider_mark(cli)),
                Style::default().fg(t.brand_color(cli)),
            ));
            spans.push(Span::styled(format!("{name}  "), t.secondary()));
            let words = said.text.split_whitespace().collect::<Vec<_>>().join(" ");
            let budget = look
                .width
                .saturating_sub(used + display_width(&tail))
                .max(4);
            let shown = truncate_ellipsis(&words, budget);
            spans.push(Span::styled(shown, t.muted()));
        }
        None => {
            for agent in &line.agents {
                spans.push(Span::styled(
                    format!("{} ", provider_mark(&agent.cli)),
                    Style::default().fg(t.brand_color(&agent.cli)),
                ));
            }
        }
    }
    spans.push(Span::styled(tail, t.muted()));
    Line::from(spans)
}

fn team_block(
    msg: &ChatMessage,
    look: &Look<'_>,
    seen: &mut HashSet<String>,
) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    if team_head(msg, look, seen, &mut out) {
        return out;
    }
    let before = out.len();
    for letter in &msg.letters {
        out.extend(letter_lines(letter, look));
    }
    if out.len() > before {
        out.push(Line::default());
    }
    out
}

fn letter_lines(letter: &AgentLetter, look: &Look<'_>) -> Vec<Line<'static>> {
    let t = look.theme;
    let who = match (letter.kind, letter.name.is_empty()) {
        (LetterKind::Trigger, true) => "Trigger".to_owned(),
        _ => at_name(&letter.name),
    };
    let mut head_spans = Vec::with_capacity(3);
    if let Some(icon) =
        look.state
            .graphics
            .brand_span(BrandMark::from_provider(&letter.cli), t.dark, Color::Reset)
    {
        head_spans.push(icon);
        head_spans.push(Span::raw(" "));
    } else {
        head_spans.push(Span::styled(
            format!("{} ", provider_mark(&letter.cli)),
            Style::default().fg(t.brand_color(&letter.cli)),
        ));
    }
    head_spans.push(Span::styled(who, t.secondary()));
    let mut out = vec![Line::from(head_spans)];
    let prose = Prose {
        theme: t,
        quiet: true,
        named: &[],
    };
    for mut line in
        markdown::render_markdown(tidy(&letter.text), look.width.saturating_sub(2), prose)
    {
        let mut spans = vec![Span::styled("│ ".to_owned(), t.guide())];
        spans.append(&mut line.spans);
        out.push(Line::from(spans));
    }
    out
}

/// One drawn part of a reply. Prose keeps a blank line around it; rows stack tight.
struct Piece {
    prose: bool,
    lines: Vec<Line<'static>>,
}

/// One answer's lines, and whether they are only tool rows, which stack with the rows of the
/// message above without a gap.
fn assistant_block(
    msg: &ChatMessage,
    look: &Look<'_>,
    seen: &mut HashSet<String>,
) -> (Vec<Line<'static>>, bool) {
    let t = look.theme;
    let chat = look.chat;
    let mut out = Vec::new();

    let team_closed = team_head(msg, look, seen, &mut out);
    let fold_open = msg
        .fold
        .as_ref()
        .map(|fold| chat.expanded_folds.contains(&fold.id));
    if let (Some(fold), Some(open)) = (&msg.fold, fold_open) {
        if seen.insert(format!("work:{}", fold.id)) {
            out.push(fold_line(fold, open, look));
            out.push(Line::from(Span::styled(
                "─".repeat(look.width),
                t.hairline(),
            )));
        }
    }
    let folded = fold_open == Some(false);
    let spelled_out = fold_open.unwrap_or(chat.work_open);

    let in_view = |idx: usize| -> bool {
        let idx = idx as u64;
        let past_fold = msg
            .fold
            .as_ref()
            .is_none_or(|fold| !folded || idx >= fold.from || fold.shown.contains(&idx));
        let past_team = msg
            .team
            .as_ref()
            .is_none_or(|team| !team_closed || team.shown.contains(&idx));
        past_fold && past_team
    };

    let named: Vec<String> = msg.named.iter().map(|agent| agent.name.clone()).collect();
    let prose = Prose {
        theme: t,
        quiet: false,
        named: &named,
    };

    let mut pieces: Vec<Piece> = Vec::new();
    let mut calls: Vec<&ChatPart> = Vec::new();
    for (idx, part) in msg.parts.iter().enumerate() {
        if !in_view(idx) {
            continue;
        }
        if let ChatPart::Tool { gif, .. } = part {
            if gif.is_none() {
                calls.push(part);
            }
            continue;
        }
        if !calls.is_empty() {
            pieces.push(Piece {
                prose: false,
                lines: call_lines(&std::mem::take(&mut calls), spelled_out, look),
            });
        }
        match part {
            ChatPart::Text { text, .. } => {
                let lines = markdown::render_markdown(tidy(text), look.width, prose);
                if !lines.is_empty() {
                    pieces.push(Piece { prose: true, lines });
                }
            }
            ChatPart::Thought { id, text, .. } if !folded => {
                let whole = spelled_out || chat.expanded_thoughts.contains(id);
                let lines = thought_lines(tidy(text), whole, look);
                if !lines.is_empty() {
                    pieces.push(Piece { prose: true, lines });
                }
            }
            ChatPart::Subagent { subagent, .. } => {
                let (glyph, style) = match subagent.state {
                    SubagentState::Running => ("●", Style::default().fg(t.live)),
                    SubagentState::Completed => ("✓", t.guide()),
                    SubagentState::Failed => ("×", Style::default().fg(t.danger)),
                    SubagentState::Cancelled | SubagentState::Disconnected => ("–", t.muted()),
                };
                let tail = match subagent.calls {
                    0 => String::new(),
                    1 => " · 1 call".to_owned(),
                    n => format!(" · {n} calls"),
                };
                let budget = look
                    .width
                    .saturating_sub(2 + display_width(&subagent.name) + 2 + display_width(&tail))
                    .max(4);
                pieces.push(Piece {
                    prose: false,
                    lines: vec![Line::from(vec![
                        Span::styled(format!("{glyph} "), style),
                        Span::styled(format!("{}  ", subagent.name), t.secondary()),
                        Span::styled(truncate_ellipsis(&subagent.task, budget), t.muted()),
                        Span::styled(tail, t.muted()),
                    ])],
                });
            }
            ChatPart::AgentNotice { notice, .. } => {
                let detail = notice
                    .decided
                    .as_ref()
                    .map(|decided| decided.text.as_str())
                    .or(notice.description.as_deref())
                    .unwrap_or_default();
                pieces.push(Piece {
                    prose: false,
                    lines: notice_lines(&notice.title, detail, look),
                });
            }
            ChatPart::Rotation { .. } => pieces.push(Piece {
                prose: true,
                lines: vec![divider("Fresh context", look)],
            }),
            ChatPart::ContextHandoff { .. } => pieces.push(Piece {
                prose: true,
                lines: vec![divider("Context handed off", look)],
            }),
            _ => {}
        }
    }
    if !calls.is_empty() {
        pieces.push(Piece {
            prose: false,
            lines: call_lines(&calls, spelled_out, look),
        });
    }

    if pieces.is_empty() {
        return (out, false);
    }
    let rows_only = out.is_empty() && pieces.iter().all(|piece| !piece.prose);
    let mut after_prose = false;
    for (idx, piece) in pieces.into_iter().enumerate() {
        if idx > 0 && (after_prose || piece.prose) {
            out.push(Line::default());
        }
        after_prose = piece.prose;
        out.extend(piece.lines);
    }
    out.push(Line::default());
    (out, rows_only)
}

/// The line a finished turn folds behind: who worked, for how long, with how many tool calls.
fn fold_line(fold: &WorkFold, open: bool, look: &Look<'_>) -> Line<'static> {
    let t = look.theme;
    let worked = match (fold.thought, fold.took) {
        (true, None) => "Thought".to_owned(),
        (false, None) => "Worked".to_owned(),
        (true, Some(ms)) => format!("Thought for {}", took(ms)),
        (false, Some(ms)) => format!("Worked for {}", took(ms)),
    };
    let calls = match fold.calls {
        0 => String::new(),
        1 => " · 1 tool call".to_owned(),
        n => format!(" · {n} tool calls"),
    };
    let chevron = if open { " ∨" } else { " ›" };
    let mut spans = Vec::with_capacity(4);
    let mark_w = if let Some(icon) =
        look.state
            .graphics
            .brand_span(look.brand, t.dark, Color::Reset)
    {
        spans.push(icon);
        spans.push(Span::raw(" "));
        usize::from(look.state.graphics.icon_cols()) + 1
    } else {
        spans.push(Span::styled(
            format!("{} ", look.mark),
            Style::default().fg(look.mark_fg),
        ));
        2
    };
    spans.push(Span::styled(
        truncate_ellipsis(
            &format!("{worked}{calls}"),
            look.width.saturating_sub(mark_w + 2),
        ),
        t.muted(),
    ));
    spans.push(Span::styled(chevron.to_owned(), t.guide()));
    Line::from(spans)
}

fn thought_lines(text: &str, whole: bool, look: &Look<'_>) -> Vec<Line<'static>> {
    let t = look.theme;
    let prose = Prose {
        theme: t,
        quiet: true,
        named: &[],
    };
    let inner = look.width.saturating_sub(2);
    let mut lines = markdown::render_markdown(text, inner, prose);
    if !whole && lines.len() > QUIET_THOUGHT_LINES {
        lines.truncate(QUIET_THOUGHT_LINES);
        if let Some(last) = lines.pop() {
            lines.push(clip_line(last, inner, t.muted()));
        }
    }
    lines
        .into_iter()
        .map(|mut line| {
            let mut spans = vec![Span::styled("│ ".to_owned(), t.guide())];
            spans.append(&mut line.spans);
            Line::from(spans)
        })
        .collect()
}

fn notice_lines(title: &str, detail: &str, look: &Look<'_>) -> Vec<Line<'static>> {
    let t = look.theme;
    let mut runs = vec![StyledRun::new(title, t.secondary())];
    if !detail.is_empty() {
        runs.push(StyledRun::new("  ", t.muted()));
        runs.push(StyledRun::new(
            detail.split_whitespace().collect::<Vec<_>>().join(" "),
            t.muted(),
        ));
    }
    let first = vec![Span::styled("◇ ".to_owned(), t.guide())];
    let rest = vec![Span::raw("  ".to_owned())];
    let mut lines = wrap_styled_runs(&runs, look.width, first, rest);
    if lines.len() > NOTICE_LINES {
        lines.truncate(NOTICE_LINES);
        if let Some(last) = lines.pop() {
            lines.push(clip_line(last, look.width, t.muted()));
        }
    }
    lines
}

fn divider(label: &str, look: &Look<'_>) -> Line<'static> {
    let t = look.theme;
    let label_w = display_width(label) + 2;
    let side = look.width.saturating_sub(label_w) / 2;
    Line::from(vec![
        Span::styled("─".repeat(side), t.hairline()),
        Span::styled(format!(" {label} "), t.muted()),
        Span::styled(
            "─".repeat(look.width.saturating_sub(side + label_w)),
            t.hairline(),
        ),
    ])
}

/// A run of tool calls: one line each when spelled out or alone, else one line for the run.
fn call_lines(calls: &[&ChatPart], spelled_out: bool, look: &Look<'_>) -> Vec<Line<'static>> {
    let t = look.theme;
    if spelled_out || calls.len() == 1 {
        return calls.iter().flat_map(|part| call_row(part, look)).collect();
    }
    let started = calls
        .iter()
        .filter_map(|part| match part {
            ChatPart::Tool { started_at, .. } => *started_at,
            _ => None,
        })
        .min();
    let ended = calls
        .iter()
        .filter_map(|part| match part {
            ChatPart::Tool { ended_at, .. } => *ended_at,
            _ => None,
        })
        .max();
    let failed = calls.iter().any(|part| {
        matches!(part, ChatPart::Tool { tool, .. } if tool.status == Some(ToolStatus::Failed))
    });
    let running = calls.iter().any(|part| {
        matches!(part, ChatPart::Tool { tool, .. } if !matches!(
            tool.status,
            Some(ToolStatus::Completed | ToolStatus::Failed | ToolStatus::Cancelled)
        ))
    });
    let lasted = match (started, ended) {
        (Some(start), Some(end)) if end >= start && !running => {
            format!(" · {}", took(end - start))
        }
        _ => String::new(),
    };
    let (glyph, glyph_style) = if failed {
        ("×", Style::default().fg(t.danger))
    } else if running {
        ("●", Style::default().fg(t.live))
    } else {
        ("✓", t.guide())
    };
    vec![Line::from(vec![
        Span::styled(format!("{glyph} "), glyph_style),
        Span::styled(format!("{} tool calls{lasted}", calls.len()), t.muted()),
        Span::styled(" ›".to_owned(), t.guide()),
    ])]
}

fn call_words(tool: &ToolCall) -> (String, String) {
    let row = &tool.row;
    let said = row.verb.as_deref().filter(|verb| !verb.is_empty());
    let verb = match said {
        Some(verb) => {
            let mut letters = verb.chars();
            letters
                .next()
                .map(|first| first.to_uppercase().chain(letters).collect())
                .unwrap_or_default()
        }
        None => tool_action_verb(row.action).to_owned(),
    };
    let target = if !row.target.is_empty() {
        row.target.clone()
    } else if said.is_some() {
        String::new()
    } else {
        let name = tool.title.rsplit("__").next().unwrap_or(&tool.title);
        name.replace('_', " ")
    };
    (verb, target)
}

fn call_row(part: &ChatPart, look: &Look<'_>) -> Vec<Line<'static>> {
    let ChatPart::Tool {
        tool,
        diff,
        failure,
        ..
    } = part
    else {
        return Vec::new();
    };
    let t = look.theme;
    let width = look.width;
    let (glyph, glyph_style) = match tool.status {
        Some(ToolStatus::Completed) => ("✓", t.guide()),
        Some(ToolStatus::Failed) => ("×", Style::default().fg(t.danger)),
        Some(ToolStatus::Cancelled) => ("–", t.muted()),
        _ => ("●", Style::default().fg(t.live)),
    };
    let (verb, target) = call_words(tool);

    let mut tail: Vec<Span<'static>> = Vec::new();
    if let Some(diff) = diff {
        tail.push(Span::styled(
            format!("  +{}", diff.adds),
            Style::default().fg(t.git_add),
        ));
        tail.push(Span::styled(
            format!(" −{}", diff.dels),
            Style::default().fg(t.git_del),
        ));
    }
    if let Some(times) = tool.row.times.filter(|times| *times > 1) {
        tail.push(Span::styled(format!("  ×{times}"), t.muted()));
    }
    let tail_w: usize = tail
        .iter()
        .map(|span| display_width(span.content.as_ref()))
        .sum();
    let budget = width
        .saturating_sub(2 + display_width(&verb) + 1 + tail_w)
        .max(4);

    let mut spans = vec![
        Span::styled(format!("{glyph} "), glyph_style),
        Span::styled(verb, t.secondary()),
    ];
    if !target.is_empty() {
        let target = target.split_whitespace().collect::<Vec<_>>().join(" ");
        spans.push(Span::styled(
            format!(" {}", truncate_ellipsis(&target, budget)),
            t.muted(),
        ));
    }
    spans.extend(tail);
    let mut out = vec![Line::from(spans)];

    let detail_w = width.saturating_sub(2);
    if let Some(err) = failure {
        out.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(
                truncate_ellipsis(err, detail_w),
                Style::default().fg(t.danger),
            ),
        ]));
    }

    if !look.chat.expanded_tools.contains(&tool.tool_call_id) {
        return out;
    }
    let Some(detail) = look.chat.tool_details.get(&tool.tool_call_id) else {
        return out;
    };
    if let Some(diff) = &detail.diff {
        for row in diff.lines.iter().take(16) {
            let style = match row.sign.as_str() {
                "+" => Style::default().fg(t.git_add),
                "-" => Style::default().fg(t.git_del),
                _ => t.muted(),
            };
            out.push(Line::from(vec![
                Span::styled("│ ".to_owned(), t.guide()),
                Span::styled(
                    truncate_ellipsis(&format!("{} {}", row.sign, row.text), detail_w),
                    style,
                ),
            ]));
        }
    }
    if let Some(output) = &detail.output {
        for line in output.text.lines().take(12) {
            out.push(Line::from(vec![
                Span::styled("│ ".to_owned(), t.guide()),
                Span::styled(truncate_ellipsis(line, detail_w), t.muted()),
            ]));
        }
    }
    out
}

/// What the agent is doing right now, under the last row.
fn status_line(look: &Look<'_>) -> Option<Line<'static>> {
    let t = look.theme;
    let head = &look.chat.view.head;
    let text = match (&head.activity, &head.turn) {
        (Some(activity), _) => match activity {
            ChatActivity::Thinking => "Thinking…".to_owned(),
            ChatActivity::Starting => "Starting…".to_owned(),
            ChatActivity::Connecting => "Connecting…".to_owned(),
            ChatActivity::Call { row } => {
                let verb = row
                    .verb
                    .as_deref()
                    .unwrap_or_else(|| tool_action_verb(row.action));
                format!("{verb} {}", row.target)
            }
            ChatActivity::Subagent { name, count } => match count {
                0 | 1 => format!("Waiting for {name}"),
                count => format!("Waiting for {count} subagents"),
            },
            ChatActivity::Retrying {
                attempt, reason, ..
            } => {
                let why = reason.as_deref().unwrap_or("reconnecting");
                format!("Retrying (#{}): {why}", attempt.unwrap_or(1))
            }
        },
        (None, Some(turn)) if turn.state == TurnPhase::Waiting => match &turn.wait {
            Some(wait) if wait.what.is_empty() => "Waiting".to_owned(),
            Some(wait) if wait.kind == TurnWaitKind::Agent => {
                format!("Waiting for {}", at_name(&wait.what))
            }
            Some(wait) => format!("Waiting for {}", wait.what),
            None => "Waiting".to_owned(),
        },
        _ => return None,
    };
    let mut spans = Vec::with_capacity(3);
    let mark_w = if let Some(icon) =
        look.state
            .graphics
            .brand_span(look.brand, t.dark, Color::Reset)
    {
        spans.push(icon);
        spans.push(Span::raw(" "));
        usize::from(look.state.graphics.icon_cols()) + 1
    } else {
        spans.push(Span::styled(
            format!("{} ", look.mark),
            Style::default().fg(look.mark_fg),
        ));
        2
    };
    spans.push(Span::styled(
        truncate_ellipsis(&text, look.width.saturating_sub(mark_w)),
        if t.no_color {
            Style::default().add_modifier(Modifier::ITALIC)
        } else {
            Style::default().fg(t.accent)
        },
    ));
    Some(Line::from(spans))
}

fn render_empty_state(state: &AppState, width: usize) -> Vec<Line<'static>> {
    let t = &state.theme;
    let title = |glyph: &str, glyph_fg: Color, text: &str| -> Line<'static> {
        Line::from(vec![
            Span::styled(glyph.to_owned(), Style::default().fg(glyph_fg)),
            Span::styled(
                text.to_owned(),
                Style::default()
                    .fg(t.text_primary)
                    .add_modifier(Modifier::BOLD),
            ),
        ])
    };
    match &state.place().connection {
        ConnectionState::Reconnecting { socket, reason } => {
            let mut lines = vec![
                Line::default(),
                title("× ", t.danger, "Cannot reach Sikemux core"),
                Line::default(),
            ];
            if !socket.is_empty() {
                for wrapped in wrap_plain_adaptive(&format!("Socket: {socket}"), width.max(12)) {
                    lines.push(Line::from(Span::styled(wrapped, t.muted())));
                }
            }
            for wrapped in wrap_plain_adaptive(&format!("Error: {reason}"), width.max(12)) {
                lines.push(Line::from(Span::styled(
                    wrapped,
                    Style::default().fg(t.warn),
                )));
            }
            lines.push(Line::default());
            lines.push(Line::from(Span::styled(
                truncate_ellipsis(
                    "Retrying automatically. Pass --socket PATH to override.",
                    width,
                ),
                t.muted(),
            )));
            lines
        }
        ConnectionState::Connecting { socket } => {
            let mut lines = vec![
                Line::default(),
                title("◐ ", t.warn, "Connecting to Sikemux core…"),
            ];
            if !socket.is_empty() {
                lines.push(Line::from(Span::styled(
                    truncate_ellipsis(&format!("Socket: {socket}"), width),
                    t.muted(),
                )));
            }
            lines
        }
        ConnectionState::Connected { .. } => vec![
            Line::default(),
            title("", t.accent, "Sikemux Terminal"),
            Line::from(Span::styled(
                truncate_ellipsis(
                    "Select an agent from the rail or press n to start a new chat.",
                    width,
                ),
                t.muted(),
            )),
            Line::default(),
            Line::from(crate::ui::hint_spans(
                &[
                    ("n", "new chat"),
                    ("^K", "switch"),
                    ("g", "files"),
                    ("?", "help"),
                ],
                width,
                t,
            )),
        ],
    }
}

fn tool_action_verb(action: ToolAction) -> &'static str {
    match action {
        ToolAction::Read => "Read",
        ToolAction::Edit => "Edit",
        ToolAction::Delete => "Delete",
        ToolAction::Move => "Move",
        ToolAction::Search => "Search",
        ToolAction::Execute => "Run",
        ToolAction::Think => "Think",
        ToolAction::Fetch => "Fetch",
        ToolAction::SwitchMode => "Mode",
        ToolAction::Mcp => "Tool",
        ToolAction::Other => "Call",
    }
}
