//! Git as the window shows it: a file's diff, and what an editor's text changed since
//! a revision.

use crate::ui::Clicks;
use sikemux_view::layout::{At, OpenTab, PaneKind};
use sikemux_view::owners::{CommitLines, FileOwners, Owners};
use sikemux_view::workspace::ProjectCodeHost;
use std::collections::HashMap;
use std::future::Future;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, Action, App, AppContext, Context, Div, FontWeight, HighlightStyle, Hsla,
    InteractiveElement, IntoElement, ParentElement, Pixels, SharedString,
    StatefulInteractiveElement, Styled, StyledText, Task, Window,
};
use sikemux_view::git::{DiffRow, ROW_ADDED, ROW_DELETED, ROW_HIDDEN};
use sikemux_view::git::{DiscoveredRepo, GitStatus};
use similar::{DiffOp, TextDiff};

use crate::core::Target;
use crate::editor::OpenAt;
use crate::hosts::Place;
use crate::keyboard::TakesKeys;
use crate::reads::Read;
use crate::syntax::LineRuns;
use crate::theme::{radius_1, Tokens, SPACE_2, SPACE_3, TEXT_2XS, TEXT_3XS};
use crate::workbench::Workbench;
use crate::{syntax, tabs, theme, ui};
use sikemux_calls::git::call as git_call;

/// What the Changes tab holds: the local workbench pane.
#[derive(Default)]
pub struct GitTab {
    /// The Changes pane of the project whose Changes tab was last in front.
    pub(crate) pane: Option<gpui_kit::Entity<GitPane>>,
    /// Kept Changes panes for open Changes tabs, by host and project folder, so swiping across
    /// projects shows the incoming project's diff live.
    pub(crate) panes: HashMap<(Place, String), gpui_kit::Entity<GitPane>>,
    /// What stands in for `pane` in a project with several repositories, kept the same way.
    pub(crate) stream: Option<gpui_kit::Entity<RepoStream>>,
    pub(crate) streams: HashMap<(Place, String), gpui_kit::Entity<RepoStream>>,
    /// The repository changed while the Changes pane was out of sight, so it reads it and its
    /// review again once it shows rather than on every change.
    pub(crate) behind: bool,
    /// The project's folder changed while its Changes tab was out of sight and had no repository.
    pub(crate) repos_behind: bool,
    /// Whether the repositories this host has no copy of are unfolded under the changes.
    pub(crate) elsewhere_open: bool,
    /// A commit to show once the Changes pane is made.
    pub(crate) wanted: Option<String>,
}

impl GitTab {
    /// Hands the repository's status to the Changes pane, or marks it behind while it is out of
    /// sight.
    pub fn status(&mut self, status: &Result<GitStatus, String>, in_front: bool, cx: &mut App) {
        match (&self.pane, in_front) {
            (Some(pane), true) => pane.update(cx, |pane, cx| pane.status(status, cx)),
            (Some(_), false) => self.behind = true,
            (None, _) => {}
        }
    }
}

pub use pane::GitPane;
pub use sikemux_view::git::DiffKind;
pub use stream::RepoStream;

pub(crate) mod pane;
pub mod repos;
mod review;
mod stream;

/// The project's Changes view: how to attach a repository while there is none, a pane for one and
/// a stream for several, which take the keys when just opened.
pub(crate) fn pane(
    bench: &Workbench,
    place: &Place,
    target: &str,
    in_front: bool,
    window: &gpui_kit::Window,
    cx: &mut gpui_kit::Context<Workbench>,
) -> gpui_kit::AnyElement {
    let active = *place == bench.place() && bench.watched.project.as_deref() == Some(target);
    if active && bench.git_repos().is_some_and(Vec::is_empty) {
        return ui::pane(cx)
            .child(repos::none_yet(bench, cx))
            .into_any_element();
    }
    let key = (place.clone(), target.to_owned());
    if let Some(stream) = bench.git.streams.get(&key) {
        if active && in_front && bench.claims_keys(TakesKeys::Git) {
            let focused = stream.clone();
            cx.defer_in(window, move |_, window, cx| {
                focused.update(cx, |stream, cx| stream.take_keys(window, cx));
            });
        }
        return stream.clone().into_any_element();
    }
    let pane = bench.git.panes.get(&key).or_else(|| {
        active
            .then_some(bench.git.pane.as_ref())
            .flatten()
            .filter(|pane| pane.read(cx).place() == place)
    });
    match pane {
        Some(pane) => {
            if active && in_front && bench.claims_keys(TakesKeys::Git) {
                let focused = pane.clone();
                cx.defer_in(window, move |_, window, cx| {
                    focused.update(cx, |pane, cx| pane.take_keys(window, cx));
                });
            }
            pane.clone().into_any_element()
        }
        None => ui::pane(cx).into_any_element(),
    }
}

/// The repositories this host has no copy of, folded under the Changes of the project in front
/// when they are those of `repos` on `place`.
fn elsewhere_under(
    bench: &gpui_kit::WeakEntity<Workbench>,
    place: &Place,
    repos: &[&str],
    cx: &mut App,
) -> Option<gpui_kit::AnyElement> {
    bench
        .update(cx, |bench, cx| {
            let shown = bench.place() == *place
                && (bench.git_repo()).is_some_and(|repo| repos.contains(&repo.as_str()));
            shown
                .then(|| crate::files::elsewhere(bench, crate::files::Under::Changes, cx))
                .flatten()
        })
        .ok()
        .flatten()
}

