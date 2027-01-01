//! Workbench desk lifecycle, layout, item switching, and core synchronization.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{
    App, AppContext, Context, Entity, Focusable, Keystroke, Subscription, Task, Window,
};
use gpui_native_view::NativeSurface;
use sikemux_browser::BrowserManager;
use sikemux_calls::call;
use sikemux_calls::layout::{DeskModParams, DeskTerminalParams, OpenDeskTerminalParams};
use sikemux_view::device::DeviceView;
use sikemux_view::layout::PaneKind;
use sikemux_view::runs::RunStatus;
use sikemux_view::turn::TurnPhase;
use sikemux_wire::protocol::{AgentStatus, SessionId};

use super::dialog;
use super::downloads::downloaded;
use super::engine::DeskPage;
use super::render::{idle_blank, shown_address, view_of};
use super::{
    listen, BlindFillBadge, DeskEars, DeskItem, DeskKind, Desks, Heard, Page, PlacedAgent,
    WantedMod, BLIND_FILL_BADGE_TTL, DESKS_SETTLE, DESK_WANTED_FOR, SIM_TAB,
};
use crate::agents::rows::AgentRow;
use crate::core::Target;
use crate::hosts::Place;
use crate::keyboard::TakesKeys;
use crate::toast;
use crate::workbench::{PartSet, Strip, Workbench};

impl Workbench {
    /// The desks changed, so the core hears what they hold once they settle.
    pub(crate) fn desks_moved(&mut self, cx: &mut Context<Self>) {
        self.open_pages_moved(cx);
        if self.desk_news.telling.is_some() {
            return;
        }
        self.desk_news.telling = Some(cx.spawn(async move |bench, cx| {
            cx.background_executor().timer(DESKS_SETTLE).await;
            let _ = bench.update(cx, |bench, cx| {
                bench.desk_news.telling = None;
                bench.tell_desks(cx);
            });
        }));
    }

    fn tell_desks(&mut self, cx: &App) {
        let mut params = sikemux_view::goals::DesksParams {
            desks: self.desks.read(cx).held(self.sims.read(cx)),
        };
        let opened = self.opened_task.as_ref().filter(|ask| ask.narrowed);
        if let Some(opened) = opened {
            if let Some(desk) = params.desks.get_mut(&opened.agent) {
                desk.ask = Some(opened.id);
            }
        }
        if self.desk_news.sent.as_ref() == Some(&params) {
            return;
        }
        self.desk_news.sent = Some(params.clone());
        let told = crate::core::Target::here(&self.asks)
            .request_typed::<sikemux_calls::call::SetDesks>(params);
        cx.foreground_executor()
            .spawn(async move {
                let _ = told.await;
            })
            .detach();
    }

    pub(super) fn hear(&mut self, heard: Heard, window: &mut Window, cx: &mut Context<Self>) {
        match heard {
            Heard::Tabs => {
                self.read_strips(cx);
                self.desks.read(cx).rearm_snips();
                self.show_pins(cx);
                self.sync_page_find(cx);
                self.follow_login_sites(cx);
            }
            Heard::LoginOffer { tab, offer } => self.login_offer_changed(tab, offer, window, cx),
            Heard::Pinned(agent, tab, pin) => self.pinned(&agent, tab, pin, cx),
            Heard::DraftPinned(agent, tab, pin) => self.draft_pinned(&agent, tab, pin, cx),
            Heard::ElementPicked(agent, tab, element) => {
                self.element_picked(&agent, tab, element, window, cx)
            }
            Heard::PinAnswered(answer) => self.pin_answered(answer, cx),
            Heard::Snipped(agent, tab, snip) => self.snipped(&agent, &tab, snip, window, cx),
            Heard::SnipEnded(agent) => self.snip_ended(&agent, cx),
            Heard::Downloaded(download) => {
                #[cfg(feature = "drive")]
                crate::drive::trace(format_args!(
                    "download {:?} {}",
                    download.state, download.path
                ));
                let visible = (self.desks.read(cx).engine.as_ref())
                    .is_some_and(|engine| engine.shown(&download.agent_id, &download.tab_id));
                if visible {
                    self.notify(downloaded(&download), cx);
                }
            }
            Heard::Shortcut(shortcut) if shortcut.code == "Escape" => {
                self.tuck_login(&shortcut.tab_id, window, cx)
            }
            Heard::Shortcut(shortcut) => {
                let primary = if cfg!(target_os = "macos") {
                    "Meta"
                } else {
                    "Ctrl"
                };
                let shift = if shortcut.shift { "Shift+" } else { "" };
                let keys = crate::keymap::keystroke(&format!("{primary}+{shift}{}", shortcut.code));
                if let Some(keystroke) = keys
                    .and_then(|keys| Keystroke::parse_with_os(&keys, cx.platform_info().os).ok())
                {
                    let current_wid = window.window_handle().window_id();
                    let target_ptr = shortcut.window_ptr;
                    let owner_key = self
                        .desks
                        .read(cx)
                        .engine
                        .as_ref()
                        .and_then(|engine| engine.owner_window(&shortcut.agent_id));
                    let handles = self.store.read(cx).windows.all_handles();
                    let mut target = None;
                    if let Some(ptr) = target_ptr {
                        for (wid, handle) in &handles {
                            if *wid == current_wid {
                                if super::window_pointer(window) == Some(ptr) {
                                    target = Some((*wid, *handle));
                                    break;
                                }
                            } else if let Ok(true) =
                                handle.update(cx, |_, w, _| super::window_pointer(w) == Some(ptr))
                            {
                                target = Some((*wid, *handle));
                                break;
                            }
                        }
                    }
                    if target.is_none() {
                        if let Some(key) = owner_key {
                            target = handles.iter().find(|(wid, _)| wid.as_u64() == key).copied();
                        }
                    }
                    if target.is_none() {
                        target = self
                            .store
                            .read(cx)
                            .windows
                            .focused_or_primary()
                            .map(|(wid, handle, _)| (wid, handle));
                    }
                    let (target_wid, target_handle) =
                        target.unwrap_or((current_wid, window.window_handle()));
                    if target_wid == current_wid {
                        let page = self.desks.read(cx).page(current_wid, &shortcut.agent_id);
                        if let Some(focus) = page.map(|page| page.focus.clone()) {
                            focus.focus(window, cx);
                        }
                        window.defer(cx, move |window, cx| {
                            window.dispatch_keystroke(keystroke, cx);
                        });
                    } else {
                        let desks = self.desks.clone();
                        let agent_id = shortcut.agent_id.clone();
                        cx.defer(move |cx| {
                            let focus = desks
                                .read(cx)
                                .page(target_wid, &agent_id)
                                .map(|page| page.focus.clone());
                            let _ = target_handle.update(cx, |_, window, cx| {
                                if let Some(focus) = focus {
                                    focus.focus(window, cx);
                                }
                                window.dispatch_keystroke(keystroke, cx);
                            });
                        });
                    }
                }
            }
            Heard::Acting(agent) => {
                self.read_strips(cx);
                self.show_pages(&agent, cx);
                if !self.desk_in_sight(&agent) {
                    if let Some(engine) = self.desks.read(cx).engine.clone() {
                        let _ = engine.set_bounds_in(
                            &agent,
                            window.window_handle().window_id().as_u64(),
                            None,
                            None,
                        );
                    }
                }
            }
            Heard::ArtifactShown {
                agent,
                turn_to_pages,
            } => {
                if turn_to_pages {
                    self.desks.update(cx, |desks, cx| {
                        desks.turn_to_pages(&agent, cx);
                    });
                }
                self.ensure_desk_open(&agent, cx);
            }
            Heard::BlindFill {
                agent,
                domain,
                label,
                upload,
            } => {
                let host = if domain.is_empty() {
                    t!("this page").to_owned()
                } else {
                    domain.clone()
                };
                let msg = match (upload, self.agent_handle(&agent)) {
                    (true, Some(who)) => t!(
                        "Blind-uploaded {label} to {host} · hidden from @{who}",
                        label = label,
                        host = host,
                        who = who
                    ),
                    (true, None) => t!(
                        "Blind-uploaded {label} to {host} · hidden from the agent",
                        label = label,
                        host = host
                    ),
                    (false, Some(who)) => t!(
                        "Blind-filled {label} on {host} · hidden from @{who}",
                        label = label,
                        host = host,
                        who = who
                    ),
                    (false, None) => t!(
                        "Blind-filled {label} on {host} · hidden from the agent",
                        label = label,
                        host = host
                    ),
                };
                self.notify(toast::success(msg), cx);
                let now = Instant::now();
                let expiring_agent = agent.clone();
                self.desks.update(cx, |desks, cx| {
                    desks.blind_fills.insert(
                        agent,
                        BlindFillBadge {
                            domain,
                            label,
                            upload,
                            at: now,
                        },
                    );
                    cx.notify();
                });
                self.parts.redraw_stage(cx);
                cx.spawn(async move |bench, cx| {
                    cx.background_executor().timer(BLIND_FILL_BADGE_TTL).await;
                    let _ = bench.update(cx, |bench, cx| {
                        let removed = bench.desks.update(cx, |desks, cx| {
                            if desks
                                .blind_fills
                                .get(&expiring_agent)
                                .is_some_and(|badge| badge.at == now)
                            {
                                desks.blind_fills.remove(&expiring_agent);
                                cx.notify();
                                true
                            } else {
                                false
                            }
                        });
                        if removed {
                            bench.parts.redraw_stage(cx);
                        }
                    });
                })
                .detach();
            }
            Heard::TakeoverTabClosed {
                owner_agent_id,
                tab_id,
            } => {
                let told = crate::core::Target::here(&self.asks)
                    .request_typed::<call::TakeoverTabClosed>(
                        sikemux_calls::questions::TakeoverTabClosedParams {
                            agent_id: owner_agent_id,
                            tab_id,
                        },
                    );
                cx.foreground_executor()
                    .spawn(async move {
                        let _ = told.await;
                    })
                    .detach();
            }
            Heard::DroppedFiles { agent, paths } => {
                self.open_dropped_files_on_desk(&agent, paths, cx);
            }
            Heard::Quoted { agent, tab, words } => {
                self.quote_on_page(&agent, &tab, &words, window, cx)
            }
        }
    }

