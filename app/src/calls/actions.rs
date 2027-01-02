//! Workbench call queries, answering, snoozing, and dismissal actions.

use std::collections::HashSet;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui_kit::{App, Context, Task, Window};
use sikemux_calls::call;
use sikemux_calls::send_teammate::{ReclaimAskParams, SendBackAskParams};
use sikemux_view::calls::{
    AnswerCallParams, BatchAnswerCallsParams, CallAnswer, CallClient, CallState, PersonCall,
    SnoozeCallParams,
};
use sikemux_view::device::DeviceView;

use super::page::work::first_name;
use super::popover::{answered_in_chat, CallPlace};
use super::{
    forwarded_in, listed_in, open_in, prose, reply, settled_at, snoozed_in, stands_after, waits,
    CallsOf, DeckOutcome,
};
use crate::chat::Press;
use crate::core::Target;
use crate::desk::Spot;
use crate::hosts::Place;
use crate::rail::PlaceMark;
use crate::toast;
use crate::ui;
use crate::workbench::{PartSet, Workbench};

/// How long an ask waits for its host's view and its chat's tab before it is let go.
const ASK_WANTED_FOR: Duration = Duration::from_secs(10);

/// An ask being opened beside its chat.
#[derive(Clone)]
pub(crate) struct AskWanted {
    id: String,
    since: Instant,
    /// Nothing until its chat is asked for, then the agent whose chat came forward once it has.
    chat: Option<Option<String>>,
    /// The places that led to it, which Back goes through.
    trail: Vec<Spot>,
}

impl Workbench {
    /// Each core's view this window holds, with where it is.
    pub(crate) fn views(&self) -> impl Iterator<Item = (Place, &DeviceView)> {
        let this = (self.feeds.this.view.as_deref()).map(|view| (Place::This, view));
        let hosts = (self.feeds.hosts())
            .filter_map(|(key, feed)| Some((Place::Account(key.clone()), feed.view.as_deref()?)));
        this.into_iter().chain(hosts)
    }

    pub(crate) fn linked_host_of(&self, agent: &str) -> Option<String> {
        self.views().find_map(|(place, view)| match place {
            Place::Account(host) if view.workspace.agents.iter().any(|held| held.id == agent) => {
                Some(host)
            }
            _ => None,
        })
    }

    pub(crate) fn call_at(&self, id: &str) -> Option<(Place, &PersonCall)> {
        self.views().find_map(|(place, view)| {
            let call = view.calls.iter().find(|call| call.id == id)?;
            Some((place, call))
        })
    }

    /// The agent whose desk shows `call` at `place`: the one in front when its Work is being read
    /// or its chat lists the call, else the first whose chat does.
    pub(crate) fn desk_showing(&self, place: &Place, call: &PersonCall) -> String {
        let reading = self.opening_from_work();
        let listing = || {
            let (.., front) = self.front_agent()?;
            listed_in(call, &front).then_some(front)
        };
        (reading.or_else(listing))
            .filter(|_| *place == self.place())
            .unwrap_or_else(|| call.desk().to_owned())
    }

    /// Opens artifact `page` of call `id` on the desk that shows the call, with its choices at
    /// the foot.
    pub(crate) fn open_call_page(&mut self, id: &str, page: &str, cx: &mut Context<Self>) {
        let Some((place, call)) = self.call_at(id) else {
            return;
        };
        let agent = self.desk_showing(&place, call);
        self.open_call_page_on(&agent, id, page, place, cx);
    }

