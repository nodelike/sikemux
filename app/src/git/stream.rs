//! Changes for a project with several repositories: each one a foldable section of a single
//! scroll, those with changes first, with its own branch, diffs, pull, push and pull request.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, list, px, Anchor, AnyElement, App, AppContext, Context, Div, ElementId, Entity,
    FocusHandle, Focusable, FontWeight, InteractiveElement, IntoElement, ListAlignment, ListOffset,
    ListState, ParentElement, Pixels, Render, SharedString, Stateful, StatefulInteractiveElement,
    Styled, Subscription, WeakEntity, Window,
};
use sikemux_calls::git::call as git_call;
use sikemux_view::git::DiscoveredRepo;

use super::first_line;
use super::pane::bar::{action_body, totals, view_controls, working_body, BarChip, BAR_HEIGHT};
use super::pane::pickers::checkout_popover;
use super::pane::{away_strip, plural, BusyOp, DiffMode, GitPane, Scope, NARROW_660, NARROW_760};
use super::review::{self, Item};
use crate::core::Target;
use crate::icons::Icon;
use crate::motion;
use crate::theme::{
    self, radius_2, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, TEXT_2XS, TEXT_XS, TEXT_XS_H,
};
use crate::ui::{self, Clicks};
use crate::workbench::Workbench;
use crate::{see_through, toast};

const HEAD_HEIGHT: f32 = 40.;
/// How much of the list is taken to be in view before it is first drawn.
const FIRST_HEIGHT: f32 = 800.;
/// How far a file's name is from the edge, which its repository's name shares.
const NAME_INSET: f32 = 28.;
/// Files past the first one showing whose diffs are read ahead of being scrolled to, and the
/// rows looked through for them.
const READ_AHEAD: usize = 24;
const READ_AHEAD_ROWS: usize = 400;
/// Rows below the top one that can reach what is pinned over them.
const PINNED_OVER: usize = 12;
/// Repositories whose changes are read at a time, from the top of what is in view down.
const FIRST_READS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Head(u32),
    Trouble(u32),
    Item(u32, Item),
    /// The space under an open repository's files.
    Foot(u32),
}

impl Row {
    fn section(self) -> u32 {
        match self {
            Row::Head(id) | Row::Trouble(id) | Row::Item(id, _) | Row::Foot(id) => id,
        }
    }
}

/// What a section's rows were laid out from.
#[derive(PartialEq, Eq)]
struct Laid {
    id: u32,
    revision: u64,
    open: bool,
    trouble: bool,
}

struct Section {
    id: u32,
    /// Its place among the project's repositories.
    place: usize,
    main: bool,
    /// As the project last listed it, shown until its own status is read.
    listed: DiscoveredRepo,
    pane: Entity<GitPane>,
    shut: bool,
    agent: SharedString,
    _redraw: Subscription,
}

impl Section {
    fn has_files(&self, cx: &App) -> bool {
        let pane = self.pane.read(cx);
        !pane.review.items().is_empty() || (!pane.is_loaded() && self.listed.changes > 0)
    }

    fn is_open(&self, cx: &App) -> bool {
        !self.shut && !self.pane.read(cx).review.items().is_empty()
    }

    fn is_listed_in_sync(&self) -> bool {
        self.listed.upstream
            && self.listed.changes == 0
            && self.listed.ahead <= 0
            && self.listed.behind <= 0
    }

    /// Those with changes first, then those with commits to move, then the rest.
    fn rank(&self, cx: &App) -> (u8, bool, usize) {
        let pane = self.pane.read(cx);
        let (files, commits) = match pane.status_ok() {
            Some(_) => (pane.changed_files().len(), pane.ahead() + pane.behind()),
            None => (
                self.listed.changes,
                (self.listed.ahead.max(0) + self.listed.behind.max(0)) as usize,
            ),
        };
        let rank = if files > 0 {
            0
        } else if commits > 0 || pane.trouble.is_some() {
            1
        } else {
            2
        };
        (rank, !self.main, self.place)
    }
}

pub struct RepoStream {
    core: Target,
    bench: WeakEntity<Workbench>,
    out_of_reach: Option<SharedString>,
    sections: Vec<Section>,
    next_id: u32,
    mode: DiffMode,
    rows: Vec<Row>,
    laid: Vec<Laid>,
    list: ListState,
    width: f32,
    focus: FocusHandle,
}

