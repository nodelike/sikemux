//! What a core sent: one path per update, whichever core it came from, and what follows it.

use sikemux_calls::account::OrgLogoParams;
use sikemux_calls::call;
use sikemux_calls::drafts::DraftsParams;
use sikemux_calls::git::call as git_call;
use sikemux_calls::ports::PortsParams;
use sikemux_calls::tasks::ProjectParams;
use std::path::Path;
use std::sync::Arc;

use gpui_kit::Context;
use sikemux_view::changed::Topic;
use sikemux_view::device::DeviceView;
use sikemux_view::inbox::Celebration;
use sikemux_view::layout::PaneKind;
use sikemux_view::org_catalog::OrgProjectLink;

use crate::chat::Chat;
use crate::core::{ChatAsk, ChatNews, Target, Update};
use crate::hosts::Place;
use crate::notifications::Opens;
use crate::reads::Read;
use crate::toast;
use crate::workbench::PartSet;
use crate::workbench::{Strip, Workbench};
use sikemux_calls::layout::HostParams;

fn strips_only_active_changed(
    prev: &sikemux_view::layout::ProjectLayout,
    next: &sikemux_view::layout::ProjectLayout,
) -> bool {
    prev.tabs == next.tabs
}

fn layout_only_front_changed(
    prev: &sikemux_view::layout::Layout,
    next: &sikemux_view::layout::Layout,
) -> bool {
    prev.projects.len() == next.projects.len()
        && prev.projects.iter().all(|(id, strip)| {
            next.projects
                .get(id)
                .is_some_and(|other| strips_only_active_changed(strip, other))
        })
        && strips_only_active_changed(&prev.terminals, &next.terminals)
        && prev.chosen_host == next.chosen_host
        && prev.mods == next.mods
        && prev.desk_terminals == next.desk_terminals
}

/// Which projects are in which organization's catalog, and how the person stands in each.
fn org_links(view: &DeviceView) -> impl Iterator<Item = (&str, &Option<OrgProjectLink>)> {
    (view.workspace.projects.iter()).map(|project| (project.id.as_str(), &project.org_project))
}

fn shown_agent<'a>(view: &'a DeviceView, id: &str) -> Option<&'a sikemux_view::inbox::AgentShown> {
    crate::agents::rows::rows_of(view)
        .find(|row| row.agent_id == id)
        .or_else(|| {
            view.inbox
                .remote_agents
                .iter()
                .find(|remote| remote.shown.agent_id == id)
                .map(|remote| &remote.shown)
        })
}

/// What the watches that follow the front were last made for.
#[derive(Default)]
pub(crate) struct Watched {
    /// The project the per-project watches were made for, by path.
    pub project: Option<String>,
    /// The host whose core those watches went to.
    pub place: Place,
    /// The agent in front whose worktree its header reads, by id and folder, and where it is.
    pub worktree: Option<(String, String, Place)>,
    /// The strip in front when a view last arrived, and where, so a newly shown empty project
    /// opens on a new chat once.
    pub strip: Option<(Place, Strip)>,
    /// The hosts whose terminals' listening ports the window reads.
    pub ports: Vec<Place>,
}

impl Workbench {
    /// The agent whose pane plays `moment`: its own agent's, or for a show, the agent pane in
    /// front when its own is not on screen.
    fn celebrated_in(&self, moment: &Celebration) -> Option<String> {
        let tab = self.tab()?;
        let agents: Vec<&String> = crate::panes::views(&tab.pane)
            .filter(|view| view.kind == PaneKind::Agent)
            .map(|view| view.target)
            .collect();
        if !moment.show || agents.contains(&&moment.agent_id) {
            return Some(moment.agent_id.clone());
        }
        let front = (self.focused_view())
            .and_then(|id| crate::panes::find_view(&tab.pane, &id))
            .filter(|view| view.kind == PaneKind::Agent)
            .map(|view| view.target);
        front.or(agents.first().copied()).cloned()
    }

    fn clear_optimistic_modes(&mut self, cx: &mut Context<Self>) {
        if self.chats.optimistic_modes.is_empty() {
            return;
        }
        let agents: Vec<String> = self.chats.optimistic_modes.keys().cloned().collect();
        self.chats.optimistic_modes.clear();
        for agent in agents {
            self.redraw_composer(&agent, cx);
        }
        self.parts.redraw_set(PartSet::AGENTS, cx);
    }

    pub(crate) fn apply_connected(&mut self, version: String, first: bool, cx: &mut Context<Self>) {
        self.connection.connected(version);
        self.chats.optimistic_modes.clear();
        if first && self.scope == crate::store::WindowScope::All {
            self.local_front.chosen_host = None;
        }
        if first || self.reads.usage.is_empty() {
            self.store.update(cx, |store, _| store.mark_usage_wanted());
        }
        crate::updates::check_stale_window(self, cx);
        self.desk_news.sent = None;
        self.desks_moved(cx);
        let mut cleared_composers = Vec::new();
        for (agent, chat) in self.chats.open.iter_mut() {
            if chat.target.place() == &Place::This && chat.clear_transient_refusal() {
                cleared_composers.push(agent.clone());
            }
        }
        for (owner, composing) in self.chats.replies.iter_mut() {
            if composing.clear_transient_refusal() {
                cleared_composers.push(owner.clone());
            }
        }
        for (agent, chat) in self.chats.open.iter().filter(|(_, chat)| !chat.resting) {
            self.ask_chat(ChatAsk::Attach {
                agent: agent.clone(),
                since: chat.resume_mark(),
            });
        }
        self.terminals.reattach(&self.asks);
        self.files.relist_shown(&self.target());
        self.pages_moved(&Place::This, None, cx);
        crate::editor::reconnected(self, cx);
        crate::accounts::reconnected(self, cx);
        self.read_usage_at_start(cx);
        if self.agent_setup.found.is_none()
            && (self.agent_setup.load_error.is_some() || self.agent_setup.checking)
        {
            crate::agents::setup::read(self, cx);
        }
        self.read_voice_config(cx);
        for owner in cleared_composers {
            self.redraw_composer(&owner, cx);
        }
        self.redraw_all(cx);
    }