    /// Closes the pages and lets go of the device of each agent that left the view, and lets go
    /// of the device of each agent that went to sleep or ended its turn, so another agent can
    /// take it up.
    pub(crate) fn forget_departed(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.this_view() else {
            return;
        };
        let agents = &view.workspace.agents;
        let present: HashSet<String> = (self.views())
            .flat_map(|(_, view)| &view.workspace.agents)
            .map(|agent| agent.id.clone())
            .collect();
        let hosts: HashSet<String> = (self.views())
            .filter_map(|(place, _)| match place {
                crate::hosts::Place::Account(host) => Some(host),
                crate::hosts::Place::This => None,
            })
            .collect();
        let working: HashSet<String> = (view.inbox.agents.iter())
            .filter(|row| matches!(row.status, AgentStatus::Working | AgentStatus::Blocked))
            .map(|row| row.agent_id.clone())
            .collect();
        let sim_active = sim_active_agents(&view.inbox);
        let asleep: Vec<String> = agents
            .iter()
            .filter(|agent| {
                agent.asleep
                    && !sim_active.contains(&agent.id)
                    && self.sims.read(cx).attached_by(&agent.id)
            })
            .map(|agent| agent.id.clone())
            .collect();
        let place = self.place();
        let (departed, sim_ended) = self.desks.update(cx, |desks, cx| {
            desks.stop_awaiting(|host| hosts.contains(host));
            for agent in present.difference(&desks.present) {
                desks.known.entry(agent.clone()).or_default();
            }
            let departed: Vec<String> = desks.present.difference(&present).cloned().collect();
            let ended: Vec<String> = (desks.working.difference(&working))
                .filter(|agent| present.contains(*agent))
                .cloned()
                .collect();
            let sim_ended: Vec<String> = (desks.sim_active.difference(&sim_active))
                .filter(|agent| present.contains(*agent))
                .cloned()
                .collect();
            for agent in &ended {
                if let Some(engine) = &desks.engine {
                    let called: Vec<String> = (self.calls_held(&place, agent, cx))
                        .filter_map(|call| call.link.as_ref().map(|link| link.url.clone()))
                        .collect();
                    engine.end_turn(agent, &called);
                }
                desks.clear_finished_runs(agent, cx);
            }
            desks.working = working;
            desks.sim_active = sim_active;
            desks.present = present;
            for agent in &departed {
                if let Some(engine) = &desks.engine {
                    let _ = engine.close_agent(agent);
                }
                desks.forget(agent);
            }
            if !departed.is_empty() {
                cx.notify();
            }
            (departed, sim_ended)
        });
        if !departed.is_empty() {
            crate::chat::team_thread::release(self, cx);
        }
        for agent in &departed {
            self.sims.update(cx, |sims, _| sims.let_go_device(agent));
            self.desktop.evict_agent(agent);
        }
        for agent in &asleep {
            self.sims.update(cx, |sims, _| sims.sleep_agent(agent));
        }
        for agent in &sim_ended {
            self.sims.update(cx, |sims, _| sims.turn_ended(agent));
        }
    }

    /// Reads every agent's tabs again, bringing out the desk of an agent that opened one and
    /// shutting the desk of one whose last tab closed.
    pub(crate) fn read_strips(&mut self, cx: &mut Context<Self>) {
        let Some(engine) = self.desks.read(cx).engine.clone() else {
            return;
        };
        let agents: Vec<String> = (self.views())
            .flat_map(|(_, view)| &view.workspace.agents)
            .map(|agent| agent.id.clone())
            .collect();
        let files = self.desks.read(cx).page_files.clone();
        let audible_before = self.desks.read(cx).audible_desks();
        let mut any_changed = false;
        let mut flush_desks = false;
        let mut projections_changed = false;
        let mut next_borrowed: HashMap<String, String> = HashMap::new();
        let mut emptied_desks: Vec<String> = Vec::new();
        for agent in &agents {
            let projected_now = engine.projected_tabs_for_desk(agent);
            for item in &projected_now {
                next_borrowed.insert(item.tab.id.clone(), agent.clone());
            }
            let prev_had_projected = self
                .desks
                .read(cx)
                .projected
                .get(agent)
                .is_some_and(|tabs| !tabs.is_empty());
            let projected_changed = self
                .desks
                .read(cx)
                .projected
                .get(agent)
                .map_or(&[][..], Vec::as_slice)
                != projected_now.as_slice();
            if projected_changed {
                let now_empty = projected_now.is_empty();
                self.desks.update(cx, |desks, _| {
                    desks.take_projected(agent, projected_now);
                });
                any_changed = true;
                projections_changed = true;
                if prev_had_projected && now_empty && !self.desks.read(cx).has_tabs(agent) {
                    emptied_desks.push(agent.clone());
                }
            }
        }
        if self.desks.read(cx).borrowed_to != next_borrowed {
            self.desks.update(cx, |desks, _| {
                desks.borrowed_to = next_borrowed;
                desks.strips_revision = desks.strips_revision.wrapping_add(1);
            });
            any_changed = true;
            projections_changed = true;
        }
        for agent in agents {
            let Ok(strip) = engine.snapshot(&agent) else {
                continue;
            };
            let unchanged = {
                let desks = self.desks.read(cx);
                desks.known.contains_key(&agent)
                    && desks.strips.get(&agent).is_some_and(|old| **old == strip)
            };
            if unchanged {
                continue;
            }
            let now: HashSet<String> = strip.tabs.iter().map(|tab| tab.id.clone()).collect();
            let before = self.desks.update(cx, |desks, _| {
                desks.known.insert(agent.clone(), now.clone())
            });
            let closed = before
                .as_ref()
                .is_some_and(|before| before.iter().any(|id| !now.contains(id)));
            let live = |strip: &sikemux_browser::BrowserSnapshot| {
                strip.tabs.iter().any(|tab| !idle_blank(tab))
            };
            let live_changed = (self.desks.read(cx).strips.get(&agent))
                .is_some_and(|old| live(old))
                != live(&strip);
            let agent_in_front = self
                .tab()
                .is_some_and(|tab| view_of(&tab.pane, PaneKind::Agent, &agent).is_some());
            let opened = (before.as_ref()).is_some_and(|before| {
                (strip.tabs.iter())
                    .filter(|tab| !before.contains(&tab.id))
                    .any(|tab| !tab.background || !agent_in_front)
            });
            let emptied = now.is_empty() && before.is_some_and(|before| !before.is_empty());
            if closed {
                let sweep = files.clone();
                cx.background_executor()
                    .spawn(async move { sweep.sweep_unused() })
                    .detach();
            }
            if opened {
                self.ensure_desk_open(&agent, cx);
            }
            self.desks.update(cx, |desks, _| {
                desks.take_strip(&agent, strip);
            });
            any_changed = true;
            if live_changed {
                flush_desks = true;
            }
            if emptied {
                emptied_desks.push(agent.clone());
            }
            self.take_pictures(&agent, cx);
        }
        for agent in emptied_desks {
            self.shut_empty_desk(&agent, cx);
        }
        if any_changed {
            self.desks.update(cx, |desks, cx| {
                if projections_changed {
                    desks.redraw_call_pages(cx);
                } else {
                    desks.redraw_page_feet(cx);
                }
                cx.notify();
            });
            if projections_changed {
                self.calls.update(cx, |_, cx| cx.notify());
                self.parts.redraw_stage(cx);
            }
            if flush_desks {
                self.tell_desks(cx);
            }
            if self.desks.read(cx).audible_desks() != audible_before {
                self.redraw(PartSet::BAR | PartSet::SIDE | PartSet::AGENTS, cx);
            }
        }
    }

