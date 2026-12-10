mod account;
mod hosts;
mod projects;
mod spaces;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, px, App, Bounds, Context, Div, DragMoveEvent, Entity, InteractiveElement,
    IntoElement, ParentElement, Pixels, SharedString, StatefulInteractiveElement, StyleRefinement,
    Styled, Window,
};
use sikemux_view::prefs::{PreferenceChange, Preferences, ProjectSort, TabRailPage, TabRailScope};

pub(crate) use account::avatar;
use account::{account, add_account_bar};
use hosts::host_list;
pub(crate) use hosts::{account_host_menu, project_glyph, this_host_menu, with_menu};
use projects::{actions, masthead, project_sort, project_tree};
use spaces::space_chief_row;
pub(crate) use spaces::workspace_menu;

use crate::hosts::HostChoice;
use crate::icons::Icon;
use crate::theme::{SPACE_0, SPACE_2H, SPACE_4};
use crate::ui::keyed::{self, KeyedRows};
use crate::ui::{self, Clicks, Group, IconButton};
use crate::workbench::actions as wb_actions;
use crate::workbench::Workbench;
use crate::{keymap, motion, tabs};
#[cfg(test)]
use {
    hosts::host_row_detail,
    sikemux_calls::hosts::{Found as HostFound, HostRow, Reach as HostReach},
};

/// The two rails: the side rail of projects, and the tab rail of agents and chats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rail {
    Side,
    Agents,
}

impl Rail {
    pub fn widths(self) -> RailWidth {
        match self {
            Rail::Side => SIDE_RAIL,
            Rail::Agents => crate::agents::TAB_RAIL,
        }
    }

    /// What `pair`, the side rail's first, keeps for this rail.
    pub(crate) fn of<T>(self, pair: &[T; 2]) -> &T {
        let [side, agents] = pair;
        match self {
            Rail::Side => side,
            Rail::Agents => agents,
        }
    }

    pub(crate) fn of_mut<T>(self, pair: &mut [T; 2]) -> &mut T {
        let [side, agents] = pair;
        match self {
            Rail::Side => side,
            Rail::Agents => agents,
        }
    }
}

/// The window's edge a closed rail comes out from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Left,
    Right,
}

/// How wide a rail can be dragged, and how wide it starts.
#[derive(Clone, Copy)]
pub struct RailWidth {
    pub min: f32,
    pub max: f32,
    pub initial: f32,
}

/// A rail's handle while it is dragged.
#[derive(Clone)]
pub(crate) struct DraggedRail(pub(crate) Rail);

/// How far past its own width a peeking rail starts and ends, out of sight beyond the window.
const PEEK_GAP: f32 = 10.;

/// How long a peeking rail stays after the pointer leaves it.
const PEEK_CLOSE: Duration = Duration::from_millis(180);

/// How close to the window's edge the pointer brings out a closed rail.
const PEEK_REACH: f32 = 28.;

impl Rails {
    pub fn new(cx: &mut Context<Workbench>) -> Self {
        let scroll = gpui_kit::ScrollHandle::default();
        let keyed = [
            KeyedRows::new(cx.focus_handle(), gpui_kit::ScrollHandle::default()),
            KeyedRows::new(cx.focus_handle(), scroll.clone()),
        ];
        Self {
            side_open: true,
            tab_open: true,
            side_width: SIDE_RAIL.initial,
            tab_width: crate::agents::TAB_RAIL.initial,
            drawn: [SIDE_RAIL.initial, crate::agents::TAB_RAIL.initial],
            drawers: [0.; 2],
            stage_lands_wider: [0.; 2],
            resizers: [cx.focus_handle(), cx.focus_handle()],
            peeking: None,
            unpeek: None,
            peek_areas: Default::default(),
            page: TabRailPage::Agents,
            copy_leaves_uncommitted: false,
            copy_notes: HashMap::new(),
            keeping: None,
            all_projects: false,
            all_harnesses: false,
            tag: None,
            folded_teams: HashSet::new(),
            folded_teams_rev: 0,
            folded_groups: Vec::new(),
            seen: Default::default(),
            derived: Default::default(),
            scroll,
            glide: Default::default(),
            frame: Rc::default(),
            slide: crate::track::Slide::default(),
            spaces: crate::track::Slide::default(),
            host_filter: false,
            host_list: Default::default(),
            project_menu: Default::default(),
            keyed,
        }
    }

