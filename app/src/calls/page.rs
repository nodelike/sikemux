//! Desk Calls page: queue list and single-ask detail view with side arrows, hero preview,
//! inline Why/Against drawer, choice tiles, and pinned reply composer.

mod actions;
mod chat_rows;
mod header;
mod opened;
mod queue;
mod snooze;
mod story;
mod work;

pub(super) use chat_rows::{chat_fold, chat_row, RowFrame};
pub(crate) use snooze::next_deck_until;
pub(super) use work::{work_files, work_stands, work_tag};

use std::rc::Rc;

use gpui_kit::{FocusHandle, KeyDownEvent, ScrollHandle, StatefulInteractiveElement};
use gpui_transcript::DocSelect;

use super::prose::{self, Prose, ProseStyles, RenderedCall};
use super::*;
use actions::{deck_actions, names_simulator};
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
    bench.open_calls(&bench.place(), agent).len()
        + crate::chat::sign_in_card::pending_count_for(bench, agent, cx)
        + crate::chat::vault_cards::pending_count_for(bench, agent)
        + crate::chat::bug_cards::pending_count_for(bench, agent)
}

pub(crate) fn on_desk(bench: &Workbench, agent: &str) -> Vec<PersonCall> {
    (bench.open_calls(&bench.place(), agent).into_iter())
        .cloned()
        .collect()
}