    pub(crate) fn apply(&mut self, update: Update, cx: &mut Context<Self>) {
        #[cfg(feature = "drive")]
        if let Update::Read(_, key, _) = &update {
            crate::drive::trace(format_args!("main read {key:?}"));
        }
        match update {
            Update::Connected(version) => {
                // Direct path (tests/single-window callers that bypass AppStore dispatch).
                let first = self.connection.connected(version.clone());
                if first {
                    Target::here(&self.asks).call_quietly::<call::ChooseHost>(HostParams {
                        host: "this".to_owned(),
                    });
                }
                self.apply_connected(version, first, cx);
            }
            Update::View(place, view) => self.view_arrived(place, Arc::new(*view), cx),
            Update::HostReach(host, reached) => {
                if reached {
                    let feed = self.feeds.host_mut(&host);
                    feed.reached = true;
                    feed.away_since = None;
                    let place = Place::Account(host.clone());
                    let mut cleared_composers = Vec::new();
                    for (agent, chat) in self
                        .chats
                        .open
                        .iter_mut()
                        .filter(|(_, chat)| chat.target.place() == &place)
                    {
                        if chat.clear_transient_refusal() {
                            cleared_composers.push(agent.clone());
                        }
                        if !chat.resting {
                            chat.target.ask(crate::core::Ask::Chat(ChatAsk::Attach {
                                agent: agent.clone(),
                                since: chat.resume_mark(),
                            }));
                        }
                    }
                    for agent in cleared_composers {
                        self.redraw_composer(&agent, cx);
                    }
                    self.pages_moved(&place, None, cx);
                    self.pages_moved(&Place::This, None, cx);
                    crate::editor::host_reached(self, &place, cx);
                    crate::accounts::host_reached(self, &place, cx);
                    self.read_approval(Some(host.clone()), cx);
                    self.terminals.clear_missing(&place);
                    if self.agent_setup.found.is_some() {
                        crate::agents::setup::read_host(self, host, cx);
                    }
                } else {
                    let feed = self.feeds.host_mut(&host);
                    if feed.reached {
                        feed.away_since = Some(crate::ui::time::now_ms());
                    }
                    feed.reached = false;
                }
                self.view_rev = self.view_rev.wrapping_add(1);
                self.watch_hosts_page();
                self.parts
                    .redraw_set(PartSet::SIDE | PartSet::AGENTS | PartSet::STAGE, cx);
            }
            Update::HostsUnavailable(reason) => {
                self.feeds.unavailable = Some(reason);
                self.parts.redraw_set(PartSet::SIDE | PartSet::STAGE, cx);
            }
            Update::OnNetwork(key) => {
                self.feeds.unavailable = None;
                self.feeds.app_key = key;
                self.parts.redraw_set(PartSet::SIDE | PartSet::STAGE, cx);
            }
            Update::HostHome(host, home) => {
                self.feeds.host_mut(&host).home = Some(home);
                self.parts.redraw_set(PartSet::AGENTS | PartSet::STAGE, cx);
            }
            Update::Chat(agent, news) => {
                match news {
                    ChatNews::Found { asked, found } => self.found(&agent, asked, found, cx),
                    ChatNews::ModeSettled {
                        generation,
                        mode,
                        error,
                    } => {
                        let Some(opt_gen) = self
                            .chats
                            .optimistic_modes
                            .get(&agent)
                            .map(|opt| opt.generation)
                        else {
                            return;
                        };
                        match generation.cmp(&opt_gen) {
                            std::cmp::Ordering::Less => return,
                            std::cmp::Ordering::Greater => {
                                self.chats.optimistic_modes.remove(&agent);
                                self.redraw_composer(&agent, cx);
                                self.parts.redraw_set(PartSet::AGENTS, cx);
                                return;
                            }
                            std::cmp::Ordering::Equal => {}
                        }
                        if let Some(error) = error {
                            self.chats.optimistic_modes.remove(&agent);
                            self.redraw_composer(&agent, cx);
                            self.parts.redraw_set(PartSet::AGENTS, cx);
                            self.notify(toast::error(error), cx);
                            return;
                        }
                        if self.authoritative_permission_mode(&agent) == Some(mode) {
                            self.chats.optimistic_modes.remove(&agent);
                        } else if let Some(opt) = self.chats.optimistic_modes.get_mut(&agent) {
                            opt.in_flight = false;
                            opt.settled_at = Some(std::time::Instant::now());
                        }
                        self.redraw_composer(&agent, cx);
                        self.parts.redraw_set(PartSet::AGENTS, cx);
                        return;
                    }
                    news => match self.chats.open.get_mut(&agent) {
                        Some(chat) => {
                            let was_running = chat.running();
                            chat.hear(&agent, news, cx);
                            if was_running && !chat.running() {
                                crate::star::turn_finished(self, cx);
                            }
                        }
                        None => return self.chat_arrives(agent, news),
                    },
                }
                self.reconcile_optimistic_mode(&agent);
                if self.chats.finds.contains_key(&agent) {
                    self.find_once_attached(agent.clone(), None, cx);
                }
                self.sync_chat_view(&agent, cx);
                self.sync_live_call_with_chat(&agent, cx);
                let head_moved = self
                    .chats
                    .open
                    .get_mut(&agent)
                    .is_some_and(Chat::take_head_moved);
                if head_moved {
                    self.redraw_composer(&agent, cx);
                    if (self.tab())
                        .is_some_and(|tab| crate::tabs::chats(tab).any(|shown| *shown == agent))
                    {
                        self.parts.redraw_stage(cx);
                    }
                }
            }
            Update::Failed(error) => {
                self.notify(toast::error(error).autohide(false), cx);
            }
            Update::Read(place, read, value) => self.read_answered(place, read, value, cx),
            Update::Refused(place, read, error) => self.read_refused(place, read, error, cx),
            Update::Terminal(place, session, screenful) => {
                let key = self.terminals.key(&place, session);
                if let crate::core::Screenful::ShellChanged(event) = &screenful {
                    self.suggestion_moved(key, event, cx);
                }
                self.terminals.apply(key, screenful, cx);
                self.terminals.redraw(key, cx);
            }
            Update::Lost(reason) => {
                self.connection.lose(reason);
                self.clear_optimistic_modes(cx);
                cx.notify();
            }
            Update::Stopped => {
                self.connection.stop();
                self.clear_optimistic_modes(cx);
                cx.notify();
            }
            Update::Stuck(pid) => {
                self.connection.hang(pid);
                cx.notify();
            }
            Update::Restarting(pid, phase) => {
                self.connection.restart_phase(pid, phase);
                cx.notify();
            }
            Update::RestartFailed(pid, reason) => {
                self.connection.restart_failed(pid, reason);
                cx.notify();
            }
            Update::ShutDown => cx.quit(),
            Update::Notice {
                title,
                body,
                agent,
                goal,
                ask,
            } => {
                crate::notifications::notice(self, title, body, Opens::of(agent, ask), goal, cx);
            }
            Update::FocusAgent(agent) => {
                cx.activate(true);
                self.open_agent(&agent, cx);
            }
            Update::AccountDevice { key, name } => {
                if key != self.feeds.app_key {
                    self.new_account_device(key, name, cx);
                }
            }
            Update::Network(change) => {
                self.voice
                    .update(cx, |voice, cx| voice.network_changed(change, cx));
            }
            Update::TerminalExited(session, code) => {
                crate::agents::setup::exited(self, session, code, cx);
            }
            Update::Remote(status) => {
                let was_required = self.remote.as_ref().map(|remote| &remote.update_required);
                if was_required != Some(&status.update_required) {
                    cx.notify();
                    self.parts.redraw_set(PartSet::SIDE, cx);
                }
                self.remote = Some(*status);
                crate::pairing::remote_moved(self, cx);
                self.parts.redraw_stage(cx);
            }
            Update::RemoteError(error) => {
                self.notify(
                    toast::error(t!("Could not update remote access: {error}", error = error)),
                    cx,
                );
            }
            Update::WindowCall(call_id, call) => self.answer_window_call(call_id, call, cx),
            Update::ForWindow(_, inner) => self.apply(*inner, cx),
            Update::Changed {
                place,
                topic,
                project,
                paths,
            } => self.core_changed(place, topic, project, paths, cx),
        }
    }