/// A diff side longer than this is drawn without colours.
const COLOURED_MAX_LINES: usize = 10_000;
/// A diff side larger than this in bytes is drawn without colours.
const COLOURED_MAX_BYTES: usize = 256 * 1024;
/// Display cap per diff line so ultra-long minified lines never stall text shaping.
const MAX_DISPLAY_LINE_CHARS: usize = 4_000;
const ROW_HEIGHT: Pixels = px(20.);
const HIDDEN_HEIGHT: Pixels = px(24.);
const CODE_SIZE: Pixels = px(12.);
const TAB_SIZE: usize = 2;

/// A run of an editor's lines that differs from the revision it is compared with.
pub struct Hunk {
    pub kind: DiffKind,
    /// The run in the editor's text, counted from 0. A deletion's is empty, at the line
    /// it sits above.
    pub lines: Range<u32>,
}

/// What changed from `base` to `live`, worked out off the main thread.
pub fn hunks(base: SharedString, live: String, cx: &App) -> Task<Vec<Hunk>> {
    cx.background_executor().spawn(async move {
        if base.as_ref() == live.as_str() {
            return Vec::new();
        }
        TextDiff::from_lines(base.as_ref(), &live)
            .ops()
            .iter()
            .filter_map(|op| match *op {
                DiffOp::Equal { .. } => None,
                DiffOp::Insert {
                    new_index, new_len, ..
                } => Some(Hunk {
                    kind: DiffKind::Add,
                    lines: new_index as u32..(new_index + new_len) as u32,
                }),
                DiffOp::Delete { new_index, .. } => Some(Hunk {
                    kind: DiffKind::Del,
                    lines: new_index as u32..new_index as u32,
                }),
                DiffOp::Replace {
                    new_index, new_len, ..
                } => Some(Hunk {
                    kind: DiffKind::Mod,
                    lines: new_index as u32..(new_index + new_len) as u32,
                }),
            })
            .collect()
    })
}

/// A file's text at a revision, such as `HEAD` or `:index`.
pub fn file_at(
    target: &crate::core::Target,
    repo: &str,
    rev: &str,
    path: &str,
) -> impl Future<Output = Result<String, String>> {
    target.request_typed::<git_call::FileAt>(git_call::FileAt {
        repo: repo.to_owned(),
        rev: rev.to_owned(),
        path: path.to_owned(),
    })
}

/// Which file a diff compares, and between what.
#[derive(Clone, PartialEq, Eq)]
pub struct Compared {
    pub repo: String,
    /// From the repository's root.
    pub path: String,
    pub base: String,
    /// None compares with the working tree.
    pub head: Option<String>,
}

/// One row of a side-by-side diff, referencing indices into `Diff::rows`.
#[derive(Clone, Copy)]
pub enum SplitRow {
    Hidden(u32),
    Pair(Option<usize>, Option<usize>),
}

/// A file's diff as the core's rows give it, with each side's text kept whole so it
/// colours as a file of its own.
pub struct Diff {
    rows: Vec<DiffRow>,
    split: Vec<SplitRow>,
    /// The old side holds unchanged and deleted lines, the new side unchanged and added.
    sides: [SharedString; 2],
    /// Each row's line in the side it is drawn from.
    at: Vec<u32>,
    /// Each row's line in the new text, from 0: where a deleted row sits above.
    targets: Vec<u32>,
    adds: usize,
    dels: usize,
    digits: usize,
    widest: usize,
    colourable: bool,
}

