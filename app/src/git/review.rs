//! Changed files reviewed in one borderless PR-style stream: soft-pill sticky headers,
//! unified or side-by-side diffs, expandable unchanged-line bars, and inline Ask composers,
//! all inside one virtualised list.

use crate::core::Target;
use crate::editor::OpenAt;
use crate::git::{row, split_row, Colours, Compared, Diff, Notes, RowLook, WhoWrote};
use crate::icons::Icon;
use crate::theme::{
    Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3, TEXT_2XS, TEXT_3XS, TEXT_SM, TEXT_XS,
};
use crate::ui::{self, Clicks};
use gpui_kit::component::input::Input;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, list, px, AnyElement, App, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    ListAlignment, ListOffset, ListState, ParentElement, Pixels, ScrollEvent, SharedString,
    StatefulInteractiveElement, Styled, Window,
};
use sikemux_agents::git::revisions::GitCompareFile;
use sikemux_agents::git::status::{GitChange, GitFile};
use sikemux_calls::git::call as git_call;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::pane::{decoration, DiffMode, GitPane};

const TITLE_HEIGHT: Pixels = px(22.);
const CARD_GAP: Pixels = px(8.);
/// Cards past the first one showing whose diffs are read ahead of being scrolled to.
const READ_AHEAD: usize = 6;
const FLASH_DURATION: Duration = Duration::from_millis(1100);

/// Summary of one file in the current stream, for the file-jump popover and totals.
pub struct FileSummary<'a> {
    pub index: usize,
    pub path: &'a str,
    pub status: GitChange,
    pub adds: usize,
    pub dels: usize,
}

struct Card {
    path: String,
    status: GitChange,
    compared: Compared,
    whole: bool,
    diff: Option<Result<Diff, String>>,
    asked: bool,
    colours: Colours,
    /// Each row's note, such as the agent that wrote it.
    notes: Vec<Option<SharedString>>,
    scrolled: Pixels,
}

struct Card {
    path: String,
    /// How git sees the file, for a working change; none for a commit's file.
    file: Option<GitFile>,
    sections: Vec<Section>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Item {
    Commit(usize),
    Header(usize),
    AskBox(usize, Option<u32>),
    Asked(usize, usize),
    Row(usize, usize),
    Note(usize),
    End(usize),
}

impl Item {
    fn card(self) -> Option<usize> {
        match self {
            Item::Commit(_) => None,
            Item::Header(card)
            | Item::AskBox(card, _)
            | Item::Asked(card, _)
            | Item::Row(card, _)
            | Item::Note(card)
            | Item::End(card) => Some(card),
        }
    }
}

/// What a card compares: its file, how git sees it, and each of its diffs.
struct Wanted {
    path: String,
    status: GitChange,
    compared: Compared,
}

/// Which line or file an inline Ask composer or confirmation sits beneath.
#[derive(Clone, PartialEq, Eq)]
pub struct AskAnchor {
    pub path: String,
    pub line: Option<u32>,
}

#[derive(Default)]
pub struct Review {
    repo: String,
    scope_key: String,
    commit: Option<String>,
    commits: Vec<SharedString>,
    cards: Vec<Card>,
    folded: HashSet<String>,
    mode: DiffMode,
    ask: Option<AskAnchor>,
    asked: Vec<AskAnchor>,
    items: Vec<Item>,
    list: Option<ListState>,
    focus: Option<String>,
}

impl Review {
    fn list(&mut self) -> ListState {
        self.list
            .get_or_insert_with(|| ListState::new(0, ListAlignment::Top, px(800.)))
            .clone()
    }

    pub fn mode(&self) -> DiffMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: DiffMode) {
        if self.mode != mode {
            self.mode = mode;
            self.lay_out();
        }
    }

    pub fn commit(&self) -> Option<&str> {
        self.commit.as_deref()
    }

    pub fn file_count(&self) -> usize {
        self.cards.len()
    }

