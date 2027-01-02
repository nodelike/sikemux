//! Desk Calls page: queue list and single-ask detail view with side arrows, the shared ask card
//! under a bigger preview, and the composer that writes to whoever asked.

mod actions;
mod chat_rows;
mod header;
mod opened;
mod org_request;
mod queue;
mod snooze;
mod story;
pub(in crate::calls) mod work;

pub(super) use chat_rows::{chat_fold, chat_row, RowFrame};
use snooze::next_deck_until;
pub(super) use story::{link_tile, what_runs_block};
pub(super) use work::{turns_down, work_files, work_stands, work_tag, ACCEPT};

use std::rc::Rc;

use gpui_kit::{FocusHandle, KeyDownEvent, ScrollHandle, StatefulInteractiveElement};
use gpui_transcript::DocSelect;

use super::prose::{self, Prose, ProseStyles, RenderedCall};
use super::*;
use actions::names_simulator;
use header::{carousel_arrow, detail_header, list_header};
use queue::queue_list;
use snooze::snooze_dropdown;
use story::story_card;

const ARTIFACT_FOOT_WIDTH: f32 = 720.;
const SIDE: f32 = 24.;
const ARROW: f32 = 30.;
const ARROW_INSET: f32 = 10.;
const ATTACHMENT_HEIGHT: f32 = 240.;
const HERO_PREVIEW_HEIGHT: f32 = 300.;

pub(crate) fn project_of(bench: &Workbench, agent: &str) -> Option<String> {
    let row = bench.agent_by_id(agent)?;
    (bench.projects().iter())
        .find(|project| project.id == row.project)
        .map(|project| project.path.to_string_lossy().into_owned())
}

pub(crate) fn waiting_on_desk(bench: &Workbench, agent: &str, cx: &App) -> usize {
    (bench.open_calls(&bench.place(), agent, cx).iter())
        .filter(|call| !call.is_updating())
        .count()
        + crate::chat::sign_in_card::pending_count_for(bench, agent, cx)
        + crate::chat::vault_cards::pending_count_for(bench, agent)
        + crate::chat::bug_cards::pending_count_for(bench, agent)
}

pub(crate) fn on_desk(bench: &Workbench, agent: &str, cx: &App) -> Vec<PersonCall> {
    (bench.open_calls(&bench.place(), agent, cx).into_iter())
        .cloned()
        .collect()
}

pub(crate) fn snoozed_on_desk(bench: &Workbench, agent: &str, cx: &App) -> Vec<PersonCall> {
    (bench.snoozed_calls(&bench.place(), agent, cx).into_iter())
        .cloned()
        .collect()
}

pub(crate) fn forwarded_on_desk(bench: &Workbench, agent: &str) -> Vec<PersonCall> {
    (bench.forwarded_calls(&bench.place(), agent).into_iter())
        .cloned()
        .collect()
}

pub struct Page {
    bench: WeakEntity<Workbench>,
    cards: Entity<Cards>,
    agent: String,
    detail: Option<String>,
    detail_was_active: bool,
    last_detail_pos: usize,
    snooze_open: bool,
    pub(super) snooze_custom: bool,
    pub(super) snooze_day: usize,
    pub(super) snooze_time: usize,
    pub(super) snoozed_open: bool,
    pub(super) waiting_open: bool,
    list_scroll: ScrollHandle,
    scroll: ScrollHandle,
    focus: FocusHandle,
    select: DocSelect,
    rendered: Option<Rc<RenderedCall>>,
    /// Whether the column was last drawn too thin for a work request's three ways in a row.
    tight: Rc<std::cell::Cell<bool>>,
    /// Whether the open call or its composer held the person's keys when last drawn.
    keys: bool,
    _cards: Subscription,
    _vault: Subscription,
}

