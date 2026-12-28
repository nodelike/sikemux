//! What each window has in front: which one follows the core's layout when it moves, and which
//! one a tab is live in, since a chat, its desk and its terminals run in one window at a time.

mod choose;
mod marks;

use std::time::{Duration, Instant};

use gpui_kit::{App, Context, Entity, Focusable, Window, WindowId};
use sikemux_calls::call;
use sikemux_calls::layout::{HostParams, TabParams};
use sikemux_view::device::DeviceView;
use sikemux_view::layout::{PaneKind, Tab};
use sikemux_view::workspace::space_home_project_id;
use sikemux_wire::protocol::SessionId;

use crate::core::{Ask, ChatAsk, Target};
use crate::desk::DeskItem;
use crate::hosts::{HostChoice, Place};
use crate::store::{AppStore, LocalFront, WindowScope};
use crate::terminal::TermKey;
use crate::toast;
use crate::visits::Visit;
use crate::windows::Start;
use crate::workbench::{PartSet, Strip, Workbench};

pub(crate) use marks::{card, in_another_window, scope_pill, window_choice};

/// How long the core has to bring forward what a window asked it to.
const PUSH_ARRIVES: Duration = Duration::from_secs(3);

/// The strip and tab a host's core has in front.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Front {
    place: Place,
    strip: Strip,
    tab: Option<String>,
}

impl Front {
    pub(crate) fn new(place: Place, strip: Strip, tab: Option<String>) -> Self {
        Self { place, strip, tab }
    }

    pub(crate) fn place(&self) -> &Place {
        &self.place
    }

    /// Whether this front's strip and tab (if any) still exist in `view`.
    pub(crate) fn exists_in(&self, view: &DeviceView) -> bool {
        let strip_exists = match &self.strip {
            Strip::Terminals => true,
            Strip::Project(id) => view.workspace.projects.iter().any(|p| p.id == *id),
        };
        if !strip_exists {
            return false;
        }
        match self.tab.as_deref() {
            Some(tab) => crate::tabs::strip_layout(&view.layout, &self.strip)
                .is_some_and(|open| open.tabs.iter().any(|open| open.id == tab)),
            None => true,
        }
    }
}

/// Optimistic local front waiting for Core confirmation, bounded by [`PUSH_ARRIVES`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OptimisticFront {
    pub(crate) front: Front,
    pub(crate) set_at: Instant,
}

impl OptimisticFront {
    pub(crate) fn new(front: Front) -> Self {
        Self {
            front,
            set_at: Instant::now(),
        }
    }

    pub(crate) fn active(&self) -> bool {
        self.set_at.elapsed() < PUSH_ARRIVES
    }
}

/// What a window asked the core to bring forward, so the window follows its own ask alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Pushed {
    Front(Front),
    Host(HostChoice),
}

pub(crate) fn front_of(place: &Place, view: &DeviceView) -> Option<Front> {
    let layout = &view.layout;
    let strip = match layout.terminals_in_front {
        true => Strip::Terminals,
        false => {
            let projects = &view.workspace.projects;
            let active = (layout.active_project.as_deref())
                .and_then(|id| projects.iter().find(|project| project.id == id));
            Strip::Project(active.or(projects.first())?.id.clone())
        }
    };
    let tab = crate::tabs::strip_layout(layout, &strip).and_then(|open| {
        (open.active.clone()).or_else(|| open.tabs.first().map(|tab| tab.id.clone()))
    });
    Some(Front {
        place: place.clone(),
        strip,
        tab,
    })
}

pub(crate) fn chosen_in(view: &DeviceView) -> HostChoice {
    (view.layout.chosen_host.clone()).map_or(HostChoice::This, HostChoice::Account)
}

fn place_of(choice: &HostChoice) -> Place {
    match choice {
        HostChoice::This => Place::This,
        HostChoice::Account(key) => Place::Account(key.clone()),
    }
}