impl RepoStream {
    pub fn new(core: Target, bench: WeakEntity<Workbench>, cx: &mut Context<Self>) -> Self {
        Self {
            core,
            bench,
            out_of_reach: None,
            sections: Vec::new(),
            next_id: 0,
            mode: DiffMode::default(),
            rows: Vec::new(),
            laid: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(800.)),
            width: 0.,
            focus: cx.focus_handle(),
        }
    }

    pub fn take_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    /// Follows the project's repositories: a section for each, keeping those already there.
    pub fn set_repos(
        &mut self,
        repos: &[DiscoveredRepo],
        main: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let same = self.sections.len() == repos.len()
            && self.sections.iter().all(|held| {
                repos.get(held.place) == Some(&held.listed)
                    && held.main == (main == Some(held.listed.path.as_str()))
            });
        if same {
            return;
        }
        let mut kept = std::mem::take(&mut self.sections);
        for (place, repo) in repos.iter().enumerate() {
            let main = main == Some(repo.path.as_str());
            let at = (kept.iter())
                .position(|held| held.listed.path == repo.path && held.listed.name == repo.name);
            if let Some(at) = at {
                let mut section = kept.swap_remove(at);
                section.place = place;
                section.main = main;
                section.listed = repo.clone();
                self.sections.push(section);
                continue;
            }
            let (core, bench) = (self.core.clone(), self.bench.clone());
            let (path, name) = (repo.path.clone(), repo.name.clone());
            let (mode, away, width) = (self.mode, self.out_of_reach.clone(), self.width);
            let pane = cx.new(|cx| {
                let mut pane = GitPane::section_deferred(core, path, name.into(), mode, bench, cx);
                pane.set_out_of_reach(away, cx);
                pane.set_width(width);
                pane
            });
            self.next_id += 1;
            self.sections.push(Section {
                id: self.next_id,
                place,
                main,
                listed: repo.clone(),
                _redraw: cx.observe(&pane, |_, _, cx| cx.notify()),
                pane,
                shut: false,
                agent: SharedString::default(),
            });
        }
        cx.notify();
    }

    pub fn set_out_of_reach(&mut self, host: Option<SharedString>, cx: &mut Context<Self>) {
        if self.out_of_reach == host {
            return;
        }
        self.out_of_reach = host.clone();
        self.each(cx, |pane, cx| pane.set_out_of_reach(host.clone(), cx));
        cx.notify();
    }

    pub fn git_moved(
        &mut self,
        project: Option<&str>,
        paths: Option<&[String]>,
        cx: &mut Context<Self>,
    ) {
        for section in &self.sections {
            if section.pane.read(cx).is_loaded() {
                section
                    .pane
                    .update(cx, |pane, cx| pane.git_moved(project, paths, cx));
                continue;
            }
            // A repository not read yet is only read when a specific watched change hits their repo.
            if let Some(project) = project {
                let repo = section.pane.read(cx).repo.clone();
                let touched = match paths {
                    Some(paths) => crate::core::paths_affect_folder(&repo, project, paths, false),
                    None => {
                        let repo_path = std::path::Path::new(&repo);
                        let project_path = std::path::Path::new(project);
                        repo_path.starts_with(project_path) || project_path.starts_with(repo_path)
                    }
                };
                if touched {
                    section.pane.update(cx, |pane, cx| pane.ensure_loaded(cx));
                }
            }
        }
    }

    /// Shows the commit `hash` in the repository that has it.
    pub fn show_named_commit(&mut self, hash: String, cx: &mut Context<Self>) {
        let asked: Vec<_> = (self.sections.iter())
            .map(|section| {
                let params = git_call::CommitFiles {
                    repo: section.pane.read(cx).repo.clone(),
                    rev: hash.clone(),
                };
                let answer = self.core.request_typed::<git_call::CommitFiles>(params);
                (section.id, answer)
            })
            .collect();
        cx.spawn(async move |stream, cx| {
            for (id, answer) in asked {
                if !answer.await.is_ok_and(|paths| !paths.is_empty()) {
                    continue;
                }
                let _ = stream.update(cx, |stream, cx| {
                    if let Some(section) = stream.section(id) {
                        let pane = section.pane.clone();
                        pane.update(cx, |pane, cx| pane.show_named_commit(hash, cx));
                        stream.jump_to(id, cx);
                    }
                });
                return;
            }
            let _ = stream.update(cx, |stream, cx| {
                let said = t!("No repository in this project has that commit.");
                toast::show(&stream.bench, toast::error(said).autohide(true), cx);
            });
        })
        .detach();
    }

    fn each(
        &self,
        cx: &mut Context<Self>,
        mut tell: impl FnMut(&mut GitPane, &mut Context<GitPane>),
    ) {
        for section in &self.sections {
            section.pane.update(cx, &mut tell);
        }
    }

    fn section(&self, id: u32) -> Option<&Section> {
        self.sections.iter().find(|section| section.id == id)
    }

    fn head_at(&self, id: u32) -> Option<usize> {
        self.rows.iter().position(|row| *row == Row::Head(id))
    }

    /// Unfolds the repository and brings its name to the top.
    fn jump_to(&mut self, id: u32, cx: &mut Context<Self>) {
        if let Some(section) = self.sections.iter_mut().find(|held| held.id == id) {
            section.shut = false;
            section.pane.update(cx, |pane, cx| pane.ensure_loaded(cx));
        }
        self.scroll_to_head(id);
        cx.notify();
    }

    fn scroll_to_head(&self, id: u32) {
        if let Some(item_ix) = self.head_at(id) {
            self.list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(0.),
            });
        }
    }

    fn toggle(&mut self, id: u32, pinned: bool, cx: &mut Context<Self>) {
        if let Some(section) = self.sections.iter_mut().find(|held| held.id == id) {
            section.shut = !section.shut;
            if !section.shut {
                section.pane.update(cx, |pane, cx| pane.ensure_loaded(cx));
            }
        }
        if pinned {
            self.scroll_to_head(id);
        }
        cx.notify();
    }

    fn set_mode(&mut self, mode: DiffMode, cx: &mut Context<Self>) {
        self.mode = mode;
        self.each(cx, |pane, _| pane.review.set_mode(mode));
        cx.notify();
    }

    fn fold_all(&mut self, folded: bool, cx: &mut Context<Self>) {
        self.each(cx, |pane, _| pane.review.fold_all(folded));
        if !folded {
            for section in &mut self.sections {
                section.shut = false;
            }
        }
        cx.notify();
    }

    fn set_width(&mut self, width: f32, cx: &mut Context<Self>) -> bool {
        self.width = width;
        let mut changed = false;
        self.each(cx, |pane, _| changed |= pane.set_width(width));
        changed
    }

    fn narrow_760(&self) -> bool {
        self.width > 0. && self.width <= NARROW_760
    }

    fn narrow_660(&self) -> bool {
        self.width > 0. && self.width <= NARROW_660
    }

    /// Orders the sections and lays their rows out again where they moved, holding what is at
    /// the top of the view in place.
    fn lay_out(&mut self, cx: &App) {
        sikemux_base::sort::by_key(&mut self.sections, |section| section.rank(cx));
        let laid: Vec<Laid> = (self.sections.iter())
            .map(|section| {
                let pane = section.pane.read(cx);
                Laid {
                    id: section.id,
                    revision: pane.review.revision(),
                    open: section.is_open(cx),
                    trouble: pane.trouble.is_some(),
                }
            })
            .collect();
        if laid == self.laid {
            return;
        }
        let moved = !(laid.iter().map(|laid| laid.id)).eq(self.laid.iter().map(|laid| laid.id));
        let mut rows = Vec::with_capacity(self.rows.len() + 8);
        for (section, laid) in self.sections.iter().zip(&laid) {
            rows.push(Row::Head(laid.id));
            if laid.trouble {
                rows.push(Row::Trouble(laid.id));
            }
            if laid.open {
                let items = section.pane.read(cx).review.items();
                rows.extend(items.iter().map(|item| Row::Item(laid.id, *item)));
                rows.push(Row::Foot(laid.id));
            }
        }
        let top = self.list.logical_scroll_top();
        ui::relist(&self.list, &self.rows, &rows);
        let at_start = top.item_ix == 0 && top.offset_in_item == px(0.);
        if moved && !at_start {
            let held = self.rows.get(top.item_ix);
            let item_ix = held.and_then(|held| rows.iter().position(|row| row == held));
            if let Some(item_ix) = item_ix {
                self.list.scroll_to(ListOffset { item_ix, ..top });
            }
        }
        self.rows = rows;
        self.laid = laid;
    }

    /// Reads the repositories in view that the project listed with changes, a few at a time.
    fn read_repos(&self, cx: &mut Context<Self>) {
        let mut reading = (self.sections.iter())
            .filter(|section| section.pane.read(cx).is_first_read())
            .count();
        let height = match self.list.viewport_bounds().size.height {
            height if height > px(0.) => height,
            _ => px(FIRST_HEIGHT),
        };
        let mut below = px(0.);
        for index in self.list.logical_scroll_top().item_ix..self.rows.len() {
            if below > height || reading >= FIRST_READS {
                return;
            }
            below += (self.list.bounds_for_item(index))
                .map_or(px(HEAD_HEIGHT), |bounds| bounds.size.height);
            let Some(Row::Head(id)) = self.rows.get(index) else {
                continue;
            };
            let unread = self.section(*id).filter(|section| {
                !section.shut && section.listed.changes > 0 && !section.pane.read(cx).is_loaded()
            });
            if let Some(section) = unread {
                section.pane.update(cx, |pane, cx| pane.ensure_loaded(cx));
                reading += 1;
            }
        }
    }

    /// Reads the diffs of the files in view and those soon to be, and colours the open ones.
    fn read(&mut self, cx: &mut Context<Self>) {
        let top = self.list.logical_scroll_top().item_ix;
        let mut wanted: Vec<(u32, Vec<usize>)> = Vec::new();
        let mut count = 0;
        for row in self.rows.iter().skip(top).take(READ_AHEAD_ROWS) {
            let Row::Item(id, item) = *row else {
                continue;
            };
            let Some(card) = item.card() else {
                continue;
            };
            match wanted.last_mut() {
                Some((last, cards)) if *last == id => {
                    if cards.last() == Some(&card) {
                        continue;
                    }
                    cards.push(card);
                }
                _ => wanted.push((id, vec![card])),
            }
            count += 1;
            if count == READ_AHEAD {
                break;
            }
        }
        for (id, cards) in wanted {
            let Some(pane) = self.section(id).map(|section| section.pane.clone()) else {
                continue;
            };
            pane.update(cx, |pane, cx| {
                let core = pane.core.clone();
                pane.review.read_cards(cards, &core, cx);
                review::colour(pane, cx);
            });
        }
    }

    /// Brings a file folded or unfolded from its pinned name back under its repository's.
    fn reveal(&mut self, cx: &mut Context<Self>) {
        for section in &self.sections {
            let at = section.pane.update(cx, |pane, _| pane.review.take_reveal());
            let first = (self.rows.iter())
                .position(|row| matches!(row, Row::Item(id, _) if *id == section.id));
            if let (Some(at), Some(first)) = (at, first) {
                self.list.scroll_to(ListOffset {
                    item_ix: first + at,
                    offset_in_item: px(0.),
                });
                self.list.scroll_by(px(-HEAD_HEIGHT));
            }
        }
    }

    fn sync_all(&mut self, op: BusyOp, cx: &mut Context<Self>) {
        for section in &self.sections {
            let (listed_ahead, listed_behind) = (
                section.listed.ahead.max(0) as usize,
                section.listed.behind.max(0) as usize,
            );
            section.pane.update(cx, |pane, cx| {
                if pane.busy.is_some() {
                    return;
                }
                let loaded = pane.status_ok().is_some();
                match op {
                    BusyOp::Pull
                        if (loaded && pane.behind() > 0) || (!loaded && listed_behind > 0) =>
                    {
                        pane.ensure_loaded(cx);
                        pane.pull(cx);
                    }
                    BusyOp::Push
                        if (loaded && pane.can_push()) || (!loaded && listed_ahead > 0) =>
                    {
                        pane.ensure_loaded(cx);
                        pane.push(cx);
                    }
                    BusyOp::Fetch => {
                        pane.ensure_loaded(cx);
                        pane.fetch(cx);
                    }
                    _ => {}
                }
            });
        }
    }

    fn top_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = Tokens::get(cx).clone();
        let (narrow_760, narrow_660) = (self.narrow_760(), self.narrow_660());
        let panes = || self.sections.iter().map(|section| section.pane.read(cx));
        let files: usize = self
            .sections
            .iter()
            .map(|section| {
                let pane = section.pane.read(cx);
                match pane.status_ok() {
                    Some(_) => pane.review.file_count(),
                    None => section.listed.changes,
                }
            })
            .sum();
        let (adds, dels) = panes().fold((0, 0), |(adds, dels), pane| {
            let (more, fewer) = pane.review.totals();
            (adds + more, dels + fewer)
        });
        let all_folded = panes()
            .filter(|pane| pane.review.file_count() > 0)
            .all(|pane| pane.review.all_folded());
        let busy = |op| panes().any(|pane| pane.busy == Some(op));
        let away = self.out_of_reach.is_some();
        let to_pull: usize = self
            .sections
            .iter()
            .map(|section| {
                let pane = section.pane.read(cx);
                match pane.status_ok() {
                    Some(_) => pane.behind(),
                    None => section.listed.behind.max(0) as usize,
                }
            })
            .sum();
        let to_push: usize = self
            .sections
            .iter()
            .map(|section| {
                let pane = section.pane.read(cx);
                match pane.status_ok() {
                    Some(_) if pane.can_push() => pane.ahead(),
                    Some(_) => 0,
                    None => section.listed.ahead.max(0) as usize,
                }
            })
            .sum();
        let in_sync = self.sections.iter().all(|section| {
            let pane = section.pane.read(cx);
            match pane.status_ok() {
                Some(_) => pane.in_sync(),
                None => section.is_listed_in_sync(),
            }
        });
        let failed: Vec<u32> = (self.sections.iter())
            .filter(|section| section.pane.read(cx).trouble.is_some())
            .map(|section| section.id)
            .collect();

        let view = cx.entity();
        let width_watch = canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                let width = f32::from(bounds.size.width);
                if view.update(cx, |stream, cx| stream.set_width(width, cx)) {
                    ui::redraw_after_paint(window, cx);
                }
            },
        )
        .absolute()
        .inset_0();

        let counted = div()
            .flex_none()
            .ml(SPACE_2)
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                ui::text(t!("Changes"), TEXT_XS_H, FontWeight::MEDIUM).text_color(t.text_primary),
            )
            .child(
                div()
                    .font_family(theme::mono_font())
                    .text_size(theme::ui_text(TEXT_2XS))
                    .text_color(t.text_secondary)
                    .child(files.to_string()),
            );

        let controls = (files > 0).then(|| {
            view_controls(
                self.mode,
                all_folded,
                narrow_760,
                Self::set_mode,
                Self::fold_all,
                cx,
            )
        });

        let failed = failed.first().map(|&first| {
            let said = t!("{n} not synced", n = failed.len());
            let body = div()
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .text_color(t.danger)
                .child(ui::icon(Icon::AlertCircle, 13.).text_color(t.danger))
                .child(ui::text(said, TEXT_XS_H, FontWeight::MEDIUM))
                .into_any_element();
            div()
                .id("git-failed-wrap")
                .clicks(cx.listener(move |stream, _, _, cx| stream.jump_to(first, cx)))
                .child(BarChip {
                    tip: Some(t!("Show the repository").into()),
                    ..BarChip::new("git-failed", body)
                })
        });

        let fetch = if busy(BusyOp::Fetch) {
            div()
                .size(px(26.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(ui::working(13., t.warn))
                .into_any_element()
        } else {
            ui::IconButton::new("git-fetch", Icon::Fetch, t!("Fetch every repository"))
                .glyph(13.)
                .quiet(false)
                .disabled(away)
                .on_click(cx.listener(|stream, _, _, cx| stream.sync_all(BusyOp::Fetch, cx)))
                .into_any_element()
        };
        let sync = |op: BusyOp, count: usize| {
            let (id, icon, name, working, colour, tip) = match op {
                BusyOp::Pull => (
                    "git-pull",
                    Icon::Pull,
                    t!("Pull"),
                    t!("Pulling…"),
                    t.warn,
                    t!("Pull {n} across repositories", n = plural(count, "commit")),
                ),
                _ => (
                    "git-push",
                    Icon::Push,
                    t!("Push"),
                    t!("Pushing…"),
                    t.live,
                    t!("Push {n} across repositories", n = plural(count, "commit")),
                ),
            };
            let busy = busy(op);
            (busy || count > 0).then(|| {
                let body = if busy {
                    working_body(working, &t)
                } else {
                    let label = (!narrow_660).then_some(name);
                    action_body(icon, label, Some((count, colour)), false, &t)
                };
                div()
                    .id(SharedString::from(format!("{id}-wrap")))
                    .relative()
                    .children(ui::spot(|| format!("{id}-all")))
                    .when(!busy && !away, |button| {
                        button.clicks(cx.listener(move |stream, _, _, cx| stream.sync_all(op, cx)))
                    })
                    .child(BarChip {
                        disabled: away,
                        tip: Some(tip.into()),
                        ..BarChip::new(id, body)
                    })
            })
        };
        let pull = sync(BusyOp::Pull, to_pull);
        let push = sync(BusyOp::Push, to_push);
        let settled = (in_sync && pull.is_none() && push.is_none()).then(|| in_sync_mark(&t));

        div()
            .relative()
            .flex_none()
            .h(px(BAR_HEIGHT))
            .px(if narrow_660 { SPACE_2 } else { SPACE_2H })
            .border_b(theme::border())
            .border_color(t.border)
            .flex()
            .items_center()
            .gap(if narrow_660 { px(2.) } else { SPACE_1 })
            .font_family(theme::ui_font())
            .child(width_watch)
            .child(self.jump_menu(cx))
            .child(counted)
            .children((!narrow_760).then(|| totals(adds, dels, &t)).flatten())
            .child(div().flex_1())
            .children(failed)
            .children(controls)
            .child(fetch)
            .children(settled)
            .children(pull)
            .children(push)
            .into_any_element()
    }

    /// How many repositories there are, over a menu that goes to one.
    fn jump_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = Tokens::get(cx).clone();
        let body = div()
            .flex()
            .items_center()
            .gap(px(7.))
            .child(ui::icon(Icon::Stack, 13.).text_color(t.text_tertiary))
            .child(
                ui::text(
                    t!("{n} repositories", n = self.sections.len()),
                    13.,
                    FontWeight::MEDIUM,
                )
                .text_color(t.text_primary),
            )
            .child(ui::icon(Icon::ChevronDown, 11.).text_color(t.text_tertiary))
            .into_any_element();
        let view = cx.entity().downgrade();
        ui::menu_button(
            "git-repos-menu",
            Anchor::TopLeft,
            BarChip::new("git-repos", body),
            move |mut popup, _, cx| {
                let Some(stream) = view.upgrade() else {
                    return popup;
                };
                let repos: Vec<_> = (stream.read(cx).sections.iter())
                    .map(|section| {
                        let pane = section.pane.read(cx);
                        let files = match pane.status_ok() {
                            Some(_) => pane.changed_files().len(),
                            None => section.listed.changes,
                        };
                        (section.id, section.listed.name.clone(), files)
                    })
                    .collect();
                for (id, name, files) in repos {
                    let view = view.clone();
                    let mut row = ui::MenuRow::new(name).icon(Icon::Git);
                    if files > 0 {
                        row = row.hint(plural(files, "file"));
                    }
                    popup = popup.item(row.item(cx).on_click(move |_, _, cx| {
                        let _ = view.update(cx, |stream, cx| stream.jump_to(id, cx));
                    }));
                }
                popup
            },
        )
        .into_any_element()
    }

    fn body(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let advance = super::advance(window);
        let view = cx.entity();
        let pinning = view.clone();
        let rows = list(self.list.clone(), move |index, _, cx| {
            let cx = &*cx;
            let stream = view.read(cx);
            match stream.rows.get(index) {
                Some(row) => stream.draw(&view, *row, index == 0, advance, cx),
                None => div().into_any_element(),
            }
        })
        .size_full();
        let pinned = canvas(
            move |bounds, window, cx| {
                let stream = pinning.read(cx);
                let mut held = stream.pinned(&pinning, cx);
                for (top, element) in &mut held {
                    let mut origin = bounds.origin;
                    origin.y += *top;
                    let room = gpui_kit::size(
                        bounds.size.width.into(),
                        gpui_kit::AvailableSpace::MinContent,
                    );
                    element.prepaint_as_root(origin, room, window, cx);
                }
                held
            },
            |_, held, window, cx| {
                for (_, mut element) in held {
                    element.paint(window, cx);
                }
            },
        )
        .absolute()
        .inset_0();
        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .font_family(theme::mono_font())
            .child(rows)
            .child(pinned)
            .into_any_element()
    }

    /// The names held at the top while what they name scrolls beneath: the file's, then the
    /// repository's over it, each with how far down it sits.
    fn pinned(&self, view: &Entity<Self>, cx: &App) -> Vec<(Pixels, AnyElement)> {
        let mut held = Vec::new();
        let first = self.list.logical_scroll_top().item_ix;
        let origin = self.list.viewport_bounds().top();
        let Some(id) = self.rows.get(first).map(|row| row.section()) else {
            return held;
        };
        let Some(section) = self.section(id) else {
            return held;
        };
        let head = px(HEAD_HEIGHT);
        let near: Vec<(Row, Pixels, Pixels)> = (first..self.rows.len())
            .take(PINNED_OVER)
            .map_while(|index| {
                let bounds = self.list.bounds_for_item(index)?;
                let row = *self.rows.get(index)?;
                Some((row, bounds.top() - origin, bounds.bottom() - origin))
            })
            .collect();
        let next = near.iter().find(|(row, ..)| row.section() != id);
        let head_top = next.map_or(px(0.), |(_, top, _)| (*top - head).min(px(0.)));

        let under = near.iter().position(|(_, _, bottom)| *bottom > head);
        if let Some((under, (Row::Item(of, item), top, _))) =
            under.and_then(|at| Some((at, near.get(at)?)))
        {
            let begins = matches!(item, Item::Header(_)) && *top >= head;
            let pane = section.pane.read(cx);
            let card = (item.card())
                .filter(|card| *of == id && !begins && !pane.review.is_folded(*card))
                .filter(|_| !matches!(item, Item::End(_)));
            if let Some(card) = card {
                let past = (near.iter().skip(under)).find(|(row, ..)| match row {
                    Row::Item(_, item) => item.card() != Some(card) || matches!(item, Item::End(_)),
                    _ => true,
                });
                let top = past.map_or(head, |(_, top, _)| {
                    (*top - px(review::SHUT_HEADER_HEIGHT)).min(head)
                });
                let name = review::header(&section.pane, pane, card, true, &section.agent, cx);
                held.push((top, self.hold("file", id, name, cx)));
            }
        }
        let name = self.head(view, section, true, true, cx);
        held.push((head_top, self.hold("repo", id, name, cx)));
        held
    }

    fn hold(&self, what: &str, id: u32, name: AnyElement, cx: &App) -> AnyElement {
        let t = Tokens::get(cx);
        div()
            .id(SharedString::from(format!("git-pinned-{what}-{id}")))
            .w_full()
            .block_mouse_except_scroll()
            .bg(see_through::overlay(t.surface, t))
            .child(name)
            .into_any_element()
    }

    fn draw(
        &self,
        view: &Entity<Self>,
        row: Row,
        first: bool,
        advance: Pixels,
        cx: &App,
    ) -> AnyElement {
        let Some(section) = self.section(row.section()) else {
            return div().into_any_element();
        };
        let drawn = match row {
            Row::Head(_) => self.head(view, section, first, false, cx),
            Row::Trouble(_) => trouble(section, cx),
            Row::Foot(_) => div().h(SPACE_1H).into_any_element(),
            Row::Item(_, item) => {
                let pane = section.pane.read(cx);
                review::draw(&section.pane, pane, item, advance, &section.agent, cx)
            }
        };
        // Repositories hold files of the same name, whose rows would share an id.
        div()
            .id(SharedString::from(format!("{row:?}")))
            .w_full()
            .child(drawn)
            .into_any_element()
    }

    fn head(
        &self,
        view: &Entity<Self>,
        section: &Section,
        first: bool,
        pinned: bool,
        cx: &App,
    ) -> AnyElement {
        let t = Tokens::get(cx).clone();
        let id = section.id;
        let pane = section.pane.read(cx);
        let name = SharedString::from(section.listed.name.clone());
        let has_files = section.has_files(cx);
        let toggling = view.clone();
        let spot = |what: &str| {
            (!pinned)
                .then(|| ui::spot(|| format!("git-repo-{what}{name}")))
                .flatten()
        };

        let fold = div().size(px(12.)).flex_none().children(has_files.then(|| {
            motion::turn(
                format!("git-repo-{id}:chevron"),
                motion::fold_angle(!section.shut),
                motion::DETAIL_FOLD,
                ui::icon(Icon::Chevron, 12.).text_color(t.text_tertiary),
            )
        }));
        let star = section.main.then(|| {
            div()
                .id("main")
                .flex_none()
                .tooltip(ui::tooltip(t!("The main repository")))
                .child(ui::icon(Icon::StarFill, 11.).text_color(t.accent))
        });

        let (ahead, behind) = match pane.status_ok() {
            Some(_) => (pane.ahead(), pane.behind()),
            None => (
                section.listed.ahead.max(0) as usize,
                section.listed.behind.max(0) as usize,
            ),
        };
        let left = controls("repo", px(2.))
            .min_w_0()
            .child(self.branch(section, cx))
            .children((ahead > 0).then(|| self.to_push(section, ahead, cx)))
            .children((behind > 0).then(|| {
                let tip = t!(
                    "{n} on {remote} to pull",
                    n = plural(behind, "commit"),
                    remote = pane.remote()
                );
                div()
                    .id("behind")
                    .px(SPACE_1)
                    .tooltip(ui::tooltip(tip))
                    .child(moved_by(Icon::ArrowUp, true, behind, t.warn))
            }));

        div()
            .id(ElementId::from(("git-repo-head", id as usize)))
            .group("git-repo-head")
            .relative()
            .children(spot(""))
            .h(px(HEAD_HEIGHT))
            .pl(px(10.))
            .pr(SPACE_2)
            .when(!first, |head| {
                head.border_t(theme::border()).border_color(t.line_soft)
            })
            .flex()
            .items_center()
            .gap(px(6.))
            .font_family(theme::ui_font())
            .when(has_files, |head| {
                head.cursor_pointer().clicks(move |_, _, cx| {
                    toggling.update(cx, |stream, cx| stream.toggle(id, pinned, cx))
                })
            })
            .child(fold)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(theme::ui_text(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.text_primary)
                    .child(name.clone()),
            )
            .children(star)
            .child(left)
            .child(div().flex_1())
            .child(self.says(section, cx))
            .child(self.syncs(section, pinned, cx))
            .into_any_element()
    }

    /// The branch, over the menu of its checkouts where there are several.
    fn branch(&self, section: &Section, cx: &App) -> AnyElement {
        let t = Tokens::get(cx).clone();
        let pane = section.pane.read(cx);
        let branch = (pane.status_ok().map(|status| status.branch.clone()))
            .unwrap_or_else(|| section.listed.branch.clone());
        if branch.is_empty() {
            return div().into_any_element();
        }
        let has_menu = pane.worktrees.len() > 1;
        let copy = (!self.narrow_760())
            .then(|| pane.current_worktree_where(cx))
            .flatten();
        let glyph = if pane.is_worktree() {
            Icon::Checkout
        } else {
            Icon::Git
        };
        let body = div()
            .flex()
            .items_center()
            .gap(px(5.))
            .child(ui::icon(glyph, 12.).text_color(t.text_tertiary))
            .child(
                div()
                    .max_w(px(if self.narrow_760() { 110. } else { 200. }))
                    .truncate()
                    .text_size(theme::ui_text(TEXT_XS))
                    .text_color(t.text_secondary)
                    .child(branch),
            )
            .children(copy.map(|copy| {
                ui::text(copy, TEXT_2XS, FontWeight::NORMAL).text_color(t.text_tertiary)
            }))
            .children(
                has_menu.then(|| ui::icon(Icon::ChevronDown, 10.).text_color(t.text_tertiary)),
            )
            .into_any_element();
        if !has_menu {
            return div().px(SPACE_1).child(body).into_any_element();
        }
        let trigger = BarChip {
            tip: Some(t!("Switch checkout").into()),
            ..BarChip::new("branch", body)
        };
        checkout_popover(
            format!("git-checkout-{}", section.id),
            trigger,
            section.pane.downgrade(),
        )
        .into_any_element()
    }

    /// The commits a push would send, which a click lists in place of the changes.
    fn to_push(&self, section: &Section, ahead: usize, cx: &App) -> AnyElement {
        let t = Tokens::get(cx);
        let showing = section.pane.read(cx).scope == Scope::ToPush;
        let pane = section.pane.clone();
        let tip = if showing {
            t!("Back to uncommitted changes").to_owned()
        } else {
            t!("{n} to push", n = plural(ahead, "commit"))
        };
        div()
            .id("ahead")
            .clicks(move |_, _, cx| {
                pane.update(cx, |pane, cx| {
                    pane.ensure_loaded(cx);
                    let scope = if showing {
                        Scope::Changes
                    } else {
                        Scope::ToPush
                    };
                    pane.set_scope(scope, cx);
                })
            })
            .child(BarChip {
                active: showing,
                tip: Some(tip.into()),
                ..BarChip::new("ahead-chip", moved_by(Icon::ArrowUp, false, ahead, t.live))
            })
            .into_any_element()
    }

    /// What there is to know on the right of a repository's name: how its last sync went, or how
    /// much changed in it.
    fn says(&self, section: &Section, cx: &App) -> AnyElement {
        let t = Tokens::get(cx).clone();
        let pane = section.pane.read(cx);
        let marked = |icon: Icon, tint, said: SharedString, ink| {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(5.))
                .child(ui::icon(icon, 12.).text_color(tint))
                .child(ui::text(said, TEXT_XS, FontWeight::MEDIUM).text_color(ink))
                .into_any_element()
        };
        if let Some(trouble) = &pane.trouble {
            return marked(Icon::AlertCircle, t.danger, trouble.label(), t.danger);
        }
        if let Some((said, _)) = &pane.outcome {
            return marked(Icon::Check, t.live, said.clone(), t.text_secondary);
        }
        if let Some(error) = pane.status_error() {
            return div()
                .id("unread")
                .min_w_0()
                .truncate()
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(t.danger)
                .tooltip(ui::tooltip(error.to_owned()))
                .child(first_line(error))
                .into_any_element();
        }
        if let Scope::Commit(hash) = &pane.scope {
            let back = section.pane.clone();
            let short: String = hash.chars().take(7).collect();
            return controls("commit", SPACE_1)
                .child(ui::icon(Icon::Commit, 12.).text_color(t.text_tertiary))
                .child(ui::mono(short, TEXT_2XS, cx).text_color(t.text_primary))
                .child(
                    ui::IconButton::new("commit-close", Icon::Close, t!("Back to changes"))
                        .compact()
                        .on_click(move |_, _, cx| {
                            back.update(cx, |pane, cx| pane.set_scope(Scope::Changes, cx));
                        }),
                )
                .into_any_element();
        }
        let files = match pane.status_ok() {
            Some(_) => pane.review.file_count(),
            None => section.listed.changes,
        };
        if files > 0 {
            return ui::text(plural(files, "file"), TEXT_XS, FontWeight::NORMAL)
                .flex_none()
                .text_color(t.text_tertiary)
                .into_any_element();
        }
        if pane.in_sync() || (pane.status_ok().is_none() && section.is_listed_in_sync()) {
            return in_sync_mark(&t);
        }
        div().into_any_element()
    }

    fn syncs(&self, section: &Section, pinned: bool, cx: &App) -> AnyElement {
        let t = Tokens::get(cx).clone();
        let pane = section.pane.read(cx);
        let name = &section.listed.name;
        let wide = !self.narrow_760();
        let button = |op: BusyOp,
                      id: &'static str,
                      working: &'static str,
                      body: AnyElement,
                      tip: SharedString,
                      act: fn(&mut GitPane, &mut Context<GitPane>)| {
            let busy = pane.busy == Some(op);
            let idle = pane.busy.is_none() && !pane.is_away();
            let view = section.pane.clone();
            div()
                .id(id)
                .relative()
                .children(
                    (!pinned)
                        .then(|| ui::spot(|| format!("git-repo-{id}-{name}")))
                        .flatten(),
                )
                .when(idle, |button| {
                    button.clicks(move |_, _, cx| {
                        view.update(cx, |pane, cx| {
                            pane.ensure_loaded(cx);
                            act(pane, cx);
                        })
                    })
                })
                .child(BarChip {
                    disabled: !idle && !busy,
                    tip: Some(tip),
                    ..BarChip::new(
                        SharedString::from(format!("{id}-chip")),
                        if busy {
                            working_body(working, &t)
                        } else {
                            body
                        },
                    )
                })
        };

        let (ahead, behind) = match pane.status_ok() {
            Some(_) => (pane.ahead(), pane.behind()),
            None => (
                section.listed.ahead.max(0) as usize,
                section.listed.behind.max(0) as usize,
            ),
        };
        let remote = pane.remote();
        let pull = (behind > 0 || pane.busy == Some(BusyOp::Pull)).then(|| {
            button(
                BusyOp::Pull,
                "pull",
                t!("Pulling…"),
                action_body(Icon::Pull, wide.then(|| t!("Pull")), None, false, &t),
                t!(
                    "Pull {n} from {remote}",
                    n = plural(behind, "commit"),
                    remote = remote
                )
                .into(),
                GitPane::pull,
            )
        });
        let publishes = match pane.status_ok() {
            Some(_) => pane.publishes(),
            None => !section.listed.upstream && !section.listed.branch.is_empty(),
        };
        let push = (ahead > 0 || publishes || pane.busy == Some(BusyOp::Push)).then(|| {
            let (label, tip) = if publishes {
                (t!("Publish"), t!("Publish to {remote}", remote = remote))
            } else {
                (
                    t!("Push"),
                    t!(
                        "Push {n} to {remote}",
                        n = plural(ahead, "commit"),
                        remote = remote
                    ),
                )
            };
            button(
                BusyOp::Push,
                "push",
                t!("Pushing…"),
                action_body(Icon::Push, wide.then_some(label), None, false, &t),
                tip.into(),
                GitPane::push,
            )
        });
        let open = pane.open_pull(cx);
        let request = (open.is_some() || pane.can_open_pr()).then(|| {
            let (label, tip) = match &open {
                Some(pull) => (
                    Some(format!("PR #{}", pull.number).into()),
                    t!("#{n} · {title}", n = pull.number, title = pull.title),
                ),
                None => (
                    wide.then(|| SharedString::from(t!("Create PR"))),
                    t!("Open a pull request").to_owned(),
                ),
            };
            let body = div()
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .child(
                    ui::icon(Icon::PullRequest, 13.).text_color(if open.is_some() {
                        t.live
                    } else {
                        t.text_tertiary
                    }),
                )
                .children(label.map(|label: SharedString| {
                    ui::text(label, TEXT_XS_H, FontWeight::MEDIUM).text_color(t.text_secondary)
                }))
                .into_any_element();
            button(
                BusyOp::Pr,
                "pr",
                t!("Opening…"),
                body,
                tip.into(),
                GitPane::pull_request,
            )
        });
        controls("syncs", px(2.))
            .children(pull)
            .children(push)
            .children(request)
            .into_any_element()
    }

    #[cfg(feature = "drive")]
    pub fn drive_state(&self, cx: &App) -> serde_json::Value {
        (self.sections.iter())
            .map(|section| {
                let mut state = section.pane.read(cx).drive_state();
                if let Some(state) = state.as_object_mut() {
                    state.insert("open".into(), section.is_open(cx).into());
                }
                state
            })
            .collect()
    }
}