impl Page {
    pub(crate) fn new(bench: &Workbench, agent: &str, cx: &mut Context<Workbench>) -> Entity<Self> {
        let weak = cx.entity().downgrade();
        let cards = bench.calls.clone();
        let vault = bench.vault_cards.signal().clone();
        let agent = agent.to_owned();
        cx.new(|cx| {
            let observed = cx.observe(&cards, |_, _, cx| cx.notify());
            let observed_vault = cx.observe(&vault, |_, _, cx| cx.notify());
            Self {
                bench: weak,
                cards,
                agent,
                detail: None,
                detail_was_active: false,
                last_detail_pos: 0,
                snooze_open: false,
                snooze_custom: false,
                snooze_day: 1,
                snooze_time: 0,
                snoozed_open: false,
                waiting_open: true,
                list_scroll: ScrollHandle::new(),
                scroll: ScrollHandle::new(),
                focus: cx.focus_handle(),
                select: DocSelect::default(),
                rendered: None,
                tight: Rc::default(),
                keys: false,
                _cards: observed,
                _vault: observed_vault,
            }
        })
    }

    pub(crate) fn open_detail(&mut self, id: &str, cx: &mut Context<Self>) {
        self.detail = Some(id.to_owned());
        self.detail_was_active = false;
        self.snooze_open = false;
        self.snooze_custom = false;
        self.rendered = None;
        self.select.clear();
        self.scroll.set_offset(gpui_kit::point(px(0.), px(0.)));
        self.cards.update(cx, |cards, cx| cards.open(id, cx));
        cx.notify();
    }

    pub(crate) fn shows_one(&self) -> bool {
        self.detail.is_some()
    }

    pub(crate) fn shown(&self) -> Option<&str> {
        self.detail.as_deref()
    }

    /// Opens something from a key pressed on this page, once the page is free to be read.
    fn open_from_here(
        &self,
        cx: &mut Context<Self>,
        open: impl FnOnce(&mut Workbench, &mut Context<Workbench>) + 'static,
    ) {
        let bench = self.bench.clone();
        cx.defer(move |cx| {
            open_from(true, &bench, cx, |cx| {
                let _ = bench.update(cx, open);
            })
        });
    }

    /// Goes back to the Work this page was opened from, and says whether there was one.
    fn back_to_work(&self, cx: &mut Context<Self>) -> bool {
        let (bench, agent) = (self.bench.clone(), self.agent.clone());
        let from_work = (bench.read_with(cx, |bench, cx| bench.way_back(&agent, cx)))
            .is_ok_and(|spot| matches!(spot, Some(crate::desk::Spot::Work(_))));
        if from_work {
            cx.defer(move |cx| {
                let _ = bench.update(cx, |bench, cx| bench.go_back_on_desk(&agent, cx));
            });
        }
        from_work
    }

    pub(crate) fn back_to_list(&mut self, cx: &mut Context<Self>) {
        self.detail = None;
        self.detail_was_active = false;
        self.snooze_open = false;
        self.snooze_custom = false;
        self.rendered = None;
        self.select.clear();
        cx.notify();
    }

    fn neighbour(&self, id: &str, forward: bool, cx: &App) -> Option<String> {
        let bench = self.bench.upgrade()?;
        let calls = on_desk(bench.read(cx), &self.agent, cx);
        let pos = calls.iter().position(|call| call.id == id)?;
        let to = match forward {
            true => pos + 1,
            false => pos.checked_sub(1)?,
        };
        calls.get(to).map(|call| call.id.clone())
    }

    pub(super) fn toggle_snooze(&mut self, cx: &mut Context<Self>) {
        self.snooze_open = !self.snooze_open;
        if !self.snooze_open {
            self.snooze_custom = false;
        }
        cx.notify();
    }

    pub(super) fn close_overlays(&mut self, cx: &mut Context<Self>) {
        self.snooze_open = false;
        self.snooze_custom = false;
        cx.notify();
    }

    pub(super) fn snooze_to_next_deck(&mut self, call_id: &str, cx: &mut Context<Self>) {
        let until = next_deck_until(&self.bench, cx);
        let clock = ui::time::clock(until);
        let toast = t!("Moved to the {time} deck", time = clock);
        self.snooze_open = false;
        self.snooze_custom = false;
        let _ = self.bench.update(cx, |bench, cx| {
            bench.snooze_call_deck(call_id, until, toast, cx);
        });
        cx.notify();
    }

    fn go_with(&self, id: &str, cx: &mut Context<Self>) {
        let _ = self.bench.update(cx, |bench, cx| bench.go_with(id, cx));
    }