    fn strip_agents_changed(&self, prev: &DeviceView, next: &DeviceView) -> bool {
        let Some(strip) = self.strip() else {
            return false;
        };
        self.tabs(&strip).iter().any(|tab| {
            crate::panes::views(&tab.pane)
                .filter(|view| view.kind == PaneKind::Agent)
                .any(|view| shown_agent(prev, view.target) != shown_agent(next, view.target))
        })
    }

    fn stage_reads_inbox(&self, prev: &DeviceView, next: &DeviceView, cx: &gpui_kit::App) -> bool {
        if self.stage_covered(cx) {
            return true;
        }
        let Some(tab) = self.tab() else {
            return false;
        };
        crate::panes::views(&tab.pane).any(|view| {
            view.kind == PaneKind::Agent
                && shown_agent(prev, view.target) != shown_agent(next, view.target)
        })
    }

    fn diff_view(&self, place: &Place, next: &DeviceView, cx: &gpui_kit::App) -> (PartSet, bool) {
        let here = *place == Place::This;
        let Some(prev) = self.view_at(place) else {
            let mut dirty = PartSet::ALL_PARTS;
            if here {
                dirty |= PartSet::SHELL;
            }
            return (dirty, true);
        };
        let mut dirty = PartSet::NONE;
        let mut agents_dirty = false;
        let finder_open = self.overlays.in_layer(crate::overlays::Layer::Finder);
        let over_shown = self.over_shown();
        let in_front = here || self.place() == *place;

        if prev.workspace != next.workspace {
            dirty |= PartSet::BAR | PartSet::SIDE | PartSet::AGENTS | PartSet::STAGE;
            if finder_open {
                dirty |= PartSet::FINDER;
            }
            if over_shown {
                dirty |= PartSet::OVER;
            }
            agents_dirty = true;
        }
        if prev.layout != next.layout {
            let optimistic_confirmed = in_front
                && self.optimistic_front.as_ref().is_some_and(|opt| {
                    opt.active()
                        && crate::fronts::front_of(place, next).as_ref() == Some(&opt.front)
                        && layout_only_front_changed(&prev.layout, &next.layout)
                });
            if in_front {
                if !optimistic_confirmed {
                    dirty |= PartSet::BAR | PartSet::SIDE | PartSet::AGENTS | PartSet::STAGE;
                }
                if finder_open {
                    dirty |= PartSet::FINDER;
                }
            }
            if !optimistic_confirmed {
                agents_dirty = true;
            }
        }
        if prev.sessions != next.sessions && in_front {
            dirty |= PartSet::BAR | PartSet::AGENTS | PartSet::STAGE;
            if over_shown {
                dirty |= PartSet::OVER;
            }
        }
        // The rail lists the terminals on the desks of chats on other hosts too.
        let desk_terminals = &next.layout.desk_terminals;
        if !in_front
            && (prev.layout.desk_terminals != *desk_terminals
                || !desk_terminals.is_empty() && prev.sessions != next.sessions)
        {
            dirty |= PartSet::AGENTS;
        }
        if prev.chats != next.chats && in_front {
            dirty |= PartSet::BAR | PartSet::AGENTS | PartSet::STAGE;
        }
        if prev.attentions != next.attentions {
            dirty |= PartSet::BAR | PartSet::SIDE | PartSet::AGENTS;
        }
        if prev.attention != next.attention && here {
            dirty |= PartSet::STAGE;
        }
        if prev.recent != next.recent && in_front {
            dirty |= PartSet::AGENTS;
            if finder_open {
                dirty |= PartSet::FINDER;
            }
            agents_dirty = true;
        }
        if prev.inbox != next.inbox {
            dirty |= PartSet::AGENTS;
            agents_dirty = true;
            if prev.inbox.projects != next.inbox.projects {
                dirty |= PartSet::SIDE;
            }
            if finder_open {
                dirty |= PartSet::FINDER;
            }
            if over_shown {
                dirty |= PartSet::OVER;
            }
            if self.strip_agents_changed(prev, next) {
                dirty |= PartSet::BAR;
            }
            if self.stage_reads_inbox(prev, next, cx) {
                dirty |= PartSet::STAGE;
            }
        }
        if prev.calls != next.calls {
            dirty |= PartSet::BAR | PartSet::STAGE;
        }
        if prev.now != next.now && in_front {
            dirty |= PartSet::STAGE;
        }
        if prev.account != next.account && here {
            dirty |= PartSet::SIDE | PartSet::AGENTS | PartSet::STAGE;
            if over_shown {
                dirty |= PartSet::OVER;
            }
        }
        if prev.face_style != next.face_style && here {
            dirty |= PartSet::BAR | PartSet::AGENTS | PartSet::STAGE;
            agents_dirty = true;
        }
        if here && (prev.load != next.load || crate::freeze::chip_moved(prev, next)) {
            dirty |= PartSet::BAR;
        }
        if let Place::Account(host) = place {
            let is_freeze_origin = self
                .this_view()
                .and_then(|view| view.swarm_safety.as_ref())
                .is_some_and(|safety| {
                    safety.frozen && safety.freeze_origin_host_id.as_deref() == Some(host.as_str())
                });
            if is_freeze_origin && prev.swarm_safety != next.swarm_safety {
                dirty |= PartSet::BAR;
            }
        }
        if here
            && prev.swarm_safety.as_ref().map(|s| s.breaker_spend())
                != next.swarm_safety.as_ref().map(|s| s.breaker_spend())
            && self
                .settings
                .read(cx)
                .showing(crate::settings::Page::Notifications)
        {
            dirty |= PartSet::STAGE;
        }
        if prev.alerts != next.alerts {
            dirty |= PartSet::SIDE;
            if self.hosts_page_in_front() {
                dirty |= PartSet::STAGE;
            }
        }
        if prev.updates != next.updates {
            dirty |= PartSet::SIDE | PartSet::STAGE;
            if over_shown {
                dirty |= PartSet::OVER;
            }
        }
        if prev.chief_targets != next.chief_targets {
            dirty |= PartSet::STAGE;
        }
        if prev.voice_call != next.voice_call && here {
            dirty |= PartSet::AGENTS | PartSet::STAGE;
        }
        (dirty, agents_dirty)
    }