    /// Shuts the agent's desk once nothing is left on it, so no empty desk stays open.
    pub(super) fn shut_empty_desk(&mut self, agent: &str, cx: &mut Context<Self>) {
        let empty = !matches!(
            self.desk_kind(agent, cx),
            DeskKind::Simulator | DeskKind::Calls | DeskKind::Tasks
        ) && self
            .desks
            .read(cx)
            .items
            .get(agent)
            .is_none_or(Vec::is_empty)
            && !self.desks.read(cx).holds_simulator(agent)
            && !self.desks.read(cx).opening_artifacts.contains_key(agent)
            && !self.desks.read(cx).has_tabs(agent);
        if !empty {
            return;
        }
        if self.work_beside(agent, cx) {
            return self.show_tasks(agent, cx);
        }
        let Some((core, view)) = self.home_of(agent) else {
            return;
        };
        if let Some((strip, tab, desk)) = desk_place_in(view, agent) {
            if !self.panes.shutting(&desk) {
                self.shut_desk(core, strip, tab, desk, cx);
            }
        }
    }

    /// The host whose strips hold the agent, this one or the one in front, and its view.
    fn home_of(&self, agent: &str) -> Option<(Target, &DeviceView)> {
        let holds = |(_, view): &(_, &DeviceView)| agent_place_in(view, agent).is_some();
        let held = self.reached_views().find(holds);
        match held {
            Some((place, view)) => Some((Target::new(&self.asks, place), view)),
            None => Some((self.target(), self.shown()?)),
        }
    }

    /// The project tab holding the agent, its strip and its view there, wherever it is.
    pub(crate) fn agent_place(&self, agent: &str) -> Option<(Strip, String, String)> {
        agent_place_in(self.home_of(agent)?.1, agent)
    }

    /// Whether the agent's desk is in the tab in front, or about to be, as `show_pages` brings
    /// it out beside the agent there. The engine holds a new tab back until it knows.
    pub(super) fn desk_in_sight(&self, agent: &str) -> bool {
        self.tab().is_some_and(|tab| {
            let desk = view_of(&tab.pane, PaneKind::Desk, agent);
            let hidden_by_zoom = self
                .panes
                .zoomed
                .as_deref()
                .is_some_and(|zoomed| desk.as_deref() != Some(zoomed));
            !hidden_by_zoom
                && (desk.is_some()
                    || (!self.desk_open_anywhere(agent)
                        && view_of(&tab.pane, PaneKind::Agent, agent).is_some()))
        })
    }

    /// Whether the agent's desk is out in the tab in front.
    pub(crate) fn desk_in_front(&self, agent: &str) -> bool {
        (self.tab()).is_some_and(|tab| view_of(&tab.pane, PaneKind::Desk, agent).is_some())
    }

    pub(crate) fn desk_open_anywhere(&self, agent: &str) -> bool {
        (self.home_of(agent)).is_some_and(|(_, view)| desk_place_in(view, agent).is_some())
    }

    pub(crate) fn agent_in_front(&self, agent: &str) -> bool {
        self.tab()
            .is_some_and(|tab| view_of(&tab.pane, PaneKind::Agent, agent).is_some())
    }

    pub(crate) fn ensure_desk_open(&self, agent: &str, cx: &mut Context<Self>) {
        if let Some((_, view)) = self.home_of(agent) {
            if let Some((_, _, desk)) = desk_place_in(view, agent) {
                if self.panes.shutting(&desk) {
                    self.panes.slide_view(&desk, true);
                    self.parts.redraw_stage(cx);
                }
                return;
            }
        }
        self.reveal_desk(agent);
    }

    pub(super) fn reveal_desk(&self, agent: &str) {
        let Some((core, view)) = self.home_of(agent) else {
            return;
        };
        if let Some((strip, tab, view)) = agent_place_in(view, agent) {
            self.split_desk(&core, &strip, &tab, &view, agent, true);
        }
    }

    /// Opens the mod `id` on the agent's desk, in front of what is there when `front`, bringing
    /// the desk out if it is closed.
    pub(crate) fn open_mod_on(
        &mut self,
        agent: &str,
        id: &str,
        front: bool,
        cx: &mut Context<Self>,
    ) {
        let Some((core, view)) = self.home_of(agent) else {
            return;
        };
        let item = DeskItem::Mod(id.to_owned());
        let listed =
            (view.layout.mods.get(agent)).is_some_and(|mods| mods.iter().any(|it| it == id));
        if listed && self.desks.read(cx).holds(agent, &item) {
            return self.put_out_mod(agent, item, front, cx);
        }
        core.call_typed::<call::OpenDeskMod>(DeskModParams {
            agent: agent.to_owned(),
            id: id.to_owned(),
        });
        self.desks.update(cx, |desks, _| {
            desks.mod_wanted = Some(WantedMod {
                agent: agent.to_owned(),
                id: id.to_owned(),
                front,
            })
        });
    }

    fn put_out_mod(&mut self, agent: &str, item: DeskItem, front: bool, cx: &mut Context<Self>) {
        self.desks
            .update(cx, |desks, cx| desks.put(agent, item, front, cx));
        self.ensure_desk_open(agent, cx);
        self.parts.redraw_stage(cx);
        self.parts.redraw(&self.parts.agents, cx);
    }

    /// Puts on the desks of the host at `place` the mods its core lists on each, and takes off
    /// those it no longer does.
    pub(crate) fn keep_desk_mods(&mut self, place: &crate::hosts::Place, cx: &mut Context<Self>) {
        let Some(view) = self.view_at(place) else {
            return;
        };
        let listed = &view.layout.mods;
        let desks = self.desks.read(cx);
        let mut came: Vec<(String, DeskItem)> = Vec::new();
        let mut gone: Vec<(String, DeskItem)> = Vec::new();
        for (agent, mods) in listed {
            let items = mods.iter().map(|id| DeskItem::Mod(id.clone()));
            came.extend(
                items
                    .filter(|item| !desks.holds(agent, item))
                    .map(|item| (agent.clone(), item)),
            );
        }
        for agent in desks.items.keys() {
            let listed = listed.get(agent).map_or(&[][..], Vec::as_slice);
            let gone_here = (desks.mods_on(agent))
                .filter(|id| !listed.iter().any(|it| it == id))
                .map(|id| (agent.clone(), DeskItem::Mod(id.to_owned())));
            let lives_here = agent_place_in(view, agent).is_some();
            gone.extend(gone_here.filter(|_| lives_here));
        }
        let wanted = (desks.mod_wanted.as_ref()).is_some_and(|wanted| {
            (listed.get(&wanted.agent)).is_some_and(|mods| mods.contains(&wanted.id))
        });
        if came.is_empty() && gone.is_empty() && !wanted {
            return;
        }
        let wanted = self.desks.update(cx, |desks, cx| {
            for (agent, item) in came {
                desks.put(&agent, item, false, cx);
            }
            for (agent, item) in &gone {
                desks.take_off(agent, item, cx);
            }
            wanted.then(|| desks.mod_wanted.take()).flatten()
        });
        for (agent, _) in gone {
            self.shut_empty_desk(&agent, cx);
        }
        if let Some(WantedMod { agent, id, front }) = wanted {
            self.put_out_mod(&agent, DeskItem::Mod(id), front, cx);
        }
        self.parts.redraw_stage(cx);
        self.parts.redraw(&self.parts.agents, cx);
    }