/// Whether a window pinned to `scope` shows `strip`.
pub(crate) fn admits(scope: &WindowScope, strip: &Strip, view: &DeviceView) -> bool {
    match (scope, strip) {
        (WindowScope::All, _) | (WindowScope::Space(_), Strip::Terminals) => true,
        (WindowScope::Project(_), Strip::Terminals) => false,
        (WindowScope::Project(id), Strip::Project(project)) => id == project,
        (WindowScope::Space(id), Strip::Project(project)) => {
            space_home_project_id(id) == *project
                || (view.workspace.projects.iter())
                    .any(|known| known.id == *project && known.space.as_ref() == Some(id))
        }
    }
}

/// The window that asked for `wanted`, with whatever was asked before it forgotten.
fn take_push(store: &Entity<AppStore>, wanted: &Pushed, cx: &mut App) -> Option<WindowId> {
    store.update(cx, |store, _| {
        (store.pushes).retain(|(_, _, asked)| asked.elapsed() < PUSH_ARRIVES);
        let at = (store.pushes.iter()).position(|(_, pushed, _)| pushed == wanted)?;
        store.pushes.drain(..=at).next_back().map(|(id, _, _)| id)
    })
}

/// Keeps every window on what it shows before the core's layout moves under them.
pub(crate) fn hold(store: &Entity<AppStore>, cx: &mut App) {
    if store.read(cx).windows.len() < 2 {
        return;
    }
    for (_, bench) in store.read(cx).windows.all_benches() {
        let _ = bench.update(cx, |bench, _| bench.pin_front());
    }
}

/// Moves the one window a change of the core's front belongs to.
pub(crate) fn follow(
    store: &Entity<AppStore>,
    place: &Place,
    was: &DeviceView,
    next: &DeviceView,
    cx: &mut App,
) {
    let mut moved_host = None;
    if *place == Place::This && was.layout.chosen_host != next.layout.chosen_host {
        let choice = chosen_in(next);
        if take_push(store, &Pushed::Host(choice.clone()), cx).is_none() {
            let windows = &store.read(cx).windows;
            let only = windows.len() == 1;
            let taker = (windows.latest_first().into_iter())
                .find(|(_, entry)| only || entry.scope == WindowScope::All)
                .map(|(id, entry)| (id, entry.bench.clone()));
            if let Some((id, bench)) = taker {
                let _ = bench.update(cx, |bench, _| bench.local_front = LocalFront::default());
                moved_host = Some((id, place_of(&choice)));
            }
        }
    }
    let front = front_of(place, next);
    if front == front_of(place, was) {
        return;
    }
    let Some(front) = front else {
        return;
    };
    let pushed = take_push(store, &Pushed::Front(front.clone()), cx);
    let latest: Vec<_> = (store.read(cx).windows.latest_first().into_iter())
        .filter_map(|(id, entry)| Some((id, entry.handle, entry.bench.upgrade()?)))
        .collect();
    let on = |id: WindowId, bench: &Entity<Workbench>, cx: &App| match &moved_host {
        Some((moved, now)) if *moved == id => now.clone(),
        _ => bench.read(cx).place(),
    };
    if let Some((_, _, bench)) = latest.iter().find(|(id, ..)| Some(*id) == pushed) {
        bench.update(cx, |bench, _| {
            if bench
                .optimistic_front
                .as_ref()
                .is_none_or(|opt| !opt.active() || opt.front == front)
            {
                bench.follow_core();
            }
        });
        return;
    }
    let Some((recent, _, recent_bench)) = latest.first() else {
        return;
    };
    if on(*recent, recent_bench, cx) != *place {
        return;
    }
    let shows =
        |bench: &Entity<Workbench>, cx: &App| admits(&bench.read(cx).scope, &front.strip, next);
    let same_host =
        (latest.iter()).find(|(id, _, bench)| on(*id, bench, cx) == *place && shows(bench, cx));
    let taker = same_host
        .or_else(|| (latest.iter()).find(|(_, _, bench)| bench.read(cx).scope == WindowScope::All));
    let Some((id, handle, bench)) = taker else {
        recent_bench.update(cx, |bench, cx| {
            let guarded = bench.optimistic_front.as_ref().is_some_and(|opt| {
                opt.active() && opt.front.place() == place && opt.front != front
            });
            if !guarded {
                bench.set_scope(WindowScope::All, cx);
                bench.follow_core();
            }
        });
        return;
    };
    let elsewhere = same_host.is_none();
    bench.update(cx, |bench, _| {
        let guarded = bench
            .optimistic_front
            .as_ref()
            .is_some_and(|opt| opt.active() && opt.front.place() == place && opt.front != front);
        if !guarded {
            bench.follow_core();
            if elsewhere {
                bench.local_front.chosen_host = Some(match place {
                    Place::This => HostChoice::This,
                    Place::Account(key) => HostChoice::Account(key.clone()),
                });
            }
        }
    });
    let active = (store.read(cx).windows.entry(*recent)).is_some_and(|entry| entry.active);
    if id != recent && active {
        let _ = handle.update(cx, |_, window, _| window.activate_window());
    }
}