    /// Reconciles `optimistic_front` against an arrived `DeviceView` before `front_shown` runs.
    /// Returns extra dirty parts when an expired or vanished optimistic front had to be unpinned.
    fn reconcile_optimistic_front(
        &mut self,
        place: &Place,
        view: &DeviceView,
        cx: &mut Context<Self>,
    ) -> PartSet {
        if self.place() != *place {
            return PartSet::NONE;
        }
        let Some(opt) = self.optimistic_front.clone() else {
            return PartSet::NONE;
        };
        let confirmed = crate::fronts::front_of(place, view).as_ref() == Some(&opt.front);
        let expired = !opt.active();
        let vanished = !opt.front.exists_in(view);
        let unpinned = !self.is_front_pinned();
        if !(confirmed || expired || vanished || unpinned) {
            return PartSet::NONE;
        }
        self.optimistic_front = None;
        let newer_pending = self.clear_front_pushes_up_to(place, &opt.front, cx);
        let should_unpin = (confirmed && !newer_pending && self.store.read(cx).windows.len() <= 1)
            || expired
            || vanished;
        if should_unpin && self.is_front_pinned() {
            self.follow_core();
            if expired || vanished {
                self.view_rev = self.view_rev.wrapping_add(1);
                return PartSet::SIDE | PartSet::BAR | PartSet::AGENTS | PartSet::STAGE;
            }
        }
        PartSet::NONE
    }