    /// Puts on the desks of the host at `place` the terminals its core persists on each, and
    /// takes off those it no longer does.
    pub(crate) fn keep_desk_terminals(
        &mut self,
        place: &crate::hosts::Place,
        cx: &mut Context<Self>,
    ) {
        const PENDING_SHELL_TTL: Duration = Duration::from_secs(5);
        let Some(view) = self.view_at(place) else {
            return;
        };
        let listed = &view.layout.desk_terminals;
        let now = Instant::now();
        let desks = self.desks.read(cx);
        let mut came: Vec<(String, u64, String)> = Vec::new();
        let mut settled: Vec<(crate::hosts::Place, u64)> = Vec::new();
        let mut ensure_shells: Vec<(crate::hosts::Place, u64)> = Vec::new();
        for (agent, sessions) in listed {
            for &session in sessions {
                let key = (place.clone(), session);
                if desks.pending_shells.contains_key(&key) {
                    settled.push(key.clone());
                }
                if !desks.shells.contains(&key) {
                    ensure_shells.push(key);
                }
                let probe = DeskItem::Terminal {
                    place: place.clone(),
                    session,
                    title: String::new(),
                };
                if !desks.holds(agent, &probe) {
                    let title = self
                        .session_at(place, session)
                        .map_or_else(|| t!("Terminal").to_owned(), crate::terminal::name_of);
                    came.push((agent.clone(), session, title));
                }
            }
        }
        let mut gone: Vec<(String, DeskItem, u64)> = Vec::new();
        for (agent, items) in &desks.items {
            let active = listed.get(agent).map_or(&[][..], Vec::as_slice);
            for item in items {
                let DeskItem::Terminal {
                    place: held_place,
                    session,
                    ..
                } = item
                else {
                    continue;
                };
                if held_place != place {
                    continue;
                }
                let key = (place.clone(), *session);
                if !desks.shells.contains(&key) {
                    continue;
                }
                if active.contains(session) {
                    continue;
                }
                let still_pending = desks
                    .pending_shells
                    .get(&key)
                    .is_some_and(|since| now.saturating_duration_since(*since) < PENDING_SHELL_TTL);
                if !still_pending {
                    gone.push((agent.clone(), item.clone(), *session));
                }
            }
        }
        let has_expired = desks
            .pending_shells
            .values()
            .any(|since| now.saturating_duration_since(*since) >= PENDING_SHELL_TTL);
        let has_deferred_restore = desks
            .restored
            .as_ref()
            .is_some_and(|restored| !restored.is_empty());
        if came.is_empty()
            && gone.is_empty()
            && settled.is_empty()
            && ensure_shells.is_empty()
            && !has_expired
        {
            if has_deferred_restore {
                self.parts.redraw_stage(cx);
            }
            return;
        }
        self.desks.update(cx, |desks, cx| {
            for key in settled {
                desks.pending_shells.remove(&key);
            }
            desks
                .pending_shells
                .retain(|_, since| now.saturating_duration_since(*since) < PENDING_SHELL_TTL);
            for key in ensure_shells {
                desks.shells.insert(key);
            }
            for (agent, session, title) in &came {
                desks.shells.insert((place.clone(), *session));
                let show_front = !desks.front.contains_key(agent)
                    && !desks.has_tabs(agent)
                    && desks.kinds.get(agent).copied().unwrap_or_default() == DeskKind::Pages;
                let item = DeskItem::Terminal {
                    place: place.clone(),
                    session: *session,
                    title: title.clone(),
                };
                desks.put(agent, item, show_front, cx);
            }
            for (agent, item, session) in &gone {
                desks.shells.remove(&(place.clone(), *session));
                desks.take_off(agent, item, cx);
            }
        });
        for (agent, _, _) in &gone {
            self.shut_empty_desk(agent, cx);
        }
        if !came.is_empty() || !gone.is_empty() || has_deferred_restore {
            self.parts.redraw_stage(cx);
            self.parts.redraw(&self.parts.agents, cx);
        }
    }

    /// Turns the agent's desk to its simulator, bringing the desk out if it is closed.
    pub(crate) fn show_simulator(&mut self, agent: &str, cx: &mut Context<Self>) {
        self.desks.update(cx, |desks, cx| {
            desks.show_kind(agent, DeskKind::Simulator, cx)
        });
        self.ensure_desk_open(agent, cx);
    }

    /// Takes the simulator tab off the agent's desk, letting its device go.
    pub(super) fn close_simulator(&mut self, agent: &str, cx: &mut Context<Self>) {
        self.sims.update(cx, |sims, _| sims.let_go_device(agent));
        self.desks.update(cx, |desks, cx| {
            desks.sim_tabs.remove(agent);
            desks.left(agent, SIM_TAB);
            if desks.kind_of(agent) == DeskKind::Simulator {
                desks.show_kind(agent, DeskKind::Pages, cx);
            }
        });
        self.shut_empty_desk(agent, cx);
    }

    /// Opens a shell in the agent's checkout on its execution host, on the agent's desk in front.
    pub(crate) fn open_desk_shell(&mut self, agent: &str, cx: &mut Context<Self>) {
        self.take_keys_when_shown(TakesKeys::Terminal, cx);
        let core = self.chat_target(agent);
        let place = core.place().clone();
        let agent = agent.to_owned();
        cx.spawn(async move |bench, cx| {
            let session = match core
                .request_typed::<call::OpenDeskTerminal>(OpenDeskTerminalParams {
                    agent: agent.clone(),
                })
                .await
            {
                Ok(session) => session,
                Err(error) => {
                    let note =
                        toast::error(t!("The terminal did not open: {error}", error = error));
                    let _ = bench.update(cx, |bench, cx| {
                        bench.claims_keys(TakesKeys::Terminal);
                        bench.notify(note, cx)
                    });
                    return;
                }
            };
            let _ = bench.update(cx, |bench, cx| {
                let listed = bench
                    .view_at(&place)
                    .and_then(|view| view.layout.desk_terminals.get(&agent))
                    .is_some_and(|sessions| sessions.contains(&session));
                bench.desks.update(cx, |desks, _| {
                    let key = (place.clone(), session);
                    desks.shells.insert(key.clone());
                    if !listed {
                        desks.pending_shells.insert(key, Instant::now());
                    }
                });
                let title = bench
                    .session_at(&place, session)
                    .map_or_else(|| t!("Terminal").to_owned(), crate::terminal::desk_name_of);
                let item = DeskItem::Terminal {
                    place,
                    session,
                    title,
                };
                bench
                    .desks
                    .update(cx, |desks, cx| desks.put(&agent, item, true, cx));
                bench.bring_out_desk(&agent, cx);
                bench.parts.redraw_stage(cx);
                bench.parts.redraw(&bench.parts.agents, cx);
            });
        })
        .detach();
    }

    /// Brings `agent`'s desk out for what the person just put on it. In a split of two it takes
    /// the other pane's place, as the desk's own button does.
    fn bring_out_desk(&mut self, agent: &str, cx: &mut Context<Self>) {
        let beside = self.tab().and_then(|tab| {
            if view_of(&tab.pane, PaneKind::Desk, agent).is_some() {
                return None;
            }
            let view = view_of(&tab.pane, PaneKind::Agent, agent)?;
            Some((self.pane_beside(&tab.id, &view)?, view))
        });
        match beside {
            Some((other, view)) => self.desk_for_pane(&other, &view, agent, false, cx),
            None => self.ensure_desk_open(agent, cx),
        }
    }

    /// Brings the chat `agent` of the host at `place` to the front, its desk out with the
    /// terminal `session` in front.
    pub(crate) fn open_chat_terminal(
        &mut self,
        agent: &str,
        place: Place,
        session: SessionId,
        cx: &mut Context<Self>,
    ) {
        let title = self
            .session_at(&place, session)
            .map_or_else(|| t!("Terminal").to_owned(), crate::terminal::desk_name_of);
        self.open_agent_at(agent, place.clone(), cx);
        let item = DeskItem::Terminal {
            place,
            session,
            title,
        };
        self.put_on_desk(agent, item, true, cx);
        if self.agent_place(agent).is_none() {
            self.desks.update(cx, |desks, _| {
                desks.desk_wanted = Some((agent.to_owned(), Instant::now()));
            });
        }
        self.parts.redraw_stage(cx);
        self.parts.redraw(&self.parts.agents, cx);
    }

    /// Brings out the desk of a chat that had no tab yet when the person asked for it, once it
    /// has one.
    pub(crate) fn bring_out_wanted_desk(&mut self, cx: &mut Context<Self>) {
        let Some((agent, at)) = self.desks.read(cx).desk_wanted.clone() else {
            return;
        };
        let late = at.elapsed() > DESK_WANTED_FOR;
        if !late && self.agent_place(&agent).is_none() {
            return;
        }
        self.desks.update(cx, |desks, _| desks.desk_wanted = None);
        if !late {
            self.ensure_desk_open(&agent, cx);
        }
    }

    /// Whether `agent`'s desk is out in the tab in front with the terminal `session` of `place`
    /// showing on it.
    pub(crate) fn desk_shows_terminal(
        &self,
        agent: &str,
        place: &Place,
        session: SessionId,
        cx: &App,
    ) -> bool {
        self.stage_elsewhere.is_none()
            && self.desk_in_front(agent)
            && self.desk_kind(agent, cx) == DeskKind::Terminals
            && matches!(
                self.desks.read(cx).front_item(agent),
                Some(DeskItem::Terminal { place: held, session: shown, .. })
                    if held == place && *shown == session
            )
    }

    /// Whether `agent` is a spawned child agent (has a lead/parent), rather than a root agent
    /// the person started (such as @Chief or a top-level chat).
    pub(crate) fn is_child_agent(&self, agent: &str) -> bool {
        if let Some(saved) = self.saved_agent(agent) {
            return saved.lead.is_some();
        }
        self.agent_by_id(agent)
            .is_some_and(|row| !row.chief && row.lead.is_some())
    }