impl Diff {
    pub fn new(mut rows: Vec<DiffRow>) -> Self {
        let mut adds = 0;
        let mut dels = 0;
        let mut widest = 0;
        let mut largest = 0u32;
        let mut old_lines = 0usize;
        let mut new_lines = 0usize;
        let mut old_bytes = 0usize;
        let mut new_bytes = 0usize;
        for row in &mut rows {
            let width = prepare_line(&mut row.2);
            widest = widest.max(width);
            largest = largest.max(row.1);
            match row.0 {
                ROW_HIDDEN => {}
                ROW_ADDED => {
                    adds += 1;
                    new_lines += 1;
                    new_bytes += row.2.len() + 1;
                }
                ROW_DELETED => {
                    dels += 1;
                    old_lines += 1;
                    old_bytes += row.2.len() + 1;
                }
                _ => {
                    old_lines += 1;
                    new_lines += 1;
                    old_bytes += row.2.len() + 1;
                    new_bytes += row.2.len() + 1;
                }
            }
        }
        let colourable = old_lines <= COLOURED_MAX_LINES
            && new_lines <= COLOURED_MAX_LINES
            && old_bytes <= COLOURED_MAX_BYTES
            && new_bytes <= COLOURED_MAX_BYTES;
        let (sides, at) = if colourable {
            let mut old = String::with_capacity(old_bytes);
            let mut new = String::with_capacity(new_bytes);
            let (mut old_at, mut new_at) = (0u32, 0u32);
            let at = rows
                .iter()
                .map(|row| match row.0 {
                    ROW_HIDDEN => new_at,
                    ROW_DELETED => {
                        let line = old_at;
                        if old_at > 0 {
                            old.push('\n');
                        }
                        old.push_str(&row.2);
                        old_at += 1;
                        line
                    }
                    ROW_ADDED => {
                        let line = new_at;
                        if new_at > 0 {
                            new.push('\n');
                        }
                        new.push_str(&row.2);
                        new_at += 1;
                        line
                    }
                    _ => {
                        let line = new_at;
                        if old_at > 0 {
                            old.push('\n');
                        }
                        old.push_str(&row.2);
                        old_at += 1;
                        if new_at > 0 {
                            new.push('\n');
                        }
                        new.push_str(&row.2);
                        new_at += 1;
                        line
                    }
                })
                .collect();
            ([old.into(), new.into()], at)
        } else {
            (
                [SharedString::default(), SharedString::default()],
                Vec::new(),
            )
        };
        let mut next = rows
            .iter()
            .rev()
            .find(|row| row.0 != ROW_DELETED && row.0 != ROW_HIDDEN)
            .map_or(0, |row| row.1);
        let mut targets: Vec<u32> = rows
            .iter()
            .rev()
            .map(|row| {
                if row.0 != ROW_DELETED && row.0 != ROW_HIDDEN {
                    next = row.1.saturating_sub(1);
                }
                next
            })
            .collect();
        targets.reverse();
        let split = pair_split_rows(&rows);
        Self {
            sides,
            digits: largest.to_string().len().max(3),
            widest,
            at,
            targets,
            adds,
            dels,
            split,
            rows,
            colourable,
        }
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn split_len(&self) -> usize {
        self.split.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn adds(&self) -> usize {
        self.adds
    }

    pub fn dels(&self) -> usize {
        self.dels
    }

    pub fn row_at(&self, index: usize) -> Option<&DiffRow> {
        self.rows.get(index)
    }

    /// The line number `row` shows; none for lines left out.
    pub fn line_at(&self, row: usize) -> Option<u32> {
        self.row_at(row)
            .filter(|row| row.0 != ROW_HIDDEN)
            .map(|row| row.1)
    }

    /// The line numbers the two sides of split row `index` show.
    pub fn split_lines(&self, index: usize) -> [Option<u32>; 2] {
        match self.split_at(index) {
            Some(SplitRow::Pair(left, right)) => {
                [left, right].map(|side| side.and_then(|row| self.line_at(row)))
            }
            _ => [None, None],
        }
    }

    pub fn split_at(&self, index: usize) -> Option<SplitRow> {
        self.split.get(index).copied()
    }

    /// The line in the new text a row stands for, from 0, as an editor opens it.
    pub fn target(&self, row: usize) -> u32 {
        self.targets.get(row).copied().unwrap_or_default()
    }

    /// Each row's note: an added row's by its line, and where lines were taken out with
    /// nothing put in their place, the first of them by the line below.
    pub fn notes(&self, notes: &Notes) -> Vec<Option<SharedString>> {
        if notes.is_empty() {
            return Vec::new();
        }
        let mut shown = vec![None; self.rows.len()];
        let note_gap = |shown: &mut [Option<SharedString>], start: usize| {
            if let (Some(slot), Some(target)) = (shown.get_mut(start), self.targets.get(start)) {
                *slot = notes.gaps.get(&(target + 1)).cloned();
            }
        };
        let mut block: Option<(usize, bool)> = None;
        for (index, DiffRow(kind, number, _)) in self.rows.iter().enumerate() {
            match *kind {
                ROW_ADDED => {
                    if let Some(slot) = shown.get_mut(index) {
                        *slot = notes.lines.get(number).cloned();
                    }
                    block = Some((block.map_or(index, |(start, _)| start), true));
                }
                ROW_DELETED => block = Some(block.unwrap_or((index, false))),
                _ => {
                    if let Some((start, false)) = block.take() {
                        note_gap(&mut shown, start);
                    }
                }
            }
        }
        if let Some((start, false)) = block {
            note_gap(&mut shown, start);
        }
        shown
    }

    /// The widest the diff is drawn, so it scrolls sideways only as far as its longest line.
    pub fn width(&self, advance: Pixels) -> Pixels {
        advance * (self.digits + self.widest + 6) as f32
    }

    fn colourable(&self) -> bool {
        self.colourable
    }
}

fn pair_split_rows(rows: &[DiffRow]) -> Vec<SplitRow> {
    let mut paired = Vec::with_capacity(rows.len());
    let mut i = 0;
    while i < rows.len() {
        let Some(row) = rows.get(i) else {
            break;
        };
        if row.0 == ROW_HIDDEN {
            paired.push(SplitRow::Hidden(row.1));
            i += 1;
            continue;
        }
        if row.0 != ROW_DELETED && row.0 != ROW_ADDED {
            paired.push(SplitRow::Pair(Some(i), Some(i)));
            i += 1;
            continue;
        }
        let del_start = i;
        while rows.get(i).is_some_and(|r| r.0 == ROW_DELETED) {
            i += 1;
        }
        let del_end = i;
        let add_start = i;
        while rows.get(i).is_some_and(|r| r.0 == ROW_ADDED) {
            i += 1;
        }
        let add_end = i;
        let count = (del_end - del_start).max(add_end - add_start);
        for offset in 0..count {
            let left = (del_start + offset < del_end).then_some(del_start + offset);
            let right = (add_start + offset < add_end).then_some(add_start + offset);
            paired.push(SplitRow::Pair(left, right));
        }
    }
    paired
}

fn prepare_line(line: &mut String) -> usize {
    if line.is_ascii() && !line.as_bytes().contains(&b'\t') && line.len() <= MAX_DISPLAY_LINE_CHARS
    {
        return line.len();
    }
    let has_tab = line.as_bytes().contains(&b'\t');
    if !has_tab {
        let mut count = 0;
        for (byte_ix, _) in line.char_indices() {
            if count == MAX_DISPLAY_LINE_CHARS {
                line.truncate(byte_ix);
                line.push_str(" … (truncated)");
                return MAX_DISPLAY_LINE_CHARS + 14;
            }
            count += 1;
        }
        return count;
    }
    let mut expanded = String::with_capacity(line.len().min(MAX_DISPLAY_LINE_CHARS) + 16);
    let mut column = 0;
    let mut truncated = false;
    for character in line.chars() {
        if column >= MAX_DISPLAY_LINE_CHARS {
            truncated = true;
            break;
        }
        if character == '\t' {
            let spaces = (TAB_SIZE - column % TAB_SIZE).min(MAX_DISPLAY_LINE_CHARS - column);
            expanded.extend(std::iter::repeat_n(' ', spaces));
            column += spaces;
        } else {
            expanded.push(character);
            column += 1;
        }
    }
    if truncated {
        expanded.push_str(" … (truncated)");
        column += 14;
    }
    *line = expanded;
    column
}

/// Each side's colours, in the theme they were worked out in.
#[derive(Default)]
pub struct Colours {
    sides: [Option<Arc<[LineRuns]>>; 2],
    version: Option<u64>,
}

impl Colours {
    /// Starts colouring `diff`'s sides in `language` when they are not coloured in the
    /// current theme, telling `view` when they are.
    pub fn ask<V: 'static>(
        &mut self,
        diff: &Diff,
        language: Option<&str>,
        cx: &mut Context<V>,
        coloured: impl Fn(&mut V) -> Option<&mut Colours> + Clone + 'static,
    ) {
        let version = syntax::version(cx);
        if self.version == Some(version) {
            return;
        }
        self.version = Some(version);
        self.sides = [None, None];
        let Some(language) = language.filter(|_| diff.colourable()) else {
            return;
        };
        for (side, text) in diff.sides.iter().enumerate() {
            let task = syntax::colour_lines(language, text.clone(), cx);
            let coloured = coloured.clone();
            cx.spawn(async move |view, cx| {
                let Some(lines) = task.await else {
                    return;
                };
                view.update(cx, |view, cx| {
                    if let Some(colours) =
                        coloured(view).filter(|colours| colours.version == Some(version))
                    {
                        if let Some(slot) = colours.sides.get_mut(side) {
                            *slot = Some(lines);
                            cx.notify();
                        }
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    fn of(&self, diff: &Diff, row: usize) -> &[(Range<usize>, HighlightStyle)] {
        let (Some(DiffRow(kind, ..)), Some(&at)) = (diff.rows.get(row), diff.at.get(row)) else {
            return &[];
        };
        self.sides
            .get(usize::from(*kind != ROW_DELETED))
            .and_then(Option::as_ref)
            .and_then(|lines| lines.get(at as usize))
            .map_or(&[], Vec::as_slice)
    }
}

/// How a diff's rows are drawn: the theme's colours, and how far it is scrolled sideways.
pub struct RowLook {
    /// Said after the row's code, such as the agent that wrote it.
    pub note: Option<SharedString>,
    /// How strongly an added or deleted row's colour washes its code.
    pub wash: f32,
    pub added: Hsla,
    pub deleted: Hsla,
    pub added_num: Hsla,
    pub deleted_num: Hsla,
    pub added_gutter: Hsla,
    pub deleted_gutter: Hsla,
    pub number: Hsla,
    pub border: Hsla,
    pub ink: Hsla,
    pub ink_secondary: Hsla,
    pub accent: Hsla,
    pub hover: Hsla,
    pub raised: Hsla,
    pub advance: Pixels,
    pub scrolled: Pixels,
}

impl RowLook {
    pub fn new(t: &Tokens, advance: Pixels, scrolled: Pixels) -> Self {
        let wash = if t.dark { 0.075 } else { 0.12 };
        Self {
            note: None,
            wash,
            added: t.live,
            deleted: t.danger,
            added_num: theme::mix(t.live, t.text_tertiary, 0.7),
            deleted_num: theme::mix(t.danger, t.text_tertiary, 0.7),
            added_gutter: t.live.opacity(if t.dark { 0.09 } else { 0.12 }),
            deleted_gutter: t.danger.opacity(if t.dark { 0.09 } else { 0.12 }),
            number: t.ink_faint,
            border: t.border,
            ink: t.text_primary,
            ink_secondary: t.text_secondary,
            accent: t.accent,
            hover: t.surface_hover,
            raised: t.surface_raised,
            advance,
            scrolled,
        }
    }
}

/// An expandable hidden-context row: `"N unchanged lines"` followed by a subtle hairline rule.
pub fn hidden_row(
    count: u32,
    look: &RowLook,
    id: SharedString,
    expand: impl Fn(&mut Window, &mut App) + 'static,
) -> Div {
    let label = match count {
        1 => t!("1 unchanged line").to_owned(),
        n => t!("{n} unchanged lines", n = n),
    };
    let hover = look.hover;
    let ink = look.ink_secondary;
    div().child(
        div()
            .id(id)
            .h(HIDDEN_HEIGHT)
            .w_full()
            .pl(px(52.))
            .pr(SPACE_3)
            .flex()
            .items_center()
            .gap(SPACE_3)
            .cursor_pointer()
            .font_family(theme::ui_font())
            .text_size(theme::ui_text(TEXT_2XS))
            .text_color(look.number)
            .hover(move |bar| bar.bg(hover).text_color(ink))
            .tooltip(ui::tooltip(t!("Click to expand unchanged lines")))
            .clicks(move |_, window, cx| expand(window, cx))
            .child(div().flex_none().whitespace_nowrap().child(label))
            .child(div().flex_1().h(crate::theme::border()).bg(look.border)),
    )
}

/// Callback invoked when the user clicks the hovered "Ask" button on a diff line.
pub type OnAsk = Box<dyn Fn(&mut Window, &mut App) + 'static>;

/// One unified row of a diff: calm muted line number, code with syntax highlights, optional
/// inline author note, and a hover `"Ask"` action pill.
#[allow(clippy::too_many_arguments)]
pub fn row(
    diff: &Diff,
    colours: &Colours,
    index: usize,
    look: &RowLook,
    id: SharedString,
    file: Option<&Path>,
    expand: impl Fn(&mut Window, &mut App) + 'static,
    ask: Option<OnAsk>,
) -> Div {
    let Some(DiffRow(kind, number, text)) = diff.rows.get(index) else {
        return div();
    };
    if *kind == ROW_HIDDEN {
        return hidden_row(*number, look, id, expand);
    }
    let (tint, num_ink, num_bg) = match *kind {
        ROW_ADDED => (Some(look.added), look.added_num, Some(look.added_gutter)),
        ROW_DELETED => (
            Some(look.deleted),
            look.deleted_num,
            Some(look.deleted_gutter),
        ),
        _ => (None, look.number, None),
    };
    let num_w = (look.advance * (diff.digits as f32 + 2.5)).max(px(44.));
    let open = file.map(|file| OpenAt {
        path: file.to_owned(),
        line: diff.target(index),
        column: None,
    });
    let row_group: SharedString = format!("diff-row-{id}").into();
    let hover_ink = look.ink;
    let ask_btn = ask.map(|on_ask| {
        let accent = look.accent;
        let raised = look.raised;
        let hovered = crate::see_through::mix_on_tier(look.accent, look.raised, 0.14);
        div()
            .id(SharedString::from(format!("ask-{id}")))
            .flex_none()
            .invisible()
            .group_hover(row_group.clone(), |btn| btn.visible())
            .mr(px(10.))
            .h(px(18.))
            .px(SPACE_2)
            .rounded(radius_1())
            .bg(raised)
            .hover(move |btn| btn.bg(hovered).text_color(accent))
            .flex()
            .items_center()
            .cursor_pointer()
            .font_family(theme::ui_font())
            .text_size(theme::ui_text(TEXT_3XS))
            .font_weight(FontWeight::MEDIUM)
            .text_color(look.ink_secondary)
            .clicks(move |_, window, cx| {
                cx.stop_propagation();
                on_ask(window, cx);
            })
            .child(t!("Ask"))
    });
    div()
        .group(row_group)
        .h(ROW_HEIGHT)
        .w_full()
        .flex()
        .items_center()
        .overflow_hidden()
        .child(
            div()
                .id(id)
                .flex_none()
                .w(num_w)
                .h_full()
                .pr(px(12.))
                .flex()
                .items_center()
                .justify_end()
                .whitespace_nowrap()
                .when_some(num_bg, |gutter, bg| gutter.bg(bg))
                .text_size(theme::ui_text(TEXT_2XS))
                .text_color(num_ink)
                .when_some(open, |gutter, open| {
                    gutter
                        .cursor_pointer()
                        .hover(move |gutter| gutter.text_color(hover_ink))
                        .clicks(move |_, window, cx| window.dispatch_action(open.boxed_clone(), cx))
                })
                .child(number.to_string()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .items_center()
                .overflow_hidden()
                .when_some(tint, |code, tint| code.bg(tint.opacity(look.wash)))
                .child(
                    div().flex_1().min_w_0().overflow_hidden().child(
                        div()
                            .ml(-look.scrolled)
                            .pl(SPACE_2)
                            .pr(SPACE_3)
                            .flex()
                            .items_center()
                            .whitespace_nowrap()
                            .text_color(look.ink)
                            .child(
                                StyledText::new(SharedString::from(text.clone()))
                                    .with_highlights(colours.of(diff, index).iter().cloned()),
                            )
                            .when_some(look.note.clone(), |code, note| {
                                code.child(
                                    div()
                                        .ml(px(24.))
                                        .font_family(theme::ui_font())
                                        .text_size(theme::ui_text(TEXT_2XS))
                                        .text_color(look.number)
                                        .child(note),
                                )
                            }),
                    ),
                )
                .children(ask_btn),
        )
}

/// One side-by-side row of a diff: left (old) and right (new) equal columns separated by a
/// hairline rule.
#[allow(clippy::too_many_arguments)]
pub fn split_row(
    diff: &Diff,
    colours: &Colours,
    split_index: usize,
    look: &RowLook,
    id: SharedString,
    file: Option<&Path>,
    expand: impl Fn(&mut Window, &mut App) + 'static,
) -> Div {
    let Some(split) = diff.split_at(split_index) else {
        return div();
    };
    match split {
        SplitRow::Hidden(count) => hidden_row(count, look, id, expand),
        SplitRow::Pair(left, right) => {
            let num_w = (look.advance * (diff.digits as f32 + 2.5)).max(px(44.));
            let cell = |side_index: Option<usize>, suffix: &str| {
                let Some(row_index) = side_index else {
                    return div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .flex()
                        .overflow_hidden()
                        .child(div().flex_none().w(num_w).h_full())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .bg(look.hover.opacity(0.35)),
                        );
                };
                let Some(DiffRow(kind, number, text)) = diff.rows.get(row_index) else {
                    return div().flex_1().min_w_0();
                };
                let (tint, num_ink, num_bg) = match *kind {
                    ROW_ADDED => (Some(look.added), look.added_num, Some(look.added_gutter)),
                    ROW_DELETED => (
                        Some(look.deleted),
                        look.deleted_num,
                        Some(look.deleted_gutter),
                    ),
                    _ => (None, look.number, None),
                };
                let open = file.map(|file| OpenAt {
                    path: file.to_owned(),
                    line: diff.target(row_index),
                    column: None,
                });
                let hover_ink = look.ink;
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .child(
                        div()
                            .id(SharedString::from(format!("{id}-{suffix}")))
                            .flex_none()
                            .w(num_w)
                            .h_full()
                            .pr(px(12.))
                            .flex()
                            .items_center()
                            .justify_end()
                            .whitespace_nowrap()
                            .when_some(num_bg, |gutter, bg| gutter.bg(bg))
                            .text_size(theme::ui_text(TEXT_2XS))
                            .text_color(num_ink)
                            .when_some(open, |gutter, open| {
                                gutter
                                    .cursor_pointer()
                                    .hover(move |gutter| gutter.text_color(hover_ink))
                                    .clicks(move |_, window, cx| {
                                        window.dispatch_action(open.boxed_clone(), cx)
                                    })
                            })
                            .child(number.to_string()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .items_center()
                            .overflow_hidden()
                            .when_some(tint, |code, tint| code.bg(tint.opacity(look.wash)))
                            .child(
                                div()
                                    .ml(-look.scrolled)
                                    .px(SPACE_2)
                                    .whitespace_nowrap()
                                    .text_color(look.ink)
                                    .child(
                                        StyledText::new(SharedString::from(text.clone()))
                                            .with_highlights(
                                                colours.of(diff, row_index).iter().cloned(),
                                            ),
                                    ),
                            ),
                    )
            };
            div()
                .h(ROW_HEIGHT)
                .w_full()
                .flex()
                .overflow_hidden()
                .child(cell(left, "l"))
                .child(
                    cell(right, "r")
                        .border_l(crate::theme::border())
                        .border_color(look.border),
                )
        }
    }
}

/// Who wrote which lines, as the core said of a checkout or of a commit.
#[derive(Default)]
pub struct WhoWrote<'a> {
    names: Vec<&'a str>,
    files: &'a [FileOwners],
}

impl<'a> WhoWrote<'a> {
    pub fn of_checkout(owners: &'a Owners) -> Self {
        Self {
            names: owners
                .authors
                .iter()
                .map(|author| author.name.as_str())
                .collect(),
            files: &owners.files,
        }
    }

    pub fn of_commit(lines: &'a CommitLines) -> Self {
        Self {
            names: lines
                .authors
                .iter()
                .map(|author| author.name.as_str())
                .collect(),
            files: &lines.files,
        }
    }
}

/// What the core says to note beside a file's changed lines, in the app's words: who
/// wrote each line, and who took out the lines just above a line.
#[derive(Default)]
pub struct Notes {
    lines: HashMap<u32, SharedString>,
    gaps: HashMap<u32, SharedString>,
}

impl Notes {
    /// The notes for `path` in what the core said of who wrote what.
    pub fn of(owners: &WhoWrote<'_>, path: &str) -> Self {
        let name = |author: usize| owners.names.get(author).copied();
        let Some(file) = owners.files.iter().find(|file| file.path == path) else {
            return Self::default();
        };
        let lines = (file.notes.iter())
            .map(|note| {
                let mut said = Vec::new();
                if note.named {
                    let author = note.author.and_then(name);
                    said.push(author.unwrap_or(t!("unattributed")).to_owned());
                }
                if let Some(over) = note.over.and_then(name) {
                    said.push(t!("changed {over}'s edit", over = over));
                }
                (note.line as u32, said.join(" · ").into())
            })
            .collect();
        let gaps = (file.removed.iter())
            .filter_map(|removal| {
                let name = name(removal.author)?;
                Some((removal.at as u32, name.to_owned().into()))
            })
            .collect();
        Self { lines, gaps }
    }

    fn is_empty(&self) -> bool {
        self.lines.is_empty() && self.gaps.is_empty()
    }
}

/// The width of a character of code, which every character of the code font has.
pub(crate) fn advance(window: &Window) -> Pixels {
    let text = window.text_system();
    let id = text.resolve_font(&theme::mono());
    text.advance(id, CODE_SIZE, 'm')
        .map_or(CODE_SIZE * 0.6, |size| size.width)
}

impl Workbench {
    /// Tells the Changes pane whether its host is in reach, and its repository's code host.
    pub(crate) fn tell_reach(&self, cx: &mut Context<Self>) {
        let away = self.out_of_reach();
        if let Some(pane) = &self.git.pane {
            let host = self.code_host_of(&pane.read(cx).repo);
            pane.update(cx, |pane, cx| {
                pane.set_out_of_reach(away.clone(), cx);
                pane.set_code_host(host, cx);
            });
        }
        if let Some(stream) = &self.git.stream {
            stream.update(cx, |stream, cx| stream.set_out_of_reach(away, cx));
        }
    }

    /// The code host of the project holding `repo`, with the account chosen for it there.
    pub(crate) fn code_host_of(&self, repo: &str) -> Option<(ProjectCodeHost, Option<String>)> {
        let attached = self.projects().iter().find_map(|project| {
            let (held, _) = project
                .local_repos()
                .filter(|(_, path)| Path::new(repo).starts_with(path))
                .max_by_key(|(_, path)| path.as_os_str().len())?;
            Some((project, held.code_host.clone()))
        });
        let (project, host) = attached.or_else(|| {
            (self.projects().iter())
                .filter(|project| Path::new(repo).starts_with(&project.path))
                .max_by_key(|project| project.path.as_os_str().len())
                .map(|project| (project, project.code_host.clone()))
        })?;
        let host = host?;
        let account = project
            .code_hosts
            .get(&host.host)
            .and_then(|choice| choice.account.clone());
        Some((host, account))
    }

    /// The repository of the project in front that branches and worktrees are of: its only one,
    /// or its main one among several. None while it has none.
    pub(crate) fn git_repo(&self) -> Option<String> {
        let folder = self.watched.project.as_ref()?;
        let found = self.feeds.in_front().git_project_repo.as_ref()?;
        match &found.repo {
            Some(repo) => Some(repo.clone()),
            None if found.repos.is_some() => None,
            None => Some(folder.clone()),
        }
    }

    /// The project's repositories, unless its folder is its only one.
    pub(crate) fn git_repos(&self) -> Option<&Vec<DiscoveredRepo>> {
        self.feeds
            .in_front()
            .git_project_repo
            .as_ref()?
            .repos
            .as_ref()
    }

    pub(crate) fn refresh_git_repos(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.watched.project.clone() else {
            return;
        };
        let place = self.place();
        let finding = self
            .target()
            .request_typed::<git_call::ProjectRepo>(git_call::ProjectRepo {
                project: folder.clone(),
            });
        cx.spawn(async move |bench, cx| {
            let Ok(found) = finding.await else {
                return;
            };
            let _ = bench.update(cx, |bench, cx| {
                if bench.watched.project.as_deref() != Some(folder.as_str())
                    || bench.place() != place
                {
                    return;
                }
                let was = bench.git_repo();
                let slot = &mut bench.feeds.at_mut(&place).git_project_repo;
                let changed = slot.as_ref() != Some(&found);
                *slot = Some(found);
                bench.follow_git_repo(was, changed, cx);
            });
        })
        .detach();
    }

    /// Points the git status watch at the repository shown, when it moved from `was`.
    pub(crate) fn follow_git_repo(
        &mut self,
        was: Option<String>,
        changed: bool,
        cx: &mut Context<Self>,
    ) {
        let repo = self.git_repo();
        let repo_moved = repo != was;
        if let Some(repo) = repo.as_ref().filter(|repo| {
            Some(*repo) != was.as_ref() || self.feeds.in_front().git_status.as_ref().is_none()
        }) {
            let target = self.target();
            target.watch_folder::<git_call::Status>(
                Read::GitStatus,
                git_call::Status { repo: repo.clone() },
                repo.clone(),
            );
        }
        if repo_moved || changed {
            self.parts.redraw_stage(cx);
        }
    }

    pub(crate) fn git_in_front(&self) -> bool {
        self.tab()
            .and_then(|tab| tabs::first_view(&tab.pane))
            .is_some_and(|(kind, _)| kind == PaneKind::Git)
    }

    /// Drops cached Changes panes whose Changes tab is no longer open.
    pub(crate) fn keep_git_panes(&mut self) {
        if self.git.panes.is_empty() && self.git.streams.is_empty() {
            return;
        }
        let feeds = &self.feeds;
        let is_open = |(place, folder): &(Place, String)| {
            let Some(view) = feeds.at(place).and_then(|feed| feed.view.as_deref()) else {
                return true;
            };
            view.layout
                .projects
                .values()
                .flat_map(|layout| &layout.tabs)
                .any(|tab| {
                    crate::panes::views(&tab.pane)
                        .any(|view| view.kind == PaneKind::Git && view.target == folder)
                })
        };
        self.git.panes.retain(|key, _| is_open(key));
        self.git.streams.retain(|key, _| is_open(key));
    }

    /// Makes the Changes pane when the project's Changes tab comes to the front.
    pub(crate) fn git_pane(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project() else {
            return;
        };
        let folder = project.path.to_string_lossy().into_owned();
        if folder != *self.watched.project.as_deref().unwrap_or_default() {
            return;
        }
        let Some(repo) = self.git_repo() else {
            if std::mem::take(&mut self.git.repos_behind) && self.git_repos().is_some() {
                self.refresh_git_repos(cx);
            }
            return;
        };
        let target = self.target();
        let key = (target.place().clone(), folder);
        if self.git_repos().is_some_and(|repos| repos.len() > 1) {
            self.git_stream(key, target, cx);
            return;
        }
        self.git.stream = None;
        self.git.streams.remove(&key);
        if let Some(pane) = self.git.pane.as_ref().filter(|pane| {
            let pane = pane.read(cx);
            pane.project_repo() == repo && pane.place() == target.place()
        }) {
            self.git.panes.entry(key).or_insert_with(|| pane.clone());
            if std::mem::take(&mut self.git.behind) {
                let status = self.feeds.in_front().git_status.as_ref();
                pane.update(cx, |pane, cx| {
                    if let Some(status) = status {
                        pane.status(status, cx);
                    }
                    pane.git_moved(None, None, cx);
                });
            }
            return;
        }
        self.git.behind = false;
        let away = self.out_of_reach();
        let host = self.code_host_of(&repo);
        let status = self.feeds.in_front().git_status.clone();
        if let Some(pane) = self
            .git
            .panes
            .get(&key)
            .filter(|pane| {
                let pane = pane.read(cx);
                pane.project_repo() == repo && pane.place() == target.place()
            })
            .cloned()
        {
            pane.update(cx, |pane, cx| {
                pane.set_out_of_reach(away.clone(), cx);
                pane.set_code_host(host, cx);
                if let Some(status) = status.as_ref() {
                    pane.status(status, cx);
                }
                pane.git_moved(None, None, cx);
            });
            if let Some(hash) = self.git.wanted.take() {
                pane.update(cx, |pane, cx| pane.show_named_commit(hash, cx));
            }
            self.git.pane = Some(pane);
            return;
        }
        let bench = cx.entity().downgrade();
        let pane = cx.new(|cx| GitPane::new(target, repo, bench, cx));
        pane.update(cx, |pane, cx| {
            pane.set_out_of_reach(away.clone(), cx);
            pane.set_code_host(host, cx);
        });
        if let Some(status) = status.as_ref() {
            pane.update(cx, |pane, cx| pane.status(status, cx));
        }
        if let Some(hash) = self.git.wanted.take() {
            pane.update(cx, |pane, cx| pane.show_named_commit(hash, cx));
        }
        self.git.panes.insert(key, pane.clone());
        self.git.pane = Some(pane);
    }

    /// Makes the stream of the project's repositories, or brings the one kept for it up to date.
    fn git_stream(&mut self, key: (Place, String), target: Target, cx: &mut Context<Self>) {
        self.git.pane = None;
        self.git.panes.remove(&key);
        let kept = self.git.streams.get(&key).cloned();
        let back = kept.is_some() && self.git.stream != kept;
        let stream = kept.unwrap_or_else(|| {
            let bench = cx.entity().downgrade();
            cx.new(|cx| RepoStream::new(target, bench, cx))
        });
        let away = self.out_of_reach();
        let main = self
            .project()
            .and_then(|project| project.primary_local_repo())
            .map(|(_, path)| path.to_string_lossy().into_owned());
        let repos = self.git_repos().cloned().unwrap_or_default();
        let reread = std::mem::take(&mut self.git.behind) || back;
        let wanted = self.git.wanted.take();
        stream.update(cx, |stream, cx| {
            stream.set_out_of_reach(away, cx);
            stream.set_repos(&repos, main.as_deref(), cx);
            if reread {
                stream.git_moved(None, None, cx);
            }
            if let Some(hash) = wanted {
                stream.show_named_commit(hash, cx);
            }
        });
        self.git.streams.insert(key, stream.clone());
        self.git.stream = Some(stream);
    }

    /// Brings the project's Changes tab forward on the commit `hash`.
    pub(crate) fn open_commit(&mut self, hash: String, cx: &mut Context<Self>) {
        match (self.git.stream.clone(), self.git.pane.clone()) {
            (Some(stream), _) => {
                stream.update(cx, |stream, cx| stream.show_named_commit(hash, cx));
            }
            (None, Some(pane)) => {
                pane.update(cx, |pane, cx| pane.show_named_commit(hash, cx));
            }
            (None, None) => self.git.wanted = Some(hash),
        }
        self.open_git(cx);
    }

    /// Brings the project's Changes tab to the front, opening one when it has none.
    pub fn open_git(&mut self, cx: &mut App) {
        self.take_keys_when_shown(TakesKeys::Git, cx);
        if let Some(project) = self.project() {
            self.open_in_front(OpenTab::new(
                At::project(&project.id),
                PaneKind::Git,
                project.path.to_string_lossy().into_owned(),
            ));
        }
    }
}

pub(crate) fn first_line(text: &str) -> String {
    text.trim().lines().next().unwrap_or_default().to_owned()
}