/// Buttons on a repository's name, whose clicks leave its fold alone.
fn controls(id: &'static str, gap: Pixels) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .flex()
        .items_center()
        .gap(gap)
        .block_mouse_except_scroll()
}

fn moved_by(icon: Icon, down: bool, count: usize, ink: gpui_kit::Hsla) -> AnyElement {
    let turned = gpui_kit::radians(if down { std::f32::consts::PI } else { 0. });
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(2.))
        .child(
            ui::icon(icon, 11.)
                .text_color(ink)
                .with_transformation(gpui_kit::Transformation::rotate(turned)),
        )
        .child(ui::text(count.to_string(), TEXT_XS, FontWeight::MEDIUM).text_color(ink))
        .into_any_element()
}

fn in_sync_mark(t: &Tokens) -> AnyElement {
    div()
        .flex_none()
        .px(SPACE_1)
        .flex()
        .items_center()
        .gap(px(5.))
        .child(ui::icon(Icon::Check, 12.).text_color(t.live))
        .child(ui::text(t!("In sync"), TEXT_XS, FontWeight::NORMAL).text_color(t.text_tertiary))
        .into_any_element()
}

/// Why a repository's last sync did not go through, with the way on.
fn trouble(section: &Section, cx: &App) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let pane = section.pane.read(cx);
    let Some(trouble) = &pane.trouble else {
        return div().into_any_element();
    };
    let said: SharedString = if trouble.behind {
        let remote = pane.remote();
        match pane.behind() {
            0 => t!(
                "{remote} has newer commits. Yours are still here.",
                remote = remote
            ),
            behind => t!(
                "{remote} has {n} you don't have. Yours are still here.",
                remote = remote,
                n = plural(behind, "commit")
            ),
        }
        .into()
    } else {
        trouble.said.clone()
    };
    let again = if trouble.behind {
        t!("Pull and retry")
    } else {
        t!("Retry")
    };
    let (retrying, dismissing) = (section.pane.clone(), section.pane.clone());
    let name = &section.listed.name;
    div()
        .pl(px(NAME_INSET))
        .pr(SPACE_2)
        .pb(SPACE_2)
        .font_family(theme::ui_font())
        .child(
            div()
                .h(px(34.))
                .pl(SPACE_2H)
                .pr(SPACE_1)
                .flex()
                .items_center()
                .gap(SPACE_1)
                .rounded(radius_2())
                .bg(t.danger.opacity(0.08))
                .child(
                    div()
                        .id("said")
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(theme::ui_text(TEXT_XS))
                        .text_color(t.text_secondary)
                        .when(!trouble.said.is_empty(), |line| {
                            line.tooltip(ui::tooltip(trouble.said.clone()))
                        })
                        .child(said),
                )
                .child(
                    div()
                        .relative()
                        .flex_none()
                        .children(ui::spot(|| format!("git-repo-retry-{name}")))
                        .child(
                            ui::Button::new("retry", again, ui::Variant::Outline)
                                .sized(24., 9., 12.)
                                .on_click(move |_, _, cx| {
                                    retrying.update(cx, |pane, cx| pane.retry(cx));
                                }),
                        ),
                )
                .child(
                    ui::IconButton::new("dismiss", Icon::Close, t!("Dismiss"))
                        .small()
                        .on_click(move |_, _, cx| {
                            dismissing.update(cx, |pane, cx| pane.dismiss_trouble(cx));
                        }),
                ),
        )
        .into_any_element()
}