    pub fn files(&self) -> impl Iterator<Item = FileSummary<'_>> {
        self.cards.iter().enumerate().map(|(index, card)| {
            let (adds, dels) = match &card.diff {
                Some(Ok(diff)) => (diff.adds(), diff.dels()),
                _ => (0, 0),
            };
            FileSummary {
                index,
                path: &card.path,
                status: card.status,
                adds,
                dels,
            }
        })
    }

    pub fn totals(&self) -> (usize, usize) {
        self.cards
            .iter()
            .fold((0, 0), |(adds, dels), card| match &card.diff {
                Some(Ok(diff)) => (adds + diff.adds(), dels + diff.dels()),
                _ => (adds, dels),
            })
    }

    pub fn all_folded(&self) -> bool {
        !self.cards.is_empty()
            && self
                .cards
                .iter()
                .all(|card| self.folded.contains(&card.path))
    }

    pub fn sync_ask(&mut self, ask: Option<AskAnchor>, asked: Vec<AskAnchor>) {
        if self.ask != ask || self.asked != asked {
            self.ask = ask;
            self.asked = asked;
            self.lay_out();
        }
    }

    /// Lists working-tree changes (HEAD → working tree) in one clean card per file.
    pub fn show_changes(&mut self, repo: &str, files: &[GitFile]) {
        let compared = |path: &str, base: &str, head: Option<&str>| Compared {
            repo: repo.to_owned(),
            path: path.to_owned(),
            base: base.to_owned(),
            head: head.map(str::to_owned),
        };
        let wanted = files
            .iter()
            .map(|file| {
                let status = primary_change(file);
                let head = (file.is_staged() && !file.has_unstaged()).then(|| ":index".to_owned());
                Wanted {
                    path: file.path.clone(),
                    status,
                    compared: Compared {
                        repo: repo.to_owned(),
                        path: file.path.clone(),
                        base: "HEAD".to_owned(),
                        head,
                    },
                }
            })
            .collect();
        self.show(repo, "work", None, Vec::new(), wanted);
    }

    /// Lists what `Push` will send (`merge_base..HEAD`) with its commit subjects above the stream.
    pub fn show_to_push(
        &mut self,
        repo: &str,
        merge_base: &str,
        files: &[GitCompareFile],
        commits: Vec<SharedString>,
    ) {
        let wanted = files
            .iter()
            .map(|file| Wanted {
                path: file.path.clone(),
                status: change_of_letter(&file.status),
                compared: Compared {
                    repo: repo.to_owned(),
                    path: file.path.clone(),
                    base: merge_base.to_owned(),
                    head: Some("HEAD".to_owned()),
                },
            })
            .collect();
        self.show(repo, &format!("push:{merge_base}"), None, commits, wanted);
    }

    /// Lists what commit `rev` changed in `paths`.
    pub fn show_commit(&mut self, repo: &str, rev: &str, paths: &[String]) {
        let fresh = self.commit.as_deref() != Some(rev);
        let base = format!("{rev}~1");
        let wanted = paths
            .iter()
            .map(|path| Wanted {
                path: path.clone(),
                status: GitChange::Modified,
                compared: Compared {
                    repo: repo.to_owned(),
                    path: path.clone(),
                    base: base.clone(),
                    head: Some(rev.to_owned()),
                },
            })
            .collect();
        self.show(
            repo,
            &format!("commit:{rev}"),
            Some(rev.to_owned()),
            Vec::new(),
            wanted,
        );
    }

    fn show(
        &mut self,
        repo: &str,
        scope_key: &str,
        commit: Option<String>,
        commits: Vec<SharedString>,
        wanted: Vec<Wanted>,
    ) {
        if self.repo != repo || self.scope_key != scope_key {
            let mode = self.mode;
            let list = self.list.take();
            *self = Review {
                repo: repo.to_owned(),
                scope_key: scope_key.to_owned(),
                commit,
                commits,
                mode,
                list,
                ..Review::default()
            };
        } else {
            self.commits = commits;
        }
        let mut old: HashMap<String, Card> = std::mem::take(&mut self.cards)
            .into_iter()
            .map(|card| (card.path.clone(), card))
            .collect();
        self.cards = wanted
            .into_iter()
            .map(|wanted| {
                let kept = old.remove(&wanted.path).filter(|card| {
                    card.status == wanted.status && card.compared == wanted.compared
                });
                kept.unwrap_or_else(|| Card {
                    path: wanted.path,
                    status: wanted.status,
                    compared: wanted.compared,
                    whole: false,
                    diff: None,
                    asked: false,
                    colours: Colours::default(),
                    notes: Vec::new(),
                    scrolled: px(0.),
                })
            })
            .collect();
        let listed: HashSet<&str> = self.cards.iter().map(|card| card.path.as_str()).collect();
        self.folded.retain(|path| listed.contains(path.as_str()));
        self.lay_out();
    }

    /// Reads every card's diff again, as after the repository's head or index moved.
    pub fn reread(&mut self) {
        for card in &mut self.cards {
            card.asked = false;
        }
    }

    /// Reads again the diffs of the cards whose files are among `moved`, by full path.
    pub fn reread_files(&mut self, moved: &[PathBuf]) {
        let repo = Path::new(&self.repo);
        for card in &mut self.cards {
            if moved.contains(&repo.join(&card.path)) {
                card.asked = false;
            }
        }
    }

    /// Unfolds `card` if folded and scrolls the stream straight to its header.
    pub fn jump_to(&mut self, card: usize) -> Option<String> {
        let path = self.cards.get(card)?.path.clone();
        if self.folded.remove(&path) {
            self.lay_out();
        }
        if let Some(at) = self
            .items
            .iter()
            .position(|item| *item == Item::Header(card))
        {
            self.list().scroll_to(ListOffset {
                item_ix: at,
                offset_in_item: px(0.),
            });
        }
        Some(path)
    }

    pub fn unfold_path(&mut self, path: &str) {
        if self.folded.remove(path) {
            self.lay_out();
        }
    }

    pub fn fold_all(&mut self, folded: bool) {
        self.folded = if folded {
            self.cards.iter().map(|card| card.path.clone()).collect()
        } else {
            HashSet::new()
        };
        self.lay_out();
    }

    fn toggle(&mut self, card: usize) {
        let Some(Card { path, .. }) = self.cards.get(card) else {
            return;
        };
        if !self.folded.remove(path) {
            self.folded.insert(path.clone());
        }
        self.lay_out();
    }

    /// Works out the list's items again and tells the list only the run that changed,
    /// so the reader stays where they were.
    fn lay_out(&mut self) {
        let mut items = Vec::new();
        for commit_ix in 0..self.commits.len() {
            items.push(Item::Commit(commit_ix));
        }
        for (index, card) in self.cards.iter().enumerate() {
            items.push(Item::Header(index));
            if self.folded.contains(&card.path) {
                continue;
            }
            for (asked_ix, asked) in self.asked.iter().enumerate() {
                if asked.path == card.path && asked.line.is_none() {
                    items.push(Item::Asked(index, asked_ix));
                }
            }
            if self
                .ask
                .as_ref()
                .is_some_and(|ask| ask.path == card.path && ask.line.is_none())
            {
                items.push(Item::AskBox(index, None));
            }
            match &card.diff {
                Some(Ok(diff)) if !diff.is_empty() => match self.mode {
                    DiffMode::Unified => {
                        for row_ix in 0..diff.len() {
                            items.push(Item::Row(index, row_ix));
                            if let Some(line) = diff
                                .row_at(row_ix)
                                .filter(|r| r.0 != sikemux_agents::git::diff::ROW_HIDDEN)
                                .map(|r| r.1)
                            {
                                for (asked_ix, asked) in self.asked.iter().enumerate() {
                                    if asked.path == card.path && asked.line == Some(line) {
                                        items.push(Item::Asked(index, asked_ix));
                                    }
                                }
                                if self.ask.as_ref().is_some_and(|ask| {
                                    ask.path == card.path && ask.line == Some(line)
                                }) {
                                    items.push(Item::AskBox(index, Some(line)));
                                }
                            }
                        }
                    }
                    DiffMode::Split => {
                        items.extend((0..diff.split_len()).map(|row_ix| Item::Row(index, row_ix)));
                    }
                },
                _ => items.push(Item::Note(index)),
            }
            items.push(Item::End(index));
        }
        crate::ui::relist(&self.list(), &self.items, &items);
        self.items = items;
    }

    /// Reads the diffs of the open cards from the one at the top of the list on, so a
    /// card has its diff by the time it is scrolled to.
    fn read(&mut self, core: &Target, cx: &mut Context<GitPane>) {
        let top = self.list().logical_scroll_top().item_ix;
        let first = self
            .items
            .get(top)
            .and_then(|item| item.card())
            .unwrap_or(0);
        for card in self.cards.iter_mut().skip(first).take(READ_AHEAD) {
            if self.folded.contains(&card.path) || card.asked {
                continue;
            }
            card.asked = true;
            let Compared {
                repo,
                path,
                base,
                head,
            } = &card.compared;
            let answer = core.request_typed::<git_call::FileDiff>(git_call::FileDiff {
                repo: repo.clone(),
                path: path.clone(),
                base_rev: base.clone(),
                head_rev: head.clone(),
                full: card.whole,
            });
            let (path, scope_key) = (path.clone(), self.scope_key.clone());
            cx.spawn(async move |pane, cx| {
                let diff = answer.await;
                pane.update(cx, |pane, cx| {
                    if pane.review.scope_key == scope_key {
                        let notes = Notes::of(&pane.owners_of(), &path);
                        pane.review.read_as(&path, diff.map(Diff::new), &notes);
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    fn read_as(&mut self, path: &str, diff: Result<Diff, String>, notes: &Notes) {
        let Some(card) = self.cards.iter_mut().find(|card| card.path == path) else {
            return;
        };
        card.notes = diff
            .as_ref()
            .map_or_else(|_| Vec::new(), |diff| diff.notes(notes));
        card.diff = Some(diff);
        card.colours = Colours::default();
        self.lay_out();
    }

    pub fn annotate(&mut self, owners: &WhoWrote<'_>) {
        for card in &mut self.cards {
            if let Some(Ok(diff)) = &card.diff {
                card.notes = diff.notes(&Notes::of(owners, &card.path));
            }
        }
    }

    fn expand(&mut self, card: usize) {
        if let Some(card) = self.cards.get_mut(card) {
            if !card.whole {
                card.whole = true;
                card.asked = false;
            }
        }
    }
}

fn primary_change(file: &GitFile) -> GitChange {
    if file.index == GitChange::Unmerged || file.worktree == GitChange::Unmerged {
        return GitChange::Unmerged;
    }
    if file.index == GitChange::Untracked || file.worktree == GitChange::Untracked {
        return GitChange::Untracked;
    }
    if file.worktree != GitChange::Unchanged {
        file.worktree
    } else {
        file.index
    }
}

fn change_of_letter(letter: &str) -> GitChange {
    match letter {
        "A" => GitChange::Added,
        "D" => GitChange::Deleted,
        "R" => GitChange::Renamed,
        "C" => GitChange::Copied,
        _ => GitChange::Modified,
    }
}

/// The PR-style diff stream, or the clean-tree empty state when nothing changed.
pub fn review(pane: &mut GitPane, window: &mut Window, cx: &mut Context<GitPane>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    if pane.review.cards.is_empty() {
        return empty_state(pane, &t);
    }
    let core = pane.core.clone();
    pane.review.read(&core, cx);
    let language = |path: &str, cx: &App| {
        crate::file_icons::language(path, cx).filter(|language| crate::syntax::knows(language))
    };
    for (card_ix, card) in pane.review.cards.iter_mut().enumerate() {
        let Some(Ok(diff)) = &card.diff else {
            continue;
        };
        let language = language(&card.path, cx);
        card.colours
            .ask(diff, language.as_deref(), cx, move |pane: &mut GitPane| {
                pane.review
                    .cards
                    .get_mut(card_ix)
                    .map(|card| &mut card.colours)
            });
    }
    let advance = super::advance(window);
    let view = cx.entity();
    let rows = list(pane.review.list(), move |index, _, cx| {
        let cx = &*cx;
        let pane = view.read(cx);
        match pane.review.items.get(index).copied() {
            Some(item) => draw(&view, pane, item, advance, cx),
            None => div().into_any_element(),
        }
    })
    .size_full();
    let pinned = pinned_header(pane, &cx.entity(), cx);
    div()
        .size_full()
        .relative()
        .font_family(crate::theme::mono_font())
        .child(rows)
        .children(pinned)
        .into_any_element()
}

fn empty_state(pane: &GitPane, t: &Tokens) -> AnyElement {
    let (title, subtitle) = pane.empty_copy();
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(SPACE_1H)
        .px(SPACE_3)
        .font_family(crate::theme::ui_font())
        .child(
            div()
                .mb(SPACE_1H)
                .child(ui::icon(Icon::CheckCircle, 26.).text_color(t.live)),
        )
        .child(
            div()
                .text_size(crate::theme::ui_text(TEXT_SM))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(title),
        )
        .child(
            div()
                .text_size(crate::theme::ui_text(TEXT_XS))
                .text_color(t.text_tertiary)
                .child(subtitle),
        )
        .into_any_element()
}

/// The soft-pill header of the card whose top has scrolled out of sight, held sticky at the top.
fn pinned_header(pane: &GitPane, view: &Entity<GitPane>, cx: &App) -> Option<AnyElement> {
    let review = &pane.review;
    let top = review.list.as_ref()?.logical_scroll_top();
    let item = *review.items.get(top.item_ix)?;
    let card = item.card()?;
    if matches!(item, Item::Header(_)) && top.offset_in_item == px(0.) {
        return None;
    }
    if matches!(item, Item::End(_)) {
        return None;
    }
    let t = Tokens::get(cx);
    Some(
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bg(t.surface)
            .child(header(view, pane, card, true, cx))
            .into_any_element(),
    )
}

fn draw(
    view: &Entity<GitPane>,
    pane: &GitPane,
    item: Item,
    advance: Pixels,
    cx: &App,
) -> AnyElement {
    let review = &pane.review;
    let t = Tokens::get(cx).clone();
    let body = |inner: Div| {
        div().child(
            inner
                .border_l(crate::theme::border())
                .border_r(crate::theme::border())
                .border_color(t.border)
                .bg(t.surface),
        )
    };
    match item {
        Item::Commit(commit_ix) => {
            let Some(subject) = review.commits.get(commit_ix) else {
                return div().into_any_element();
            };
            div()
                .px(SPACE_2H)
                .when(commit_ix == 0, |row| row.pt(SPACE_2H))
                .when(commit_ix + 1 == review.commits.len(), |row| row.pb(SPACE_1))
                .child(
                    div()
                        .h(px(22.))
                        .px(SPACE_2)
                        .flex()
                        .items_center()
                        .gap(SPACE_2)
                        .font_family(crate::theme::ui_font())
                        .text_size(crate::theme::ui_text(TEXT_2XS))
                        .text_color(t.text_tertiary)
                        .child(ui::icon(Icon::Commit, 11.).text_color(t.ink_faint))
                        .child(div().min_w_0().truncate().child(subject.clone())),
                )
                .into_any_element()
        }
        Item::Header(card) => header(view, pane, card, false, cx),
        Item::End(_) => div().h(px(8.)).into_any_element(),
        Item::Note(card) => {
            let Some(shown) = review.cards.get(card) else {
                return div().into_any_element();
            };
            let (text, colour) = match &shown.diff {
                None => (t!("Loading diff…").to_owned(), t.text_tertiary),
                Some(Err(error)) => (error.clone(), t.danger),
                Some(Ok(_)) => (t!("No changes.").to_owned(), t.text_tertiary),
            };
            div()
                .px(SPACE_3)
                .py(SPACE_2H)
                .font_family(crate::theme::ui_font())
                .text_size(crate::theme::ui_text(TEXT_2XS))
                .text_color(colour)
                .child(text)
                .into_any_element()
        }
        Item::AskBox(_, line) => {
            let Some(ask) = &pane.ask else {
                return div().into_any_element();
            };
            let sending = view.clone();
            let cancelling = view.clone();
            let agent = ask.agent_label.clone();
            div()
                .px(SPACE_2)
                .pl(px(52.))
                .py(px(6.))
                .font_family(crate::theme::ui_font())
                .child(
                    div()
                        .max_w(px(640.))
                        .h(px(32.))
                        .pl(SPACE_2H)
                        .pr(SPACE_1)
                        .flex()
                        .items_center()
                        .gap(SPACE_2)
                        .rounded(px(8.))
                        .bg(t.surface_sunken)
                        .border(crate::theme::border())
                        .border_color(t.accent.opacity(0.6))
                        .child(
                            div()
                                .flex_none()
                                .text_size(crate::theme::ui_text(TEXT_XS))
                                .text_color(t.text_tertiary)
                                .child(agent),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&ask.input).appearance(false)),
                        )
                        .child(
                            ui::Button::new(
                                SharedString::from(format!("ask-send-{}", line.unwrap_or(0))),
                                t!("Send"),
                                ui::Variant::Primary,
                            )
                            .sized(22., 9., 12.)
                            .on_click(move |_, window, cx| {
                                sending.update(cx, |pane, cx| pane.send_ask(window, cx));
                            }),
                        )
                        .child(
                            ui::IconButton::new(
                                SharedString::from(format!("ask-cancel-{}", line.unwrap_or(0))),
                                Icon::Close,
                                t!("Cancel"),
                            )
                            .small()
                            .on_click(move |_, _, cx| {
                                cancelling.update(cx, |pane, cx| pane.cancel_ask(cx));
                            }),
                        ),
                )
                .into_any_element()
        }
        Item::Asked(_, asked_ix) => {
            let Some(asked) = pane.asked.get(asked_ix) else {
                return div().into_any_element();
            };
            div()
                .pl(px(52.))
                .pr(SPACE_3)
                .py(px(4.))
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .font_family(crate::theme::ui_font())
                .text_size(crate::theme::ui_text(TEXT_2XS))
                .text_color(t.text_tertiary)
                .child(ui::icon(Icon::Check, 11.).text_color(t.live))
                .child(t!("Asked {agent}:", agent = asked.agent))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_secondary)
                        .child(asked.text.clone()),
                )
                .into_any_element()
        }
        Item::Row(card, index) => {
            let Some(shown) = review.cards.get(card) else {
                return div().into_any_element();
            };
            let Some(Ok(diff)) = &shown.diff else {
                return div().into_any_element();
            };
            let file = Path::new(&review.repo).join(&shown.path);
            let width = diff.width(advance);
            let (expanding, wheeling) = (view.clone(), view.clone());
            let total_rows = match review.mode {
                DiffMode::Unified => diff.len(),
                DiffMode::Split => diff.split_len(),
            };
            let row_el = match review.mode {
                DiffMode::Unified => {
                    let look = RowLook {
                        note: shown.notes.get(index).cloned().flatten(),
                        ..RowLook::new(&t, advance, shown.scrolled)
                    };
                    let ask_cb: Option<crate::git::OnAsk> = diff
                        .row_at(index)
                        .filter(|r| r.0 != sikemux_agents::git::diff::ROW_HIDDEN)
                        .map(|r| {
                            let line = r.1;
                            let path = shown.path.clone();
                            let asking = view.clone();
                            Box::new(move |window: &mut Window, cx: &mut App| {
                                asking.update(cx, |pane, cx| {
                                    pane.start_ask(path.clone(), Some(line), window, cx);
                                });
                            }) as crate::git::OnAsk
                        });
                    row(
                        diff,
                        &shown.colours,
                        index,
                        &look,
                        SharedString::from(format!("review-{card}-u-{index}")),
                        Some(&file),
                        move |_, cx| {
                            expanding.update(cx, |pane, cx| {
                                pane.review.expand(card);
                                cx.notify();
                            })
                        },
                        ask_cb,
                    )
                }
                DiffMode::Split => {
                    let look = RowLook::new(&t, advance, shown.scrolled);
                    split_row(
                        diff,
                        &shown.colours,
                        index,
                        &look,
                        SharedString::from(format!("review-{card}-s-{index}")),
                        Some(&file),
                        move |_, cx| {
                            expanding.update(cx, |pane, cx| {
                                pane.review.expand(card);
                                cx.notify();
                            })
                        },
                    )
                }
            };
            div()
                .px(SPACE_2)
                .text_size(crate::theme::ui_text(TEXT_XS))
                .line_height(crate::theme::ui_text(20.))
                .when(index == 0, |rows| rows.pt(px(6.)))
                .when(index + 1 == total_rows, |rows| rows.pb(px(4.)))
                .on_scroll(move |event: &ScrollEvent, window, cx| {
                    let delta = event.delta.pixel_delta(window.line_height());
                    if delta.x.abs() <= delta.y.abs() {
                        return;
                    }
                    cx.stop_propagation();
                    wheeling.update(cx, |pane, cx| {
                        if let Some(shown) = pane.review.cards.get_mut(card) {
                            shown.scrolled = (shown.scrolled - delta.x)
                                .clamp(px(0.), (width - px(200.)).max(px(0.)));
                            cx.notify();
                        }
                    });
                })
                .child(row_el)
                .into_any_element()
        }
    }
}

/// Soft-pill file header with rotating chevron, icon, quiet dir + bold filename, `+A −D`,
/// optional author, icon-only Ask / Open actions with tooltips, and status letter.
fn header(
    view: &Entity<GitPane>,
    pane: &GitPane,
    card: usize,
    sticky: bool,
    cx: &App,
) -> AnyElement {
    let review = &pane.review;
    let Some(shown) = review.cards.get(card) else {
        return div().into_any_element();
    };
    let t = Tokens::get(cx).clone();
    let path = &shown.path;
    let open = !review.folded.contains(path);
    let target = OpenAt {
        path: Path::new(&review.repo).join(path),
        line: 0,
        column: None,
    };
    let open_target = target.clone();
    let toggling = view.clone();
    let asking = view.clone();
    let ask_path = path.clone();
    let opens: crate::ui::Opens = Box::new(move |window, cx| {
        window.dispatch_action(gpui_kit::Action::boxed_clone(&target), cx)
    });
    let (adds, dels) = match &shown.diff {
        Some(Ok(diff)) => (diff.adds(), diff.dels()),
        _ => (0, 0),
    };
    let author = (!pane.narrow_900())
        .then(|| pane.file_author(path))
        .flatten();
    let agent_name = pane.ask_agent_label(cx);
    let flashing = pane
        .flash_card
        .as_ref()
        .is_some_and(|(flashed, at)| flashed == path && at.elapsed() < FLASH_DURATION);
    let prefix = if sticky { "sticky-card" } else { "card" };
    let status = decoration(shown.status, &t);
    let head = ui::file_head(format!("{prefix}-{path}"), path, open, Some(opens), cx)
        .when(flashing, |head| {
            head.border(crate::theme::border()).border_color(t.accent)
        })
        .clicks(move |_, _, cx| {
            toggling.update(cx, |pane, cx| {
                pane.review.toggle(card);
                cx.notify();
            })
        })
        .when(adds > 0 || dels > 0, |head| {
            head.child(
                div()
                    .flex_none()
                    .ml(SPACE_1)
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .font_family(crate::theme::mono_font())
                    .text_size(crate::theme::ui_text(TEXT_3XS))
                    .when(adds > 0, |pm| {
                        pm.child(div().text_color(t.git_added).child(format!("+{adds}")))
                    })
                    .when(dels > 0, |pm| {
                        pm.child(div().text_color(t.git_deleted).child(format!("−{dels}")))
                    }),
            )
        })
        .when_some(author, |head, who| {
            head.child(
                div()
                    .flex_none()
                    .text_size(crate::theme::ui_text(TEXT_2XS))
                    .text_color(t.text_tertiary)
                    .child(who),
            )
        })
        .child(div().flex_1())
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(2.))
                .child(
                    ui::IconButton::new(
                        SharedString::from(format!("{prefix}-ask-{path}")),
                        Icon::Message,
                        t!("Ask {agent} about this file", agent = agent_name),
                    )
                    .compact()
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        let path = ask_path.clone();
                        asking.update(cx, |pane, cx| {
                            pane.start_ask(path, None, window, cx);
                        });
                    }),
                )
                .child(
                    ui::IconButton::new(
                        SharedString::from(format!("{prefix}-open-{path}")),
                        Icon::ExternalLink,
                        t!("Open in the editor"),
                    )
                    .compact()
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        window.dispatch_action(gpui_kit::Action::boxed_clone(&open_target), cx);
                    }),
                ),
        )
        .when_some(status, |head, (letter, colour, word)| {
            head.child(
                div()
                    .id(SharedString::from(format!("{prefix}-st-{path}")))
                    .flex_none()
                    .w(px(14.))
                    .ml(px(4.))
                    .text_center()
                    .text_size(crate::theme::ui_text(TEXT_2XS))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(colour)
                    .tooltip(ui::tooltip(word))
                    .child(letter),
            )
        });
    div()
        .px(SPACE_2)
        .pt(SPACE_2)
        .when(!open && !sticky, |wrap| wrap.pb(px(0.)))
        .child(head)
        .into_any_element()
}

/// A file's status letters: one for each side that changed, or one for an untracked or
/// conflicted file, whose sides say the same.
fn badges(file: &GitFile, cx: &App) -> Vec<Div> {
    if file.index == GitChange::Unmerged || file.worktree == GitChange::Unmerged {
        return status_mark(GitChange::Unmerged, cx).into_iter().collect();
    }
    if file.index == GitChange::Untracked && file.worktree == GitChange::Untracked {
        return status_mark(GitChange::Untracked, cx).into_iter().collect();
    }
    [status_mark(file.index, cx), status_mark(file.worktree, cx)]
        .into_iter()
        .flatten()
        .collect()
}