    /// Takes in the view of the core at `place`.
    pub(crate) fn view_arrived(
        &mut self,
        place: Place,
        view: Arc<DeviceView>,
        cx: &mut Context<Self>,
    ) {
        let here = place == Place::This;
        if self.view_at(&place) == Some(view.as_ref()) {
            let dirty = self.reconcile_optimistic_front(&place, &view, cx);
            if !dirty.is_empty() {
                self.front_shown(false, cx);
                self.settle_view(cx);
                self.redraw(dirty, cx);
            }
            return;
        }
        let front_asks_before = self.front_asks();
        self.mods_follow(&place, crate::mod_pane::Moved::View, cx);
        let calls_moved = self
            .view_at(&place)
            .is_none_or(|shown| shown.calls != view.calls);
        let team_moved = here
            && self.view_at(&place).is_none_or(|shown| {
                shown.calls != view.calls
                    || shown.account != view.account
                    || shown.inbox.projects != view.inbox.projects
                    || shown.layout.active_project != view.layout.active_project
                    || shown.workspace.spaces != view.workspace.spaces
                    || org_links(shown).ne(org_links(&view))
            });
        let faces_moved =
            here && (self.view_at(&place)).is_some_and(|shown| shown.face_style != view.face_style);
        let orgs_moved = self
            .view_at(&place)
            .is_none_or(|shown| org_links(shown).ne(org_links(&view)));
        let (mut dirty, agents_dirty) = self.diff_view(&place, &view, cx);
        if agents_dirty {
            self.view_rev = self.view_rev.wrapping_add(1);
        }
        let terminals = self.terminals_moved(&place, &view);
        let moved = self.view_at(&place).map_or_else(Vec::new, |shown| {
            crate::rename_folder::moved_folders(&shown.workspace, &view.workspace)
        });
        let repos_moved = self.place() == place
            && (self.view_at(&place).zip(self.watched.project.as_deref())).is_some_and(
                |(shown, folder)| {
                    crate::project_repos::attached_moved(&shown.workspace, &view.workspace, folder)
                },
            );
        let mode_changed_agents: Vec<String> = self
            .view_at(&place)
            .map(|shown| {
                view.workspace
                    .agents
                    .iter()
                    .filter(|next_agent| {
                        shown
                            .workspace
                            .agents
                            .iter()
                            .find(|prev_agent| prev_agent.id == next_agent.id)
                            .is_some_and(|prev_agent| {
                                prev_agent.permission_mode != next_agent.permission_mode
                            })
                    })
                    .map(|agent| agent.id.clone())
                    .collect()
            })
            .unwrap_or_default();
        match &place {
            Place::This => {
                let voice_call = view.voice_call.clone();
                crate::ui::moving_face::set_on(view.face_style.motion, cx);
                self.feeds.this.view = Some(Arc::clone(&view));
                self.limit_card &= self.stopped_at_limit().is_some();
                self.sync_voice_call_from_view(voice_call.as_ref(), cx);
                if faces_moved {
                    Target::here(&self.asks).watch_plain(Read::TeamThreads);
                }
                if team_moved {
                    crate::settings::team_changed(self, cx);
                    crate::team_presence::moved(self, cx);
                } else {
                    crate::team_presence::front_moved(self, cx);
                }
                self.forget_departed(cx);
                self.show_pins(cx);
            }
            Place::Account(host) => {
                self.feeds.host_mut(host).view = Some(Arc::clone(&view));
                self.limit_card &= self.stopped_at_limit().is_some();
            }
        }
        dirty |= self.reconcile_optimistic_front(&place, &view, cx);
        let optimistic_ids: Vec<String> = self.chats.optimistic_modes.keys().cloned().collect();
        for id in optimistic_ids {
            if self.reconcile_optimistic_mode(&id) {
                self.redraw_composer(&id, cx);
            }
        }
        for id in mode_changed_agents {
            self.redraw_composer(&id, cx);
        }
        if repos_moved {
            self.follow_attached(cx);
        }
        self.follow_merge(cx);
        if !moved.is_empty() {
            self.follow_folders(&place, &moved, cx);
        }
        for terminal in terminals {
            self.terminals.redraw(terminal, cx);
        }
        let agents: Vec<_> = (self.shown().into_iter())
            .flat_map(|view| &view.inbox.agents)
            .map(|agent| (agent.agent_id.as_str(), agent.group))
            .collect();
        let any = self.shown().is_some_and(|view| view.inbox.working > 0);
        crate::ui::grain::working(any, &agents, cx);
        let moment = self.shown().and_then(|view| view.inbox.moment.clone());
        let in_pane = moment
            .as_ref()
            .and_then(|moment| self.celebrated_in(moment));
        crate::ui::grain::celebrate(moment.as_ref(), in_pane.as_deref(), cx);
        self.keep_desk_mods(&place, cx);
        self.keep_desk_terminals(&place, cx);
        self.fulfill_new_page(cx);
        self.fulfill_ask(cx);
        if orgs_moved {
            self.open_arrived_project(cx);
        }
        self.bring_out_wanted_desk(cx);
        self.keep_cards(cx);
        self.settle_closing();
        self.keep_terminals();
        self.keep_git_panes();
        self.close_chats(cx);
        crate::editor::keep(self, cx);
        if here {
            self.read_usage_at_start(cx);
            crate::agents::setup::settle(self, cx);
            self.note_place();
            self.watch_picture(cx);
            self.settle_add_account(cx);
        }
        // This host's view says which host is in front, so it can move what the front shows.
        if here || self.place() == place {
            self.front_shown(calls_moved, cx);
        }
        if self.front_asks() != front_asks_before {
            dirty |= PartSet::SHELL;
        }
        self.settle_view(cx);
        if !dirty.is_empty() {
            self.redraw(dirty, cx);
        }
    }