impl Workbench {
    /// Goes by the core's own front on the host this window is on.
    pub(crate) fn follow_core(&mut self) {
        self.local_front = LocalFront {
            chosen_host: self.local_front.chosen_host.take(),
            ..LocalFront::default()
        };
    }

    fn pin_front(&mut self) {
        let Some(strip) = self.strip() else {
            return;
        };
        let tab = self.front_tab(&strip).map(|tab| tab.id.clone());
        self.pin(self.chosen_host(), strip, tab);
    }

    fn pin(&mut self, host: HostChoice, strip: Strip, tab: Option<String>) {
        let local = &mut self.local_front;
        local.chosen_host = Some(host);
        local.terminals_in_front = Some(strip == Strip::Terminals);
        if let Strip::Project(project) = &strip {
            local.active_project = Some(project.clone());
        }
        match tab {
            Some(tab) => _ = local.active_tabs.insert(strip, tab),
            None => _ = local.active_tabs.remove(&strip),
        }
    }

    pub(crate) fn pin_strip(&mut self, host: HostChoice, strip: Strip, tab: Option<String>) {
        self.pin(host, strip, tab);
    }

    pub(crate) fn is_front_pinned(&self) -> bool {
        let local = &self.local_front;
        local.active_project.is_some()
            || local.terminals_in_front.is_some()
            || !local.active_tabs.is_empty()
    }

    /// Keeps this window on `visit`, whatever the core has in front.
    pub(crate) fn pin_visit(&mut self, visit: &Visit) {
        let host = match &visit.place {
            Place::This => HostChoice::This,
            Place::Account(key) => HostChoice::Account(key.clone()),
        };
        self.pin(host, visit.strip.clone(), Some(visit.tab.clone()));
    }

    /// Moves this window's front onto `visit` and asks its core to bring it forward.
    pub(crate) fn move_front(&mut self, visit: &Visit, cx: &mut Context<Self>) {
        let host_changed = self.place() != visit.place;
        let pinned = self.is_front_pinned();
        if host_changed {
            let choice = match &visit.place {
                Place::This => HostChoice::This,
                Place::Account(host) => HostChoice::Account(host.clone()),
            };
            self.choose_host(choice, cx);
        }
        let wanted = Front {
            place: visit.place.clone(),
            strip: visit.strip.clone(),
            tab: Some(visit.tab.clone()),
        };
        let same_as_core = self
            .view_at(&visit.place)
            .and_then(|view| front_of(&visit.place, view))
            .as_ref()
            == Some(&wanted);
        let several = self.store.read(cx).windows.len() > 1;
        let local = several || pinned || host_changed;
        if local && !same_as_core {
            self.note_pushes(vec![Pushed::Front(wanted)], cx);
        }
        Target::new(&self.asks, visit.place.clone())
            .call_typed::<call::ActivateTab>(TabParams::new(visit.strip.at(), visit.tab.as_str()));
        if local {
            if same_as_core && !several {
                self.follow_core();
            } else {
                self.pin_visit(visit);
            }
            self.show_front(cx);
            self.redraw_all(cx);
        }
    }