    /// The open root agent above `agent` (walking its lead chain, else its project's chief),
    /// or `agent` itself when it is already a root agent.
    pub(crate) fn root_desk_of(&self, agent: &str) -> Option<String> {
        if !self.is_child_agent(agent) {
            return Some(agent.to_owned());
        }
        let mut seen = HashSet::from([agent.to_owned()]);
        let mut at = agent.to_owned();
        let mut chain = Vec::new();
        while let Some(lead) = self
            .saved_agent(&at)
            .and_then(|saved| saved.lead.clone())
            .or_else(|| {
                self.agent_by_id(&at)
                    .filter(|row| !row.chief)
                    .and_then(|row| row.lead)
            })
        {
            if !seen.insert(lead.clone()) {
                break;
            }
            chain.push(lead.clone());
            at = lead;
        }
        let top = chain
            .into_iter()
            .rev()
            .find(|id| !self.is_child_agent(id) && self.agent_by_id(id).is_some());
        top.or_else(|| {
            let project = self.agent_by_id(agent)?.project;
            let chief = (self.projects().iter())
                .find(|p| p.id == project)
                .and_then(|p| p.chief.clone())?;
            self.agent_by_id(&chief).map(|_| chief)
        })
    }

    /// Turns the agent's desk to the full list of calls its chat lists, leaving any single
    /// call left open there, and brings the desk out if it is closed.
    pub(crate) fn show_calls(&mut self, agent: &str, cx: &mut Context<Self>) {
        if let Some(page) = self.desks.read(cx).call_pages.get(agent).cloned() {
            page.update(cx, |page, cx| page.back_to_list(cx));
        }
        self.show_desk_kind(agent, DeskKind::Calls, cx);
    }

    /// Turns the agent's desk to the tasks of its project, bringing the desk out if it is closed.
    pub(crate) fn show_tasks(&mut self, agent: &str, cx: &mut Context<Self>) {
        self.show_desk_kind(agent, DeskKind::Tasks, cx);
    }

    /// Whether Work is in sight: on the desk of the chat in front, or in that chat's place.
    pub(crate) fn work_in_front(&self, cx: &App) -> bool {
        self.screen().is_none()
            && self.front_agent().is_some_and(|(_, _, agent)| {
                let on_desk = self.stored_desk_kind(&agent, cx) == DeskKind::Tasks
                    && (self.home_of(&agent))
                        .and_then(|(_, view)| desk_place_in(view, &agent))
                        .is_some_and(|(_, _, desk)| !self.panes.shutting(&desk));
                on_desk || self.work_beside(&agent, cx)
            })
    }

    pub(super) fn show_desk_kind(&mut self, agent: &str, kind: DeskKind, cx: &mut Context<Self>) {
        if self.is_child_agent(agent) && matches!(kind, DeskKind::Calls | DeskKind::Tasks) {
            return;
        }
        self.desks
            .update(cx, |desks, cx| desks.show_kind(agent, kind, cx));
        self.ensure_desk_open(agent, cx);
        if kind == DeskKind::Tasks {
            self.work_is_back(agent, cx);
        }
    }

    /// What mode the desk is switched to: its simulator, calls or tasks, else pages (its tabs).
    /// Child agents never show calls or tasks on their own desk.
    pub(crate) fn stored_desk_kind(&self, agent: &str, cx: &App) -> DeskKind {
        let kind = self
            .desks
            .read(cx)
            .kinds
            .get(agent)
            .copied()
            .unwrap_or_default();
        if self.is_child_agent(agent) && matches!(kind, DeskKind::Calls | DeskKind::Tasks) {
            DeskKind::Pages
        } else {
            kind
        }
    }

    /// What the desk shows now: its simulator or its calls, else whatever is in front of its
    /// pages.
    pub(crate) fn desk_kind(&self, agent: &str, cx: &App) -> DeskKind {
        match self.stored_desk_kind(agent, cx) {
            kind @ (DeskKind::Simulator | DeskKind::Calls | DeskKind::Tasks) => kind,
            _ => self
                .desks
                .read(cx)
                .front_item(agent)
                .map_or(DeskKind::Pages, DeskItem::kind),
        }
    }

    /// Opens `path` on the agent's desk in front of its pages, its cursor at `line` and `column`
    /// counted from one, bringing the desk out if it is closed.
    pub(crate) fn open_file_on_desk(
        &mut self,
        agent: &str,
        path: PathBuf,
        line: Option<u32>,
        column: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        if let Some(line) = line {
            let at = crate::editor::OpenAt {
                path: path.clone(),
                line: line.saturating_sub(1),
                column: column.map(|column| column.saturating_sub(1)),
            };
            self.editors.update(cx, |editors, _| editors.reveal(at));
        }
        self.put_on_desk(agent, DeskItem::File(path), true, cx);
    }

    /// Opens the picture at `path` on the agent's desk under `title`, as an ask calls it.
    pub(crate) fn open_picture_on_desk(
        &mut self,
        agent: &str,
        path: PathBuf,
        title: &str,
        cx: &mut Context<Self>,
    ) {
        if !title.trim().is_empty() {
            self.desks.update(cx, |desks, _| {
                desks.titles.insert(path.clone(), title.to_owned());
            });
        }
        self.put_on_desk(agent, DeskItem::File(path), true, cx);
    }

    /// Opens local files dropped onto `agent`'s desk, skipping plain folders and focusing the
    /// last opened file.
    pub(crate) fn open_dropped_files_on_desk(
        &mut self,
        agent: &str,
        paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let mut files = Vec::new();
        let mut skipped_folders = 0usize;
        for path in paths {
            if is_plain_folder(&path) {
                skipped_folders += 1;
                continue;
            }
            files.push(path);
        }
        let Some(last) = files.pop() else {
            if skipped_folders > 0 {
                self.notify(toast::info(t!("Drop a file to open it on the desk")), cx);
            }
            return;
        };
        for path in files {
            self.put_on_desk(agent, DeskItem::File(path), false, cx);
        }
        self.take_keys_when_shown(crate::keyboard::TakesKeys::File(last.clone()), cx);
        self.open_file_on_desk(agent, last, None, None, cx);
        self.parts.redraw_stage(cx);
    }

    /// Puts `item` on the agent's desk once, in front when `front`, bringing the desk out then.
    pub(crate) fn put_on_desk(
        &mut self,
        agent: &str,
        item: DeskItem,
        front: bool,
        cx: &mut Context<Self>,
    ) {
        self.desks
            .update(cx, |desks, cx| desks.put(agent, item, front, cx));
        if front {
            self.ensure_desk_open(agent, cx);
        }
    }

    /// Takes an item off the agent's desk, asking first when that loses a file's unsaved edits.
    pub(crate) fn close_desk_item(&mut self, agent: &str, item: DeskItem, cx: &mut Context<Self>) {
        let closing = match &item {
            DeskItem::File(path) => vec![crate::editor::FileKey::new(self.place(), path)],
            DeskItem::Terminal { .. } | DeskItem::TeamThread(_) => Vec::new(),
            DeskItem::Mod(id) => {
                if let Some((core, _)) = self.home_of(agent) {
                    core.call_typed::<call::CloseDeskMod>(DeskModParams {
                        agent: agent.to_owned(),
                        id: id.clone(),
                    });
                }
                return;
            }
        };
        let agent = agent.to_owned();
        crate::editor::close_unsaved(
            self,
            closing,
            move |bench, cx| {
                let shell = bench.desks.update(cx, |desks, cx| {
                    desks.take_off(&agent, &item, cx);
                    match &item {
                        DeskItem::Terminal { place, session, .. } => {
                            let key = (place.clone(), *session);
                            desks.pending_shells.remove(&key);
                            desks
                                .shells
                                .remove(&key)
                                .then_some((place.clone(), *session))
                        }
                        DeskItem::File(_) | DeskItem::Mod(_) | DeskItem::TeamThread(_) => None,
                    }
                });
                if let Some((place, session)) = shell {
                    Target::new(&bench.asks, place).call_typed::<call::CloseDeskTerminal>(
                        DeskTerminalParams {
                            agent: agent.clone(),
                            session,
                        },
                    );
                }
                crate::chat::team_thread::release(bench, cx);
                bench.shut_empty_desk(&agent, cx);
            },
            cx,
        );
    }