    fn handle_key(
        &mut self,
        event: &KeyDownEvent,
        open: &PersonCall,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        // What is typed in the card's own field is words, never the page's keys.
        if self.cards.read(cx).field_focused(&open.id, window, cx) {
            if key == "escape" {
                self.focus.focus(window, cx);
                cx.stop_propagation();
            }
            return;
        }
        if goes(event, cx) && !open.settles_on_a_pick() {
            self.go_with(&open.id, cx);
            cx.stop_propagation();
            return;
        }
        let m = &event.keystroke.modifiers;
        if m.platform || m.control || m.alt {
            return;
        }
        let typing = (self.bench.upgrade())
            .is_some_and(|bench| bench.read(cx).typing_reply(&open.id, window, cx));
        if typing && key != "escape" {
            return;
        }
        let composer_busy = self
            .bench
            .upgrade()
            .is_some_and(|bench| bench.read(cx).composer_busy(&open.id, cx));
        let digit = key.len() == 1 && key.chars().all(|key| key.is_ascii_digit());
        if self.cards.read(cx).waits_for_update(open)
            && (digit || (key == "enter" && !composer_busy))
        {
            cx.stop_propagation();
            return;
        }
        if key.len() == 1 {
            if let Some(digit) = key.chars().next().and_then(|c| c.to_digit(10)) {
                if (1..=9).contains(&digit) {
                    let ix = (digit - 1) as usize;
                    if let Some(opt) = open.options.get(ix) {
                        let id = open.id.clone();
                        let opt_id = opt.id.clone();
                        self.cards
                            .update(cx, |cards, cx| cards.set_chosen(&id, opt_id, cx));
                        cx.stop_propagation();
                        return;
                    }
                }
            }
        }
        match key {
            "enter" if open.settles_on_a_pick() => {
                let id = open.id.clone();
                let _ = self.bench.update(cx, |bench, cx| {
                    bench.take_request_call(&id, None, window, cx)
                });
                cx.stop_propagation();
            }
            "enter" => {
                let nothing_held = self.cards.read(cx).answer(open, cx).is_none();
                let id = open.id.clone();
                if nothing_held && open.tab.is_some() {
                    self.open_from_here(cx, move |bench, cx| bench.take_over_call_tab(&id, cx));
                } else if nothing_held && names_simulator(open) {
                    self.open_from_here(cx, move |bench, cx| bench.open_call_front(&id, cx));
                } else {
                    self.go_with(&id, cx);
                }
                cx.stop_propagation();
            }
            "up" | "down" => {
                let press = match key {
                    "up" => Press::Up,
                    _ => Press::Down,
                };
                let moved = (self.cards).update(cx, |cards, cx| cards.press(open, press, cx));
                if moved {
                    cx.stop_propagation();
                }
            }
            "left" | "right" if !composer_busy => {
                if let Some(id) = self.neighbour(&open.id, key == "right", cx) {
                    self.open_detail(&id, cx);
                }
                cx.stop_propagation();
            }
            "s" | "S" if !composer_busy => {
                self.snooze_to_next_deck(&open.id, cx);
                cx.stop_propagation();
            }
            "escape" => {
                if self.snooze_open {
                    self.close_overlays(cx);
                } else if !self.back_to_work(cx) {
                    self.back_to_list(cx);
                }
                cx.stop_propagation();
            }
            _ => {}
        }
    }
}

impl Render for Page {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Tokens::get(cx).clone();
        let Some(bench) = self.bench.upgrade() else {
            return div().into_any_element();
        };
        let (calls, snoozed, forwarded, target, vault_cards) = {
            let read = bench.read(cx);
            (
                on_desk(read, &self.agent, cx),
                snoozed_on_desk(read, &self.agent, cx),
                forwarded_on_desk(read, &self.agent),
                read.target(),
                (crate::chat::sign_in_card::cards_for(read, &self.agent, bench.downgrade(), cx)
                    .into_iter())
                .chain(crate::chat::vault_cards::cards_for(
                    read,
                    &self.agent,
                    bench.downgrade(),
                    cx,
                ))
                .chain(crate::chat::bug_cards::cards_for(
                    read,
                    &self.agent,
                    bench.downgrade(),
                    cx,
                ))
                .collect::<Vec<_>>(),
            )
        };
        let through = Through {
            target: &target,
            cards: &self.cards,
            bench: &self.bench,
            on_desk: true,
        };
        let this = cx.entity().downgrade();