    pub(crate) fn keyed(&self, rail: Rail) -> &KeyedRows {
        rail.of(&self.keyed)
    }

    /// Opens, sizes and pages the rails as the person's preferences keep them.
    pub fn follow(&mut self, preferences: &Preferences) {
        self.side_open = preferences.side_rail_open;
        self.tab_open = preferences.tab_rail_open;
        let width =
            |width: f64, range: RailWidth| (width as f32).clamp(range.min, range.max).round();
        self.side_width = width(preferences.side_rail_width, SIDE_RAIL);
        self.tab_width = width(preferences.tab_rail_width, crate::agents::TAB_RAIL);
        self.page = preferences.tab_rail_page;
        self.all_projects = preferences.tab_rail_scope == TabRailScope::All;
        self.all_harnesses = preferences.tab_rail_all_agents;
        self.folded_groups
            .clone_from(&preferences.folded_rail_groups);
    }

    pub(crate) fn open(&self, rail: Rail) -> bool {
        match rail {
            Rail::Side => self.side_open,
            Rail::Agents => self.tab_open,
        }
    }

    pub(crate) fn folded(&self, group: &str) -> bool {
        self.folded_groups.iter().any(|folded| folded == group)
    }
}

/// The two rails' state: which stay open and how wide, the page the tab rail shows and what it
/// lists, and what their drawing remembers between frames.
pub struct Rails {
    /// Which rails stay open; a closed one comes out over the stage while the pointer is at its edge.
    pub(crate) side_open: bool,
    pub(crate) tab_open: bool,
    pub(crate) side_width: f32,
    pub(crate) tab_width: f32,
    /// How wide each rail was last drawn, by [`Rail`]: as kept, unless the window is narrow.
    pub(crate) drawn: [f32; 2],
    /// How much room each docked rail takes from the stage now, gap included, by [`Rail`].
    pub(crate) drawers: [f32; 2],
    /// How much farther the stage will reach before its start and past its end once sliding
    /// rails land: less than zero while one opens.
    pub(crate) stage_lands_wider: [f32; 2],
    /// The handles beside the rails, which arrow keys move once focused.
    pub(crate) resizers: [gpui_kit::FocusHandle; 2],
    pub(crate) peeking: Option<Rail>,
    pub(crate) unpeek: Option<gpui_kit::Task<()>>,
    /// Where each closed rail's edge was last drawn, by [`Rail`], so a rail stays out while the
    /// pointer is over a menu it opened.
    pub(crate) peek_areas: [Rc<Cell<Bounds<Pixels>>>; 2],
    /// Which of its pages the tab rail shows.
    pub page: TabRailPage,
    /// A new copy of a project leaves the uncommitted changes where they are, as the person
    /// chose in the copy switch.
    pub(crate) copy_leaves_uncommitted: bool,
    /// How each copy the person asked for went, by its project's identity, until dismissed.
    pub(crate) copy_notes: HashMap<String, crate::copies::CopyNote>,
    /// The rails' state waiting to be kept in the core's preferences, once a drag settles.
    pub(crate) keeping: Option<gpui_kit::Task<()>>,
    pub(crate) all_projects: bool,
    /// The rail lists the recent chats of every agent, not one's.
    pub(crate) all_harnesses: bool,
    /// The tag the agent rail lists only the chats of, when the person picked one.
    pub(crate) tag: Option<String>,
    /// The leads whose teams the agent rail folds away.
    pub(crate) folded_teams: std::collections::HashSet<String>,
    pub(crate) folded_teams_rev: u64,
    /// The rail groups folded away, by key, such as `pinned`.
    pub(crate) folded_groups: Vec<String>,
    /// The agent rows the rail drew last, for telling the rows that have just arrived.
    pub(crate) seen: std::cell::RefCell<crate::agents::RailSeen>,
    pub(crate) derived: std::cell::RefCell<Option<crate::agents::DerivedAgents>>,
    /// The tab rail's list of agents and chats, whose foot brings older chats into view.
    pub(crate) scroll: gpui_kit::ScrollHandle,
    /// Where the rail's agent rows were drawn, for the chosen surface to glide between them.
    pub(crate) glide: std::cell::RefCell<crate::motion::GlideTrack>,
    /// Where the tab rail's frame was last drawn, left, top, width and height, for the driver.
    pub(crate) frame: Rc<std::cell::Cell<[f32; 4]>>,
    /// The tab rail's pages while they move between one another.
    pub(crate) slide: crate::track::Slide<TabRailPage>,
    /// The side rail's rows and the tab rail's, as the keys walk them.
    pub(crate) keyed: [crate::ui::keyed::KeyedRows; 2],
    /// The side rail's workspaces while they move between one another.
    pub(crate) spaces: crate::track::Slide<Option<String>>,
    /// The side rail lists only the chosen host's projects, rather than every host's.
    pub(crate) host_filter: bool,
    pub(crate) host_list: hosts::HostList,
    /// The project whose right-click menu is open, so its row's tooltip stays off the menu.
    pub(crate) project_menu: Rc<RefCell<Option<String>>>,
}