    /// Brings to the front the desk terminal showing `session` on `place`, and says which agent's
    /// it is.
    pub(crate) fn show_desk_terminal(
        &mut self,
        place: &crate::hosts::Place,
        session: u64,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let (agent, item) = self
            .desks
            .read(cx)
            .items
            .iter()
            .find_map(|(agent, items)| {
                items
                    .iter()
                    .find(|item| {
                        matches!(
                            item,
                            DeskItem::Terminal {
                                place: held_place,
                                session: held,
                                ..
                            } if held_place == place && *held == session
                        )
                    })
                    .map(|item| (agent.clone(), item.clone()))
            })?;
        self.put_on_desk(&agent, item, true, cx);
        Some(agent)
    }

    /// Puts the terminal of each task an agent starts on that agent's desk, as its run opens one,
    /// in place of the terminal of the task's earlier run or of its earlier run under the same
    /// label, and takes it off once the run is stopped. Runs going when the window first reads
    /// them join their desks behind.
    pub(crate) fn place_agent_runs(&mut self, place: &crate::hosts::Place, cx: &mut Context<Self>) {
        struct AgentRun {
            execution: String,
            agent: String,
            session: u64,
            task: String,
            title: String,
            stopped: bool,
        }
        let Some(feed) = self.feeds.at(place) else {
            return;
        };
        let runs: Vec<AgentRun> = (feed.runs.iter())
            .filter_map(|listed| {
                let run = &listed.run;
                Some(AgentRun {
                    execution: run.execution_id.clone(),
                    agent: listed.agent_id.clone()?,
                    session: run.pty_id?,
                    task: listed.terminal_key.clone(),
                    title: run.label.clone().unwrap_or_else(|| run.task_id.clone()),
                    stopped: matches!(run.status, RunStatus::Stopping | RunStatus::Stopped),
                })
            })
            .collect();
        let finished: HashSet<u64> = (feed.runs.iter())
            .filter(|listed| matches!(listed.run.status, RunStatus::Completed | RunStatus::Failed))
            .filter_map(|listed| listed.run.pty_id)
            .collect();
        self.desks.update(cx, |desks, _| {
            desks
                .finished_runs
                .retain(|(held_place, _)| held_place != place);
            for session in finished {
                desks.finished_runs.insert((place.clone(), session));
            }
        });
        let terminal = |session| DeskItem::Terminal {
            place: place.clone(),
            session,
            title: String::new(),
        };
        let front = self.desks.update(cx, |desks, _| {
            if *place == crate::hosts::Place::This {
                desks.runs_read = true;
            }
            !desks.runs_read_at.insert(place.clone())
        });
        let mut emptied = HashSet::new();
        for run in &runs {
            if run.stopped {
                if self
                    .desks
                    .read(cx)
                    .holds(&run.agent, &terminal(run.session))
                {
                    let item = terminal(run.session);
                    self.desks
                        .update(cx, |desks, cx| desks.take_off(&run.agent, &item, cx));
                    emptied.insert(run.agent.clone());
                }
                continue;
            }
            let placed = self.desks.update(cx, |desks, _| {
                desks
                    .placed_runs
                    .insert((place.clone(), run.execution.clone()), run.agent.clone())
                    .is_none()
            });
            if !placed || self.agent_place(&run.agent).is_none() {
                continue;
            }
            let earlier = runs.iter().filter(|other| {
                other.session != run.session
                    && other.agent == run.agent
                    && (other.task == run.task || other.title == run.title)
            });
            for other in earlier {
                let item = terminal(other.session);
                self.desks
                    .update(cx, |desks, cx| desks.take_off(&run.agent, &item, cx));
            }
            let item = DeskItem::Terminal {
                place: place.clone(),
                session: run.session,
                title: run.title.clone(),
            };
            self.put_on_desk(&run.agent, item, front, cx);
        }
        let active_executions: HashSet<&str> =
            runs.iter().map(|run| run.execution.as_str()).collect();
        self.desks.update(cx, |desks, _| {
            desks.placed_runs.retain(|(held_place, execution), _| {
                held_place != place || active_executions.contains(execution.as_str())
            });
        });
        for agent in emptied {
            self.shut_empty_desk(&agent, cx);
        }
    }

    /// Points the desks' files at `from`, or under it, to the same names under `to`.
    pub(crate) fn rename_desk_files(&mut self, from: &Path, to: &Path, cx: &mut Context<Self>) {
        self.desks
            .update(cx, |desks, cx| desks.rename_files(from, to, cx));
    }