    pub(crate) fn reclaim_forwarded_ask(
        &mut self,
        id: &str,
        teammate_name: &str,
        cx: &mut Context<Self>,
    ) {
        let asked = self
            .target()
            .request_typed::<call::ReclaimForwardedAsk>(ReclaimAskParams { id: id.to_owned() });
        let who = first_name(teammate_name).to_owned();
        cx.spawn(async move |bench, cx| {
            let reply = asked.await;
            let _ = bench.update(cx, |bench, cx| match reply {
                Ok(()) => {
                    bench.notify(toast::info(t!("Taken back from {who}", who = who)), cx);
                }
                Err(error) => {
                    bench.notify(toast::error(error), cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn send_back_forwarded_ask(
        &mut self,
        id: &str,
        sender_name: &str,
        cx: &mut Context<Self>,
    ) {
        let asked = self
            .target()
            .request_typed::<call::SendBackForwardedAsk>(SendBackAskParams {
                id: id.to_owned(),
                note: None,
            });
        let who = first_name(sender_name).to_owned();
        cx.spawn(async move |bench, cx| {
            let reply = asked.await;
            let _ = bench.update(cx, |bench, cx| match reply {
                Ok(()) => {
                    bench.notify(toast::info(t!("Sent back to {who}", who = who)), cx);
                }
                Err(error) => {
                    bench.notify(toast::error(error), cx);
                }
            });
        })
        .detach();
    }

    /// Opens artifact `page` of call `id` on the call's first desk, whatever is in front, as when
    /// the person comes from outside the window.
    pub(crate) fn open_call_page_on_its_desk(
        &mut self,
        id: &str,
        page: &str,
        cx: &mut Context<Self>,
    ) {
        let Some((place, call)) = self.call_at(id) else {
            return;
        };
        let desk = call.desk().to_owned();
        self.open_call_page_on(&desk, id, page, place, cx);
    }

    fn open_call_page_on(
        &mut self,
        agent: &str,
        id: &str,
        page: &str,
        place: Place,
        cx: &mut Context<Self>,
    ) {
        self.calls.update(cx, |cards, cx| cards.open(id, cx));
        let at = Target::new(&self.asks, place);
        self.open_page(page, Some(agent), at, cx);
    }

    /// Opens the chat that shows ask `id`, on whichever host it waits, with the ask on the desk
    /// beside it.
    pub(crate) fn open_ask(&mut self, id: &str, cx: &mut Context<Self>) {
        // A Work whose own desk lists the ask opens it right there, as wide as it is.
        let here = self.opening_from_work().filter(|agent| {
            !self.is_child_agent(agent)
                && (self.call_at(id)).is_some_and(|(place, call)| {
                    place == self.place() && call.state == CallState::Open && listed_in(call, agent)
                })
        });
        match here {
            Some(agent) => self.open_in_asks(id, &agent, cx),
            None => self.open_ask_beside_chat(id, cx),
        }
    }

    /// Opens ask `id` on its own chat's desk, whatever is in front.
    pub(crate) fn open_ask_beside_chat(&mut self, id: &str, cx: &mut Context<Self>) {
        self.ask_wanted = Some(AskWanted {
            id: id.to_owned(),
            since: Instant::now(),
            chat: None,
            trail: self.leaving.clone(),
        });
        self.fulfill_ask(cx);
    }

    /// Takes the ask [`Self::open_ask`] wants as far as the views held allow: its chat first,
    /// then its page once that chat's tab is in front.
    pub(crate) fn fulfill_ask(&mut self, cx: &mut Context<Self>) {
        let Some(wanted) = self.ask_wanted.clone() else {
            return;
        };
        if wanted.since.elapsed() > ASK_WANTED_FOR {
            self.ask_wanted = None;
            return;
        }
        let Some((place, call)) = self.call_at(&wanted.id) else {
            if self.every_view_arrived() {
                self.ask_wanted = None;
                self.notify(toast::info(t!("This ask is no longer open.")), cx);
            }
            return;
        };
        let open = call.state == CallState::Open;
        let Some(chat) = wanted.chat else {
            let desk = call.desk().to_owned();
            let desk = self.root_desk_of(&desk).unwrap_or(desk);
            return self.bring_ask_chat(wanted.id, desk, place, open, cx);
        };
        let Some(chat) = chat else {
            return;
        };
        if self.place() != place || !self.agent_in_front(&chat) {
            return;
        }
        self.ask_wanted = None;
        self.calls
            .update(cx, |cards, cx| cards.open(&wanted.id, cx));
        self.show_calls(&chat, cx);
        self.desks.update(cx, |desks, _| {
            let asks = crate::desk::Opened::Kind(crate::desk::DeskKind::Calls);
            desks.set_trail(&chat, wanted.trail, Some(asks));
        });
        self.put_chat_beside_desk(&chat, cx);
        let page = crate::desk::call_page(self, &chat, cx);
        page.update(cx, |page, cx| page.open_detail(&wanted.id, cx));
    }

    fn bring_ask_chat(
        &mut self,
        id: String,
        desk: String,
        place: Place,
        open: bool,
        cx: &mut Context<Self>,
    ) {
        // An answered ask is on no desk any more, only in its chat.
        match &mut self.ask_wanted {
            Some(wanted) if open => wanted.chat = Some(None),
            wanted => *wanted = None,
        }
        let brought = self.bring_agent_from(&desk, Target::new(&self.asks, place), cx);
        cx.spawn(async move |bench, cx| {
            let chat = brought.await;
            let _ = bench.update(cx, |bench, cx| {
                let Some(wanted) = (bench.ask_wanted.as_mut()).filter(|wanted| wanted.id == id)
                else {
                    return;
                };
                match chat {
                    Some(chat) => {
                        wanted.chat = Some(Some(chat));
                        bench.fulfill_ask(cx);
                    }
                    None => bench.ask_wanted = None,
                }
            });
        })
        .detach();
    }

    /// Whether this host and each host it links have sent their view, so an ask in none of them
    /// is gone.
    fn every_view_arrived(&self) -> bool {
        self.feeds.this.view.is_some() && self.feeds.hosts().all(|(_, feed)| feed.view.is_some())
    }

    /// The calls actively waiting on the person on every core this window reaches, each with where
    /// it waits, newest first.
    pub(crate) fn calls_everywhere(&self, cx: &App) -> Vec<(Place, &PersonCall)> {
        let cards = self.calls.read(cx);
        let mut open: Vec<(Place, &PersonCall)> = (self.reached_views())
            .flat_map(|(place, view)| {
                (view.calls.iter())
                    .filter(|call| {
                        call.state == CallState::Open
                            && !call.snoozed()
                            && !call.is_forwarded()
                            && !cards.is_answered_optimistically(&call.id)
                    })
                    .map(move |call| (place.clone(), call))
            })
            .collect();
        sikemux_base::sort::by_key(&mut open, |(_, call)| std::cmp::Reverse(call.raised_at));
        open
    }

    /// The snoozed calls on every core this window reaches, soonest to resurface first (newest
    /// first on ties).
    pub(crate) fn snoozed_everywhere(&self, cx: &App) -> Vec<(Place, &PersonCall)> {
        let cards = self.calls.read(cx);
        let mut snoozed: Vec<(Place, &PersonCall)> = (self.reached_views())
            .flat_map(|(place, view)| {
                (view.calls.iter())
                    .filter(|call| call.snoozed() && !cards.is_answered_optimistically(&call.id))
                    .map(move |call| (place.clone(), call))
            })
            .collect();
        sikemux_base::sort::by_key(&mut snoozed, |(_, call)| {
            (call.snoozed_until, std::cmp::Reverse(call.raised_at))
        });
        snoozed
    }

    /// How many active calls wait on the person on every core this window reaches.
    pub(super) fn count_everywhere(&self, cx: &App) -> usize {
        let cards = self.calls.read(cx);
        (self.reached_views())
            .flat_map(|(_, view)| &view.calls)
            .filter(|call| call.waits_on_person() && !cards.is_answered_optimistically(&call.id))
            .count()
    }

    /// How many calls an agent is updating on every core this window reaches.
    pub(super) fn updating_count_everywhere(&self, cx: &App) -> usize {
        let cards = self.calls.read(cx);
        (self.reached_views())
            .flat_map(|(_, view)| &view.calls)
            .filter(|call| {
                call.is_updating()
                    && !call.snoozed()
                    && !call.is_forwarded()
                    && !cards.is_answered_optimistically(&call.id)
            })
            .count()
    }

    /// How many calls are snoozed on every core this window reaches.
    pub(super) fn snoozed_count_everywhere(&self, cx: &App) -> usize {
        let cards = self.calls.read(cx);
        (self.reached_views())
            .flat_map(|(_, view)| &view.calls)
            .filter(|call| call.snoozed() && !cards.is_answered_optimistically(&call.id))
            .count()
    }

    pub(crate) fn reached_views(&self) -> impl Iterator<Item = (Place, &DeviceView)> {
        self.views().filter(|(place, _)| self.feeds.reaches(place))
    }

    /// Where `call` waits, as a card names it: its project, and its host when that is not this one.
    pub(super) fn call_place(&self, place: &Place, call: &PersonCall) -> CallPlace {
        let project = (self.view_at(place).into_iter())
            .flat_map(|view| &view.workspace.projects)
            .find(|project| project.path.to_string_lossy() == call.project)
            .map(|project| crate::rail::chief_of(self, place, project));
        let (project, mark) = project.unwrap_or_else(|| {
            let path = std::path::Path::new(&call.project);
            let name = (path.file_name()).map_or_else(
                || call.project.clone(),
                |name| name.to_string_lossy().into_owned(),
            );
            (name.into(), PlaceMark::Folder)
        });
        let host = match place {
            Place::This => None,
            Place::Account(host) => Some(self.host_name(host).to_string()),
        };
        CallPlace {
            project,
            mark,
            host,
            host_kind: self.host_kind_at(place),
        }
    }

    /// The calls on the host at `place` that actively wait on the person and that agent `agent`'s
    /// chat lists, newest first.
    pub(crate) fn open_calls(&self, place: &Place, agent: &str, cx: &App) -> Vec<&PersonCall> {
        let cards = self.calls.read(cx);
        self.view_at(place).map_or_else(Vec::new, |view| {
            open_in(&view.calls, agent)
                .into_iter()
                .filter(|call| !cards.is_answered_optimistically(&call.id))
                .collect()
        })
    }

    /// The snoozed calls on the host at `place` that agent `agent`'s chat lists, soonest first.
    pub(crate) fn snoozed_calls(&self, place: &Place, agent: &str, cx: &App) -> Vec<&PersonCall> {
        let cards = self.calls.read(cx);
        self.view_at(place).map_or_else(Vec::new, |view| {
            snoozed_in(&view.calls, agent)
                .into_iter()
                .filter(|call| !cards.is_answered_optimistically(&call.id))
                .collect()
        })
    }

    /// The forwarded calls on the host at `place` waiting on teammates that agent `agent`'s chat lists.
    pub(crate) fn forwarded_calls(&self, place: &Place, agent: &str) -> Vec<&PersonCall> {
        self.view_at(place)
            .map_or_else(Vec::new, |view| forwarded_in(&view.calls, agent))
    }

    /// The calls agent `agent`'s chat lists, as the core places them, newest first, and those
    /// answered since its chat's last row.
    pub(crate) fn calls_of(&self, place: &Place, agent: &str, last_row: u64, cx: &App) -> CallsOf {
        let Some(view) = self.view_at(place) else {
            return CallsOf::default();
        };
        let cards = self.calls.read(cx);
        let mut of = CallsOf::default();
        for call in (view.calls.iter()).filter(|call| listed_in(call, agent)) {
            match call.state {
                CallState::Open => {
                    if let Some(answered) = cards.optimistic_answer(&call.id) {
                        if stands_after(answered, last_row) {
                            of.settled.push(answered.clone());
                        }
                    } else if !call.snoozed() && !call.is_forwarded() {
                        of.open.push(call.clone());
                    }
                }
                _ if stands_after(call, last_row) => of.settled.push(call.clone()),
                _ => {}
            }
        }
        of.open
            .sort_by_key(|call| std::cmp::Reverse(call.raised_at));
        sikemux_base::sort::by_key(&mut of.settled, settled_at);
        of
    }

    /// The call agent `agent`'s chat answers when the person presses a key there, on the
    /// host at `place`: the one chosen in the title bar's list while it waits on the agent, else the
    /// oldest, drawn nearest the composer.
    pub(crate) fn waiting_call(&self, place: &Place, agent: &str, cx: &App) -> Option<&PersonCall> {
        let cards = self.calls.read(cx);
        let opened = cards.opened.clone();
        let open = (self.view_at(place)?.calls.iter()).filter(|call| {
            call.state == CallState::Open
                && !call.snoozed()
                && !call.is_forwarded()
                && !cards.is_answered_optimistically(&call.id)
                && !cards.waits_for_update(call)
                && waits(call, agent)
        });
        answered_in_chat(open, opened.as_deref())
    }

    /// The calls on the host at `place` that agent `agent` actively waits on or its chat lists.
    pub(crate) fn calls_held<'a>(
        &'a self,
        place: &Place,
        agent: &'a str,
        cx: &'a App,
    ) -> impl Iterator<Item = &'a PersonCall> {
        let cards = self.calls.read(cx);
        (self.view_at(place).into_iter())
            .flat_map(|view| &view.calls)
            .filter(move |call| {
                call.state == CallState::Open
                    && !call.snoozed()
                    && !call.is_forwarded()
                    && !cards.is_answered_optimistically(&call.id)
                    && (waits(call, agent) || listed_in(call, agent))
            })
    }

    /// The call `id` on the host at `place` that agent `agent` waits on, when its own chat does
    /// not list it.
    pub(crate) fn waits_elsewhere(
        &self,
        place: &Place,
        id: &str,
        agent: &str,
    ) -> Option<&PersonCall> {
        (self.view_at(place)?.calls.iter())
            .find(|call| call.id == id && waits(call, agent) && !listed_in(call, agent))
    }

    /// Lets go of the cards and the composers of calls answered or gone, and of the composers of
    /// desks gone, once a core's view says so.
    pub(crate) fn keep_cards(&mut self, cx: &mut Context<Self>) {
        let open: HashSet<&str> = (self.views())
            .flat_map(|(_, view)| view.calls.iter())
            .filter(|call| call.state == CallState::Open)
            .map(|call| call.id.as_str())
            .collect();
        self.calls.update(cx, |cards, _| cards.keep(&open));
        let closed: Vec<String> = (self.chats.replies.keys())
            .filter(|owner| match reply::About::of(owner) {
                Some(reply::About::Call(id) | reply::About::Note(id)) => !open.contains(id),
                Some(reply::About::Page { agent, .. } | reply::About::Work { agent, .. }) => {
                    self.agent_by_id(agent).is_none()
                }
                None => true,
            })
            .cloned()
            .collect();
        for owner in closed {
            self.chats.replies.remove(&owner);
        }
    }

    /// A key on call `id`'s card. Return answers it, as Go with this does; the rest choose its
    /// rows, unless its field holds the keys. Says whether the card took it.
    pub(crate) fn press_call(
        &mut self,
        id: &str,
        press: Press,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((_, call)) = self.call_at(id) else {
            return false;
        };
        let call = call.clone();
        let cards = self.calls.clone();
        if press == Press::Pick {
            self.go_with(id, cx);
            return true;
        }
        if cards.read(cx).field_focused(id, window, cx) {
            return false;
        }
        cards.update(cx, |cards, cx| cards.press(&call, press, cx))
    }

    /// Answers call `id` with what its card holds.
    pub(crate) fn go_with(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some((_, call)) = self.call_at(id) else {
            return;
        };
        let Some(params) = self.calls.read(cx).answer(call, cx) else {
            return;
        };
        self.send_answer(params, None, cx).detach();
    }

    /// Answers a takeover call `id` as done.
    pub(crate) fn answer_call_done(&mut self, id: &str, cx: &mut Context<Self>) {
        let params = AnswerCallParams {
            id: id.to_owned(),
            words: Some("Done".to_owned()),
            ..AnswerCallParams::default()
        };
        self.send_answer(params, None, cx).detach();
    }

    /// Sends the answer `params` holds immediately with optimistic UI and a confirmation toast.
    pub(crate) fn commit_call_undoable(
        &mut self,
        params: AnswerCallParams,
        toast_msg: String,
        cx: &mut Context<Self>,
    ) {
        self.send_answer(params, Some(toast_msg), cx).detach();
    }

    pub(crate) fn undo_call(&mut self, id: &str, cx: &mut Context<Self>) {
        let snoozed_outcome = self.calls.update(cx, |cards, cx| {
            let outcome = cards
                .session_outcomes
                .iter()
                .position(|item| item.id == id)
                .map(|ix| cards.session_outcomes.remove(ix));
            if outcome.is_some() {
                cards.opened = Some(id.to_owned());
                cx.notify();
            }
            outcome
        });
        if let Some(outcome) = snoozed_outcome.filter(|item| item.later) {
            self.snooze_call_at(outcome.place, outcome.id, None, false, cx);
            self.notify(
                crate::toast::info(t!("{title} is back on the deck", title = outcome.title)),
                cx,
            );
            return;
        }
        self.notify(crate::toast::info(t!("Already sent")), cx);
    }

    /// Snoozes call `id` from the Story Deck, recording it in the deck session for Undo.
    pub(crate) fn snooze_call_deck(
        &mut self,
        id: &str,
        until: u64,
        toast_msg: String,
        cx: &mut Context<Self>,
    ) {
        let Some((place, call)) = self.call_at(id) else {
            return;
        };
        let title = prose::plain_name(call);
        let id_owned = id.to_owned();
        self.calls.update(cx, |cards, cx| {
            cards.record_outcome(
                DeckOutcome {
                    id: id_owned.clone(),
                    title,
                    later: true,
                    place: place.clone(),
                },
                cx,
            );
        });
        self.snooze_call_at(place, id_owned.clone(), Some(until), false, cx);
        let handle = cx.entity().downgrade();
        self.notify(
            crate::toast::undoable(toast_msg, move |_, cx| {
                let _ = handle.update(cx, |bench, cx| bench.undo_call(&id_owned, cx));
            }),
            cx,
        );
    }

    /// Sends the answer `params` holds immediately, updating open lists, badges, and chat
    /// settled notices optimistically and rolling back if the core rejects it. Says whether the
    /// core took it.
    pub(super) fn send_answer(
        &mut self,
        params: AnswerCallParams,
        toast_msg: Option<String>,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        let id = params.id.clone();
        let Some((place, call)) = self.call_at(&id) else {
            return Task::ready(false);
        };
        if self.calls.read(cx).is_answered_optimistically(&id) {
            return Task::ready(false);
        }
        let call = call.clone();
        let mut answer_at = now_ms().max(call.raised_at.saturating_add(1));
        for (agent_id, chat) in &self.chats.open {
            if listed_in(&call, agent_id) {
                answer_at = answer_at.max(chat.last_said(cx).saturating_add(1));
            }
        }
        let optimistic = optimistic_answered(&call, &params, answer_at);
        self.calls.update(cx, |cards, cx| {
            cards.optimistic_insert(id.clone(), optimistic);
            if cards.opened.as_deref() == Some(id.as_str()) {
                cards.opened = None;
            }
            cx.notify();
        });
        self.sync_chat_views(cx);
        self.parts
            .redraw_set(PartSet::BAR | PartSet::SIDE | PartSet::STAGE, cx);
        if let Some(msg) = toast_msg {
            self.notify(toast::info(msg), cx);
        }
        let asked = Target::new(&self.asks, place).request_typed::<call::AnswerCall>(params);
        cx.spawn(async move |bench, cx| {
            let failed = asked.await.err();
            let taken = failed.is_none();
            bench
                .update(cx, |bench, cx| match failed {
                    None => {
                        bench.calls.update(cx, |cards, cx| {
                            cards.optimistic_confirmed(&id);
                            cx.notify();
                        });
                    }
                    Some(error) => {
                        let rolled_back = bench.calls.update(cx, |cards, cx| {
                            let removed = cards.optimistic_rollback(&id);
                            cx.notify();
                            removed
                        });
                        if rolled_back {
                            bench.sync_chat_views(cx);
                            bench
                                .parts
                                .redraw_set(PartSet::BAR | PartSet::SIDE | PartSet::STAGE, cx);
                        }
                        bench.notify(toast::error(error), cx);
                    }
                })
                .ok();
            taken
        })
    }

    /// Resolves a homogeneous batch of pending approvals on `place` via `answerCallsBatch`
    /// (`Peer::App`). Surface errors via toast without changing call state on pre-flight rejection.
    #[allow(dead_code)]
    pub(crate) fn answer_calls_batch(
        &mut self,
        place: Place,
        params: BatchAnswerCallsParams,
        cx: &mut Context<Self>,
    ) {
        let asked = Target::new(&self.asks, place).request_typed::<call::AnswerCallsBatch>(params);
        cx.spawn(async move |bench, cx| {
            let outcome = asked.await;
            bench
                .update(cx, |bench, cx| match outcome {
                    Ok(result) => {
                        if result.failed > 0 {
                            bench.notify(
                                toast::error(format!(
                                    "Resolved {} approval(s); {} failed.",
                                    result.succeeded, result.failed
                                )),
                                cx,
                            );
                        } else if result.succeeded > 0 {
                            bench.notify(
                                toast::info(format!("Resolved {} approval(s).", result.succeeded)),
                                cx,
                            );
                        }
                    }
                    Err(error) => {
                        bench.notify(toast::error(error), cx);
                    }
                })
                .ok();
        })
        .detach();
    }

    /// Snoozes call `id` until `until`, or unsnoozes it immediately with none.
    pub(crate) fn snooze_call(&mut self, id: &str, until: Option<u64>, cx: &mut Context<Self>) {
        let Some((place, _)) = self.call_at(id) else {
            return;
        };
        self.snooze_call_at(place, id.to_owned(), until, true, cx);
    }

    fn snooze_call_at(
        &mut self,
        place: Place,
        id: String,
        until: Option<u64>,
        notify: bool,
        cx: &mut Context<Self>,
    ) {
        if until.is_some() && self.calls.read(cx).opened.as_deref() == Some(id.as_str()) {
            self.calls.update(cx, |cards, cx| {
                cards.opened = None;
                cx.notify();
            });
        }
        let asked = Target::new(&self.asks, place.clone()).request_typed::<call::SnoozeCall>(
            SnoozeCallParams {
                id: id.clone(),
                until,
            },
        );
        if notify {
            match until {
                Some(until) => {
                    let (handle, undo_place, undo_id) =
                        (cx.entity().downgrade(), place.clone(), id.clone());
                    self.notify(
                        crate::toast::undoable(
                            t!("Snoozed until {time}", time = ui::time::clock(until)),
                            move |_, cx| {
                                let _ = handle.update(cx, |bench, cx| {
                                    bench.snooze_call_at(
                                        undo_place.clone(),
                                        undo_id.clone(),
                                        None,
                                        false,
                                        cx,
                                    );
                                });
                            },
                        ),
                        cx,
                    );
                }
                None => self.notify(crate::toast::info(t!("Unsnoozed")), cx),
            }
        }
        cx.spawn(async move |bench, cx| {
            if let Err(error) = asked.await {
                bench
                    .update(cx, |bench, cx| {
                        bench.notify(crate::toast::error(error), cx);
                    })
                    .ok();
            }
        })
        .detach();
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as u64)
}

fn optimistic_answered(call: &PersonCall, params: &AnswerCallParams, at: u64) -> PersonCall {
    let text = |value: &Option<String>| {
        value
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let mut answered = call.clone();
    answered.state = CallState::Answered;
    answered.snoozed_until = None;
    answered.outcome = None;
    answered.answer = Some(CallAnswer {
        option: params.option.clone(),
        options: Vec::new(),
        note: text(&params.note),
        words: text(&params.words),
        edited_fields: params
            .edited_fields
            .as_ref()
            .map(sikemux_view::calls::ApprovalEdits::edited_field_names)
            .unwrap_or_default(),
        by: CallClient::App,
        at,
        waited_ms: at.saturating_sub(call.raised_at),
    });
    answered
}