pub const SIDE_RAIL: RailWidth = RailWidth {
    min: 180.,
    max: 480.,
    initial: 258.,
};

pub fn side_rail(bench: &Workbench, cx: &mut Context<Workbench>) -> impl IntoElement {
    let rail = ui::panel(cx)
        .w(px(bench.rail_width(Rail::Side)))
        .flex_none();
    keyed_rail(rail, Rail::Side, bench, cx)
        .child(masthead(bench, cx))
        .child(host_list(bench, cx))
        .child(crate::track::workspaces(bench, projects_page, cx))
        .children(crate::updates::rail_chip(bench, cx))
        .children(add_account_bar(bench, cx))
        .children(pager_dots(bench, cx))
        .child(account(bench, cx))
}

/// One workspace's page of the side rail: its @Chief, then its projects on the host shown.
fn projects_page(
    bench: &Workbench,
    space: Option<String>,
    front: bool,
    cx: &mut Context<Workbench>,
) -> gpui_kit::AnyElement {
    let space = (bench.this_view()).and_then(|view| {
        (view.workspace.spaces.iter()).find(|known| Some(&known.id) == space.as_ref())
    });
    let host = bench.rails.host_filter.then(|| bench.chosen_host());
    let listed = bench.folded();
    let shown: Vec<_> = (listed.iter())
        .filter(|folded| space.is_none_or(|space| bench.space_of(folded) == Some(&space.id)))
        .filter(|folded| !bench.left_off_rail(folded))
        .filter(|folded| host.as_ref().is_none_or(|host| on_host(folded, host)))
        .collect();
    let projects: Vec<_> = (shown.iter())
        .map(|folded| {
            let named_alike = (shown.iter())
                .filter(|other| other.name == folded.name)
                .nth(1)
                .is_some();
            project_tree(bench, folded, named_alike, cx).into_any_element()
        })
        .collect();
    let empty = match space {
        Some(space) => t!("no projects in {space}", space = space.name),
        None => t!("no projects").to_owned(),
    };
    let page = div()
        .id(SharedString::from(format!(
            "side-rail-scroll-{}",
            space.map_or("all", |space| space.id.as_str())
        )))
        .size_full()
        .pt(SPACE_2H)
        .px(SPACE_2H)
        .pb(SPACE_4)
        .overflow_y_scroll()
        .when(front, |page| {
            page.track_scroll(&bench.rails.keyed(Rail::Side).scroll)
        })
        .child(
            Group::new(t!("Projects"), empty)
                .first()
                .actions(
                    div()
                        .flex()
                        .items_center()
                        .gap(SPACE_0)
                        .children((listed.len() > 1).then(|| project_sort(bench, cx)))
                        .child(actions(
                            keymap::hint(wb_actions::OpenProject::ID, cx),
                            [
                                IconButton::new("add-project", Icon::Plus, t!("Open project"))
                                    .on_click(|_, window, cx| {
                                        keymap::dispatch(wb_actions::OpenProject::ID, window, cx)
                                    }),
                            ],
                            cx,
                        )),
                )
                .toolbar(space.map(|space| space_chief_row(bench, space, cx)))
                .children(projects),
        );
    page.into_any_element()
}