    /// Ends the terminals their core no longer lists.
    pub(crate) fn keep_terminals(&mut self) {
        let feeds = &self.feeds;
        let sessions =
            (feeds.this.view.as_deref()).map_or(&[][..], |view| view.sessions.as_slice());
        let setup = &self.agent_setup;
        self.terminals.keep(
            |place, id| match place {
                Place::This => sessions.iter().any(|session| session.id == id) || setup.shows(id),
                Place::Account(host) => feeds
                    .host(host)
                    .and_then(|feed| feed.view.as_deref())
                    .is_none_or(|view| view.sessions.iter().any(|session| session.id == id)),
            },
            &self.asks,
        );
    }

    /// Tells what follows it that a topic moved on the core at `place`.
    pub(crate) fn core_changed(
        &mut self,
        place: Place,
        topic: Topic,
        project: Option<String>,
        paths: Option<Vec<String>>,
        cx: &mut Context<Self>,
    ) {
        if topic == Topic::Files {
            crate::editor::changed(self, &place, paths.as_deref().unwrap_or_default(), cx);
        }
        self.project_changed(&place, topic, project.as_deref(), paths.as_deref(), cx);
        match topic {
            Topic::Mods => self.mods_moved(&place, paths.as_deref(), cx),
            Topic::ModData => self.mods_data_moved(&place, paths.as_deref(), cx),
            _ => {}
        }
        if topic != Topic::ModData {
            self.mods_follow(&place, crate::mod_pane::Moved::Topic(topic), cx);
        }
        if topic == Topic::Git {
            crate::editor::git_changed(self, &place, project.as_deref(), paths.as_deref(), cx);
        }
        if topic == Topic::Pages {
            self.pages_moved(&place, paths.as_deref(), cx);
            if place != Place::This {
                self.pages_moved(&Place::This, paths.as_deref(), cx);
            }
        }
        if topic == Topic::AgentSignIn {
            crate::accounts::pages_moved_on(self, &place, cx);
        }
        if topic == Topic::AgentAccounts {
            crate::accounts::book_moved_on(self, &place, cx);
        }
        if topic == Topic::AgentStatus {
            crate::accounts::statuses_moved_on(self, &place, cx);
            match &place {
                Place::This if self.agent_setup.found.is_some() => {
                    crate::agents::setup::read(self, cx);
                }
                Place::Account(host)
                    if self.agent_setup.found.is_some() || self.agent_setup.knows(&place) =>
                {
                    crate::agents::setup::read_host(self, host.clone(), cx);
                }
                _ => {}
            }
        }
        if place != Place::This {
            return;
        }
        if topic == Topic::Playbook {
            self.playbooks_moved(cx);
        }
        if topic == Topic::Lsp {
            crate::editor::diagnostics_changed(self, paths.as_deref().unwrap_or_default(), cx);
        }
        if topic == Topic::Vault {
            crate::settings::agent_vault_changed(self, cx);
            self.vault_logins_changed(cx);
        }
        if matches!(topic, Topic::Boards | Topic::Account | Topic::Memory) {
            crate::settings::team_changed(self, cx);
            crate::team_presence::moved(self, cx);
        }
    }