        let detail_view = if let Some(id) = self.detail.clone() {
            if let Some(pos) = calls.iter().position(|call| call.id == id) {
                self.detail_was_active = true;
                self.last_detail_pos = pos;
                let prev = pos
                    .checked_sub(1)
                    .and_then(|i| calls.get(i))
                    .map(|call| call.id.clone());
                let next = calls.get(pos + 1).map(|call| call.id.clone());
                calls
                    .get(pos)
                    .cloned()
                    .map(|call| (call, Some((pos + 1, calls.len(), prev, next))))
            } else if !self.detail_was_active {
                if let Some(call) = snoozed.iter().find(|call| call.id == id) {
                    Some((call.clone(), None))
                } else {
                    self.detail = None;
                    self.detail_was_active = false;
                    None
                }
            } else if !calls.is_empty() {
                let next_pos = self.last_detail_pos.min(calls.len() - 1);
                if let Some(next_call) = calls.get(next_pos).cloned() {
                    self.detail = Some(next_call.id.clone());
                    self.snooze_open = false;
                    self.snooze_custom = false;
                    self.rendered = None;
                    self.select.clear();
                    let prev = next_pos
                        .checked_sub(1)
                        .and_then(|i| calls.get(i))
                        .map(|call| call.id.clone());
                    let next = calls.get(next_pos + 1).map(|call| call.id.clone());
                    Some((next_call, Some((next_pos + 1, calls.len(), prev, next))))
                } else {
                    None
                }
            } else {
                self.detail = None;
                self.detail_was_active = false;
                self.snooze_open = false;
                self.snooze_custom = false;
                None
            }
        } else {
            None
        };

        let from_work = matches!(
            bench.read(cx).way_back(&self.agent, cx),
            Some(crate::desk::Spot::Work(_))
        );
        let Some((open, nav)) = detail_view else {
            self.rendered = None;
            self.select.clear();
            let has_vault = !vault_cards.is_empty();
            let waiting = calls.iter().filter(|call| !call.is_updating()).count();
            let header = list_header(waiting + vault_cards.len(), from_work, &this, &t);
            let show_list =
                !calls.is_empty() || !snoozed.is_empty() || !forwarded.is_empty() || !has_vault;
            let list = show_list.then(|| {
                queue_list(
                    &calls,
                    &snoozed,
                    &forwarded,
                    self.snoozed_open,
                    self.waiting_open,
                    &this,
                    through,
                    cx,
                )
            });
            return div()
                .size_full()
                .flex()
                .flex_col()
                .child(header)
                .child(
                    div()
                        .id("calls-queue-list")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(&self.list_scroll)
                        .when(has_vault, |col| {
                            col.child(
                                div()
                                    .w_full()
                                    .px(px(SIDE))
                                    .pt(px(16.))
                                    .flex()
                                    .flex_col()
                                    .gap(SPACE_3)
                                    .children(vault_cards),
                            )
                        })
                        .children(list),
                )
                .into_any_element();
        };