/// Whether the project has a copy on `host`.
fn on_host(folded: &crate::copies::Folded, host: &HostChoice) -> bool {
    folded.copies.iter().any(|copy| copy.choice() == *host)
}

/// One dot per workspace over the footer, lighting the one shown; none with a single workspace.
fn pager_dots(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<impl IntoElement> {
    let order = bench.workspace_order();
    if order.len() < 2 {
        return None;
    }
    let t = crate::theme::Tokens::get(cx).clone();
    let shown = bench.shown_space();
    let names = bench.workspace_names();
    Some(
        div()
            .flex_none()
            .h(px(16.))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .children(order.into_iter().zip(names).map(|(space, name)| {
                let lit = space == shown;
                let dot = div().size(px(6.)).rounded_full().bg(if lit {
                    t.text_primary
                } else {
                    t.border_strong
                });
                div()
                    .id(SharedString::from(format!(
                        "workspace-dot-{}",
                        space.as_deref().unwrap_or("all")
                    )))
                    .p(px(2.))
                    .tooltip(ui::tooltip(name))
                    .clicks(cx.listener(move |bench, _, _, cx| bench.show_space(space.clone(), cx)))
                    .child(dot)
            })),
    )
}

impl Workbench {
    /// The workspaces the side rail pages through: every project first, then each workspace.
    pub(crate) fn workspace_order(&self) -> Vec<Option<String>> {
        let spaces = self
            .this_view()
            .map_or(&[][..], |view| view.workspace.spaces.as_slice());
        std::iter::once(None)
            .chain(spaces.iter().map(|space| Some(space.id.clone())))
            .collect()
    }

    /// What each page of [`Self::workspace_order`] is called.
    pub(crate) fn workspace_names(&self) -> Vec<SharedString> {
        let spaces = self
            .this_view()
            .map_or(&[][..], |view| view.workspace.spaces.as_slice());
        std::iter::once(t!("All workspaces").into())
            .chain(spaces.iter().map(|space| space.name.clone().into()))
            .collect()
    }

    /// Shows the workspace at `at` in [`Self::workspace_order`], when there is one.
    pub(crate) fn go_to_space(&mut self, at: usize, cx: &mut Context<Self>) {
        if let Some(space) = self.workspace_order().get(at).cloned() {
            self.show_space(space, cx);
        }
    }

    /// Brings the side rail over to `project`'s workspace when the one shown hides it.
    pub(crate) fn follow_space_of(&mut self, project: &str, cx: &mut Context<Self>) {
        let Some(shown) = self.shown_space() else {
            return;
        };
        let space = (self.projects().iter())
            .find(|known| known.id == project)
            .and_then(|known| known.space.clone());
        if space.as_ref() != Some(&shown) {
            self.show_space(space, cx);
        }
    }

    /// The workspace in front, while it still exists.
    pub(crate) fn shown_space(&self) -> Option<String> {
        self.space().map(|space| space.id.clone())
    }

    /// Shows the projects on `host` alone, or every host's with none, opening one there when
    /// the project in front has no copy on it.
    pub(crate) fn show_host(&mut self, host: Option<HostChoice>, cx: &mut Context<Self>) {
        self.rails.host_filter = host.is_some();
        let Some(host) = host else {
            self.parts.redraw(&self.parts.side, cx);
            return;
        };
        let space = self.shown_space();
        let shown = |bench: &Self, folded: &crate::copies::Folded| {
            space.is_none() || bench.space_of(folded) == space.as_deref()
        };
        let landing = match self.folded_in_front() {
            Some(front) if on_host(&front, &host) => Some(front),
            _ => (self.folded().into_iter())
                .filter(|folded| shown(self, folded) && !self.left_off_rail(folded))
                .find(|folded| on_host(folded, &host)),
        };
        let copy = landing.as_ref().and_then(|folded| {
            let copy = folded.copies.iter().find(|copy| copy.choice() == host)?;
            Some((copy.clone(), folded.identity.clone()))
        });
        match copy {
            Some((copy, identity)) => self.go_to_copy(&copy, identity.as_deref(), cx),
            None => self.choose_host(host, cx),
        }
        self.parts.redraw(&self.parts.side, cx);
    }
}

/// `rail` taking the keys, whose arrows walk the rows it lists.
pub(crate) fn keyed_rail(
    rail: Div,
    which: Rail,
    bench: &Workbench,
    cx: &Context<Workbench>,
) -> Div {
    fn on<A: gpui_kit::Action>(
        which: Rail,
        cx: &Context<Workbench>,
    ) -> impl Fn(&A, &mut Window, &mut App) + use<A> {
        let this = cx.weak_entity();
        move |key: &A, window: &mut Window, cx: &mut App| {
            this.update(cx, |bench, cx| {
                if which.of_mut(&mut bench.rails.keyed).key(key, window, cx) {
                    bench.redraw_rail(which, cx);
                }
            })
            .ok();
        }
    }
    rail.track_focus(&bench.rails.keyed(which).focus)
        .key_context(keyed::CONTEXT)
        .on_action(on::<keyed::Previous>(which, cx))
        .on_action(on::<keyed::Next>(which, cx))
        .on_action(on::<keyed::First>(which, cx))
        .on_action(on::<keyed::Last>(which, cx))
        .on_action(on::<keyed::Open>(which, cx))
        .on_action(on::<keyed::ShowMenu>(which, cx))
        .on_action(
            cx.listener(|bench, _: &keyed::Leave, window, cx| bench.keys_to_stage(window, cx)),
        )
}

impl Workbench {
    pub(crate) fn redraw_rail(&self, rail: Rail, cx: &mut App) {
        let part = match rail {
            Rail::Side => &self.parts.side,
            Rail::Agents => &self.parts.agents,
        };
        self.parts.redraw(part, cx);
    }

    /// Gives the keys to the view in front, else the window.
    pub(crate) fn keys_to_stage(&self, window: &mut Window, cx: &mut Context<Self>) {
        match self.focused_view() {
            Some(view) => self.focus_view(&view, window, cx),
            None => self.keys.focus.focus(window, cx),
        }
    }

    /// Moves the keys `by` one area along the window's, in the order the skeleton reads them,
    /// leaving out a closed rail, and around.
    pub(crate) fn step_area(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let areas: Vec<Option<Rail>> = (self.skeleton.areas())
            .filter(|area| area.is_none_or(|rail| self.rails.open(rail)))
            .collect();
        if areas.is_empty() {
            return;
        }
        let now = [Rail::Side, Rail::Agents]
            .into_iter()
            .find(|rail| self.rails.keyed(*rail).focus.contains_focused(window, cx));
        let at = areas.iter().position(|area| *area == now).unwrap_or(0);
        let to = areas.get((at as isize + by).rem_euclid(areas.len() as isize) as usize);
        match to.copied().flatten() {
            Some(rail) => {
                rail.of_mut(&mut self.rails.keyed).take_keys(window, cx);
                self.redraw_rail(rail, cx);
            }
            None => self.keys_to_stage(window, cx),
        }
    }

    /// Keeps a rail open, or closes it; a peeking rail that is kept stays where it is.
    pub fn toggle_rail(&mut self, rail: Rail, cx: &mut Context<Self>) {
        let open = match rail {
            Rail::Side => &mut self.rails.side_open,
            Rail::Agents => &mut self.rails.tab_open,
        };
        *open = !*open;
        self.rails.peeking = None;
        self.keep_rails(cx);
        let toggled = match rail {
            Rail::Side => crate::workbench::PartSet::SIDE,
            Rail::Agents => crate::workbench::PartSet::AGENTS,
        };
        self.redraw(
            crate::workbench::PartSet::BAR | crate::workbench::PartSet::SHELL | toggled,
            cx,
        );
    }

    /// How wide `rail` is drawn, which a narrow window can make less than the width kept.
    pub fn rail_width(&self, rail: Rail) -> f32 {
        *rail.of(&self.rails.drawn)
    }

    fn kept_width(&self, rail: Rail) -> f32 {
        match rail {
            Rail::Side => self.rails.side_width,
            Rail::Agents => self.rails.tab_width,
        }
    }

    /// Sets a rail's width, within what that rail allows, and draws it at once.
    pub fn resize_rail(
        &mut self,
        rail: Rail,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = rail.widths();
        let kept = match rail {
            Rail::Side => &mut self.rails.side_width,
            Rail::Agents => &mut self.rails.tab_width,
        };
        let width = width.clamp(range.min, range.max).round();
        if *kept != width {
            *kept = width;
            window.refresh();
            self.keep_rails(cx);
        }
    }

    /// Moves `rail`'s edge beside the stage `by` points to the right.
    pub(crate) fn nudge_rail(
        &mut self,
        rail: Rail,
        by: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let outward = match self.skeleton.peek_edge(rail) {
            Edge::Left => by,
            Edge::Right => -by,
        };
        self.resize_rail(rail, self.kept_width(rail) + outward, window, cx);
    }

    /// The handle between a rail and the stage, dragged or moved by arrow keys to resize the rail.
    pub(crate) fn rail_resizer(&self, rail: Rail, cx: &mut Context<Self>) -> impl IntoElement {
        use crate::keymap::{EdgeFarLeft, EdgeFarRight, EdgeLeft, EdgeRight};
        let id = match rail {
            Rail::Side => "resize-side-rail",
            Rail::Agents => "resize-tab-rail",
        };
        crate::panes::handle(id, DraggedRail(rail), true)
            .key_context("RailResizer")
            .track_focus(rail.of(&self.rails.resizers))
            .clicks_keep_cursor(cx.listener(move |bench, _, window, cx| {
                rail.of(&bench.rails.resizers).focus(window, cx)
            }))
            .on_action(cx.listener(move |bench, _: &EdgeLeft, window, cx| {
                bench.nudge_rail(rail, -16., window, cx)
            }))
            .on_action(cx.listener(move |bench, _: &EdgeRight, window, cx| {
                bench.nudge_rail(rail, 16., window, cx)
            }))
            .on_action(cx.listener(move |bench, _: &EdgeFarLeft, window, cx| {
                bench.nudge_rail(rail, -40., window, cx)
            }))
            .on_action(cx.listener(move |bench, _: &EdgeFarRight, window, cx| {
                bench.nudge_rail(rail, 40., window, cx)
            }))
    }

    /// Takes the rails as the person last left them, from the core's preferences.
    pub(crate) fn follow_rails(&mut self, preferences: &Preferences) {
        self.rails.follow(preferences);
        self.recent_commands = preferences
            .recent_command_keys
            .iter()
            .map(|key| SharedString::from(key.clone()))
            .collect();
    }

    /// Keeps the rails and the commands run lately in the core's preferences once changes
    /// settle, so a drag is written once, and the rails come back as they were. Nothing is
    /// kept before the preferences are first read, when the rails hold only the window's defaults.
    pub fn keep_rails(&mut self, cx: &mut Context<Self>) {
        if self.preferences.is_none() {
            return;
        }
        self.rails.keeping = Some(cx.spawn(async move |bench, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(400))
                .await;
            let _ = bench.update(cx, |bench, _| {
                bench.rails.keeping = None;
                bench.write_rails();
            });
        }));
    }

    pub(crate) fn write_rails(&self) {
        let page = self.rails.page;
        let scope = if self.rails.all_projects {
            TabRailScope::All
        } else {
            TabRailScope::Project
        };
        let recent: Vec<String> = self
            .recent_commands
            .iter()
            .map(ToString::to_string)
            .collect();
        let now = [
            PreferenceChange::SideRailOpen(self.rails.side_open),
            PreferenceChange::SideRailWidth(self.rails.side_width.into()),
            PreferenceChange::TabRailOpen(self.rails.tab_open),
            PreferenceChange::TabRailWidth(self.rails.tab_width.into()),
            PreferenceChange::TabRailPage(page),
            PreferenceChange::TabRailScope(scope),
            PreferenceChange::TabRailAllAgents(self.rails.all_harnesses),
            PreferenceChange::FoldedRailGroups(self.rails.folded_groups.clone()),
            PreferenceChange::RecentCommandKeys(recent),
        ];
        let kept = self.preferences.as_ref();
        for change in now {
            if !kept.is_some_and(|kept| change.is_in(kept)) {
                crate::settings::set(self, change);
            }
        }
    }

    /// The order the side rail lists projects in.
    pub(crate) fn project_sort(&self) -> ProjectSort {
        self.preferences
            .as_ref()
            .map_or_else(ProjectSort::default, |preferences| preferences.project_sort)
    }

    /// Folds the rail group `key` away, or opens it again, and keeps that.
    pub fn fold_group(&mut self, key: &str, cx: &mut Context<Self>) {
        let folded = &mut self.rails.folded_groups;
        match folded.iter().position(|kept| kept == key) {
            Some(at) => {
                folded.remove(at);
            }
            None => folded.push(key.to_owned()),
        }
        self.keep_rails(cx);
        self.redraw_rail(Rail::Agents, cx);
        self.parts.redraw_stage(cx);
    }

    /// Opens both rails when either is closed, else closes both.
    pub fn toggle_focus_mode(&mut self, cx: &mut Context<Self>) {
        let open = !(self.rails.side_open && self.rails.tab_open);
        self.rails.side_open = open;
        self.rails.tab_open = open;
        self.rails.peeking = None;
        self.keep_rails(cx);
        self.redraw(
            crate::workbench::PartSet::BAR
                | crate::workbench::PartSet::SIDE
                | crate::workbench::PartSet::AGENTS
                | crate::workbench::PartSet::SHELL,
            cx,
        );
    }

    /// Shows a closed rail over the stage while the pointer is at its edge or over it, and puts
    /// it away a moment after the pointer leaves.
    pub(crate) fn peek(
        &mut self,
        rail: Rail,
        inside: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if inside {
            self.rails.unpeek = None;
            if self.rails.peeking != Some(rail) {
                self.rails.peeking = Some(rail);
                cx.notify();
            }
            return;
        }
        let area = rail.of(&self.rails.peek_areas).clone();
        self.rails.unpeek = Some(cx.spawn_in(window, async move |this, cx| loop {
            cx.background_executor().timer(PEEK_CLOSE).await;
            let closed = this.update_in(cx, |bench, window, cx| {
                if bench.rails.peeking != Some(rail) {
                    return true;
                }
                if area.get().contains(&window.mouse_position()) {
                    return false;
                }
                bench.rails.peeking = None;
                cx.notify();
                true
            });
            if closed.unwrap_or(true) {
                return;
            }
        }));
    }

    /// A docked rail and its handle, `tuck` of the way under the stage, the handle after it
    /// when `handle_after`. It keeps its width as it goes, so nothing in it wraps again; the
    /// stage takes the room it gives up.
    pub(crate) fn docked_rail(
        &self,
        rail: Rail,
        tuck: f32,
        handle_after: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let width = self.rail_width(rail);
        let drawn = crate::settings::leaves(div().h_full().flex_none(), cx).child(
            self.rail_part(rail)
                .clone()
                .cached(StyleRefinement::default().w(px(width)).h_full().flex_none()),
        );
        let drawer = div()
            .id(match rail {
                Rail::Side => "side-rail-drawer",
                Rail::Agents => "tab-rail-drawer",
            })
            .flex_none()
            .h_full()
            .w(px(*rail.of(&self.rails.drawers)))
            .overflow_hidden()
            .flex()
            .opacity(1. - tuck)
            .on_drag_move(cx.listener(
                move |bench, event: &DragMoveEvent<DraggedRail>, window, cx| {
                    if event.drag(cx).0 != rail {
                        return;
                    }
                    let (x, bounds) = (event.event.position.x, event.bounds);
                    let width = match handle_after {
                        true => x - bounds.left(),
                        false => bounds.right() - x,
                    };
                    let width = f32::from(width) - crate::theme::gap() / 2.;
                    bench.resize_rail(rail, width, window, cx);
                },
            ));
        match handle_after {
            true => drawer.child(drawn).child(self.rail_resizer(rail, cx)),
            false => drawer
                .justify_end()
                .child(self.rail_resizer(rail, cx))
                .child(drawn),
        }
    }

    fn rail_part(&self, rail: Rail) -> &Entity<crate::workbench::Part> {
        match rail {
            Rail::Side => &self.parts.side,
            Rail::Agents => &self.parts.agents,
        }
    }

    /// A closed rail's edge of the window, which brings the rail out over the stage.
    pub(crate) fn rail_edge(
        &self,
        rail: Rail,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let width = self.kept_width(rail);
        let edge = self.skeleton.peek_edge(rail);
        let peeking = self.rails.peeking == Some(rail);
        let shown = motion::spring_share(
            match rail {
                Rail::Side => "peek-side-shown",
                Rail::Agents => "peek-agents-shown",
            },
            if peeking { 1. } else { 0. },
            motion::PEEK.toward(peeking),
            window,
            cx,
        );
        let away = (width + PEEK_GAP) * (1. - shown);
        let zone = div()
            .id(match rail {
                Rail::Side => "peek-side",
                Rail::Agents => "peek-agents",
            })
            .absolute()
            .top(px(tabs::bar_height() + crate::skeleton::room_beside_bar()))
            .bottom(px(crate::theme::inset()))
            .w(px(if shown > 0. { width + 20. } else { PEEK_REACH }))
            .px(SPACE_2H)
            .on_hover(cx.listener(move |bench, inside: &bool, window, cx| {
                bench.peek(rail, *inside, window, cx)
            }))
            .child({
                let area = rail.of(&self.rails.peek_areas).clone();
                canvas(move |bounds, _, _| area.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .size_full()
            })
            .when(shown > 0., |zone| {
                zone.occlude().child(
                    div()
                        .h_full()
                        .relative()
                        .left(px(match edge {
                            Edge::Left => -away,
                            Edge::Right => away,
                        }))
                        .opacity(shown)
                        .child(
                            crate::settings::leaves(div().h_full(), cx).child(
                                self.rail_part(rail)
                                    .clone()
                                    .cached(StyleRefinement::default().w(px(width)).h_full()),
                            ),
                        ),
                )
            });
        match edge {
            Edge::Left => zone.left_0(),
            Edge::Right => zone.right_0(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sikemux_calls::hosts::Unanswered;
    use sikemux_view::device::HostKind;

    fn host_row(id: Option<&str>, ssh: Option<&str>, reach: HostReach) -> HostRow {
        HostRow {
            id: id.map(str::to_owned),
            name: "sanctum".to_owned(),
            platform: Some("macos".to_owned()),
            kind: HostKind::Laptop,
            reach,
            ssh: ssh.map(str::to_owned),
            setup: None,
            found: None,
            unanswered: None,
            set_up: None,
        }
    }

    #[test]
    fn linked_host_keeps_out_of_reach_when_ssh_probe_cannot_check() {
        let mut row = host_row(Some("sanctum-key"), Some("sanctum"), HostReach::Away);
        row.unanswered = Some(Unanswered::Unreachable {
            detail: "Connection refused".to_owned(),
        });
        assert_eq!(
            host_row_detail(&row, HostReach::Away, 0, false).as_deref(),
            Some("out of reach")
        );
    }

    #[test]
    fn linked_host_shows_concrete_found_state_over_out_of_reach() {
        let mut row = host_row(Some("sanctum-key"), Some("sanctum"), HostReach::Away);
        row.found = Some(HostFound::Stopped);
        assert_eq!(
            host_row_detail(&row, HostReach::Away, 0, false).as_deref(),
            Some("stopped")
        );
    }

    #[test]
    fn unlinked_ssh_host_shows_cant_check_when_probe_fails() {
        let mut row = host_row(None, Some("devbox"), HostReach::Away);
        row.unanswered = Some(Unanswered::Unreachable {
            detail: "Connection refused".to_owned(),
        });
        assert_eq!(
            host_row_detail(&row, HostReach::Away, 0, false).as_deref(),
            Some("can't check")
        );
    }
}