    /// The files on every desk, which their editors keep open while no tab shows them.
    pub(crate) fn desk_files<'a>(&self, cx: &'a App) -> impl Iterator<Item = &'a PathBuf> {
        self.desks.read(cx).files()
    }

    /// Turns the agent's desk to its pages, bringing the desk out if it is closed, so the
    /// person sees what the agent does there.
    pub(super) fn show_pages(&mut self, agent: &str, cx: &mut Context<Self>) {
        self.desks
            .update(cx, |desks, cx| desks.turn_to_pages(agent, cx));
        self.ensure_desk_open(agent, cx);
    }

    /// The desk view of `agent` in `tab`, by id.
    pub fn desk_of(&self, tab: &str, agent: &str) -> Option<String> {
        let strip = self.strip()?;
        let tab = self.tabs(&strip).iter().find(|held| held.id == tab)?;
        view_of(&tab.pane, PaneKind::Desk, agent)
    }

    /// Steps the agent's desk between shut and beside the agent; a desk filling its tab comes
    /// back to beside it.
    pub fn toggle_desk(&mut self, tab: &str, view: &str, agent: &str, cx: &mut Context<Self>) {
        let Some(strip) = self.strip() else {
            return;
        };
        let Some(desk) = self.desk_of(tab, agent) else {
            if let Some(other) = self.pane_beside(tab, view) {
                return self.desk_for_pane(&other, view, agent, true, cx);
            }
            self.split_desk(&self.target(), &strip, tab, view, agent, false);
            return self.open_first_page(agent, cx);
        };
        if self.narrow_desk(&desk, view, cx) {
            return;
        }
        if self.work_beside(agent, cx) {
            return self.show_tasks(agent, cx);
        }
        match self.panes.shutting(&desk) {
            true => {
                self.panes.slide_view(&desk, true);
                self.parts.redraw_stage(cx);
            }
            false => self.shut_desk(self.target(), strip, tab.to_owned(), desk, cx),
        }
    }

    /// The other view of the tab in front, when it is split in two.
    fn pane_beside(&self, tab: &str, view: &str) -> Option<String> {
        let tab = self.tab().filter(|front| front.id == tab)?;
        let mut others = crate::panes::views(&tab.pane)
            .filter(|other| other.kind != PaneKind::Desk && other.id != view);
        let other = others.next()?.id.clone();
        others.next().is_none().then_some(other)
    }

    /// Puts `agent`'s desk where `other` is in a split, which has no room for a third pane, and
    /// `other` back on Undo. With `first_page` a desk that has no pages starts on a blank one.
    fn desk_for_pane(
        &mut self,
        other: &str,
        view: &str,
        agent: &str,
        first_page: bool,
        cx: &mut Context<Self>,
    ) {
        let (Some(strip), Some(tab)) = (self.strip(), self.tab()) else {
            return;
        };
        let (tab, view, agent) = (tab.id.clone(), view.to_owned(), agent.to_owned());
        let target = self.target();
        self.take_out(other, cx, move |bench, undo, cx| {
            bench.split_desk(&target, &strip, &tab, &view, &agent, false);
            if first_page {
                bench.open_first_page(&agent, cx);
            }
            let title = bench.agent_by_id(&agent).map(|row| row.title);
            let words = match title {
                Some(title) => t!("Opened the desk for {title}.", title = title),
                None => t!("Opened the desk.").to_string(),
            };
            let note = crate::toast::undoable(words, move |_, cx| undo(cx));
            bench.notify(note, cx);
        });
    }

    /// Slides the agent `owner` back beside `desk` if the desk fills its tab or is on its way
    /// to, answering whether it did.
    pub(super) fn narrow_desk(&mut self, desk: &str, owner: &str, cx: &mut Context<Self>) -> bool {
        let alone = self.panes.zoomed.as_deref() == Some(desk);
        let widening = self.panes.widening.as_deref() == Some(desk);
        if !alone && !widening {
            return false;
        }
        self.panes.zoomed = None;
        self.panes.widening = None;
        if !cx.reduce_motion() {
            self.panes.slide_view(owner, true);
        }
        self.parts.redraw_stage(cx);
        true
    }

    /// Slides the desk back to the window's edge, then closes it unless it was opened again.
    /// A desk filling its tab, or on its way to, slides its agent back out as it goes. A desk
    /// out of sight closes at once, since only the tab being drawn keeps its slide.
    pub(super) fn shut_desk(
        &mut self,
        to: Target,
        strip: Strip,
        tab: String,
        desk: String,
        cx: &mut Context<Self>,
    ) {
        let alone = self.panes.zoomed.as_ref() == Some(&desk);
        if alone {
            self.panes.zoomed = None;
        }
        if self.panes.widening.as_ref() == Some(&desk) {
            self.panes.widening = None;
        }
        let in_sight = self.tab().is_some_and(|front| front.id == tab);
        if cx.reduce_motion() || !in_sight {
            return self.close_pane(&to, &strip, &tab, &desk);
        }
        let mut lasts = self.panes.slide_view(&desk, false);
        if let Some(owner) = self.desk_owner(&strip, &tab, &desk) {
            let back = match alone {
                true => self.panes.slide_view(&owner, true),
                false => self.panes.reopen(&owner),
            };
            lasts = lasts.max(back);
        }
        self.parts.redraw_stage(cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(lasts).await;
            let _ = this.update(cx, |bench, _| {
                if bench.panes.shutting(&desk) {
                    bench.close_pane(&to, &strip, &tab, &desk);
                }
            });
        })
        .detach();
    }

    /// The view of the agent whose desk is the view `desk` of `tab`.
    fn desk_owner(&self, strip: &Strip, tab: &str, desk: &str) -> Option<String> {
        let pane = &self.tabs(strip).iter().find(|held| held.id == tab)?.pane;
        let agent = crate::panes::find_view(pane, desk)?.target;
        view_of(pane, PaneKind::Agent, agent)
    }

    /// The agent in the pane the person last used, else the tab's first agent, with its view.
    pub(crate) fn front_agent(&self) -> Option<(String, String, String)> {
        let tab = self.tab()?;
        let agent = self.chat_in(tab)?.clone();
        let view = view_of(&tab.pane, PaneKind::Agent, &agent)?;
        Some((tab.id.clone(), view, agent))
    }

    /// The agent in front, else the project's agent that worked last, brought to the front;
    /// with neither, the person hears that a desk belongs to an agent.
    pub(crate) fn nearest_agent(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<(String, String, String)> {
        if let Some(front) = self.front_agent() {
            return Some(front);
        }
        self.bring_latest(self.latest_here(), cx)
    }

    pub(crate) fn latest_here(&self) -> Option<PlacedAgent> {
        self.latest_agent(self.agents_of(&self.project()?.id))
    }

    /// The one of `agents` that worked last and has a tab, and where that is.
    fn latest_agent(&self, agents: impl IntoIterator<Item = AgentRow>) -> Option<PlacedAgent> {
        let view = self.shown()?;
        let placed = agents.into_iter().filter_map(|agent| {
            let place = agent_place_in(view, &agent.id)?;
            Some((agent.active_at, agent.id, place))
        });
        let (_, agent, place) = placed.max_by_key(|(active_at, ..)| *active_at)?;
        Some((agent, place))
    }

    /// Brings `agent` to the front, or says a desk belongs to one when there is none.
    pub(super) fn bring_latest(
        &mut self,
        agent: Option<PlacedAgent>,
        cx: &mut Context<Self>,
    ) -> Option<(String, String, String)> {
        let Some((agent, (strip, tab, view))) = agent else {
            self.notify(
                toast::info(t!(
                    "Start an agent first — the desk and its browser belong to one"
                )),
                cx,
            );
            return None;
        };
        self.activate_tab(&strip, &tab, cx);
        Some((tab, view, agent))
    }

    /// The agent whose desk holds the keys.
    pub(super) fn focused_desk(&self, window: &Window, cx: &App) -> Option<String> {
        let desks = self.desks.read(cx);
        let floating = (desks.floating.as_ref())
            .filter(|floating| floating.input.read(cx).focus_handle(cx).is_focused(window))
            .map(|floating| floating.agent.clone());
        let finding = (desks.finding.as_ref())
            .filter(|finding| finding.input.read(cx).focus_handle(cx).is_focused(window))
            .map(|finding| finding.agent.clone());
        floating.or(finding).or_else(|| {
            let wid = self.window_id;
            desks.pages.iter().find_map(|((page_wid, agent), page)| {
                if *page_wid != wid {
                    return None;
                }
                let address = page.address.read(cx).focus_handle(cx);
                (page.focus.is_focused(window) || address.is_focused(window)).then(|| agent.clone())
            })
        })
    }

    pub fn toggle_front_desk(&mut self, cx: &mut Context<Self>) {
        if let Some((tab, view, agent)) = self.nearest_agent(cx) {
            self.toggle_desk(&tab, &view, &agent, cx);
        }
    }

    /// Steps the nearest agent's desk between beside the agent and filling its tab; a shut desk
    /// opens beside the agent first.
    pub fn toggle_desk_alone(&mut self, cx: &mut Context<Self>) {
        if let Some((tab, view, agent)) = self.nearest_agent(cx) {
            self.toggle_alone(&tab, &view, &agent, cx);
        }
    }

    /// What [`Self::toggle_desk_alone`] does, for the desk the person pressed it on.
    pub(super) fn toggle_desk_alone_of(&mut self, agent: &str, cx: &mut Context<Self>) {
        let place = self.tab().and_then(|tab| {
            let view = view_of(&tab.pane, PaneKind::Agent, agent)?;
            Some((tab.id.clone(), view))
        });
        if let Some((tab, view)) = place {
            self.toggle_alone(&tab, &view, agent, cx);
        }
    }

    /// Whether `agent`'s chat is drawn beside its desk in the tab in front, not hidden by either
    /// one filling the tab.
    pub(crate) fn chat_beside_desk(&self, agent: &str) -> bool {
        self.agent_in_front(agent)
            && self.desk_in_front(agent)
            && self.panes.zoomed.is_none()
            && self.panes.widening.is_none()
    }

    /// Brings `agent`'s chat and desk back side by side when either fills the tab in front.
    pub(crate) fn put_chat_beside_desk(&mut self, agent: &str, cx: &mut Context<Self>) {
        let Some((tab, view)) = self
            .tab()
            .and_then(|tab| Some((tab.id.clone(), view_of(&tab.pane, PaneKind::Agent, agent)?)))
        else {
            return;
        };
        let narrowed =
            (self.desk_of(&tab, agent)).is_some_and(|desk| self.narrow_desk(&desk, &view, cx));
        if !narrowed && self.panes.zoomed.take().is_some() {
            self.parts.redraw_stage(cx);
        }
    }

    fn toggle_alone(&mut self, tab: &str, view: &str, agent: &str, cx: &mut Context<Self>) {
        let Some(desk) = self.desk_of(tab, agent) else {
            return self.toggle_desk(tab, view, agent, cx);
        };
        if self.narrow_desk(&desk, view, cx) {
            return;
        }
        if self.panes.shutting(&desk) {
            self.panes.slide_view(&desk, true);
            return self.parts.redraw_stage(cx);
        }
        self.widen_desk(desk, view.to_owned(), cx);
    }

    /// Slides the view `beside` shut until `desk` has its tab, then lets the desk fill it.
    fn widen_desk(&mut self, desk: String, beside: String, cx: &mut Context<Self>) {
        if cx.reduce_motion() {
            self.panes.forget_slide(&desk);
            self.panes.zoomed = Some(desk);
            return self.parts.redraw_stage(cx);
        }
        let lasts = (self.panes.slide_view(&beside, false)).max(self.panes.reopen(&desk));
        self.panes.widening = Some(desk.clone());
        self.parts.redraw_stage(cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(lasts).await;
            let _ = this.update(cx, |bench, cx| {
                if bench.panes.widening.as_ref() != Some(&desk) {
                    return;
                }
                bench.panes.widening = None;
                bench.panes.zoomed = Some(desk);
                bench.panes.forget_slide(&beside);
                bench.parts.redraw_stage(cx);
            });
        })
        .detach();
    }

    /// The nearest agent's desk, turned to its simulator.
    pub fn front_simulator(&mut self, cx: &mut Context<Self>) {
        if let Some((_, _, agent)) = self.nearest_agent(cx) {
            self.show_simulator(&agent, cx);
        }
    }

    /// The nearest root agent's desk, turned to its project's list of Work.
    pub fn front_tasks(&mut self, cx: &mut Context<Self>) {
        // Work sits on an agent's desk, so a project with no chat yet starts with its chief's.
        if self.front_agent().is_none() && self.latest_here().is_none() {
            if let Some(project) = self.project().map(|project| project.id.clone()) {
                return self.open_chief(&project, cx);
            }
        }
        let Some((_, _, agent)) = self.nearest_agent(cx) else {
            return;
        };
        let Some(target) = self.root_desk_of(&agent) else {
            return;
        };
        if target != agent {
            self.open_agent(&target, cx);
        }
        self.show_tasks(&target, cx);
        if let Some(page) = self.desks.read(cx).work_pages.get(&target).cloned() {
            crate::work::show_list(&page, cx);
        }
    }
}