    /// Reads the file tree and the finder's list again when `topic` moved on
    /// `place`, while the project in front is on that host.
    pub(crate) fn project_changed(
        &mut self,
        place: &Place,
        topic: Topic,
        project: Option<&str>,
        paths: Option<&[String]>,
        cx: &mut Context<Self>,
    ) {
        if self.place() != *place {
            return;
        }
        if topic == Topic::Git {
            let in_front = self.git_in_front();
            match (&self.git.stream, &self.git.pane) {
                (None, None) => {}
                _ if !in_front => self.git.behind = true,
                (Some(stream), _) => {
                    stream.update(cx, |stream, cx| stream.git_moved(project, paths, cx));
                }
                (None, Some(pane)) => {
                    pane.update(cx, |pane, cx| pane.git_moved(project, paths, cx));
                }
            }
            if self.git_repos().is_some_and(Vec::is_empty) {
                let affects = match (self.watched.project.as_deref(), project, paths) {
                    (Some(folder), Some(changed), Some(paths)) => {
                        crate::core::paths_affect_folder(folder, changed, paths, false)
                    }
                    (Some(folder), Some(changed), None) => {
                        Path::new(folder).starts_with(changed)
                            || Path::new(changed).starts_with(folder)
                    }
                    _ => true,
                };
                if affects && in_front {
                    self.refresh_git_repos(cx);
                } else if affects {
                    self.git.repos_behind = true;
                }
            }
        }
        if topic == Topic::Git {
            let matches_project_root = project.is_none()
                || project.is_some_and(|changed| {
                    let changed_path = Path::new(changed);
                    self.project().is_some_and(|active| {
                        active.path == changed_path
                            || active
                                .local_roots()
                                .iter()
                                .any(|local| local.path == changed_path)
                    })
                });
            if matches_project_root {
                if self.files.changed(project.map(Path::new), paths) {
                    self.parts.redraw(&self.parts.agents, cx);
                }
                if self.overlays.finder.is_some() {
                    let target_project = self
                        .project()
                        .map(|p| p.path.to_string_lossy().into_owned());
                    self.project_files
                        .read(target_project.as_deref(), &self.target());
                }
            }
        }
    }

    /// Points the watches that follow the project in front at it.
    /// Opens a new chat in a project that comes to the front with nothing open, so it never
    /// lands on an empty stage. The chat's agent starts only once the person writes in it.
    pub(crate) fn chat_in_empty_project(&mut self) {
        let front = self.strip().map(|strip| (self.place(), strip));
        if front == self.watched.strip {
            return;
        }
        let Some(launcher) = self.launcher() else {
            return;
        };
        let launcher = self.new_chat_launcher(launcher);
        self.watched.strip = front.clone();
        if let Some((place, Strip::Project(project))) = front {
            let has_elsewhere = self
                .folded_all_of(&place, &project)
                .is_some_and(|folded| !self.agents_of_folded(&folded).is_empty());
            if !has_elsewhere
                && self.runs_there(&place, &project)
                && self.tabs(&Strip::Project(project.clone())).is_empty()
            {
                self.target().start_chat(launcher, project, None, None);
            }
        }
    }

    /// Brings `project` to the front without the chat an empty project opens on.
    pub(crate) fn activate_without_chat(&mut self, project: &str, cx: &mut Context<Self>) {
        self.watched.strip = Some((self.place(), Strip::Project(project.to_owned())));
        self.activate_project(project, cx);
    }

    /// Whether bringing `project` to the front opens a new chat in it by itself.
    pub(crate) fn opens_on_chat(&self, project: &str) -> bool {
        let strip = Strip::Project(project.to_owned());
        self.strip().as_ref() != Some(&strip) && self.tabs(&strip).is_empty()
    }

    pub(crate) fn watch_project(&mut self, cx: &mut Context<Self>) {
        let path = self
            .project()
            .map(|project| project.path.to_string_lossy().into_owned());
        let place = self.place();
        if path == self.watched.project && place == self.watched.place {
            return;
        }
        if let Some(prev_project) = self.watched.project.as_deref() {
            self.feeds.save_project(&self.watched.place, prev_project);
        }
        let place_changed = place != self.watched.place;
        if place_changed {
            self.leave_place(&place);
        }
        let target = Target::new(&self.asks, place.clone());
        if place_changed || self.feeds.at(&place).is_none_or(|feed| feed.mods.is_none()) {
            target.watch_plain(Read::Mods);
        }
        if self.rails.page == sikemux_view::prefs::TabRailPage::Terminals {
            self.read_ssh_hosts();
        }
        self.git.repos_behind = false;
        match &path {
            Some(path) => {
                let restored = self.feeds.restore_project(&place, path);
                if !restored {
                    self.feeds.at_mut(&place).clear_project();
                }
                let of_project = || ProjectParams {
                    project: path.clone(),
                };
                target.watch::<call::Tasks>(Read::Tasks, of_project());
                crate::task_list::watch(&target, path);
                crate::batons::watch(&target, path);
                self.read_org_asks(cx);
                target.watch_plain(Read::Runs);
                target.watch::<call::ProjectConfig>(Read::ProjectConfig, of_project());
                target.watch_folder::<git_call::ProjectRepo>(
                    Read::GitProjectRepo,
                    git_call::ProjectRepo {
                        project: path.clone(),
                    },
                    path.clone(),
                );
                if restored {
                    if let Some(repo) = self.git_repo() {
                        target.watch_folder::<git_call::Status>(
                            Read::GitStatus,
                            git_call::Status { repo: repo.clone() },
                            repo,
                        );
                    }
                }
            }
            None => {
                for read in [
                    Read::Tasks,
                    Read::TaskList,
                    Read::Batons,
                    Read::Runs,
                    Read::ProjectConfig,
                    Read::GitProjectRepo,
                    Read::GitStatus,
                ] {
                    target.unwatch(read);
                }
                self.feeds.at_mut(&place).clear_project();
            }
        }
        self.watched.project = path;
        self.watched.place = place;
        self.show_files();
        self.watch_drafts();
    }

