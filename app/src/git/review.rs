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
use sikemux_calls::git::call as git_call;
use sikemux_view::git::GitCompareFile;
use sikemux_view::git::{GitChange, GitFile};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::pane::{decoration, DiffMode, Empty, GitPane};

/// Cards past the first one showing whose diffs are read ahead of being scrolled to.
const READ_AHEAD: usize = 12;
/// Diffs longer than this stay collapsed behind one click so huge files do not flood the stream.
const LARGE_DIFF_ROWS: usize = 1_500;
/// How tall a file's name is where its files start shut, with the gap over it.
pub(super) const SHUT_HEADER_HEIGHT: f32 = 33.;
const FLASH_DURATION: Duration = Duration::from_millis(1100);

/// Summary of one file in the current stream, for the file-jump popover and totals.
pub struct FileSummary<'a> {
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
    show_large: bool,
    diff: Option<Result<Diff, String>>,
    asked: bool,
    colours: Colours,
    notes: Vec<Option<SharedString>>,
    scrolled: Pixels,
}

impl Card {
    fn collapsed_large_rows(&self, mode: DiffMode) -> Option<usize> {
        if self.show_large {
            return None;
        }
        let Some(Ok(diff)) = &self.diff else {
            return None;
        };
        let count = match mode {
            DiffMode::Unified => diff.len(),
            DiffMode::Split => diff.split_len(),
        };
        (count > LARGE_DIFF_ROWS).then_some(count)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Item {
    Commit(usize),
    Header(usize),
    AskBox(usize, Option<u32>),
    Asked(usize, usize),
    Row(usize, usize),
    LargeDiff(usize),
    Note(usize),
    End(usize),
}

impl Item {
    pub(super) fn card(self) -> Option<usize> {
        match self {
            Item::Commit(_) => None,
            Item::Header(card)
            | Item::AskBox(card, _)
            | Item::Asked(card, _)
            | Item::Row(card, _)
            | Item::LargeDiff(card)
            | Item::Note(card)
            | Item::End(card) => Some(card),
        }
    }
}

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
    card_index: HashMap<String, usize>,
    card_header: Vec<usize>,
    loaded_cards: Vec<usize>,
    totals: (usize, usize),
    folded: HashSet<String>,
    mode: DiffMode,
    ask: Option<AskAnchor>,
    asked: Vec<AskAnchor>,
    items: Vec<Item>,
    list: Option<ListState>,
    /// One of several repositories in a stream: its files start folded, their diffs are read
    /// while folded so the counts show, and the stream scrolls instead of this list.
    shut: bool,
    /// Moves on whenever `items` does, so the stream knows to lay its rows out again.
    revision: u64,
    /// The card the stream should bring to its top.
    reveal: Option<usize>,
}

impl Review {
    pub(super) fn shut(mode: DiffMode) -> Self {
        Self {
            shut: true,
            mode,
            ..Self::default()
        }
    }

    pub(super) fn items(&self) -> &[Item] {
        &self.items
    }

    pub(super) fn revision(&self) -> u64 {
        self.revision
    }

    pub(super) fn take_reveal(&mut self) -> Option<usize> {
        let card = self.reveal.take()?;
        self.card_header.get(card).copied()
    }

    pub(super) fn is_folded(&self, card: usize) -> bool {
        (self.cards.get(card)).is_none_or(|card| self.folded.contains(&card.path))
    }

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

    pub fn file_at(&self, index: usize) -> Option<FileSummary<'_>> {
        let card = self.cards.get(index)?;
        let (adds, dels) = match &card.diff {
            Some(Ok(diff)) => (diff.adds(), diff.dels()),
            _ => (0, 0),
        };
        Some(FileSummary {
            path: &card.path,
            status: card.status,
            adds,
            dels,
        })
    }

    pub fn totals(&self) -> (usize, usize) {
        self.totals
    }

    pub fn all_folded(&self) -> bool {
        !self.cards.is_empty() && self.folded.len() == self.cards.len()
    }