/// Shuts the desks that came back from the last run with no pages, files or terminals on them,
/// once the terminals have been read, since only a tab closing in sight shuts a desk otherwise.
/// Each waits until the frame being drawn ends, since shutting one draws the stage again.
fn shut_desks_restored_empty(
    bench: &mut Workbench,
    engine: &BrowserManager,
    cx: &mut Context<Workbench>,
) {
    let Some(view) = bench.this_view() else {
        return;
    };
    if bench.desks.read(cx).restored.is_none() {
        let held: HashSet<String> = (view.layout.projects.values())
            .flat_map(|strip| strip.tabs.iter())
            .flat_map(|tab| crate::panes::views(&tab.pane))
            .filter(|view| view.kind == PaneKind::Desk)
            .map(|view| view.target.clone())
            .collect();
        bench
            .desks
            .update(cx, |desks, _| desks.restored = Some(held));
    }
    if !bench.desks.read(cx).runs_read {
        return;
    }
    let restored = bench
        .desks
        .update(cx, |desks, _| desks.restored.replace(HashSet::new()))
        .unwrap_or_default();
    let mut deferred = HashSet::new();
    for agent in restored {
        let exec_place = bench.chat_target(&agent).place().clone();
        if exec_place != crate::hosts::Place::This && bench.view_at(&exec_place).is_none() {
            deferred.insert(agent);
            continue;
        }
        if !bench.desks.read(cx).strips.contains_key(&agent) {
            let Ok(strip) = engine.snapshot(&agent) else {
                continue;
            };
            let tabs = strip.tabs.iter().map(|tab| tab.id.clone()).collect();
            bench.desks.update(cx, |desks, _| {
                desks.known.insert(agent.clone(), tabs);
                desks.take_strip(&agent, strip);
            });
        }
        let this = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = this.update(cx, |bench, cx| bench.shut_empty_desk(&agent, cx));
        });
    }
    if !deferred.is_empty() {
        bench
            .desks
            .update(cx, |desks, _| desks.restored = Some(deferred));
    }
}

/// Makes the page areas and address bars of the desks the tab in front shows.
pub fn prepare(bench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>) {
    let live = bench.tab().filter(|_| bench.stage_elsewhere.is_none());
    let agents: Vec<String> = live.map_or_else(Vec::new, |tab| {
        crate::panes::views(&tab.pane)
            .filter(|view| view.kind == PaneKind::Desk)
            .map(|view| view.target.clone())
            .collect()
    });
    let simulated: Vec<&String> = agents
        .iter()
        .filter(|agent| bench.desks.read(cx).kinds.get(*agent) == Some(&DeskKind::Simulator))
        .collect();
    let window_id = bench.window_id;
    bench.sims.update(cx, |sims, cx| {
        sims.stop_screens_hidden_in(window_id, &agents);
        for agent in simulated {
            match sims.live(agent) {
                true => sims.start_screen(agent, cx),
                false => sims.pick_device_for(agent, cx),
            }
        }
    });
    let Some(engine) = bench.desks.read(cx).engine.clone() else {
        return;
    };
    shut_desks_restored_empty(bench, &engine, cx);
    let parent = bench.desks.read(cx).parent_view(window);
    for agent in agents.clone() {
        if bench.desks.read(cx).page(window_id, &agent).is_some() {
            continue;
        }
        if !bench.desks.read(cx).strips.contains_key(&agent) {
            if let Ok(strip) = engine.snapshot(&agent) {
                let tabs = strip.tabs.iter().map(|tab| tab.id.clone()).collect();
                bench.desks.update(cx, |desks, _| {
                    desks.known.insert(agent.clone(), tabs);
                    desks.take_strip(&agent, strip);
                });
            }
        }
        let address =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("Search or enter address")));
        let typed = agent.clone();
        let typing = cx.subscribe_in(
            &address,
            window,
            move |bench, address, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    let input = address.read(cx).value().trim().to_string();
                    bench.go_typed(&typed, &input, cx);
                    let page = bench.desks.read(cx).page(window_id, &typed);
                    if let Some(focus) = page.map(|page| page.focus.clone()) {
                        focus.focus(window, cx);
                    }
                }
            },
        );
        let page = Page {
            surface: NativeSurface::new(DeskPage {
                engine: engine.clone(),
                agent: agent.clone(),
                window_id,
                parent,
            }),
            focus: cx.focus_handle(),
            address,
            _typing: typing,
        };
        bench
            .desks
            .update(cx, |desks, _| desks.pages.insert((window_id, agent), page));
    }
    let wanted = (bench.desks).update(cx, |desks, _| {
        desks.take_page_wanted(&agents, Instant::now())
    });
    if let Some(desk) = wanted.and_then(|agent| bench.desk_of(&bench.tab()?.id, &agent)) {
        bench.focus_pane(desk.clone(), cx);
        bench.focus_view(&desk, window, cx);
    }
    if let Some(agent) = bench.desks.read(cx).address_wanted.clone() {
        if bench.desks.read(cx).page(window_id, &agent).is_some() {
            bench
                .desks
                .update(cx, |desks, _| desks.address_wanted = None);
            bench.float_address(agent, window, cx);
        }
    }
    dialog::sync(bench, window, cx);
    let desks = bench.desks.read(cx);
    let shown: Vec<(Entity<InputState>, String)> = desks
        .pages
        .iter()
        .filter_map(|((page_wid, agent), page)| {
            if *page_wid != window_id {
                return None;
            }
            let url = desks
                .displayed_page(agent)
                .map(|displayed| shown_address(displayed.tab()))?;
            let typing = page.address.read(cx).focus_handle(cx).is_focused(window);
            (!typing && page.address.read(cx).value() != url.as_str())
                .then(|| (page.address.clone(), url))
        })
        .collect();
    for (address, url) in shown {
        address.update(cx, |address, cx| address.set_value(url, window, cx));
    }
}

/// How the core hears what the desks hold.
pub(crate) struct DeskNews {
    /// What the core was last told the desks hold.
    pub sent: Option<sikemux_view::goals::DesksParams>,
    /// Telling the core what the desks hold, once they settle.
    pub telling: Option<Task<()>>,
    watched: Vec<Subscription>,
    _ears: DeskEars,
}

impl DeskNews {
    pub(crate) fn new(
        desks: &Entity<Desks>,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> Self {
        Self {
            sent: None,
            telling: None,
            watched: Vec::new(),
            _ears: listen(desks, window, cx),
        }
    }

    /// Tells the core again whenever the desks or the simulators move.
    pub(crate) fn follow(
        &mut self,
        desks: &Entity<Desks>,
        sims: &Entity<crate::sim::pane::Simulators>,
        cx: &mut Context<Workbench>,
    ) {
        self.watched = vec![
            cx.observe(desks, |bench, _, cx| bench.desks_moved(cx)),
            cx.observe(sims, |bench, _, cx| bench.desks_moved(cx)),
        ];
    }
}

/// The project tab holding the agent in `view`, its strip and its view there.
fn agent_place_in(view: &DeviceView, agent: &str) -> Option<(Strip, String, String)> {
    place_in(view, PaneKind::Agent, agent)
}

/// The project tab holding the agent's desk in `view`, its strip and the desk's view there.
fn desk_place_in(view: &DeviceView, agent: &str) -> Option<(Strip, String, String)> {
    place_in(view, PaneKind::Desk, agent)
}

fn place_in(view: &DeviceView, kind: PaneKind, agent: &str) -> Option<(Strip, String, String)> {
    view.layout.projects.iter().find_map(|(project, strip)| {
        strip.tabs.iter().find_map(|tab| {
            view_of(&tab.pane, kind, agent)
                .map(|view| (Strip::Project(project.clone()), tab.id.clone(), view))
        })
    })
}

pub(super) fn sim_active_agents(inbox: &sikemux_view::inbox::Inbox) -> HashSet<String> {
    let awaiting_need = inbox
        .items
        .iter()
        .filter(|item| item.need.is_some())
        .filter_map(|item| item.agent_id.clone());
    inbox
        .agents
        .iter()
        .chain(&inbox.kept)
        .filter(|row| {
            matches!(row.status, AgentStatus::Working | AgentStatus::Blocked)
                || row.background
                || row.triggers > 0
                || row.line.is_some()
                || matches!(
                    row.turn.as_ref().map(|turn| turn.state),
                    Some(TurnPhase::NeedsYou | TurnPhase::Waiting)
                )
        })
        .map(|row| row.agent_id.clone())
        .chain(awaiting_need)
        .collect()
}

/// Plain directories cannot open in an editor tab; macOS document bundles (iWork, rtfd) still
/// preview through Quick Look.
fn is_plain_folder(path: &Path) -> bool {
    if !path.is_dir() {
        return false;
    }
    if cfg!(target_os = "macos") {
        let bundle = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "pages" | "numbers" | "key" | "rtfd"
                )
            });
        if bundle {
            return false;
        }
    }
    true
}