    /// Reads the listening ports of the host in front, and of every host with a terminal on a
    /// chat's Desk, which the Terminals page lists wherever the chat is.
    pub(crate) fn watch_ports(&mut self) {
        let front = (self.project().is_some()).then(|| self.place());
        let with_desk_terminals = std::iter::once((Place::This, &self.feeds.this))
            .chain((self.feeds.hosts()).map(|(key, feed)| (Place::Account(key.clone()), feed)))
            .filter(|(place, feed)| {
                self.feeds.reaches(place)
                    && (feed.view.as_deref())
                        .is_some_and(|view| !view.layout.desk_terminals.is_empty())
            })
            .map(|(place, _)| place);
        let mut wanted: Vec<Place> = front.into_iter().collect();
        for place in with_desk_terminals {
            if !wanted.contains(&place) {
                wanted.push(place);
            }
        }
        for place in &wanted {
            if !self.watched.ports.contains(place) {
                Target::new(&self.asks, place.clone())
                    .watch::<call::Ports>(Read::Ports, PortsParams { project: None });
            }
        }
        for place in std::mem::take(&mut self.watched.ports) {
            if !wanted.contains(&place) {
                Target::new(&self.asks, place.clone()).unwatch(Read::Ports);
                self.feeds.at_mut(&place).ports.clear();
            }
        }
        self.watched.ports = wanted;
    }

    /// Stops the core the window watched for the project in front, as `place` takes over, and
    /// starts on what an account host in front is watched for.
    fn leave_place(&mut self, place: &Place) {
        let left = Target::new(&self.asks, self.watched.place.clone());
        for read in Read::OF_THE_PROJECT_IN_FRONT {
            left.unwatch(read);
        }
        self.feeds.at_mut(&self.watched.place).leave();
        if self.watched.place != Place::This {
            for read in Read::OF_THE_HOST_IN_FRONT {
                left.unwatch(read);
            }
        }
        match place {
            Place::Account(host) => {
                self.feeds.set_front(Some(host.clone()));
                let target = Target::new(&self.asks, place.clone());
                target.watch_plain(Read::Trust);
                target.watch_plain(Read::Questions);
                target.watch_plain(Read::VaultRequests);
                target.watch_plain(Read::VaultApprovals);
                target.watch_plain(Read::BugReports);
                target.watch_plain(Read::Skills);
            }
            Place::This => self.feeds.set_front(None),
        }
    }

    /// Keeps the core answering the drafts on show: the commit message of the project in
    /// front, and every open chat's.
    pub(crate) fn watch_drafts(&self) {
        let keys = |elsewhere: bool| -> Vec<String> {
            let mut watched: Vec<String> = (self.chats.open.iter())
                .filter(|(_, chat)| {
                    chat.composer.is_some() && crate::chat::draft::is_elsewhere(chat) == elsewhere
                })
                .map(|(agent, _)| agent.as_str())
                .map(sikemux_view::chat::chat_draft_key)
                .collect();
            if !elsewhere {
                for owner in self.chats.replies.keys() {
                    if let Some(crate::calls::reply::About::Page { id, .. }) =
                        crate::calls::reply::About::of(owner)
                    {
                        let key = sikemux_view::chat::page_draft_key(id);
                        if !watched.contains(&key) {
                            watched.push(key);
                        }
                    }
                }
            }
            watched
        };
        let of_keys = |keys: Vec<String>| Some(DraftsParams { keys: Some(keys) });
        Target::here(&self.asks).watch::<call::Drafts>(Read::Drafts, of_keys(keys(false)));
        let there = keys(true);
        let place = self.place();
        if place != Place::This {
            let target = Target::new(&self.asks, place);
            match there.is_empty() {
                true => target.unwatch(Read::Drafts),
                false => target.watch::<call::Drafts>(Read::Drafts, of_keys(there)),
            }
        }
    }

    /// Asks for the account's picture and org logos when this window does not hold them yet.
    pub(crate) fn watch_picture(&mut self, cx: &mut Context<Self>) {
        let view = self.this_view();
        let account = view.and_then(|view| view.account.as_deref());
        let hash = account.and_then(|account| account.picture_hash.clone());
        let orgs = crate::servers::orgs(self);
        let project_logos: Vec<(String, String)> = view
            .map(|view| {
                view.workspace
                    .projects
                    .iter()
                    .filter_map(|project| {
                        let link = project.org_project.as_ref()?;
                        let logo = link.org_logo.as_ref()?;
                        Some((link.org_id.clone(), logo.clone()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let fetch = cx
            .default_global::<crate::picture::OrgLogos>()
            .follow_with_links(&orgs, &project_logos);
        self.picture.follow(hash, &self.asks);
        for logo in fetch {
            let asked = Target::here(&self.asks)
                .request_typed::<call::OrgLogo>(OrgLogoParams { logo: logo.clone() });
            cx.spawn(async move |this, cx| {
                let fetched = asked.await.ok().flatten();
                let decoded = match fetched {
                    Some(picture) => Some(
                        cx.background_executor()
                            .spawn(async move {
                                crate::picture::decode(&picture.mime, &picture.data)
                                    .map(crate::picture::OrgLogo::new)
                            })
                            .await,
                    ),
                    None => None,
                };
                let _ = this.update(cx, |bench, cx| {
                    let logos = cx.default_global::<crate::picture::OrgLogos>();
                    match decoded {
                        Some(read) => {
                            if logos.finish(&logo, read) {
                                bench
                                    .parts
                                    .redraw_set(PartSet::SIDE | PartSet::STAGE | PartSet::OVER, cx);
                            }
                        }
                        None => {
                            let _ = logos.retry_later(&logo);
                        }
                    }
                });
            })
            .detach();
        }
    }
}