        let header = detail_header(
            &open,
            nav.as_ref(),
            self.snooze_open,
            from_work,
            &this,
            &self.bench,
            cx,
        );
        let arrows =
            nav.as_ref()
                .filter(|(_, total, _, _)| *total > 1)
                .map(|(_, _, prev, next)| {
                    [
                        prev.clone().map(|id| carousel_arrow(id, false, &this, &t)),
                        next.clone().map(|id| carousel_arrow(id, true, &this, &t)),
                    ]
                });
        let gutter = if arrows.is_some() {
            ARROW_INSET + ARROW + 4.
        } else {
            0.
        };
        let (rendered, changed) = RenderedCall::sync(&mut self.rendered, &open, &open.options);
        if changed {
            self.select.clear();
        }
        let held = self.focus.contains_focused(window, cx)
            || bench.read(cx).typing_reply(&open.id, window, cx);
        let writes = writes_to(&open);
        // With no composer here, the keys the last call's composer held come to the page.
        if changed && writes.is_none() && self.keys && !held {
            self.focus.focus(window, cx);
        }
        self.keys = held || (changed && writes.is_none() && self.keys);
        let styles = ProseStyles::page(&open, &rendered, through, window, cx);
        let prose = Prose::new(&rendered, styles, self.select.clone(), self.focus.clone());
        let card = match work::card(&open, self.tight.get(), through, &prose, window, cx) {
            Some(card) => {
                let waiting = self.cards.read(cx).waits_for_update(&open);
                let actions = match waiting {
                    true => Some(foot(&open, None, through, cx).pb(px(10.))),
                    false => work::actions(&open, &this, through, &self.tight, cx),
                };
                ui::pinned_foot(card, div().children(actions)).into_any_element()
            }
            None => {
                let beside = bench.read(cx).chat_beside_desk(&self.agent);
                let chat = story::Chat {
                    of: &self.agent,
                    beside,
                };
                story_card(&open, chat, through, &prose, window, cx).into_any_element()
            }
        };
        let composer = writes.and_then(|(owner, hint)| {
            let view = bench.update(cx, |bench, cx| bench.reply_view(&owner, hint, window, cx))?;
            Some((owner, view))
        });
        let key_page = this.clone();
        let key_open = open.clone();
        let shown = div()
            .id(SharedString::from(format!("calls-page-{}", open.id)))
            .key_context(prose::CONTEXT)
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .track_focus(&self.focus)
            .on_action(prose.copy_action())
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                let _ =
                    key_page.update(cx, |page, cx| page.handle_key(event, &key_open, window, cx));
            })
            .child(
                div()
                    .w_full()
                    .min_h_full()
                    .px(px(gutter + SIDE))
                    .pt(px(14.))
                    .flex()
                    .flex_col()
                    .child(card),
            );
        let snooze_overlay = self.snooze_open.then(|| {
            snooze_dropdown(
                &open,
                self.snooze_custom,
                self.snooze_day,
                self.snooze_time,
                &this,
                &self.bench,
                &t,
                cx,
            )
        });
        let body = div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(shown)
            .child(prose.drag_overlay(self.scroll.clone()))
            .children(arrows.into_iter().flatten().flatten());
        let page = div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .child(header)
            .child(body)
            .children(snooze_overlay);
        let Some((owner, composer)) = composer else {
            return page.into_any_element();
        };
        let page = page.child(composer_row(composer));
        let words = match open.settles_on_a_pick() {
            true => t!("Drop files to send with your answer"),
            false => t!("Drop files to send with your message"),
        };
        takes_files(page, &owner, words, &self.bench, cx)
    }
}

pub struct Foot {
    bench: WeakEntity<Workbench>,
    agent: String,
}

impl Foot {
    pub(crate) fn new(agent: &str, cx: &mut Context<Workbench>) -> Entity<Self> {
        let bench = cx.entity().downgrade();
        let agent = agent.to_owned();
        cx.new(|_| Self { bench, agent })
    }
}

impl Workbench {
    pub(crate) fn asked_about(&self, page: &str, agent: &str, cx: &App) -> Option<PersonCall> {
        let asks = |call: &PersonCall| call.pages().any(|linked| linked.id == page);
        let opened = self.calls.read(cx).opened.as_deref();
        let mut listed = on_desk(self, agent, cx);
        listed.retain(asks);
        match listed
            .iter()
            .position(|call| Some(call.id.as_str()) == opened)
        {
            Some(picked) => Some(listed.swap_remove(picked)),
            None => listed.into_iter().next(),
        }
    }

    pub(crate) fn open_in_asks(&mut self, id: &str, agent: &str, cx: &mut Context<Self>) {
        let elsewhere = (self.call_at(id))
            .is_some_and(|(_, call)| self.is_child_agent(agent) || !listed_in(call, agent));
        if elsewhere {
            return self.open_ask(id, cx);
        }
        self.calls.update(cx, |cards, cx| cards.open(id, cx));
        self.show_calls(agent, cx);
        let page = crate::desk::call_page(self, agent, cx);
        page.update(cx, |page, cx| page.open_detail(id, cx));
    }
}

