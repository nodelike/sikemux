//! Workbench call queries, answering, snoozing, and dismissal actions.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use gpui_kit::{App, Context, Window};
use sikemux_calls::call;
use sikemux_view::calls::{AnswerCallParams, CallState, PersonCall, SnoozeCallParams};
use sikemux_view::device::DeviceView;

use super::popover::{answered_in_chat, CallPlace};
use super::{
    forwarded_in, listed_in, open_in, prose, reply, settled_at, snoozed_in, stands_after, waits,
    CallsOf, DeckOutcome, PendingCommit,
};
use crate::chat::Press;
use crate::core::Target;
use crate::hosts::Place;
use crate::toast;
use crate::ui;
use crate::workbench::Workbench;

/// How long an ask waits for its host's view and its chat's tab before it is let go.
const ASK_WANTED_FOR: Duration = Duration::from_secs(10);

/// An ask being opened beside its chat.
#[derive(Clone)]
pub(crate) struct AskWanted {
    id: String,
    since: Instant,
    /// Nothing until its chat is asked for, then the agent whose chat came forward once it has.
    chat: Option<Option<String>>,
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

    /// The agent whose desk shows `call` at `place`: the one in front when its chat lists it, else
    /// the first whose chat does.
    pub(crate) fn desk_showing(&self, place: &Place, call: &PersonCall) -> String {
        (self.front_agent().map(|(.., agent)| agent))
            .filter(|agent| *place == self.place() && listed_in(call, agent))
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

    /// Opens artifact `page` of call `id`, routing received teammate screenshots to the native
    /// picture viewer when available.
    pub(crate) fn open_call_page_with_window(
        &mut self,
        id: &str,
        page: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(listed) = self.pages.page(page).cloned().filter(|listed| {
            listed.from_teammate.as_ref().is_some_and(|sender| {
                sender.kind == sikemux_calls::harness::ReceivedKind::Screenshot
            })
        }) {
            self.open_received_item(listed, window, cx);
            return;
        }
        self.open_call_page(id, page, cx);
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
        self.ask_wanted = Some(AskWanted {
            id: id.to_owned(),
            since: Instant::now(),
            chat: None,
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
    pub(crate) fn calls_everywhere(&self) -> Vec<(Place, &PersonCall)> {
        let mut open: Vec<(Place, &PersonCall)> = (self.reached_views())
            .flat_map(|(place, view)| {
                (view.calls.iter())
                    .filter(|call| {
                        call.state == CallState::Open && !call.snoozed() && !call.is_forwarded()
                    })
                    .map(move |call| (place.clone(), call))
            })
            .collect();
        open.sort_by_key(|(_, call)| std::cmp::Reverse(call.raised_at));
        open
    }

    /// The snoozed calls on every core this window reaches, soonest to resurface first (newest
    /// first on ties).
    pub(crate) fn snoozed_everywhere(&self) -> Vec<(Place, &PersonCall)> {
        let mut snoozed: Vec<(Place, &PersonCall)> = (self.reached_views())
            .flat_map(|(place, view)| {
                (view.calls.iter())
                    .filter(|call| call.snoozed())
                    .map(move |call| (place.clone(), call))
            })
            .collect();
        snoozed.sort_by_key(|(_, call)| (call.snoozed_until, std::cmp::Reverse(call.raised_at)));
        snoozed
    }

    /// How many active calls wait on the person on every core this window reaches.
    pub(super) fn count_everywhere(&self) -> usize {
        (self.reached_views())
            .flat_map(|(_, view)| &view.calls)
            .filter(|call| call.state == CallState::Open && !call.snoozed() && !call.is_forwarded())
            .count()
    }

    /// How many calls are snoozed on every core this window reaches.
    pub(super) fn snoozed_count_everywhere(&self) -> usize {
        (self.reached_views())
            .flat_map(|(_, view)| &view.calls)
            .filter(|call| call.snoozed())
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
            .map(|project| project.name.clone())
            .unwrap_or_else(|| {
                let path = std::path::Path::new(&call.project);
                (path.file_name()).map_or_else(
                    || call.project.clone(),
                    |name| name.to_string_lossy().into_owned(),
                )
            });
        let host = match place {
            Place::This => None,
            Place::Account(host) => Some(self.host_name(host).to_string()),
        };
        CallPlace {
            project,
            host,
            host_kind: self.host_kind_at(place),
        }
    }

    /// The calls on the host at `place` that actively wait on the person and that agent `agent`'s
    /// chat lists, newest first.
    pub(crate) fn open_calls(&self, place: &Place, agent: &str) -> Vec<&PersonCall> {
        self.view_at(place)
            .map_or_else(Vec::new, |view| open_in(&view.calls, agent))
    }

    /// The snoozed calls on the host at `place` that agent `agent`'s chat lists, soonest first.
    pub(crate) fn snoozed_calls(&self, place: &Place, agent: &str) -> Vec<&PersonCall> {
        self.view_at(place)
            .map_or_else(Vec::new, |view| snoozed_in(&view.calls, agent))
    }

    /// The forwarded calls on the host at `place` waiting on teammates that agent `agent`'s chat lists.
    pub(crate) fn forwarded_calls(&self, place: &Place, agent: &str) -> Vec<&PersonCall> {
        self.view_at(place)
            .map_or_else(Vec::new, |view| forwarded_in(&view.calls, agent))
    }

    /// The calls agent `agent`'s chat lists, as the core places them, newest first, and those
    /// answered since its chat's last row.
    pub(crate) fn calls_of(&self, place: &Place, agent: &str, last_row: u64) -> CallsOf {
        let Some(view) = self.view_at(place) else {
            return CallsOf::default();
        };
        let mut of = CallsOf::default();
        for call in (view.calls.iter()).filter(|call| listed_in(call, agent)) {
            match call.state {
                CallState::Open if !call.snoozed() && !call.is_forwarded() => {
                    of.open.push(call.clone())
                }
                CallState::Open => {}
                _ if stands_after(call, last_row) => of.settled.push(call.clone()),
                _ => {}
            }
        }
        of.open
            .sort_by_key(|call| std::cmp::Reverse(call.raised_at));
        of.settled.sort_by_key(settled_at);
        of
    }

    /// The call agent `agent`'s chat answers when the person presses a key there, on the
    /// host at `place`: the one chosen in the title bar's list while it waits on the agent, else the
    /// oldest, drawn nearest the composer.
    pub(crate) fn waiting_call(&self, place: &Place, agent: &str, cx: &App) -> Option<&PersonCall> {
        let opened = self.calls.read(cx).opened.clone();
        let open = (self.view_at(place)?.calls.iter()).filter(|call| {
            call.state == CallState::Open
                && !call.snoozed()
                && !call.is_forwarded()
                && waits(call, agent)
        });
        answered_in_chat(open, opened.as_deref())
    }

    /// The calls on the host at `place` that agent `agent` actively waits on or its chat lists.
    pub(crate) fn calls_held<'a>(
        &'a self,
        place: &Place,
        agent: &'a str,
    ) -> impl Iterator<Item = &'a PersonCall> {
        (self.view_at(place).into_iter())
            .flat_map(|view| &view.calls)
            .filter(move |call| {
                call.state == CallState::Open
                    && !call.snoozed()
                    && !call.is_forwarded()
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
                Some(reply::About::Call(id)) => !open.contains(id),
                Some(reply::About::Page { agent, .. } | reply::About::Work { agent, .. }) => {
                    self.agent_by_id(agent).is_none()
                }
                Some(reply::About::Thoughts) => false,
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
        self.send_answer(params, cx);
    }

    /// Answers a takeover call `id` as done.
    pub(crate) fn answer_call_done(&mut self, id: &str, cx: &mut Context<Self>) {
        let params = AnswerCallParams {
            id: id.to_owned(),
            words: Some("Done".to_owned()),
            ..AnswerCallParams::default()
        };
        self.send_answer(params, cx);
    }

    /// Sends the answer `params` holds with a 3-second Undo window before dispatching to the core.
    pub(crate) fn commit_call_undoable(
        &mut self,
        params: AnswerCallParams,
        toast_msg: String,
        cx: &mut Context<Self>,
    ) {
        let id = params.id.clone();
        let Some((place, call)) = self.call_at(&id) else {
            return;
        };
        let title = prose::plain_name(call);
        let cards = self.calls.clone();
        if cards.read(cx).sending(&id) || cards.read(cx).is_pending(&id) {
            return;
        }
        let dispatch_id = id.clone();
        let dispatch_params = params.clone();
        let timer = cx.spawn(async move |bench, cx| {
            cx.background_executor().timer(Duration::from_secs(3)).await;
            let _ = bench.update(cx, |bench, cx| {
                let still_pending = bench.calls.update(cx, |cards, cx| {
                    let removed = cards.pending.remove(&dispatch_id).is_some();
                    if removed {
                        cx.notify();
                    }
                    removed
                });
                if still_pending {
                    bench.send_answer(dispatch_params, cx);
                }
            });
        });
        cards.update(cx, |cards, cx| {
            cards
                .pending
                .insert(id.clone(), PendingCommit { _timer: timer });
            cards.record_outcome(
                DeckOutcome {
                    id: id.clone(),
                    title,
                    later: false,
                    place: place.clone(),
                },
                cx,
            );
        });
        let (handle, undo_id) = (cx.entity().downgrade(), id);
        self.notify(
            crate::toast::undoable(toast_msg, move |_, cx| {
                let _ = handle.update(cx, |bench, cx| bench.undo_call(&undo_id, cx));
            }),
            cx,
        );
    }

    pub(crate) fn undo_call(&mut self, id: &str, cx: &mut Context<Self>) {
        let (cancelled_pending, snoozed_outcome) = self.calls.update(cx, |cards, cx| {
            let cancelled = cards.pending.remove(id).is_some();
            let outcome = cards
                .session_outcomes
                .iter()
                .position(|item| item.id == id)
                .map(|ix| cards.session_outcomes.remove(ix));
            if cancelled || outcome.is_some() {
                cards.opened = Some(id.to_owned());
                cx.notify();
            }
            (cancelled, outcome)
        });
        if cancelled_pending {
            self.notify(crate::toast::info(t!("Undone")), cx);
            return;
        }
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

    /// Sends the answer `params` holds, once, its card sending until the core replies.
    fn send_answer(&mut self, params: AnswerCallParams, cx: &mut Context<Self>) {
        let id = params.id.clone();
        let Some((place, _)) = self.call_at(&id) else {
            return;
        };
        let cards = self.calls.clone();
        if cards.read(cx).sending(&id) {
            return;
        }
        cards.update(cx, |cards, cx| {
            cards.sending.insert(id.clone());
            cx.notify();
        });
        let asked = Target::new(&self.asks, place).request_typed::<call::AnswerCall>(params);
        cx.spawn(async move |bench, cx| {
            let failed = asked.await.err();
            bench
                .update(cx, |bench, cx| {
                    bench.calls.update(cx, |cards, cx| {
                        cards.sending.remove(&id);
                        cx.notify();
                    });
                    if let Some(error) = failed {
                        bench.notify(crate::toast::error(error), cx);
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