    #[cfg(feature = "drive")]
    pub fn folded_paths(&self) -> Vec<String> {
        let mut paths: Vec<String> = self.folded.iter().cloned().collect();
        paths.sort();
        paths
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
        if self.repo == repo
            && self.scope_key == "work"
            && self.cards.len() == files.len()
            && self.cards.iter().zip(files).all(|(card, file)| {
                let status = primary_change(file);
                let head = (file.is_staged() && !file.has_unstaged()).then_some(":index");
                card.path == file.path
                    && card.status == status
                    && card.compared.base == "HEAD"
                    && card.compared.head.as_deref() == head
            })
        {
            return;
        }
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
            let (shut, revision) = (self.shut, self.revision);
            *self = Review {
                repo: repo.to_owned(),
                scope_key: scope_key.to_owned(),
                commit,
                commits,
                mode,
                list,
                shut,
                revision,
                ..Review::default()
            };
        } else {
            self.commits = commits;
        }
        let mut old: HashMap<String, Card> = std::mem::take(&mut self.cards)
            .into_iter()
            .map(|card| (card.path.clone(), card))
            .collect();
        if self.shut {
            let new = (wanted.iter()).filter(|wanted| !old.contains_key(&wanted.path));
            self.folded.extend(new.map(|wanted| wanted.path.clone()));
        }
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
                    show_large: false,
                    diff: None,
                    asked: false,
                    colours: Colours::default(),
                    notes: Vec::new(),
                    scrolled: px(0.),
                })
            })
            .collect();
        self.card_index = self
            .cards
            .iter()
            .enumerate()
            .map(|(index, card)| (card.path.clone(), index))
            .collect();
        self.loaded_cards.clear();
        let (mut adds, mut dels) = (0usize, 0usize);
        for (index, card) in self.cards.iter().enumerate() {
            if let Some(Ok(diff)) = &card.diff {
                adds += diff.adds();
                dels += diff.dels();
                self.loaded_cards.push(index);
            }
        }
        self.totals = (adds, dels);
        self.folded
            .retain(|path| self.card_index.contains_key(path.as_str()));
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
        for path in moved {
            if let Ok(rel) = path.strip_prefix(repo) {
                if let Some(&index) = rel.to_str().and_then(|key| self.card_index.get(key)) {
                    if let Some(card) = self.cards.get_mut(index) {
                        card.asked = false;
                    }
                }
            }
        }
    }

    /// Unfolds `card` if folded and scrolls the stream straight to its header.
    pub fn jump_to(&mut self, card: usize) -> Option<String> {
        let path = self.cards.get(card)?.path.clone();
        if self.folded.remove(&path) {
            self.lay_out();
        }
        if let Some(&at) = self.card_header.get(card) {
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

    fn toggle(&mut self, card: usize, pinned: bool) {
        let Some(Card { path, .. }) = self.cards.get(card) else {
            return;
        };
        if self.shut && pinned {
            self.reveal = Some(card);
        }
        if !self.folded.remove(path) {
            self.folded.insert(path.clone());
        }
        self.lay_out();
    }

    /// Puts what was asked about `line` of `card`, and the open ask box, under its row.
    fn lay_out_asks(&self, items: &mut Vec<Item>, index: usize, card: &Card, line: Option<u32>) {
        let Some(line) = line else {
            return;
        };
        for (asked_ix, asked) in self.asked.iter().enumerate() {
            if asked.path == card.path && asked.line == Some(line) {
                items.push(Item::Asked(index, asked_ix));
            }
        }
        if (self.ask.as_ref()).is_some_and(|ask| ask.path == card.path && ask.line == Some(line)) {
            items.push(Item::AskBox(index, Some(line)));
        }
    }

    fn lay_out(&mut self) {
        let mut items = Vec::with_capacity(self.commits.len() + self.cards.len() * 3);
        let mut card_header = Vec::with_capacity(self.cards.len());
        for commit_ix in 0..self.commits.len() {
            items.push(Item::Commit(commit_ix));
        }
        for (index, card) in self.cards.iter().enumerate() {
            card_header.push(items.len());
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
            if card.collapsed_large_rows(self.mode).is_some() {
                items.push(Item::LargeDiff(index));
                items.push(Item::End(index));
                continue;
            }
            match &card.diff {
                Some(Ok(diff)) if !diff.is_empty() => match self.mode {
                    DiffMode::Unified => {
                        for row_ix in 0..diff.len() {
                            items.push(Item::Row(index, row_ix));
                            self.lay_out_asks(&mut items, index, card, diff.line_at(row_ix));
                        }
                    }
                    DiffMode::Split => {
                        for row_ix in 0..diff.split_len() {
                            items.push(Item::Row(index, row_ix));
                            let [left, right] = diff.split_lines(row_ix);
                            self.lay_out_asks(&mut items, index, card, left);
                            if right != left {
                                self.lay_out_asks(&mut items, index, card, right);
                            }
                        }
                    }
                },
                _ => items.push(Item::Note(index)),
            }
            items.push(Item::End(index));
        }
        self.card_header = card_header;
        if self.shut {
            if self.items == items {
                return;
            }
            self.revision += 1;
        } else {
            crate::ui::relist(&self.list(), &self.items, &items);
        }
        self.items = items;
    }

    fn read(&mut self, core: &Target, cx: &mut Context<GitPane>) {
        let top = self.list().logical_scroll_top().item_ix;
        let first = self
            .items
            .get(top)
            .and_then(|item| item.card())
            .unwrap_or(0);
        self.read_cards(first..first + READ_AHEAD, core, cx);
    }

    /// Reads the diffs of `cards` that were not read yet, leaving folded ones alone unless the
    /// review shows their counts.
    pub(super) fn read_cards(
        &mut self,
        cards: impl IntoIterator<Item = usize>,
        core: &Target,
        cx: &mut Context<GitPane>,
    ) {
        for index in cards {
            let Some(card) = self.cards.get_mut(index) else {
                continue;
            };
            if card.asked || (!self.shut && self.folded.contains(&card.path)) {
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
            let bg = cx.background_executor().clone();
            cx.spawn(async move |pane, cx| {
                let diff = match answer.await {
                    Ok(rows) => Ok(bg.spawn(async move { Diff::new(rows) }).await),
                    Err(error) => Err(error),
                };
                pane.update(cx, |pane, cx| {
                    if pane.review.scope_key == scope_key {
                        let notes = Notes::of(&pane.owners_of(), &path);
                        pane.review.read_as(&path, diff, &notes);
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    fn read_as(&mut self, path: &str, diff: Result<Diff, String>, notes: &Notes) {
        let Some(&index) = self.card_index.get(path) else {
            return;
        };
        let Some(card) = self.cards.get_mut(index) else {
            return;
        };
        let was_ok = match &card.diff {
            Some(Ok(prev)) => {
                self.totals.0 = self.totals.0.saturating_sub(prev.adds());
                self.totals.1 = self.totals.1.saturating_sub(prev.dels());
                true
            }
            _ => false,
        };
        match &diff {
            Ok(next) => {
                self.totals.0 += next.adds();
                self.totals.1 += next.dels();
                if !was_ok {
                    self.loaded_cards.push(index);
                }
            }
            Err(_) if was_ok => {
                self.loaded_cards.retain(|&ix| ix != index);
            }
            Err(_) => {}
        }
        card.notes = diff
            .as_ref()
            .map_or_else(|_| Vec::new(), |diff| diff.notes(notes));
        card.diff = Some(diff);
        card.colours = Colours::default();
        self.lay_out();
    }

    pub fn annotate(&mut self, owners: &WhoWrote<'_>) {
        for &index in &self.loaded_cards {
            if let Some(card) = self.cards.get_mut(index) {
                if let Some(Ok(diff)) = &card.diff {
                    card.notes = diff.notes(&Notes::of(owners, &card.path));
                }
            }
        }
    }

    fn show_large(&mut self, card: usize) {
        if let Some(card) = self.cards.get_mut(card) {
            if !card.show_large {
                card.show_large = true;
                self.lay_out();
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
        return empty_state(pane, &t, cx);
    }
    let core = pane.core.clone();
    pane.review.read(&core, cx);
    colour(pane, cx);
    let advance = super::advance(window);
    let agent_name = pane.ask_agent_label(cx);
    let view = cx.entity();
    let row_agent = agent_name.clone();
    let rows = list(pane.review.list(), move |index, _, cx| {
        let cx = &*cx;
        let pane = view.read(cx);
        match pane.review.items.get(index).copied() {
            Some(item) => draw(&view, pane, item, advance, &row_agent, cx),
            None => div().into_any_element(),
        }
    })
    .size_full();
    let pinned = pinned_header(pane, &cx.entity(), &agent_name, cx);
    div()
        .size_full()
        .relative()
        .font_family(crate::theme::mono_font())
        .child(rows)
        .children(pinned)
        .into_any_element()
}

/// Asks for the colours of every diff read and unfolded.
pub(super) fn colour(pane: &mut GitPane, cx: &mut Context<GitPane>) {
    let language = |path: &str, cx: &App| {
        crate::file_icons::language(path, cx).filter(|language| crate::syntax::knows(language))
    };
    let mode = pane.review.mode;
    let loaded: Vec<usize> = pane.review.loaded_cards.clone();
    for card_ix in loaded {
        let Some(card) = pane.review.cards.get_mut(card_ix) else {
            continue;
        };
        if pane.review.folded.contains(&card.path) || card.collapsed_large_rows(mode).is_some() {
            continue;
        }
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
}

fn empty_state(pane: &GitPane, t: &Tokens, cx: &mut Context<GitPane>) -> AnyElement {
    let (kind, title, subtitle) = pane.empty_copy();
    let mark = match kind {
        Empty::Clean => ui::icon(Icon::CheckCircle, 26.)
            .text_color(t.live)
            .into_any_element(),
        Empty::Loading => ui::working(22., t.text_tertiary),
        Empty::Failed => ui::icon(Icon::Warning, 26.)
            .text_color(t.warn)
            .into_any_element(),
    };
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(SPACE_1H)
        .px(SPACE_3)
        .font_family(crate::theme::ui_font())
        .child(div().mb(SPACE_1H).child(mark))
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
        .when(matches!(kind, Empty::Failed), |state| {
            state.child(
                div().mt(SPACE_1H).child(
                    ui::Button::new("changes-retry", t!("Try again"), ui::Variant::Outline)
                        .icon(Icon::Refresh)
                        .on_click(cx.listener(|pane, _, _, cx| pane.read_again(cx))),
                ),
            )
        })
        .into_any_element()
}

/// The soft-pill header of the card whose top has scrolled out of sight, held sticky at the top.
fn pinned_header(
    pane: &GitPane,
    view: &Entity<GitPane>,
    agent_name: &SharedString,
    cx: &App,
) -> Option<AnyElement> {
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
            .bg(crate::see_through::overlay(t.surface, t))
            .child(header(view, pane, card, true, agent_name, cx))
            .into_any_element(),
    )
}

pub(super) fn draw(
    view: &Entity<GitPane>,
    pane: &GitPane,
    item: Item,
    advance: Pixels,
    agent_name: &SharedString,
    cx: &App,
) -> AnyElement {
    let review = &pane.review;
    let t = Tokens::get(cx).clone();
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
        Item::Header(card) => header(view, pane, card, false, agent_name, cx),
        Item::End(_) => div().h(px(8.)).into_any_element(),
        Item::LargeDiff(card) => {
            let Some(shown) = review.cards.get(card) else {
                return div().into_any_element();
            };
            let count = shown.collapsed_large_rows(review.mode).unwrap_or(0);
            let showing = view.clone();
            let hover = t.surface_hover;
            let ink = t.text_primary;
            div()
                .px(SPACE_2)
                .py(SPACE_1)
                .child(
                    div()
                        .id(SharedString::from(format!("large-diff-{card}")))
                        .h(px(28.))
                        .w_full()
                        .px(SPACE_3)
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .gap(SPACE_2)
                        .cursor_pointer()
                        .font_family(crate::theme::ui_font())
                        .text_size(crate::theme::ui_text(TEXT_2XS))
                        .text_color(t.text_tertiary)
                        .hover(move |bar| bar.bg(hover).text_color(ink))
                        .clicks(move |_, _, cx| {
                            showing.update(cx, |pane, cx| {
                                pane.review.show_large(card);
                                cx.notify();
                            })
                        })
                        .child(t!(
                            "Large diff ({count} lines) · Click to show",
                            count = count
                        )),
                )
                .into_any_element()
        }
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
                                t!("Add to draft"),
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
                .child(ui::icon(Icon::Pencil, 11.).text_color(t.text_tertiary))
                .child(t!("Drafted for {agent}:", agent = asked.agent))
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
                        .filter(|r| r.0 != sikemux_view::git::ROW_HIDDEN)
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
pub(super) fn header(
    view: &Entity<GitPane>,
    pane: &GitPane,
    card: usize,
    sticky: bool,
    agent_name: &SharedString,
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
    let flashing = pane
        .flash_card
        .as_ref()
        .is_some_and(|(flashed, at)| flashed == path && at.elapsed() < FLASH_DURATION);
    let prefix = if sticky { "sticky-card" } else { "card" };
    let status = decoration(shown.status, &t);
    let indented = review.shut;
    let head = ui::file_head(format!("{prefix}-{path}"), path, open, Some(opens), cx)
        .relative()
        .children(
            (!sticky)
                .then(|| ui::spot(|| format!("git-file-{path}")))
                .flatten(),
        )
        .when(indented, |head| {
            head.h(px(SHUT_HEADER_HEIGHT - 1.))
                .when(!open, |head| head.bg(gpui_kit::transparent_black()))
        })
        .when(flashing, |head| {
            head.border(crate::theme::border()).border_color(t.accent)
        })
        .clicks(move |_, _, cx| {
            toggling.update(cx, |pane, cx| {
                pane.review.toggle(card, sticky);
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
                    div()
                        .relative()
                        .children(
                            (!sticky)
                                .then(|| ui::spot(|| format!("git-ask-{path}")))
                                .flatten(),
                        )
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
                        ),
                )
                .child(
                    ui::IconButton::new(
                        SharedString::from(format!("{prefix}-open-{path}")),
                        Icon::Editor,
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
        .pt(if indented { px(1.) } else { SPACE_2 })
        .when(indented, |wrap| wrap.pl(px(22.)))
        .child(head)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sikemux_view::git::{DiffRow, ROW_ADDED};

    #[test]
    fn large_diff_collapses_behind_one_row_while_keeping_totals_and_fast_jump() {
        let mut review = Review::default();
        let files: Vec<GitFile> = (0..3_000)
            .map(|i| GitFile {
                path: format!("file_{i:04}.json"),
                index: GitChange::Untracked,
                worktree: GitChange::Untracked,
            })
            .collect();
        review.show_changes("/repo", &files);
        assert_eq!(review.file_count(), 3_000);
        let initial_items = review.items.len();

        // Identical status refresh takes the no-op fast path.
        review.show_changes("/repo", &files);
        assert_eq!(review.items.len(), initial_items);

        let rows: Vec<DiffRow> = (1..=11_404)
            .map(|n| DiffRow(ROW_ADDED, n, format!("\t\"k{n}\": {n},")))
            .collect();
        review.read_as("file_0001.json", Ok(Diff::new(rows)), &Notes::default());

        assert_eq!(review.totals(), (11_404, 0));
        // Collapsed large diff replaces Note with LargeDiff (1 item), not 11,404 Row items.
        assert_eq!(review.items.len(), initial_items);
        assert!(review.items.contains(&Item::LargeDiff(1)));

        review.show_large(1);
        assert_eq!(review.items.len(), initial_items + 11_404 - 1);
    }

    #[test]
    fn diff_handles_huge_tabbed_single_line_without_quadratic_stall() {
        let huge = "\tabcdefgh".repeat(12_500); // 100 KB line with 12,500 tabs
        let diff = Diff::new(vec![DiffRow(ROW_ADDED, 1, huge)]);
        assert_eq!(diff.adds(), 1);
        let text = diff.row_at(0).map(|r| r.2.as_str()).unwrap_or_default();
        assert!(text.ends_with(" … (truncated)"));
        assert!(text.chars().count() <= 4_020);
    }
}