    /// Has the core bring forward what this window shows, so what the person does next here
    /// moves on from it.
    pub(crate) fn push_front(&mut self, cx: &mut Context<Self>) {
        let place = self.place();
        let (Some(here), Some(view)) = (self.this_view(), self.shown()) else {
            return;
        };
        let mut pushes = Vec::new();
        let host = self.chosen_host();
        if host != chosen_in(here) {
            Target::here(&self.asks).call_quietly::<call::ChooseHost>(HostParams {
                host: host.key().to_string(),
            });
            pushes.push(Pushed::Host(host));
        }
        let pinned = self.is_front_pinned();
        let mine = self.strip().filter(|_| pinned).map(|strip| Front {
            place: place.clone(),
            tab: self.front_tab(&strip).map(|tab| tab.id.clone()),
            strip,
        });
        if let Some(mine) = mine {
            if front_of(&place, view).as_ref() == Some(&mine) {
                self.follow_core();
            } else {
                match (&mine.strip, &mine.tab) {
                    (strip, Some(tab)) => {
                        (self.target()).call_quietly::<call::ActivateTab>(TabParams::new(
                            strip.at(),
                            tab.as_str(),
                        ));
                        pushes.push(Pushed::Front(mine));
                    }
                    (Strip::Project(project), None) => {
                        self.activate_project_rpc(project);
                        pushes.push(Pushed::Front(mine));
                    }
                    (Strip::Terminals, None) => {}
                }
            }
        }
        self.note_pushes(pushes, cx);
    }

    /// Asks the core to follow this window onto `choice`.
    pub(crate) fn push_host(&mut self, choice: &HostChoice, cx: &mut Context<Self>) {
        self.note_pushes(vec![Pushed::Host(choice.clone())], cx);
        Target::here(&self.asks).call_typed::<call::ChooseHost>(HostParams {
            host: choice.key().to_string(),
        });
    }

    pub(crate) fn has_pending_front_push(&self, place: &Place, cx: &App) -> bool {
        self.store.read(cx).pushes.iter().any(|(_, pushed, asked)| {
            matches!(pushed, Pushed::Front(front) if front.place == *place)
                && asked.elapsed() < PUSH_ARRIVES
        })
    }

    pub(crate) fn note_front_push(&self, front: Front, cx: &mut Context<Self>) {
        self.note_pushes(vec![Pushed::Front(front)], cx);
    }