impl Render for Foot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let made = self.bench.update(cx, |bench, cx| {
            let page = bench.page_on_desk(&self.agent, cx)?;
            let ask = bench.asked_about(&page, &self.agent, cx);
            let hint = match &ask {
                Some(call) => t!("Message @{name} about this ask", name = call.asker.name),
                None => {
                    let name = bench.agent_by_id(&self.agent)?.name.unwrap_or_default();
                    match bench
                        .pages
                        .standing(&page)
                        .filter(|standing| standing.older)
                    {
                        Some(standing) => t!(
                            "Message @{name} about v{version}",
                            name = name,
                            version = standing.version
                        ),
                        None => t!("Message @{name} about this artifact", name = name),
                    }
                }
            };
            let owner = reply::page_owner(&page, &self.agent);
            let view = bench.reply_view(&owner, hint.into(), window, cx)?;
            Some((owner, view))
        });
        let Some((owner, view)) = made.ok().flatten() else {
            let _ = self.bench.update(cx, |bench, cx| {
                bench.with_engine(cx, |engine| {
                    engine.set_foot(&self.agent, None);
                    Ok(())
                });
            });
            return div().into_any_element();
        };
        let column = composer_column(&owner, view, &self.bench, cx);
        let (bench, agent) = (self.bench.clone(), self.agent.clone());
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .px(px(SIDE) - theme::SPACE_4)
            .on_children_prepainted(move |bounds, _, cx| {
                let rect = bounds.first().map(|column| {
                    (
                        f64::from(column.origin.x),
                        f64::from(column.origin.y),
                        f64::from(column.size.width),
                        f64::from(column.size.height),
                    )
                });
                let Some(bench) = bench.upgrade() else {
                    return;
                };
                bench.read(cx).with_engine(cx, |engine| {
                    engine.set_foot(&agent, rect);
                    Ok(())
                });
            })
            .child(column)
            .into_any_element()
    }
}

/// The composer under `call` and what its empty draft says: the note that goes with a teammate's
/// request, else a message to whoever asked, which leaves the ask open as its card is what
/// answers it. What a teammate did with a request is only read, and an asker with no chat here
/// has nowhere to take a message.
fn writes_to(call: &PersonCall) -> Option<(String, SharedString)> {
    if call.is_work_request() || call.is_org_project_request() {
        return Some((reply::owner(&call.id), request_hint(call)));
    }
    reply::can_follow_up(call).then(|| {
        let hint = t!("Message @{name} about this ask", name = call.asker.name);
        (reply::note_owner(&call.id), hint.into())
    })
}

fn composer_row(composer: Entity<crate::chat::ComposerView>) -> gpui_kit::Div {
    div()
        .flex_none()
        .w_full()
        .px(px(SIDE) - theme::SPACE_4)
        .child((div().relative().w_full()).child(composer.into_element().isolated()))
}

/// The shared composer about an artifact, centred at the artifact foot's width, taking dropped
/// files, for a caller to float over the artifact's bottom.
pub(crate) fn composer_column(
    owner: &str,
    view: Entity<crate::chat::ComposerView>,
    bench: &WeakEntity<Workbench>,
    cx: &mut App,
) -> AnyElement {
    let composer = view.into_element().isolated().into_any_element();
    let words = t!("Drop files to send with your message");
    let stack = div()
        .relative()
        .w_full()
        .max_w(px(ARTIFACT_FOOT_WIDTH) + theme::SPACE_4 * 2.)
        .mx_auto()
        .flex()
        .flex_col()
        .child(composer);
    takes_files(stack, owner, words, bench, cx)
}

/// Occludes drop targets behind `area` (such as the desk's open-file drop) while keeping `area`
/// itself hovered so dropped files attach to `owner`'s composer.
pub(crate) fn takes_files(
    area: gpui_kit::Div,
    owner: &str,
    words: &'static str,
    bench: &WeakEntity<Workbench>,
    cx: &mut App,
) -> AnyElement {
    let area = crate::chat::takes_drops(area.occlude(), owner, bench.clone());
    area.when(cx.has_active_drag(), |area| {
        area.child(gpui_kit::deferred(crate::chat::drop_hint(words, cx)))
    })
    .into_any_element()
}

fn request_hint(call: &PersonCall) -> SharedString {
    match &call.from_person {
        Some(person) => {
            let who = work::first_name(&person.name);
            t!("Add a note for {who} (optional)…", who = who).into()
        }
        None => t!("Add a note (optional)…").into(),
    }
}