impl Focusable for RepoStream {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for RepoStream {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        ui::forget_spots(|| "git-".into());
        self.lay_out(cx);
        self.reveal(cx);
        self.read_repos(cx);
        self.read(cx);
        for section in &mut self.sections {
            section.agent = section.pane.read(cx).ask_agent_label(cx);
        }
        let away = (self.out_of_reach.clone()).map(|host| away_strip(host, cx));
        let bar = self.top_bar(cx);
        let body = self.body(window, cx);
        let place = self.core.place().clone();
        let repos: Vec<_> = (self.sections.iter())
            .map(|section| section.listed.path.as_str())
            .collect();
        let elsewhere = super::elsewhere_under(&self.bench, &place, &repos, cx);
        ui::pane(cx)
            .track_focus(&self.focus)
            .capture_key_down(
                cx.listener(|stream, event: &gpui_kit::KeyDownEvent, _, cx| {
                    let asking = (stream.sections.iter())
                        .find(|section| section.pane.read(cx).ask.is_some());
                    if let Some(section) = asking.filter(|_| event.keystroke.key == "escape") {
                        section.pane.update(cx, |pane, cx| pane.cancel_ask(cx));
                        cx.stop_propagation();
                    }
                }),
            )
            .child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(bar)
                    .children(away)
                    .child(div().flex_1().min_h_0().child(body))
                    .children(elsewhere),
            )
    }
}