    pub(crate) fn set_optimistic_front(&mut self, front: Front, cx: &mut Context<Self>) {
        let optimistic = OptimisticFront::new(front);
        let set_at = optimistic.set_at;
        let expected = optimistic.front.clone();
        self.optimistic_front = Some(optimistic);
        cx.spawn(async move |bench, cx| {
            cx.background_executor().timer(PUSH_ARRIVES).await;
            let _ = bench.update(cx, |bench, cx| {
                if bench
                    .optimistic_front
                    .as_ref()
                    .is_some_and(|opt| opt.set_at == set_at && opt.front == expected)
                {
                    bench.rollback_optimistic_front(&expected, cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn rollback_optimistic_front(&mut self, expected: &Front, cx: &mut Context<Self>) {
        if self
            .optimistic_front
            .as_ref()
            .is_none_or(|opt| &opt.front != expected)
        {
            return;
        }
        self.optimistic_front = None;
        let window_id = self.window_id;
        self.store.update(cx, |store, _| {
            store.pushes.retain(|(id, pushed, _)| {
                !(*id == window_id && matches!(pushed, Pushed::Front(f) if f == expected))
            });
        });
        if self.is_front_pinned() {
            self.follow_core();
            self.view_rev = self.view_rev.wrapping_add(1);
            self.show_front(cx);
            self.redraw(
                PartSet::SIDE | PartSet::BAR | PartSet::AGENTS | PartSet::STAGE,
                cx,
            );
        }
    }

    /// Removes this window's queued front pushes on `place` through `front` and reports whether
    /// any newer front push remains pending for this window on `place`.
    pub(crate) fn clear_front_pushes_up_to(
        &self,
        place: &Place,
        front: &Front,
        cx: &mut Context<Self>,
    ) -> bool {
        let window_id = self.window_id;
        self.store.update(cx, |store, _| {
            (store.pushes).retain(|(_, _, asked)| asked.elapsed() < PUSH_ARRIVES);
            if let Some(at) = store.pushes.iter().rposition(|(id, pushed, _)| {
                *id == window_id && matches!(pushed, Pushed::Front(f) if f == front)
            }) {
                let mut idx = 0;
                store.pushes.retain(|(id, pushed, _)| {
                    let drop_it = idx <= at
                        && *id == window_id
                        && matches!(pushed, Pushed::Front(f) if f.place == *place);
                    idx += 1;
                    !drop_it
                });
            }
            store.pushes.iter().any(|(id, pushed, _)| {
                *id == window_id && matches!(pushed, Pushed::Front(f) if f.place == *place)
            })
        })
    }

    fn note_pushes(&self, pushes: Vec<Pushed>, cx: &mut Context<Self>) {
        if pushes.is_empty() {
            return;
        }
        let window_id = self.window_id;
        self.store.update(cx, |store, _| {
            (store.pushes)
                .extend((pushes.into_iter()).map(|push| (window_id, push, Instant::now())));
        });
    }

    fn is_active(&self, cx: &App) -> bool {
        (self.store.read(cx).windows.entry(self.window_id)).is_some_and(|entry| entry.active)
    }

    /// The window other than this one where `visit` is live.
    pub(crate) fn held_elsewhere(&self, visit: &Visit, cx: &App) -> Option<WindowId> {
        (self.store.read(cx).windows).holder(visit, self.window_id)
    }

    /// The tab the person had in front last that this window may show and no other one does.
    fn free_visit(&self, cx: &App) -> Option<Visit> {
        let (place, view, front) = (self.place(), self.shown()?, self.strip());
        let of_strip = |strip: &Strip| {
            let tabs = self.tabs(strip).iter().map(|tab| Visit {
                place: place.clone(),
                strip: strip.clone(),
                tab: tab.id.clone(),
            });
            tabs.collect::<Vec<_>>()
        };
        let listed: Vec<Strip> = match self.scope {
            WindowScope::All => front.iter().cloned().collect(),
            _ => (view.workspace.projects.iter())
                .map(|project| Strip::Project(project.id.clone()))
                .chain([Strip::Terminals])
                .collect(),
        };
        (self.recent_visits().into_iter())
            .chain(listed.iter().flat_map(of_strip))
            .filter(|visit| {
                visit.place == place
                    && admits(&self.scope, &visit.strip, view)
                    && !self.closing(&visit.tab)
                    && self.held_elsewhere(visit, cx).is_none()
            })
            .min_by_key(|visit| Some(&visit.strip) != front.as_ref())
    }

    /// Settles which tab this window has in front and whether it is live here, and takes it from
    /// the windows that had it open when it is.
    fn take_stage(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.shown() else {
            return;
        };
        let windows = &self.store.read(cx).windows;
        let several = windows.len() > 1;
        let own = windows
            .entry(self.window_id)
            .and_then(|entry| entry.stage.clone());
        let strays = (self.strip()).is_some_and(|strip| !admits(&self.scope, &strip, view));
        let lost = self.fresh || own.as_ref().is_some_and(|had| self.tab_at(had).is_none());
        let taken = |bench: &Self, cx: &App| {
            (bench.current_visit()).and_then(|here| bench.held_elsewhere(&here, cx))
        };
        if strays || (lost && taken(self, cx).is_some()) {
            if let Some(free) = self.free_visit(cx) {
                self.pin_visit(&free);
            } else if strays {
                self.pin_scope();
            }
            self.optimistic_front = None;
            if self.is_active(cx) {
                self.push_front(cx);
            }
        }
        let here = self.current_visit();
        self.fresh &= here.is_none();
        self.stage_elsewhere = taken(self, cx);
        let live = here.filter(|_| self.stage_elsewhere.is_none());
        if live == own {
            return;
        }
        let window_id = self.window_id;
        self.store.update(cx, |store, _| {
            if let Some(entry) = store.windows.entry_mut(window_id) {
                entry.stage = live.clone();
            }
        });
        if several {
            self.take_from_others(live.as_ref(), own.is_some(), cx);
        }
    }

    /// Puts a pinned window with no tab to show on its own first project.
    fn pin_scope(&mut self) {
        let project = match &self.scope {
            WindowScope::All => None,
            WindowScope::Project(id) => Some(id.clone()),
            WindowScope::Space(id) => (self.projects().iter())
                .find(|project| project.space.as_ref() == Some(id))
                .map(|project| project.id.clone()),
        };
        if let Some(project) = project {
            self.pin(HostChoice::This, Strip::Project(project), None);
        }
    }

    fn take_from_others(&mut self, live: Option<&Visit>, left: bool, cx: &mut Context<Self>) {
        let window_id = self.window_id;
        let (agents, terminals) = (live.and_then(|visit| self.tab_at(visit)))
            .map_or_else(Default::default, |tab| self.running_in(tab, cx));
        let others: Vec<_> = (self.store.read(cx).windows.all_benches().into_iter())
            .filter(|(id, _)| *id != window_id)
            .map(|(_, bench)| bench)
            .collect();
        for other in &others {
            // Before this window attaches, so each stream ends in one window as it starts in the next.
            let _ = other.update(cx, |other, cx| {
                other.let_go(&agents, &terminals, cx);
                other.redraw(PartSet::SIDE | PartSet::AGENTS, cx);
            });
        }
        if left {
            cx.defer(move |cx| {
                for other in others {
                    let _ = other.update(cx, |other, cx| {
                        if other.stage_elsewhere == Some(window_id) {
                            other.show_front(cx);
                            other.redraw_all(cx);
                        }
                    });
                }
            });
        }
    }

    /// The agents whose chats or desks `tab` shows, and every terminal in it.
    fn running_in(&self, tab: &Tab, cx: &App) -> (Vec<String>, Vec<(Place, SessionId)>) {
        let place = self.place();
        let mut agents = Vec::new();
        let mut terminals = Vec::new();
        for view in crate::panes::views(&tab.pane) {
            match view.kind {
                PaneKind::Terminal => {
                    terminals.extend(view.target.parse().ok().map(|id| (place.clone(), id)))
                }
                PaneKind::Agent | PaneKind::Desk if !agents.contains(view.target) => {
                    agents.push(view.target.clone());
                }
                _ => {}
            }
        }
        for agent in &agents {
            let on = (self.agent_by_id(agent)).map_or_else(|| place.clone(), |agent| agent.place);
            terminals.extend(self.agent_terminal_at(&on, agent));
            for item in self.desks.read(cx).items.get(agent).into_iter().flatten() {
                if let DeskItem::Terminal { session, .. } = item {
                    terminals.push((on.clone(), *session));
                }
            }
        }
        (agents, terminals)
    }

    /// Lets go of chats and terminals another window now shows, keeping what was typed.
    fn let_go(
        &mut self,
        agents: &[String],
        terminals: &[(Place, SessionId)],
        cx: &mut Context<Self>,
    ) {
        for agent in agents {
            self.keep_draft(agent, cx);
            self.chats.forget(agent);
            let Some(chat) = self.chats.open.remove(agent) else {
                continue;
            };
            if let Some(composing) = &chat.composer {
                self.release_keys(composing.draft.read(cx).focus_handle(cx), cx);
            }
            self.chats.focused.take_if(|(shown, _)| shown == agent);
            self.chats.front.take_if(|shown| shown == agent);
            chat.target.ask(Ask::Chat(ChatAsk::Detach {
                agent: agent.clone(),
            }));
        }
        let keys: Vec<TermKey> = (terminals.iter())
            .map(|(place, session)| self.terminals.key(place, *session))
            .collect();
        self.terminals.let_go(|key| keys.contains(key), &self.asks);
    }

    /// Lets go of everything this window has open, as it closes.
    pub(crate) fn let_go_of_all(&mut self, cx: &mut Context<Self>) {
        let agents: Vec<String> = self.chats.open.keys().cloned().collect();
        self.let_go(&agents, &[], cx);
        self.terminals.let_go(|_| true, &self.asks);
    }

    /// Brings everything that follows the tab in front onto it.
    pub(crate) fn show_front(&mut self, cx: &mut Context<Self>) {
        self.front_shown(false, cx);
        self.settle_view(cx);
    }

    pub(crate) fn front_shown(&mut self, calls_moved: bool, cx: &mut Context<Self>) {
        self.take_stage(cx);
        self.watch_project(cx);
        self.chat_in_empty_project();
        self.watch_worktree();
        self.open_chats(cx);
        self.rest_chats_later(cx);
        self.look_for_older(false, crate::pickers::recent::PAGE, cx);
        self.front_moved(cx);
        self.keep_opened_task(cx);
        if calls_moved {
            crate::task_list::reread(self);
        }
        self.files.reveal(self.front_file(), &self.target());
        crate::settings::front_moved(self, cx);
        self.screen_front_moved(cx);
        crate::windows::name(self, cx);
    }

    pub(crate) fn settle_view(&mut self, cx: &mut Context<Self>) {
        self.sync_chat_views(cx);
        self.note_visit();
        self.note_front_copy();
        self.watch_hosts_page();
        self.watch_swarm();
        self.watch_ports();
        self.publish_on_screen(cx);
    }

    /// Moves the tab in front here from the window it is live in, which keeps a card in its place.
    pub(crate) fn bring_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(holder) = self.stage_elsewhere else {
            return;
        };
        self.store.update(cx, |store, _| {
            if let Some(entry) = store.windows.entry_mut(holder) {
                entry.stage = None;
            }
        });
        self.show_front(cx);
        let desks: Vec<String> = self.tab().map_or_else(Vec::new, |tab| {
            (crate::panes::views(&tab.pane))
                .filter(|view| view.kind == PaneKind::Desk)
                .map(|view| view.target.clone())
                .collect()
        });
        for agent in desks {
            if let Err(error) = self.desks.read(cx).claim_desk(&agent, window) {
                self.notify(toast::error(error), cx);
            }
        }
        self.redraw_all(cx);
        let before = (self.store.read(cx).windows.entry(holder)).map(|entry| entry.bench.clone());
        cx.defer(move |cx| {
            if let Some(before) = before {
                let _ = before.update(cx, |before, cx| {
                    before.show_front(cx);
                    before.redraw_all(cx);
                });
            }
        });
    }

    pub(crate) fn focus_window(&self, id: WindowId, cx: &mut Context<Self>) {
        let handle = (self.store.read(cx).windows.entry(id)).map(|entry| entry.handle);
        cx.defer(move |cx| {
            if let Some(handle) = handle {
                let _ = handle.update(cx, |_, window, _| window.activate_window());
            }
        });
    }

    /// The other window that keeps to exactly `scope`.
    pub(crate) fn window_on(&self, scope: &WindowScope, cx: &App) -> Option<WindowId> {
        (self.store.read(cx).windows).scoped_to(scope, self.window_id)
    }

    /// The other window that shows `agent`'s chat or desk.
    pub(crate) fn window_showing(&self, agent: &str, cx: &App) -> Option<WindowId> {
        (self.store.read(cx).windows).showing(agent, self.window_id)
    }

    /// Opens a window that keeps to `scope`, or goes to the one that does.
    pub(crate) fn open_scoped(
        &mut self,
        scope: WindowScope,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(open) = self.window_on(&scope, cx) {
            self.focus_window(open, cx);
            return;
        }
        let start = match &scope {
            WindowScope::Project(id) => {
                let strip = Strip::Project(id.clone());
                (self.this_view())
                    .and_then(|view| crate::tabs::strip_layout(&view.layout, &strip))
                    .and_then(|open| open.active.clone())
                    .map_or(Start::Free, |tab| {
                        Start::Tab(Visit {
                            place: Place::This,
                            strip,
                            tab,
                        })
                    })
            }
            _ => Start::Free,
        };
        crate::windows::open_beside(window, scope, start, cx);
    }

    /// Opens `agent`'s chat in a window of its own, or goes to the other window it is live in.
    pub(crate) fn open_agent_window(
        &mut self,
        agent: &str,
        place: Place,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(open) = self.window_showing(agent, cx) {
            self.focus_window(open, cx);
            return;
        }
        let start = match self.visit_of(agent, &place) {
            Some(visit) => Start::Tab(visit),
            None => Start::Agent(agent.to_owned(), place),
        };
        crate::windows::open_beside(window, WindowScope::All, start, cx);
    }

    fn visit_of(&self, agent: &str, place: &Place) -> Option<Visit> {
        let view = self.view_at(place)?;
        (view.layout.projects.iter()).find_map(|(project, open)| {
            let tab = (open.tabs.iter())
                .find(|tab| crate::tabs::chats(tab).any(|shown| shown == agent))?;
            Some(Visit {
                place: place.clone(),
                strip: Strip::Project(project.clone()),
                tab: tab.id.clone(),
            })
        })
    }

    /// Closes this window while others are open, else hides the app.
    pub(crate) fn close_window(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.store.read(cx).windows.len() < 2 {
            crate::window_bounds::flush_window(window, cx);
            cx.hide();
            return;
        }
        let (store, id, handle) = (self.store.clone(), self.window_id, window.window_handle());
        cx.defer(move |cx| crate::windows::close(&store, id, handle, cx));
    }

    /// The project or workspace this window keeps to.
    pub(crate) fn scope_name(&self) -> Option<String> {
        let workspace = &self.this_view()?.workspace;
        match &self.scope {
            WindowScope::All => None,
            WindowScope::Project(id) => (workspace.projects.iter())
                .find(|project| project.id == *id)
                .map(|project| project.name.clone()),
            WindowScope::Space(id) => (workspace.spaces.iter())
                .find(|space| space.id == *id)
                .map(|space| space.name.clone()),
        }
    }

    pub(crate) fn window_title(&self) -> String {
        let front = (self.tab()).map(|tab| crate::tabs::label(self, tab).to_string());
        let project = (self.project())
            .filter(|_| matches!(self.strip(), Some(Strip::Project(_))))
            .map(|project| project.name.clone());
        let named: Vec<String> = (front.into_iter().chain(project))
            .filter(|name| !name.is_empty())
            .collect();
        match named.is_empty() {
            true => "Sikemux".to_owned(),
            false => named.join(" — "),
        }
    }

    /// Shows what `scope` holds in this window from now on.
    pub(crate) fn set_scope(&mut self, scope: WindowScope, cx: &mut Context<Self>) {
        if self.scope == scope {
            return;
        }
        let window_id = self.window_id;
        self.store.update(cx, |store, _| {
            if let Some(entry) = store.windows.entry_mut(window_id) {
                entry.scope = scope.clone();
            }
        });
        crate::window_bounds::note_window(window_id, scope.clone(), self.is_primary, cx);
        if scope == WindowScope::All {
            self.space = None;
            self.rails.side_open = self.preferences().side_rail_open;
        }
        self.scope = scope;
        crate::windows::name(self, cx);
        self.redraw_all(cx);
    }
}