pub(crate) fn snoozed_on_desk(bench: &Workbench, agent: &str) -> Vec<PersonCall> {
    (bench.snoozed_calls(&bench.place(), agent).into_iter())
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
    why_open: bool,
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
                why_open: false,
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
        self.why_open = false;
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

    pub(crate) fn back_to_list(&mut self, cx: &mut Context<Self>) {
        self.detail = None;
        self.detail_was_active = false;
        self.why_open = false;
        self.snooze_open = false;
        self.snooze_custom = false;
        self.rendered = None;
        self.select.clear();
        cx.notify();
    }

    fn neighbour(&self, id: &str, forward: bool, cx: &App) -> Option<String> {
        let bench = self.bench.upgrade()?;
        let cards = self.cards.read(cx);
        let calls: Vec<PersonCall> = on_desk(bench.read(cx), &self.agent)
            .into_iter()
            .filter(|call| !cards.is_pending(&call.id))
            .collect();
        let pos = calls.iter().position(|call| call.id == id)?;
        let to = match forward {
            true => pos + 1,
            false => pos.checked_sub(1)?,
        };
        calls.get(to).map(|call| call.id.clone())
    }

    pub(super) fn toggle_why(&mut self, cx: &mut Context<Self>) {
        self.why_open = !self.why_open;
        if self.why_open {
            self.snooze_open = false;
            self.snooze_custom = false;
        }
        cx.notify();
    }

    pub(super) fn toggle_snooze(&mut self, cx: &mut Context<Self>) {
        self.snooze_open = !self.snooze_open;
        if !self.snooze_open {
            self.snooze_custom = false;
        }
        cx.notify();
    }

    pub(super) fn close_overlays(&mut self, cx: &mut Context<Self>) {
        self.why_open = false;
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

    fn handle_key(
        &mut self,
        event: &KeyDownEvent,
        open: &PersonCall,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let m = &event.keystroke.modifiers;
        if m.platform || m.control || m.alt {
            return;
        }
        let key = event.keystroke.key.as_str();
        let composer_busy = self
            .bench
            .upgrade()
            .is_some_and(|bench| bench.read(cx).composer_busy(&open.id, cx));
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
            "enter" if open.work.is_some() => {
                let id = open.id.clone();
                let _ = self
                    .bench
                    .update(cx, |bench, cx| bench.take_work_call(&id, None, window, cx));
                cx.stop_propagation();
            }
            "space" if open.work.is_some() => {}
            "enter" => {
                if composer_busy {
                    let owner = reply::owner(&open.id);
                    let _ = self
                        .bench
                        .update(cx, |bench, cx| bench.send(&owner, false, window, cx));
                } else if open.tab.is_some() && self.cards.read(cx).chosen(open).is_empty() {
                    let id = open.id.clone();
                    let _ = self
                        .bench
                        .update(cx, |bench, cx| bench.take_over_call_tab(&id, cx));
                } else if names_simulator(open) && self.cards.read(cx).chosen(open).is_empty() {
                    let id = open.id.clone();
                    let _ = self
                        .bench
                        .update(cx, |bench, cx| bench.open_call_front(&id, cx));
                } else if !open.options.is_empty() {
                    let id = open.id.clone();
                    let _ = self
                        .bench
                        .update(cx, |bench, cx| bench.commit_deck_pick(&id, cx));
                }
                cx.stop_propagation();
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
            "space" => {
                self.toggle_why(cx);
                cx.stop_propagation();
            }
            "escape" => {
                if self.snooze_open || self.why_open {
                    self.close_overlays(cx);
                } else {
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
        let (all_calls, snoozed, forwarded, target, vault_cards) = {
            let read = bench.read(cx);
            (
                on_desk(read, &self.agent),
                snoozed_on_desk(read, &self.agent),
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
        let calls: Vec<PersonCall> = {
            let cards = self.cards.read(cx);
            all_calls
                .into_iter()
                .filter(|call| !cards.is_pending(&call.id))
                .collect()
        };
        let through = Through {
            target: &target,
            cards: &self.cards,
            bench: &self.bench,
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
                    self.why_open = false;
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
                self.why_open = false;
                self.snooze_open = false;
                self.snooze_custom = false;
                None
            }
        } else {
            None
        };

        let Some((open, nav)) = detail_view else {
            self.rendered = None;
            self.select.clear();
            let has_vault = !vault_cards.is_empty();
            let header = list_header(calls.len() + vault_cards.len(), &t, cx);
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
            &this,
            &self.bench,
            &t,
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
        let (rendered, changed) = RenderedCall::sync(&mut self.rendered, &open);
        if changed {
            self.select.clear();
        }
        let held = self.focus.contains_focused(window, cx)
            || bench.read(cx).typing_reply(&open.id, window, cx);
        // A notice has no composer, so the keys the last call's composer held come to the page.
        let notice = open.work.is_some() && !open.is_work_request();
        if changed && notice && self.keys && !held {
            self.focus.focus(window, cx);
        }
        self.keys = held || (changed && notice && self.keys);
        let styles = ProseStyles::page(&open, through, window, cx);
        let prose = Prose::new(&rendered, styles, self.select.clone(), self.focus.clone());
        let card = match work::card(&open, self.tight.get(), through, &prose, window, cx) {
            Some(card) => card,
            None => story_card(&open, self.why_open, &this, through, &prose, window, cx),
        };
        let answering = Answering::new(&open, &this, through, &self.tight, window, cx);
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
                    .child(ui::pinned_foot(card, answering.actions)),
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
        let words = t!("Drop files to send with your answer");
        let page = page.child(composer_row(answering.composer));
        takes_files(page, &reply::owner(&open.id), words, &self.bench, cx)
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
        let mut listed = on_desk(self, agent);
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
            .filter(|(_, call)| self.is_child_agent(agent) || !listed_in(call, agent))
            .map(|(_, call)| call.desk().to_owned());
        self.calls.update(cx, |cards, cx| cards.open(id, cx));
        match elsewhere {
            Some(desk) => {
                let target = self.root_desk_of(&desk).unwrap_or(desk);
                if !self.is_child_agent(&target) {
                    self.open_agent(&target, cx);
                    self.show_calls(&target, cx);
                    let page = crate::desk::call_page(self, &target, cx);
                    page.update(cx, |page, cx| page.open_detail(id, cx));
                }
            }
            None => {
                self.show_calls(agent, cx);
                let page = crate::desk::call_page(self, agent, cx);
                page.update(cx, |page, cx| page.open_detail(id, cx));
            }
        }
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

struct Answering {
    actions: gpui_kit::Div,
    composer: AnyElement,
}

impl Answering {
    fn new(
        open: &PersonCall,
        page: &WeakEntity<Page>,
        through: Through,
        tight: &Rc<std::cell::Cell<bool>>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let hint = reply_hint(open, &through.cards.read(cx).chosen(open));
        // What a teammate did with a request is only read, so it takes no words back.
        let read_only = open.work.is_some() && !open.is_work_request();
        let reply = (!read_only)
            .then(|| {
                (through.bench)
                    .update(cx, |bench, cx| {
                        bench.reply_view(&reply::owner(&open.id), hint, window, cx)
                    })
                    .ok()
                    .flatten()
            })
            .flatten();
        let actions = work::actions(open, page, through, tight, cx)
            .unwrap_or_else(|| deck_actions(open, page, through, cx));
        let composer = match reply {
            Some(view) => view.into_element().isolated().into_any_element(),
            None => div().into_any_element(),
        };
        Self { actions, composer }
    }
}

fn composer_row(answered_with: AnyElement) -> gpui_kit::Div {
    div()
        .flex_none()
        .w_full()
        .px(px(SIDE) - theme::SPACE_4)
        .child(div().relative().w_full().child(answered_with))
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
        let hint = bench
            .upgrade()
            .map(|bench| crate::chat::drop_hint(words, owner, bench.read(cx), cx));
        area.children(hint.map(gpui_kit::deferred))
    })
    .into_any_element()
}

fn reply_hint(call: &PersonCall, chosen: &[String]) -> SharedString {
    if let (true, Some(person)) = (call.is_work_request(), &call.from_person) {
        let who = person.name.split_whitespace().next().unwrap_or_default();
        return t!("Add a note for {who} (optional)…", who = who).into();
    }
    let worded = call.options.is_empty();
    match (worded, chosen.is_empty()) {
        (true, _) => t!("Answer or drop a screenshot · ⏎ sends and closes · ⌘⏎ keeps it open"),
        (false, true) => t!("Write in your own words, or pick one above…"),
        (false, false) => t!("Add a note to go with your pick…"),
    }
    .into()
}

pub(super) fn kbd_chip(key: &str, on_accent: bool, t: &Tokens) -> gpui_kit::Div {
    let (bg, border, fg) = if on_accent {
        (
            gpui_kit::transparent_black(),
            Hsla {
                a: 0.35,
                ..t.on_accent
            },
            t.on_accent,
        )
    } else {
        (
            gpui_kit::transparent_black(),
            t.border_strong,
            t.text_tertiary,
        )
    };
    div()
        .h(px(17.))
        .min_w(px(17.))
        .px(px(4.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .bg(bg)
        .border(theme::border())
        .border_color(border)
        .text_size(theme::ui_text(10.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .child(key.to_owned())
}
