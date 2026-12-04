//! The desk's Calls page: the open call of a project from the top of the pane, the page it links
//! under its question, then why it came up and what its asker opened; pinned at the bottom, its
//! choices as tiles with Go under them, over the composer it is answered with. The desk's tabs
//! name the other calls waiting.

use super::prose::{self, Prose, ProseStyles, RenderedCall};
use super::*;
use crate::chat::composer::{self, Act};
use crate::ui::selectable;
use crate::ui::Clicks;
use chrono::{Duration as ChronoDuration, Local, NaiveTime, TimeZone};
use gpui_kit::{
    FocusHandle, KeyDownEvent, MouseButton, ScrollHandle, StatefulInteractiveElement, Task,
};
use gpui_transcript::DocSelect;
use sikemux_view::calls::{
    CallChange, CallChangedFile, CallLink, CallOpened, CallOption, DO_NOT_DOING,
};
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

const COLUMN: f32 = 720.;
const SIDE: f32 = 24.;
const PROSE: f32 = 620.;
const ATTACHMENT_HEIGHT: f32 = 240.;
const HERO_PREVIEW_HEIGHT: f32 = 300.;
const HOLD_DURATION: Duration = Duration::from_millis(800);
const CUSTOM_SNOOZE_TIMES: [(u32, u32, &str); 4] = [
    (9, 0, "09:00"),
    (13, 0, "13:00"),
    (17, 30, "17:30"),
    (21, 0, "21:00"),
];
/// The hover group of a call's row in a chat, which offers Open in Asks while hovered.
const CHAT_ROW: &str = "call-chat-row";

/// The project path of agent `agent`'s desk.
pub(crate) fn project_of(bench: &Workbench, agent: &str) -> Option<String> {
    let row = bench.agent_by_id(agent)?;
    (bench.projects().iter())
        .find(|project| project.id == row.project)
        .map(|project| project.path.to_string_lossy().into_owned())
}

/// How many active calls wait on the person in agent `agent`'s chat.
pub(crate) fn waiting_on_desk(bench: &Workbench, agent: &str) -> usize {
    bench.open_calls(&bench.place(), agent).len()
        + crate::chat::vault_cards::pending_count_for(bench, agent)
}

/// The active calls waiting on the person in agent `agent`'s chat, newest first.
pub(crate) fn on_desk(bench: &Workbench, agent: &str) -> Vec<PersonCall> {
    (bench.open_calls(&bench.place(), agent).into_iter())
        .cloned()
        .collect()
}

/// The snoozed calls in agent `agent`'s chat, soonest to resurface first.
pub(crate) fn snoozed_on_desk(bench: &Workbench, agent: &str) -> Vec<PersonCall> {
    (bench.snoozed_calls(&bench.place(), agent).into_iter())
        .cloned()
        .collect()
}

/// The forwarded calls waiting on teammates in agent `agent`'s chat.
pub(crate) fn forwarded_on_desk(bench: &Workbench, agent: &str) -> Vec<PersonCall> {
    (bench.forwarded_calls(&bench.place(), agent).into_iter())
        .cloned()
        .collect()
}

/// The Calls page of one agent's desk: queue list -> Story Deck card view with progress segments,
/// hero-first previews, inline Why/Against drawer, 0.8s hold-to-confirm on gated asks, and All clear.
pub struct Page {
    bench: WeakEntity<Workbench>,
    cards: Entity<Cards>,
    agent: String,
    detail: Option<String>,
    detail_was_active: bool,
    last_detail_pos: usize,
    deck_done: bool,
    why_open: bool,
    snooze_open: bool,
    snooze_custom: bool,
    snooze_day: usize,
    snooze_time: usize,
    hold: Option<HoldState>,
    snoozed_open: bool,
    waiting_open: bool,
    list_scroll: ScrollHandle,
    scroll: ScrollHandle,
    focus: FocusHandle,
    select: DocSelect,
    rendered: Option<Rc<RenderedCall>>,
    _cards: Subscription,
    _vault: Subscription,
}

struct HoldState {
    call_id: String,
    started: Instant,
    completed: bool,
    _task: Task<()>,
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
                deck_done: false,
                why_open: false,
                snooze_open: false,
                snooze_custom: false,
                snooze_day: 1,
                snooze_time: 0,
                hold: None,
                snoozed_open: false,
                waiting_open: true,
                list_scroll: ScrollHandle::new(),
                scroll: ScrollHandle::new(),
                focus: cx.focus_handle(),
                select: DocSelect::default(),
                rendered: None,
                _cards: observed,
                _vault: observed_vault,
            }
        })
    }

    pub(crate) fn open_detail(&mut self, id: &str, cx: &mut Context<Self>) {
        self.detail = Some(id.to_owned());
        self.detail_was_active = false;
        self.deck_done = false;
        self.why_open = false;
        self.snooze_open = false;
        self.snooze_custom = false;
        self.hold = None;
        self.rendered = None;
        self.select.clear();
        self.scroll.set_offset(gpui_kit::point(px(0.), px(0.)));
        self.cards.update(cx, |cards, cx| cards.open(id, cx));
        cx.notify();
    }

    pub(crate) fn back_to_list(&mut self, cx: &mut Context<Self>) {
        self.detail = None;
        self.detail_was_active = false;
        self.deck_done = false;
        self.why_open = false;
        self.snooze_open = false;
        self.snooze_custom = false;
        self.hold = None;
        self.rendered = None;
        self.select.clear();
        cx.notify();
    }

    fn clear_deck_done(&mut self, cx: &mut Context<Self>) {
        self.deck_done = false;
        self.cards
            .update(cx, |cards, cx| cards.clear_session_outcomes(cx));
        cx.notify();
    }

    fn toggle_why(&mut self, cx: &mut Context<Self>) {
        self.why_open = !self.why_open;
        if self.why_open {
            self.snooze_open = false;
            self.snooze_custom = false;
        }
        cx.notify();
    }

    fn toggle_snooze(&mut self, cx: &mut Context<Self>) {
        self.snooze_open = !self.snooze_open;
        if !self.snooze_open {
            self.snooze_custom = false;
        }
        cx.notify();
    }

    fn close_overlays(&mut self, cx: &mut Context<Self>) {
        self.why_open = false;
        self.snooze_open = false;
        self.snooze_custom = false;
        cx.notify();
    }

    fn hold_progress(&self, call_id: &str) -> f32 {
        match &self.hold {
            Some(hold) if hold.call_id == call_id => {
                (hold.started.elapsed().as_secs_f32() / HOLD_DURATION.as_secs_f32()).clamp(0., 1.)
            }
            _ => 0.,
        }
    }

    fn start_hold(&mut self, call_id: String, cx: &mut Context<Self>) {
        let bench = self.bench.clone();
        let target_id = call_id.clone();
        let started = Instant::now();
        let task = cx.spawn(async move |page, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(32))
                .await;
            let elapsed = started.elapsed();
            let done = elapsed >= HOLD_DURATION;
            let keep_going = page
                .update(cx, |page, cx| {
                    let Some(hold) = page.hold.as_mut() else {
                        return false;
                    };
                    if hold.call_id != target_id {
                        return false;
                    }
                    if done {
                        hold.completed = true;
                        page.hold = None;
                        let _ = bench.update(cx, |bench, cx| {
                            bench.commit_deck_pick(&target_id, cx);
                        });
                        cx.notify();
                        return false;
                    }
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !keep_going {
                break;
            }
        });
        self.hold = Some(HoldState {
            call_id,
            started,
            completed: false,
            _task: task,
        });
        cx.notify();
    }

    fn cancel_hold(&mut self, call_id: &str, cx: &mut Context<Self>) {
        let cancelled =
            matches!(&self.hold, Some(hold) if hold.call_id == call_id && !hold.completed);
        if cancelled {
            self.hold = None;
            let _ = self.bench.update(cx, |bench, cx| {
                bench.notify(crate::toast::info(t!("Keep holding to approve")), cx);
            });
            cx.notify();
        }
    }

    fn snooze_to_next_deck(&mut self, call_id: &str, cx: &mut Context<Self>) {
        let until = next_deck_until(&self.bench, cx);
        let clock = ui::time::clock(until);
        let label = t!("Next deck {time}", time = clock);
        let toast = t!("Moved to the {time} deck", time = clock);
        self.snooze_open = false;
        self.snooze_custom = false;
        let _ = self.bench.update(cx, |bench, cx| {
            bench.snooze_call_deck(call_id, until, label, toast, cx);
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
            "enter" => {
                if composer_busy {
                    let id = open.id.clone();
                    let _ = self
                        .bench
                        .update(cx, |bench, cx| bench.reply(&id, window, cx));
                } else {
                    let active_opt = self.cards.read(cx).effective_pick(open);
                    if option_requires_hold(open, active_opt) {
                        let _ = self.bench.update(cx, |bench, cx| {
                            bench.notify(crate::toast::info(t!("Hold the button to approve")), cx);
                        });
                    } else if open.kind == CallKind::Look {
                        let id = open.id.clone();
                        let _ = self.bench.update(cx, |bench, cx| {
                            if open.page.is_some() {
                                bench.open_look(&id, cx);
                            } else {
                                bench.seen_look(&id, cx);
                            }
                        });
                    } else if open.kind == CallKind::Do
                        && open.tab.is_some()
                        && self.cards.read(cx).chosen(open).is_empty()
                    {
                        let id = open.id.clone();
                        let _ = self
                            .bench
                            .update(cx, |bench, cx| bench.take_over_call_tab(&id, cx));
                    } else if !open.options.is_empty() {
                        let id = open.id.clone();
                        let _ = self
                            .bench
                            .update(cx, |bench, cx| bench.commit_deck_pick(&id, cx));
                    }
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
                crate::chat::vault_cards::cards_for(read, &self.agent, bench.downgrade(), cx),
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
                    self.hold = None;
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
                self.hold = None;
                if !self.cards.read(cx).session_outcomes().is_empty() {
                    self.deck_done = true;
                }
                None
            }
        } else {
            None
        };

        if detail_view.is_none() && self.deck_done {
            let outcomes = self.cards.read(cx).session_outcomes().to_vec();
            if !outcomes.is_empty() {
                return all_clear_view(
                    &outcomes,
                    &forwarded,
                    self.waiting_open,
                    &this,
                    &self.bench,
                    &t,
                    cx,
                );
            }
            self.deck_done = false;
        }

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
                                    .max_w(px(COLUMN + 2. * SIDE))
                                    .mx_auto()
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

        let outcomes_count = self.cards.read(cx).session_outcomes().len();
        let header = detail_header(
            &open,
            nav.as_ref(),
            self.snooze_open,
            &this,
            &self.bench,
            &t,
            cx,
        );
        let progress = nav
            .as_ref()
            .map(|(pos, total, _, _)| story_segments(outcomes_count, *pos - 1, *total, &t));
        let (rendered, changed) = RenderedCall::sync(&mut self.rendered, &open);
        if changed {
            self.select.clear();
        }
        let styles = ProseStyles::page(&open, through, window, cx);
        let prose = Prose::new(&rendered, styles, self.select.clone(), self.focus.clone());
        let hold_progress = self.hold_progress(&open.id);
        let card = story_card(&open, self.why_open, &this, through, &prose, window, cx);
        let answering = Answering::new(&open, hold_progress, &this, through, window, cx);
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
                    .max_w(px(COLUMN + 2. * SIDE))
                    .min_h_full()
                    .mx_auto()
                    .px(px(SIDE))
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
            .child(prose.drag_overlay(self.scroll.clone()));
        let page = div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .child(header)
            .children(progress)
            .child(body)
            .children(snooze_overlay);
        match answering.with {
            With::Composer(composer) => {
                let words = t!("Drop files to send with your answer");
                let page = page.child(composer_row(composer));
                takes_files(page, &reply::owner(&open.id), words, &self.bench, cx)
            }
            With::Secret(field) => page.child(composer_row(field)).into_any_element(),
        }
    }
}

fn header_bar(inner: gpui_kit::Div, t: &Tokens) -> gpui_kit::Div {
    div()
        .h(px(36.))
        .flex_none()
        .w_full()
        .border_b(crate::theme::border())
        .border_color(t.border)
        .child(
            inner
                .h_full()
                .w_full()
                .max_w(px(COLUMN + 2. * SIDE))
                .mx_auto()
                .px(px(12.))
                .flex()
                .items_center()
                .gap(px(6.)),
        )
}

fn list_header(active_count: usize, t: &Tokens, _cx: &App) -> gpui_kit::Div {
    header_bar(
        div().child(list::header_label(active_count, t).pl(px(10.))),
        t,
    )
}

fn detail_header(
    call: &PersonCall,
    nav: Option<&(usize, usize, Option<String>, Option<String>)>,
    snooze_open: bool,
    page: &WeakEntity<Page>,
    bench: &WeakEntity<Workbench>,
    t: &Tokens,
    cx: &App,
) -> gpui_kit::Div {
    let hover = t.surface_hover;
    let ink = t.text_primary;
    let page_back = page.clone();
    let back = BaseButton::new("calls-detail-back")
        .h(px(24.))
        .pl(px(4.))
        .pr(px(8.))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .rounded(radius_2())
        .text_size(theme::ui_text(12.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.text_secondary)
        .hover(move |style| style.bg(hover).text_color(ink))
        .on_click(move |_, _, cx| {
            let _ = page_back.update(cx, |page, cx| page.back_to_list(cx));
        })
        .child(ui::icon(Icon::ArrowLeft, 13.))
        .child(t!("Asks"));

    let proof = call.proof.as_ref().map(|badge| ui::proof_badge(badge, cx));
    let crumb = div()
        .flex()
        .items_center()
        .gap(px(7.))
        .min_w_0()
        .pl(px(8.))
        .border_l(crate::theme::border())
        .border_color(t.border)
        .child(kind_mark(call.kind, cx))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(theme::ui_text(12.5))
                .text_color(t.text_secondary)
                .child(prose::plain_name(call)),
        )
        .children(proof);

    let right: AnyElement = match nav {
        Some((pos, total, prev, next)) => {
            let nav_btn = |id: &'static str,
                           target_id: Option<String>,
                           rotate_up: bool,
                           tip: &'static str| {
                let page_nav = page.clone();
                let enabled = target_id.is_some();
                let color = if enabled {
                    t.text_tertiary
                } else {
                    t.text_disabled
                };
                let icon =
                    ui::icon(Icon::ChevronDown, 13.)
                        .text_color(color)
                        .when(rotate_up, |icon| {
                            icon.with_transformation(gpui_kit::Transformation::rotate(
                                gpui_kit::Radians(std::f32::consts::PI),
                            ))
                        });
                BaseButton::new(id)
                    .size(px(24.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .rounded(radius_2())
                    .disabled(!enabled)
                    .when(enabled, |btn| {
                        btn.hover(move |style| style.bg(hover))
                            .tooltip(ui::tooltip(tip))
                    })
                    .on_click(move |_, _, cx| {
                        if let Some(target_id) = &target_id {
                            let _ = page_nav.update(cx, |page, cx| page.open_detail(target_id, cx));
                        }
                    })
                    .child(icon)
            };
            let send_btn = call.can_forward().then(|| {
                let bench_send = bench.clone();
                let call_id = call.id.clone();
                let call_project = (!call.project.is_empty()).then(|| call.project.clone());
                let asker_name = call.asker.name.clone();
                BaseButton::new("calls-detail-send-teammate")
                    .h(px(24.))
                    .px(px(8.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(5.))
                    .rounded(radius_2())
                    .text_size(theme::ui_text(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.text_secondary)
                    .hover(move |s| s.bg(hover).text_color(ink))
                    .tooltip(ui::tooltip(t!("Send to teammate")))
                    .on_click(move |_, window, cx| {
                        let _ = bench_send.update(cx, |bench, cx| {
                            bench.open_send_to_teammate(
                                crate::send_to::SendSubject::Ask {
                                    id: call_id.clone(),
                                    project: call_project.clone(),
                                    asker_name: asker_name.clone(),
                                },
                                window,
                                cx,
                            );
                        });
                    })
                    .child(ui::icon(Icon::Share, 12.5).text_color(t.text_tertiary))
                    .child(t!("Send"))
            });
            let page_snz = page.clone();
            let snz_btn = BaseButton::new("calls-detail-snooze-trigger")
                .h(px(24.))
                .px(px(8.))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(5.))
                .rounded(radius_2())
                .text_size(theme::ui_text(12.))
                .font_weight(FontWeight::MEDIUM)
                .map(|btn| match snooze_open {
                    true => btn.bg(t.surface_chosen).text_color(t.text_primary),
                    false => btn
                        .text_color(t.text_secondary)
                        .hover(move |s| s.bg(hover).text_color(ink)),
                })
                .on_click(move |_, _, cx| {
                    let _ = page_snz.update(cx, |page, cx| page.toggle_snooze(cx));
                })
                .child(ui::icon(Icon::Clock, 12.5).text_color(t.text_tertiary))
                .child(t!("Snooze"));
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(
                    div()
                        .px(px(2.))
                        .text_size(theme::ui_text(12.))
                        .font_features(theme::tabular())
                        .text_color(t.text_tertiary)
                        .whitespace_nowrap()
                        .child(t!("{pos} of {total}", pos = pos, total = total)),
                )
                .child(nav_btn(
                    "calls-detail-prev",
                    prev.clone(),
                    true,
                    t!("Previous ask"),
                ))
                .child(nav_btn(
                    "calls-detail-next",
                    next.clone(),
                    false,
                    t!("Next ask"),
                ))
                .children(send_btn)
                .child(snz_btn)
                .into_any_element()
        }
        None => {
            let until = call.snoozed_until.map(|until| {
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .text_size(theme::ui_text(11.5))
                    .font_features(theme::tabular())
                    .text_color(t.text_tertiary)
                    .whitespace_nowrap()
                    .child(ui::icon(Icon::Clock, 12.).text_color(t.text_tertiary))
                    .child(t!("Until {time}", time = ui::time::clock(until)))
            });
            let (bench_wake, id_wake) = (bench.clone(), call.id.clone());
            let unsnooze = BaseButton::new(SharedString::from(format!(
                "call-detail-unsnooze-{}",
                call.id
            )))
            .h(px(22.))
            .px(px(8.))
            .flex()
            .flex_none()
            .items_center()
            .rounded(radius_2())
            .border(crate::theme::border())
            .border_color(t.border)
            .text_size(theme::ui_text(11.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.text_secondary)
            .hover(move |style| style.bg(hover).text_color(ink))
            .on_click(move |_, _, cx| {
                let _ = bench_wake.update(cx, |bench, cx| bench.snooze_call(&id_wake, None, cx));
            })
            .child(t!("Unsnooze"));
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.))
                .children(until)
                .child(unsnooze)
                .into_any_element()
        }
    };

    header_bar(
        div()
            .child(back)
            .child(crumb)
            .child(div().flex_1().min_w(px(8.)))
            .child(right),
        t,
    )
}

fn story_segments(done: usize, current_ix: usize, remaining: usize, t: &Tokens) -> gpui_kit::Div {
    let total = (done + remaining).max(1);
    let current = done + current_ix;
    let bars = (0..total).map(|ix| {
        let color = if ix < done {
            t.text_tertiary
        } else if ix == current {
            t.accent
        } else {
            t.border_strong
        };
        div().flex_1().h(px(2.)).bg(color)
    });
    div().w_full().flex().gap(px(2.)).children(bars)
}

fn next_deck_until(bench: &WeakEntity<Workbench>, cx: &App) -> u64 {
    if let Some(until) = bench.upgrade().and_then(|bench| {
        let read = bench.read(cx);
        read.view_at(&read.place())
            .and_then(|v| v.attention.as_ref())
            .and_then(|a| a.next_deck_at)
    }) {
        if until > ui::time::now_ms() {
            return until;
        }
    }
    let now = Local::now();
    let today = now.date_naive();
    for (h, m) in [(10, 30), (17, 30)] {
        if let Some(naive) = NaiveTime::from_hms_opt(h, m, 0).map(|t| today.and_time(t)) {
            if let Some(dt) = Local.from_local_datetime(&naive).single() {
                if dt > now {
                    return dt.timestamp_millis().max(0) as u64;
                }
            }
        }
    }
    let tomorrow = today + ChronoDuration::days(1);
    NaiveTime::from_hms_opt(10, 30, 0)
        .and_then(|t| Local.from_local_datetime(&tomorrow.and_time(t)).single())
        .map(|dt| dt.timestamp_millis().max(0) as u64)
        .unwrap_or_else(|| ui::time::now_ms() + 3_600_000)
}

fn tomorrow_morning_until() -> u64 {
    let tomorrow = Local::now().date_naive() + ChronoDuration::days(1);
    NaiveTime::from_hms_opt(9, 0, 0)
        .and_then(|t| Local.from_local_datetime(&tomorrow.and_time(t)).single())
        .map(|dt| dt.timestamp_millis().max(0) as u64)
        .unwrap_or_else(|| ui::time::now_ms() + 12 * 3_600_000)
}

fn custom_snooze_days() -> Vec<(String, chrono::NaiveDate)> {
    let today = Local::now().date_naive();
    (0..4)
        .map(|offset| {
            let date = today + ChronoDuration::days(offset);
            let label = date.format("%a %-d").to_string();
            (label, date)
        })
        .collect()
}

fn custom_snooze_until(day_ix: usize, time_ix: usize) -> (u64, String) {
    let days = custom_snooze_days();
    let (day_label, date) = days
        .get(day_ix)
        .or_else(|| days.first())
        .cloned()
        .unwrap_or_else(|| (String::new(), Local::now().date_naive()));
    let (h, m, time_label) = CUSTOM_SNOOZE_TIMES
        .get(time_ix)
        .copied()
        .unwrap_or(CUSTOM_SNOOZE_TIMES[0]);
    let ts = NaiveTime::from_hms_opt(h, m, 0)
        .and_then(|t| Local.from_local_datetime(&date.and_time(t)).single())
        .map(|dt| dt.timestamp_millis().max(0) as u64)
        .unwrap_or_else(|| ui::time::now_ms() + 3_600_000);
    let short_day = day_label.split_whitespace().next().unwrap_or(&day_label);
    (ts, format!("{short_day} {time_label}"))
}

#[allow(clippy::too_many_arguments)]
fn snooze_dropdown(
    call: &PersonCall,
    custom_open: bool,
    day_ix: usize,
    time_ix: usize,
    page: &WeakEntity<Page>,
    bench: &WeakEntity<Workbench>,
    t: &Tokens,
    cx: &App,
) -> AnyElement {
    let hover = t.surface_hover;
    let ink = t.text_primary;
    let deck_until = next_deck_until(bench, cx);
    let deck_clock = ui::time::clock(deck_until);
    let hour_until = ui::time::now_ms() + 3_600_000;
    let hour_clock = ui::time::clock(hour_until);
    let tom_until = tomorrow_morning_until();
    let tom_clock = ui::time::clock(tom_until);

    let preset_row = |id: &'static str,
                      title: String,
                      hint: String,
                      until: u64,
                      outcome: String,
                      toast: String| {
        let (page, bench, call_id) = (page.clone(), bench.clone(), call.id.clone());
        BaseButton::new(id)
            .w_full()
            .h(px(30.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(8.))
            .rounded(px(5.))
            .text_size(theme::ui_text(13.))
            .text_color(t.text_primary)
            .hover(move |s| s.bg(hover))
            .on_click(move |_, _, cx| {
                let _ = page.update(cx, |page, cx| page.close_overlays(cx));
                let _ = bench.update(cx, |bench, cx| {
                    bench.snooze_call_deck(&call_id, until, outcome.clone(), toast.clone(), cx);
                });
            })
            .child(div().flex_1().child(title))
            .child(
                div()
                    .text_size(theme::ui_text(12.))
                    .font_features(theme::tabular())
                    .text_color(t.text_tertiary)
                    .child(hint),
            )
    };

    let page_custom = page.clone();
    let custom_toggle = BaseButton::new("calls-snooze-custom-toggle")
        .w_full()
        .h(px(30.))
        .px(px(10.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(px(5.))
        .text_size(theme::ui_text(13.))
        .text_color(t.text_primary)
        .hover(move |s| s.bg(hover))
        .on_click(move |_, _, cx| {
            let _ = page_custom.update(cx, |page, cx| {
                page.snooze_custom = !page.snooze_custom;
                cx.notify();
            });
        })
        .child(div().flex_1().child(t!("Custom")))
        .child(
            ui::icon(Icon::Chevron, 11.)
                .text_color(t.text_tertiary)
                .when(custom_open, |ic| {
                    ic.with_transformation(gpui_kit::Transformation::rotate(gpui_kit::Radians(
                        std::f32::consts::FRAC_PI_2,
                    )))
                }),
        );

    let custom_panel = custom_open.then(|| {
        let days = custom_snooze_days();
        let day_btns = days.into_iter().enumerate().map(|(ix, (label, _))| {
            let on = ix == day_ix;
            let page = page.clone();
            BaseButton::new(SharedString::from(format!("calls-snz-day-{ix}")))
                .flex_1()
                .h(px(26.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .border(theme::border())
                .text_size(theme::ui_text(12.))
                .map(|b| match on {
                    true => b
                        .bg(t.surface_chosen)
                        .border_color(t.border_strong)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ink),
                    false => b
                        .bg(t.surface_sunken)
                        .border_color(t.line_soft)
                        .text_color(t.text_secondary)
                        .hover(move |s| s.bg(hover)),
                })
                .on_click(move |_, _, cx| {
                    let _ = page.update(cx, |page, cx| {
                        page.snooze_day = ix;
                        cx.notify();
                    });
                })
                .child(label)
        });
        let time_btns = CUSTOM_SNOOZE_TIMES
            .iter()
            .enumerate()
            .map(|(ix, (_, _, label))| {
                let on = ix == time_ix;
                let page = page.clone();
                BaseButton::new(SharedString::from(format!("calls-snz-time-{ix}")))
                    .flex_1()
                    .h(px(26.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .border(theme::border())
                    .text_size(theme::ui_text(12.))
                    .font_features(theme::tabular())
                    .map(|b| match on {
                        true => b
                            .bg(t.surface_chosen)
                            .border_color(t.border_strong)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(ink),
                        false => b
                            .bg(t.surface_sunken)
                            .border_color(t.line_soft)
                            .text_color(t.text_secondary)
                            .hover(move |s| s.bg(hover)),
                    })
                    .on_click(move |_, _, cx| {
                        let _ = page.update(cx, |page, cx| {
                            page.snooze_time = ix;
                            cx.notify();
                        });
                    })
                    .child(*label)
            });
        let (until, chosen_label) = custom_snooze_until(day_ix, time_ix);
        let (page_apply, bench_apply, call_id) = (page.clone(), bench.clone(), call.id.clone());
        let accent = t.accent;
        let apply = BaseButton::new("calls-snz-custom-apply")
            .h(px(26.))
            .px(px(6.))
            .flex()
            .items_center()
            .rounded(px(5.))
            .text_size(theme::ui_text(12.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(accent)
            .hover(move |s| s.bg(hover))
            .child(t!("Snooze until {when}", when = chosen_label.clone()))
            .on_click(move |_, _, cx| {
                let _ = page_apply.update(cx, |page, cx| page.close_overlays(cx));
                let outcome = t!("Until {when}", when = chosen_label);
                let toast = t!("Snoozed until {when}", when = chosen_label);
                let _ = bench_apply.update(cx, |bench, cx| {
                    bench.snooze_call_deck(&call_id, until, outcome, toast, cx);
                });
            });
        div()
            .pt(px(6.))
            .mt(px(4.))
            .border_t(theme::border())
            .border_color(t.line_soft)
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(div().flex().gap(px(4.)).children(day_btns))
            .child(div().flex().gap(px(4.)).children(time_btns))
            .child(div().pt(px(2.)).flex().justify_end().child(apply))
    });

    let page_bg = page.clone();
    div()
        .id("calls-snooze-backdrop")
        .absolute()
        .inset_0()
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            let _ = page_bg.update(cx, |page, cx| page.close_overlays(cx));
        })
        .child(
            div()
                .id("calls-snooze-menu")
                .absolute()
                .top(px(40.))
                .right(px(10.))
                .w(px(210.))
                .p(px(5.))
                .rounded(px(10.))
                .bg(t.surface_raised)
                .border(theme::border())
                .border_color(t.border_strong)
                .shadow(t.shadow_float())
                .flex()
                .flex_col()
                .gap(px(2.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(preset_row(
                    "calls-snz-deck",
                    t!("Next deck").to_owned(),
                    deck_clock.clone(),
                    deck_until,
                    t!("Next deck {time}", time = deck_clock),
                    t!("Snoozed to the {time} deck", time = deck_clock),
                ))
                .child(preset_row(
                    "calls-snz-1h",
                    t!("In 1 hour").to_owned(),
                    hour_clock.clone(),
                    hour_until,
                    t!("Until {time}", time = hour_clock),
                    t!("Snoozed for 1 hour, back at {time}", time = hour_clock),
                ))
                .child(preset_row(
                    "calls-snz-tom",
                    t!("Tomorrow").to_owned(),
                    tom_clock.clone(),
                    tom_until,
                    t!("Tomorrow {time}", time = tom_clock),
                    t!("Snoozed until tomorrow {time}", time = tom_clock),
                ))
                .child(custom_toggle)
                .children(custom_panel),
        )
        .into_any_element()
}

fn all_clear_view(
    outcomes: &[DeckOutcome],
    forwarded: &[PersonCall],
    waiting_open: bool,
    page: &WeakEntity<Page>,
    bench: &WeakEntity<Workbench>,
    t: &Tokens,
    cx: &App,
) -> AnyElement {
    let decided = outcomes.iter().filter(|o| !o.later).count();
    let snoozed = outcomes.iter().filter(|o| o.later).count();
    let next_clock = ui::time::clock(next_deck_until(bench, cx));
    let summary = if snoozed > 0 {
        t!(
            "{decided} decided, {snoozed} snoozed · next deck {time}",
            decided = decided,
            snoozed = snoozed,
            time = next_clock
        )
    } else {
        t!(
            "{decided} decided · next deck {time}",
            decided = decided,
            time = next_clock
        )
    };
    let hover = t.surface_hover;
    let ink = t.text_primary;
    let page_back = page.clone();
    let head = header_bar(
        div()
            .child(
                BaseButton::new("calls-clear-back")
                    .h(px(24.))
                    .pl(px(4.))
                    .pr(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .rounded(radius_2())
                    .text_size(theme::ui_text(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.text_secondary)
                    .hover(move |s| s.bg(hover).text_color(ink))
                    .on_click(move |_, _, cx| {
                        let _ = page_back.update(cx, |page, cx| page.clear_deck_done(cx));
                    })
                    .child(ui::icon(Icon::ArrowLeft, 13.))
                    .child(t!("Asks")),
            )
            .child(
                div()
                    .pl(px(8.))
                    .border_l(theme::border())
                    .border_color(t.border)
                    .text_size(theme::ui_text(12.5))
                    .text_color(t.text_tertiary)
                    .child(t!("Deck done")),
            ),
        t,
    );
    let rows = outcomes.iter().enumerate().map(|(ix, item)| {
        let (bench_undo, page_undo, id) = (bench.clone(), page.clone(), item.id.clone());
        let label_color = if item.later { t.warn } else { t.text_tertiary };
        div()
            .w_full()
            .py(px(9.))
            .px(px(2.))
            .border_b(theme::border())
            .border_color(t.line_soft)
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(theme::ui_text(12.5))
                    .text_color(t.text_primary)
                    .child(item.title.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(theme::ui_text(12.5))
                    .text_color(label_color)
                    .child(item.label.clone()),
            )
            .child(
                BaseButton::new(SharedString::from(format!("calls-clear-undo-{ix}")))
                    .h(px(22.))
                    .px(px(4.))
                    .flex()
                    .items_center()
                    .rounded(radius_2())
                    .text_size(theme::ui_text(12.5))
                    .text_color(t.text_tertiary)
                    .hover(move |s| s.text_color(ink))
                    .on_click(move |_, _, cx| {
                        let _ = bench_undo.update(cx, |bench, cx| bench.undo_call(&id, cx));
                        let _ = page_undo.update(cx, |page, cx| page.open_detail(&id, cx));
                    })
                    .child(t!("Undo")),
            )
    });
    let page_done = page.clone();
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(head)
        .child(story_segments(outcomes.len(), 0, 0, t))
        .child(
            div()
                .flex_1()
                .w_full()
                .max_w(px(520.))
                .mx_auto()
                .px(px(SIDE))
                .pt(px(48.))
                .pb(px(18.))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(10.))
                .child(
                    div()
                        .size(px(48.))
                        .rounded_full()
                        .bg(Hsla {
                            a: 0.14,
                            ..t.accent
                        })
                        .border(theme::border())
                        .border_color(Hsla {
                            a: 0.35,
                            ..t.accent
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(ui::icon(Icon::Check, 22.).text_color(t.accent)),
                )
                .child(
                    div()
                        .mt(px(4.))
                        .text_size(theme::ui_text(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.text_primary)
                        .child(t!("All clear")),
                )
                .child(
                    div()
                        .text_size(theme::ui_text(12.5))
                        .text_color(t.text_tertiary)
                        .child(summary),
                )
                .child(
                    div()
                        .w_full()
                        .mt(px(14.))
                        .border_t(theme::border())
                        .border_color(t.line)
                        .flex()
                        .flex_col()
                        .children(rows),
                )
                .children(waiting_on_teammates_tray(
                    "calls-clear-waiting",
                    forwarded,
                    waiting_open,
                    page,
                    bench,
                    t,
                    cx,
                ))
                .child(div().flex_1())
                .child(
                    BaseButton::new("calls-clear-done")
                        .h(px(30.))
                        .px(px(14.))
                        .flex()
                        .items_center()
                        .rounded(px(7.))
                        .border(theme::border())
                        .border_color(t.border_strong)
                        .text_size(theme::ui_text(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_secondary)
                        .hover(move |s| s.bg(hover).text_color(ink))
                        .on_click(move |_, _, cx| {
                            let _ = page_done.update(cx, |page, cx| page.clear_deck_done(cx));
                        })
                        .child(t!("Back to Asks")),
                ),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn queue_list(
    calls: &[PersonCall],
    snoozed: &[PersonCall],
    forwarded: &[PersonCall],
    snoozed_open: bool,
    waiting_open: bool,
    page: &WeakEntity<Page>,
    through: Through,
    cx: &App,
) -> gpui_kit::Div {
    let page_open = page.clone();
    let on_open: list::OnOpen = Rc::new(move |id, cx| {
        let _ = page_open.update(cx, |page, cx| page.open_detail(id, cx));
    });
    let page_toggle = page.clone();
    let on_toggle: list::OnToggle = Rc::new(move |cx| {
        let _ = page_toggle.update(cx, |page, cx| {
            page.snoozed_open = !page.snoozed_open;
            cx.notify();
        });
    });
    let Some(bench) = through.bench.upgrade() else {
        return div();
    };
    let t = Tokens::get(cx);
    let waiting = waiting_on_teammates_tray(
        "call-list-waiting",
        forwarded,
        waiting_open,
        page,
        through.bench,
        t,
        cx,
    );
    let content = list::AsksList::new(
        "call-list",
        calls,
        through.target,
        through.bench,
        bench.read(cx),
        on_open,
        list::snooze_on_bench(through.bench),
    )
    .snoozed(snoozed, snoozed_open, on_toggle)
    .empty_state(forwarded.is_empty())
    .render(cx);

    div()
        .w_full()
        .max_w(px(COLUMN + 2. * SIDE))
        .mx_auto()
        .px(px(12.))
        .pt(px(4.))
        .pb(px(40.))
        .child(content)
        .children(waiting)
}

fn waiting_on_teammates_tray(
    id_prefix: &'static str,
    forwarded: &[PersonCall],
    open: bool,
    page: &WeakEntity<Page>,
    bench: &WeakEntity<Workbench>,
    t: &Tokens,
    cx: &App,
) -> Option<AnyElement> {
    if forwarded.is_empty() {
        return None;
    }
    let hover = t.surface_hover;
    let ink = t.text_primary;
    let page_toggle = page.clone();
    let head = BaseButton::new(SharedString::from(format!("{id_prefix}-toggle")))
        .w_full()
        .h(px(30.))
        .px(px(2.))
        .flex()
        .items_center()
        .gap(px(8.))
        .on_click(move |_, _, cx| {
            let _ = page_toggle.update(cx, |page, cx| {
                page.waiting_open = !page.waiting_open;
                cx.notify();
            });
        })
        .child(
            div()
                .text_size(theme::ui_text(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_tertiary)
                .child(t!("WAITING ON TEAMMATES")),
        )
        .child(
            div()
                .text_size(theme::ui_text(11.))
                .font_features(theme::tabular())
                .text_color(t.text_secondary)
                .child(forwarded.len().to_string()),
        )
        .child(div().flex_1().h(theme::border()).bg(t.border))
        .child(
            ui::icon(Icon::Chevron, 11.)
                .text_color(t.text_tertiary)
                .when(open, |ic| {
                    ic.with_transformation(gpui_kit::Transformation::rotate(gpui_kit::Radians(
                        std::f32::consts::FRAC_PI_2,
                    )))
                }),
        );

    let read = bench.upgrade();
    let rows: Vec<AnyElement> = if open {
        forwarded
            .iter()
            .map(|call| {
                let Some(fwd) = &call.forwarded else {
                    return div().into_any_element();
                };
                let face = read
                    .as_ref()
                    .map(|b| crate::task_list::face(&fwd.to, 18., &b.read(cx).asks, cx))
                    .unwrap_or_else(|| {
                        ui::initials(&fwd.to.name, &fwd.to.member, 18., cx).into_any_element()
                    });
                let first = fwd
                    .to
                    .name
                    .split_whitespace()
                    .next()
                    .unwrap_or(&fwd.to.name);
                let sub = if fwd.queued {
                    t!("queued for {who}, host asleep", who = first)
                } else {
                    t!(
                        "with {who} · {age}",
                        who = first,
                        age = ui::time::age(fwd.at)
                    )
                };
                let (bench_take, call_id, tm_name) =
                    (bench.clone(), call.id.clone(), fwd.to.name.clone());
                let take =
                    BaseButton::new(SharedString::from(format!("{id_prefix}-take-{}", call.id)))
                        .h(px(22.))
                        .px(px(8.))
                        .flex()
                        .flex_none()
                        .items_center()
                        .rounded(radius_2())
                        .border(theme::border())
                        .border_color(t.border)
                        .text_size(theme::ui_text(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .hover(move |s| s.bg(hover).text_color(ink))
                        .on_click(move |_, _, cx| {
                            let _ = bench_take.update(cx, |bench, cx| {
                                bench.reclaim_forwarded_ask(&call_id, &tm_name, cx);
                            });
                        })
                        .child(t!("Answer myself"));
                div()
                    .w_full()
                    .min_h(px(36.))
                    .px(px(4.))
                    .border_b(theme::border())
                    .border_color(t.line_soft)
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .child(
                        div()
                            .size(px(18.))
                            .rounded_full()
                            .overflow_hidden()
                            .flex_none()
                            .child(face),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(theme::ui_text(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.text_primary)
                            .child(prose::plain_name(call)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(theme::ui_text(12.))
                            .text_color(t.text_tertiary)
                            .child(sub),
                    )
                    .child(take)
                    .into_any_element()
            })
            .collect()
    } else {
        Vec::new()
    };

    Some(
        div()
            .w_full()
            .mt(px(12.))
            .flex()
            .flex_col()
            .child(head)
            .children(rows)
            .into_any_element(),
    )
}

/// The composer floating over the end of the artifact in front of an agent's desk, which writes
/// to the asker of the ask linking it, else to the desk's agent.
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
    /// The ask artifact `page` on `agent`'s desk belongs to, of those the desk lists: the one
    /// picked, else the latest.
    pub(crate) fn asked_about(&self, page: &str, agent: &str, cx: &App) -> Option<PersonCall> {
        let asks = |call: &PersonCall| {
            call.kind != CallKind::Look && call.pages().any(|linked| linked.id == page)
        };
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

    /// Opens call `id` in the Asks detail view of `agent`'s desk, or of its root desk when
    /// `agent` is a child agent or its chat does not list it.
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
                    let page = crate::desk::call_page(self, &target, cx);
                    page.update(cx, |page, cx| page.open_detail(id, cx));
                    self.show_calls(&target, cx);
                }
            }
            None => {
                let page = crate::desk::call_page(self, agent, cx);
                page.update(cx, |page, cx| page.open_detail(id, cx));
                self.show_calls(agent, cx);
            }
        }
    }
}

impl Render for Foot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Tokens::get(cx).clone();
        let made = self.bench.update(cx, |bench, cx| {
            let page = bench.page_on_desk(&self.agent, cx)?;
            let ask = bench.asked_about(&page, &self.agent, cx);
            let hint = match &ask {
                Some(call) => t!("Message @{name} about this ask", name = call.asker.name),
                None => {
                    let name = bench.agent_by_id(&self.agent)?.name.unwrap_or_default();
                    t!("Message @{name} about this artifact", name = name)
                }
            };
            let owner = reply::page_owner(&page, &self.agent);
            let view = bench.reply_view(&owner, hint.into(), window, cx)?;
            let cards = bench.calls.clone();
            Some((owner, view, ask, cards))
        });
        let Some((owner, view, ask, cards)) = made.ok().flatten() else {
            return div().into_any_element();
        };
        let quick_pick = ask
            .filter(|call| !call.options.is_empty() && call.kind != CallKind::Look)
            .map(|call| quick_pick_bar(&call, &self.agent, &cards, &self.bench, &t, cx));
        let composer = view.into_element().isolated().into_any_element();
        let words = t!("Drop files to send with your message");
        let stack = div()
            .relative()
            .w_full()
            .max_w(px(COLUMN) + theme::SPACE_4 * 2.)
            .mx_auto()
            .flex()
            .flex_col()
            .gap(px(6.))
            .children(quick_pick)
            .child(div().occlude().child(composer));
        let column = takes_files(stack, &owner, words, &self.bench, cx);
        let (bench, agent) = (self.bench.clone(), self.agent.clone());
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .px(px(SIDE) - theme::SPACE_4)
            .on_children_prepainted(move |bounds, _, cx| {
                let height = bounds
                    .first()
                    .map_or(0., |column| column.size.height.into());
                let Some(bench) = bench.upgrade() else {
                    return;
                };
                bench.read(cx).with_engine(cx, |engine| {
                    engine.set_foot(&agent, height);
                    Ok(())
                });
            })
            .child(column)
            .into_any_element()
    }
}

fn quick_pick_bar(
    call: &PersonCall,
    agent: &str,
    cards: &Entity<Cards>,
    bench: &WeakEntity<Workbench>,
    t: &Tokens,
    cx: &App,
) -> gpui_kit::Div {
    let chosen = cards.read(cx).chosen(call);
    let ground = theme::page_ground(t);
    let base_fill = ground.blend(t.surface_composer);
    let hover = ground.blend(t.surface_hover);
    let selected_fill = ground.blend(Hsla {
        a: 0.18,
        ..t.accent
    });
    let ink = t.text_primary;
    let pills = call.options.iter().enumerate().map(|(ix, opt)| {
        let on = chosen.contains(&opt.id);
        let picked = call.pick.as_deref() == Some(opt.id.as_str());
        let short = short_option_label(opt);
        let (cards, bench, call_id, opt_id, agent, label_copy) = (
            cards.clone(),
            bench.clone(),
            call.id.clone(),
            opt.id.clone(),
            agent.to_owned(),
            short.clone(),
        );
        BaseButton::new(SharedString::from(format!("foot-qp-{}-{ix}", call.id)))
            .h(px(24.))
            .px(px(9.))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(5.))
            .rounded(radius_2())
            .border(theme::border())
            .text_size(theme::ui_text(12.))
            .map(|b| match on {
                true => b
                    .bg(selected_fill)
                    .border_color(Hsla { a: 0.4, ..t.accent })
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(ink),
                false => b
                    .bg(base_fill)
                    .border_color(t.border)
                    .text_color(t.text_secondary)
                    .hover(move |s| s.bg(hover).text_color(ink)),
            })
            .on_click(move |_, _, cx| {
                cards.update(cx, |cards, cx| {
                    cards.set_chosen(&call_id, opt_id.clone(), cx)
                });
                let _ = bench.update(cx, |bench, cx| {
                    bench.open_in_asks(&call_id, &agent, cx);
                    bench.notify(
                        crate::toast::info(t!(
                            "{label} selected · nothing sent yet",
                            label = label_copy
                        )),
                        cx,
                    );
                });
            })
            .when(picked, |b| b.child(pick_mark(t)))
            .child(short)
            .occlude()
    });
    let label = div()
        .h(px(24.))
        .px(px(7.))
        .flex()
        .items_center()
        .rounded(radius_2())
        .bg(base_fill)
        .border(theme::border())
        .border_color(t.border)
        .occlude()
        .child(ui::caps(t!("Pick"), cx));
    div()
        .w_full()
        .px(theme::SPACE_4)
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(6.))
        .child(label)
        .children(pills)
}

struct Answering {
    actions: gpui_kit::Div,
    with: With,
}

enum With {
    Composer(AnyElement),
    Secret(AnyElement),
}

impl Answering {
    fn new(
        open: &PersonCall,
        hold_progress: f32,
        page: &WeakEntity<Page>,
        through: Through,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let field = through.cards.read(cx).held_field(&open.id);
        if open.secret && field.is_none() {
            let (cards, open) = (through.cards.clone(), open.clone());
            window.defer(cx, move |window, cx| {
                cards.update(cx, |cards, cx| {
                    if cards.held_field(&open.id).is_none() {
                        cards.field(&open, window, cx);
                        cx.notify();
                    }
                });
            });
        }
        let reply = match open.secret {
            true => None,
            false => {
                let hint = reply_hint(open, &through.cards.read(cx).chosen(open)).into();
                (through.bench)
                    .update(cx, |bench, cx| {
                        bench.reply_view(&reply::owner(&open.id), hint, window, cx)
                    })
                    .ok()
                    .flatten()
            }
        };
        let actions = deck_actions(open, hold_progress, page, through, cx);
        let with = match reply {
            Some(view) => With::Composer(view.into_element().isolated().into_any_element()),
            None => match &field {
                Some(field) => With::Secret(secret_field(open, field, through, window, cx)),
                None => With::Secret(div().into_any_element()),
            },
        };
        Self { actions, with }
    }
}

fn composer_row(answered_with: AnyElement) -> gpui_kit::Div {
    div()
        .flex_none()
        .px(px(SIDE) - theme::SPACE_4)
        .child(column(answered_with))
}

fn column(answered_with: AnyElement) -> gpui_kit::Div {
    div()
        .relative()
        .w_full()
        .max_w(px(COLUMN) + theme::SPACE_4 * 2.)
        .mx_auto()
        .child(answered_with)
}

fn takes_files(
    area: gpui_kit::Div,
    owner: &str,
    words: &'static str,
    bench: &WeakEntity<Workbench>,
    cx: &mut App,
) -> AnyElement {
    let area = crate::chat::takes_drops(area, owner, bench.clone());
    area.when(cx.has_active_drag(), |area| {
        let hint = bench
            .upgrade()
            .map(|bench| crate::chat::drop_hint(words, owner, bench.read(cx), cx));
        area.children(hint.map(gpui_kit::deferred))
    })
    .into_any_element()
}

fn reply_hint(call: &PersonCall, chosen: &[String]) -> &'static str {
    if is_gated(call) {
        return t!("Ask a question without approving…");
    }
    if call.kind == CallKind::Do {
        if not_doing(chosen) {
            return t!("Say why you're not doing it…");
        }
        return match chosen.is_empty() {
            true => t!("Message the agent (keeps ask open)…"),
            false => t!("Add a note, or press ⏎ to send…"),
        };
    }
    let worded = call.options.is_empty() || call.kind == CallKind::Look;
    match (worded, chosen.is_empty()) {
        (true, _) => t!("Answer or drop a screenshot · ⏎ sends and closes · ⌘⏎ keeps it open"),
        (false, true) => t!("Write in your own words, or pick one above…"),
        (false, false) => t!("Add a note to go with your pick…"),
    }
}

fn not_doing(chosen: &[String]) -> bool {
    chosen.iter().any(|id| id == DO_NOT_DOING)
}

fn markdown_block(drawn: AnyElement) -> gpui_kit::Div {
    prose::block(drawn, Some(px(PROSE)))
}

fn kbd_chip(key: &str, on_accent: bool, t: &Tokens) -> gpui_kit::Div {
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

fn story_card(
    call: &PersonCall,
    why_open: bool,
    page: &WeakEntity<Page>,
    through: Through,
    prose: &Prose<'_>,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::Div {
    let t = Tokens::get(cx).clone();
    let (chosen, sending, active_opt) = {
        let cards = through.cards.read(cx);
        (
            cards.chosen(call),
            cards.sending(&call.id),
            cards.effective_pick(call).cloned(),
        )
    };
    let open_chat = {
        let (bench, agent) = (through.bench.clone(), call.desk().to_owned());
        Button::new(
            SharedString::from(format!("call-page-chat-{}", call.id)),
            t!("Open chat"),
            Variant::Ghost,
        )
        .icon(Icon::Message)
        .sized(24., 8., 12.)
        .on_click(move |_, _, cx| {
            bench
                .update(cx, |bench, cx| bench.open_agent(&agent, cx))
                .ok();
        })
    };
    let tail = div()
        .flex_1()
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .children(changes(call, &t))
        .child(div().ml_auto().child(open_chat));
    let who = who(call, through, Some(tail.into_any_element()), cx);
    let has_tiles = !call.options.is_empty() && call.kind != CallKind::Look;
    let question = match has_tiles {
        true => prose.selectable(prose.headline_only("call-page", &call.id, window, cx)),
        false => prose.question("call-page", &call.id, px(10.), Some(px(PROSE)), window, cx),
    }
    .mt(px(10.));
    let hero = hero_preview(call, active_opt.as_ref(), through, &t, cx);
    let link = (call.link.as_ref())
        .filter(|link| {
            !call.tab.as_ref().is_some_and(|tab| {
                let live_url = live_tab_url(tab, through, cx);
                same_site_as_tab(tab, live_url.as_deref(), &link.url)
            })
        })
        .map(|link| div().mt(px(12.)).child(link_tile(call, link, through, &t)));
    let tiles = has_tiles.then(|| {
        div()
            .mt(px(12.))
            .child(tiles(call, &chosen, sending, through, &t))
    });
    let why = why_strip_and_drawer(
        call, has_tiles, why_open, page, through, prose, window, &t, cx,
    );
    let banner = forwarded_ask_banner(call, through, &t, cx);

    div()
        .flex_none()
        .pb(px(10.))
        .flex()
        .flex_col()
        .children(banner)
        .child(who)
        .child(question)
        .children(hero)
        .children(link)
        .children(tiles)
        .children(why)
}

fn forwarded_ask_banner(
    call: &PersonCall,
    through: Through,
    t: &Tokens,
    cx: &App,
) -> Option<AnyElement> {
    let hover = t.surface_hover;
    let ink = t.text_primary;
    let read = through.bench.upgrade();
    if let Some(sender) = &call.from_person {
        let face = read
            .as_ref()
            .map(|b| crate::task_list::face(sender, 20., &b.read(cx).asks, cx))
            .unwrap_or_else(|| {
                ui::initials(&sender.name, &sender.member, 20., cx).into_any_element()
            });
        let project_name = Path::new(&call.project)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| call.project.clone());
        let heading = if project_name.is_empty() {
            t!(
                "{who} sent you an ask · @{agent}",
                who = sender.name,
                agent = call.asker.name
            )
        } else {
            t!(
                "{who} sent you an ask · {project} · @{agent}",
                who = sender.name,
                project = project_name,
                agent = call.asker.name
            )
        };
        let (bench_back, call_id, sender_name) =
            (through.bench.clone(), call.id.clone(), sender.name.clone());
        let send_back = BaseButton::new(SharedString::from(format!("call-send-back-{}", call.id)))
            .h(px(24.))
            .px(px(8.))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(5.))
            .rounded(radius_2())
            .border(theme::border())
            .border_color(t.border_strong)
            .text_size(theme::ui_text(11.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.text_primary)
            .hover(move |s| s.bg(hover).text_color(ink))
            .on_click(move |_, _, cx| {
                let _ = bench_back.update(cx, |bench, cx| {
                    bench.send_back_forwarded_ask(&call_id, &sender_name, cx);
                });
            })
            .child(ui::icon(Icon::Reply, 12.).text_color(t.text_secondary))
            .child(t!("Send back"));

        return Some(
            div()
                .w_full()
                .mb(px(14.))
                .px(px(11.))
                .py(px(9.))
                .rounded(theme::radius_3())
                .bg(t.surface_raised)
                .border(theme::border())
                .border_color(t.border)
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(9.))
                        .child(
                            div()
                                .size(px(20.))
                                .rounded_full()
                                .overflow_hidden()
                                .flex_none()
                                .child(face),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(theme::ui_text(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text_primary)
                                .child(heading),
                        )
                        .child(send_back),
                )
                .children(call.from_note.as_deref().map(|note| {
                    div()
                        .ml(px(29.))
                        .pl(px(9.))
                        .border_l(theme::border())
                        .border_color(t.border_strong)
                        .text_size(theme::ui_text(12.5))
                        .text_color(t.text_secondary)
                        .child(note.to_owned())
                }))
                .into_any_element(),
        );
    }

    if let Some(by) = &call.returned_by {
        let face = read
            .as_ref()
            .map(|b| crate::task_list::face(by, 18., &b.read(cx).asks, cx))
            .unwrap_or_else(|| ui::initials(&by.name, &by.member, 18., cx).into_any_element());
        return Some(
            div()
                .w_full()
                .mb(px(12.))
                .px(px(11.))
                .py(px(8.))
                .rounded(theme::radius_3())
                .bg(t.surface_raised)
                .border(theme::border())
                .border_color(t.border)
                .flex()
                .items_center()
                .gap(px(9.))
                .child(
                    div()
                        .size(px(18.))
                        .rounded_full()
                        .overflow_hidden()
                        .flex_none()
                        .child(face),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(theme::ui_text(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child(t!("{who} sent it back", who = by.name)),
                )
                .into_any_element(),
        );
    }
    None
}

fn hero_preview(
    call: &PersonCall,
    active_opt: Option<&CallOption>,
    through: Through,
    t: &Tokens,
    cx: &mut App,
) -> Option<gpui_kit::Div> {
    let pictured_opts: Vec<(usize, &CallOption)> = call
        .options
        .iter()
        .enumerate()
        .filter(|(_, opt)| !call.secret && opt.picture.is_some())
        .collect();
    if !pictured_opts.is_empty() {
        let active_ix = active_opt
            .and_then(|opt| pictured_opts.iter().position(|(_, item)| item.id == opt.id))
            .unwrap_or(0);
        let &(_, shown_opt) = pictured_opts.get(active_ix)?;
        let shown = shown_opt.picture.as_deref().map(|path| {
            picture(
                SharedString::from(format!("call-hero-pic-{}-{active_ix}", call.id)),
                path,
                shown_opt.label.clone(),
                Fill::Contain,
                through.bench,
                t,
            )
            .size_full()
            .rounded(px(4.))
            .border_0()
        });
        let dots = pictured_opts.iter().enumerate().map(|(ix, (_, opt))| {
            let on = ix == active_ix;
            let (cards, call_id, opt_id) = (through.cards.clone(), call.id.clone(), opt.id.clone());
            BaseButton::new(SharedString::from(format!(
                "call-hero-dot-{}-{ix}",
                call.id
            )))
            .size(px(8.))
            .rounded_full()
            .bg(if on { t.accent } else { t.line })
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                cards.update(cx, |cards, cx| {
                    cards.set_chosen(&call_id, opt_id.clone(), cx)
                });
            })
        });
        let open_art = call.page.as_ref().map(|linked| {
            let (bench, id, page_id) = (through.bench.clone(), call.id.clone(), linked.id.clone());
            let hover = t.surface_hover;
            BaseButton::new(SharedString::from(format!("call-hero-open-{}", call.id)))
                .h(px(24.))
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(5.))
                .rounded(radius_2())
                .bg(t.surface_raised.opacity(0.92))
                .border(theme::border())
                .border_color(t.border)
                .text_size(theme::ui_text(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .hover(move |s| s.bg(hover))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    let _ = bench.update(cx, |bench, cx| bench.open_call_page(&id, &page_id, cx));
                })
                .child(ui::icon(Icon::Maximize, 11.5).text_color(t.text_secondary))
                .child(t!("Open"))
        });
        return Some(
            div()
                .mt(px(14.))
                .relative()
                .w_full()
                .h(px(HERO_PREVIEW_HEIGHT))
                .rounded(px(10.))
                .border(theme::border())
                .border_color(t.border)
                .bg(t.surface_sunken)
                .overflow_hidden()
                .p(px(12.))
                .children(shown)
                .child(
                    div()
                        .absolute()
                        .left(px(10.))
                        .bottom(px(10.))
                        .h(px(24.))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .rounded(radius_2())
                        .bg(t.surface_raised.opacity(0.92))
                        .border(theme::border())
                        .border_color(t.line_soft)
                        .child(
                            div()
                                .text_size(theme::ui_text(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text_secondary)
                                .child(short_option_label(shown_opt)),
                        )
                        .children(dots),
                )
                .when_some(open_art, |frame, btn| {
                    frame.child(div().absolute().right(px(10.)).bottom(px(10.)).child(btn))
                }),
        );
    }

    if let Some(tab) = call.tab.as_ref() {
        return Some(div().mt(px(14.)).child(tab_tile(
            SharedString::from(format!("call-page-tab-{}", call.id)),
            call,
            tab,
            None,
            through,
            t,
            cx,
        )));
    }

    if let Some(page) = linked_page(
        SharedString::from(format!("call-page-pages-{}", call.id)),
        call,
        None,
        through,
        cx,
    ) {
        return Some(div().mt(px(14.)).child(page));
    }

    if is_gated(call) {
        let icon = match call.kind {
            CallKind::Money => Icon::CreditCard,
            CallKind::Access => Icon::Key,
            _ => Icon::Lock,
        };
        let headline = active_opt
            .map(|opt| opt.label.clone())
            .unwrap_or_else(|| prose::plain_name(call));
        let sub = active_opt.and_then(|opt| opt.detail.clone());
        let place_row = call
            .place
            .as_ref()
            .map(|place| fact_kv_row(t!("Target"), place.name.clone(), t));
        let action_row = call
            .action
            .as_ref()
            .map(|action| fact_kv_row(t!("Action"), action.clone(), t));
        let requires_hold = option_requires_hold(call, active_opt);
        let gate_row = fact_kv_row(
            t!("Confirmation"),
            if requires_hold {
                t!("Hold 0.8s to approve").to_owned()
            } else {
                t!("Single click, no approval").to_owned()
            },
            t,
        );
        return Some(
            div()
                .mt(px(14.))
                .w_full()
                .p(px(16.))
                .rounded(theme::radius_3())
                .border(theme::border())
                .border_color(if requires_hold {
                    Hsla { a: 0.35, ..t.warn }
                } else {
                    t.border
                })
                .bg(t.surface_sunken)
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            div()
                                .size(px(34.))
                                .flex_none()
                                .rounded(radius_2())
                                .bg(Hsla {
                                    a: 0.12,
                                    ..if requires_hold { t.warn } else { t.accent }
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(ui::icon(icon, 16.).text_color(if requires_hold {
                                    t.warn
                                } else {
                                    t.text_secondary
                                })),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_size(theme::ui_text(14.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.text_primary)
                                        .child(headline),
                                )
                                .children(sub.map(|s| {
                                    div()
                                        .text_size(theme::ui_text(12.))
                                        .text_color(t.text_tertiary)
                                        .child(s)
                                })),
                        ),
                )
                .child(
                    div()
                        .pt(px(8.))
                        .border_t(theme::border())
                        .border_color(t.line_soft)
                        .flex()
                        .flex_col()
                        .gap(px(5.))
                        .children(place_row)
                        .children(action_row)
                        .child(gate_row),
                ),
        );
    }

    None
}

fn fact_kv_row(label: &str, value: String, t: &Tokens) -> gpui_kit::Div {
    div()
        .flex()
        .items_baseline()
        .gap(px(10.))
        .child(
            div()
                .w(px(96.))
                .flex_none()
                .text_size(theme::ui_text(11.5))
                .text_color(t.text_tertiary)
                .child(label.to_owned()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(theme::ui_text(12.))
                .font_family(theme::mono_font())
                .text_color(t.text_secondary)
                .child(value),
        )
}

#[allow(clippy::too_many_arguments)]
fn option_letter(ix: usize) -> char {
    char::from(b'A' + (ix % 26) as u8)
}

#[allow(clippy::too_many_arguments)]
fn why_strip_and_drawer(
    call: &PersonCall,
    body_in_drawer: bool,
    why_open: bool,
    page: &WeakEntity<Page>,
    through: Through,
    prose: &Prose<'_>,
    window: &mut Window,
    t: &Tokens,
    cx: &mut App,
) -> Option<gpui_kit::Div> {
    let pick_detail = call
        .pick
        .as_ref()
        .and_then(|pick| call.options.iter().find(|option| &option.id == pick))
        .and_then(|option| option.detail.as_deref());
    let option_details =
        body_in_drawer && call.options.iter().any(|option| option.detail.is_some());
    let body_moved = body_in_drawer && prose.rendered.body.is_some();
    let summary_text = pick_detail
        .or(call.context.as_deref())
        .or(call.against.as_deref())
        .or_else(|| call.evidence.first().map(|e| e.what.as_str()));
    let has_drawer = summary_text.is_some()
        || body_moved
        || option_details
        || !call.opened.is_empty()
        || call.action.is_some();
    if !has_drawer {
        return None;
    }
    let tag = if call.pick.is_some() {
        t!("PICK")
    } else {
        t!("WHY")
    };
    let preview_line = summary_text
        .map(|s| s.lines().next().unwrap_or(s).trim().to_owned())
        .unwrap_or_else(|| t!("See context and details").to_owned());
    let ink = t.text_secondary;
    let page_toggle = page.clone();
    let strip = BaseButton::new(SharedString::from(format!("call-why-strip-{}", call.id)))
        .w_full()
        .h(px(30.))
        .mt(px(6.))
        .flex()
        .items_center()
        .gap(px(8.))
        .text_color(t.text_tertiary)
        .hover(move |s| s.text_color(ink))
        .on_click(move |_, _, cx| {
            let _ = page_toggle.update(cx, |page, cx| page.toggle_why(cx));
        })
        .child(
            div()
                .flex_none()
                .text_size(theme::ui_text(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.live)
                .child(tag),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(theme::ui_text(12.))
                .child(preview_line),
        )
        .child(kbd_chip("Space", false, t));

    let drawer = why_open.then(|| {
        let label = |words: &str| {
            div()
                .text_size(theme::ui_text(11.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text_tertiary)
                .child(words.to_owned())
        };
        let body = body_in_drawer
            .then(|| prose.body("call-page", &call.id, None, window, cx))
            .flatten();
        let against = prose.rendered.against.as_ref().map(|against| {
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(label(t!("AGAINST")))
                .child(prose.pen.markdown_with(
                    &prose.styles.against,
                    SharedString::from(format!("call-page-against-{}", call.id)),
                    against,
                    window,
                    cx,
                ))
        });
        let options = option_details.then(|| {
            div().flex().flex_col().gap(px(4.)).children(
                call.options.iter().enumerate().filter_map(|(ix, option)| {
                    let detail = option.detail.as_deref()?;
                    Some(
                        div()
                            .text_size(theme::ui_text(12.5))
                            .line_height(relative(1.45))
                            .text_color(t.text_tertiary)
                            .child(selectable::plain(
                                SharedString::from(format!("call-option-detail-{}-{ix}", call.id)),
                                format!(
                                    "{} · {}: {detail}",
                                    option_letter(ix),
                                    option.label.trim()
                                ),
                            )),
                    )
                }),
            )
        });
        let context = prose.rendered.context.as_ref().map(|context| {
            markdown_block(prose.pen.markdown(
                SharedString::from(format!("call-page-context-{}", call.id)),
                context,
                window,
                cx,
            ))
        });
        let evidence = prose
            .rendered
            .evidence
            .iter()
            .enumerate()
            .map(|(ix, evidence)| {
                markdown_block(prose.pen.markdown_with(
                    &prose.styles.evidence,
                    SharedString::from(format!("call-page-evidence-{ix}-{}", call.id)),
                    evidence,
                    window,
                    cx,
                ))
            });
        let blocks: Vec<gpui_kit::Div> = body
            .into_iter()
            .chain(context)
            .chain(against)
            .chain(options)
            .chain(evidence)
            .collect();
        let reading = (!blocks.is_empty())
            .then(|| prose.selectable(div().flex().flex_col().gap(px(8.)).children(blocks)));
        let runs = call.action.as_deref().map(|action| runs(call, action, t));
        let opened = opened_by(call, through, t, cx);
        div()
            .mb(px(4.))
            .px(px(12.))
            .py(px(9.))
            .rounded(px(8.))
            .border(theme::border())
            .border_color(t.line)
            .bg(t.surface_composer)
            .flex()
            .flex_col()
            .gap(px(6.))
            .text_size(theme::ui_text(12.5))
            .text_color(t.text_secondary)
            .children(reading)
            .children(runs)
            .children(opened)
    });

    Some(div().flex().flex_col().child(strip).children(drawer))
}

fn changes(call: &PersonCall, t: &Tokens) -> Option<gpui_kit::Div> {
    let place = call.place.as_ref()?;
    let words = t!("Production · {place}", place = place.name);
    Some(
        div()
            .h(px(19.))
            .px(px(7.))
            .flex()
            .flex_none()
            .items_center()
            .rounded(radius_2())
            .bg(Hsla { a: 0.1, ..t.warn })
            .text_size(theme::ui_text(11.5))
            .text_color(t.warn)
            .child(words),
    )
}

fn tiles(
    call: &PersonCall,
    chosen: &[String],
    sending: bool,
    through: Through,
    t: &Tokens,
) -> gpui_kit::Div {
    let tiles = call.options.iter().enumerate().map(|(ix, option)| {
        let on = chosen.contains(&option.id);
        tile(call, (ix, option), on, sending, through, t)
    });
    div().flex().flex_col().gap(px(6.)).children(tiles)
}

fn tile(
    call: &PersonCall,
    (ix, option): (usize, &CallOption),
    on: bool,
    sending: bool,
    through: Through,
    t: &Tokens,
) -> AnyElement {
    let Through { cards, .. } = through;
    let picked = call.pick.as_ref() == Some(&option.id);
    let num_key = (ix < 9).then(|| kbd_chip(&(ix + 1).to_string(), false, t));
    let (cards, held, id) = (cards.clone(), call.clone(), option.id.clone());
    let edge = t.border_strong;
    BaseButton::new(SharedString::from(format!("call-option-{}-{ix}", call.id)))
        .w_full()
        .min_h(px(34.))
        .pl(px(11.))
        .pr(px(9.))
        .py(px(5.))
        .flex()
        .items_center()
        .gap(px(9.))
        .overflow_hidden()
        .rounded(px(8.))
        .border(crate::theme::border())
        .disabled(sending)
        .map(|tile| match on {
            true => tile
                .bg(crate::see_through::chosen_surface(t))
                .border_color(t.border_strong),
            false => (tile.bg(t.surface_composer).border_color(t.line))
                .hover(move |style| style.border_color(edge)),
        })
        .on_click(move |click, window, cx| {
            if selectable::selected_by(click, window, cx) {
                return;
            }
            cards.update(cx, |cards, cx| cards.choose(&held, &id, cx));
        })
        .child(radio(on, t))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(theme::ui_text(13.))
                .text_color(t.text_primary)
                .child(format!("{} · {}", option_letter(ix), option.label.trim())),
        )
        .children(picked.then(|| pick_pill(t)))
        .children(num_key)
        .into_any_element()
}

fn pick_pill(t: &Tokens) -> gpui_kit::Div {
    div()
        .h(px(18.))
        .px(px(6.))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .rounded(px(5.))
        .bg(Hsla {
            a: 0.14,
            ..t.accent
        })
        .text_size(theme::ui_text(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.accent)
        .child(ui::chief_mark(11.))
        .child(t!("pick"))
}

fn link_tile(call: &PersonCall, link: &CallLink, through: Through, t: &Tokens) -> AnyElement {
    let mark = crate::chat::link::service_mark(&link.url).unwrap_or(Icon::Globe);
    let url = (link.label != link.url).then(|| {
        div()
            .min_w_0()
            .truncate()
            .text_size(theme::ui_text(12.))
            .text_color(t.text_tertiary)
            .child(link.url.clone())
    });
    let bench = through.bench.clone();
    let (place, held) = (through.target.place().clone(), call.clone());
    let (href, id, look) = (
        link.url.clone(),
        call.id.clone(),
        call.kind == CallKind::Look,
    );
    let hover = crate::see_through::hovered_surface(t);
    BaseButton::new(SharedString::from(format!("call-link-{}", call.id)))
        .w_full()
        .h(px(44.))
        .px(px(14.))
        .flex()
        .items_center()
        .gap(px(10.))
        .rounded(theme::radius_3())
        .border(crate::theme::border())
        .border_color(t.border)
        .bg(t.surface_composer)
        .hover(move |style| style.bg(hover))
        .child(ui::icon(mark, 14.).text_color(t.text_secondary))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_baseline()
                .gap(SPACE_2)
                .child(
                    div()
                        .flex_none()
                        .text_size(theme::ui_text(13.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child(link.label.clone()),
                )
                .children(url),
        )
        .child(ui::icon(Icon::ExternalLink, 12.).text_color(t.text_tertiary))
        .on_click(move |_, window, cx| {
            let desk = (bench.read_with(cx, |bench, _| bench.desk_showing(&place, &held)))
                .unwrap_or_else(|_| held.desk().to_owned());
            crate::chat::link::open(&href, &desk, &bench, window, cx);
            if look {
                bench.update(cx, |bench, cx| bench.seen_look(&id, cx)).ok();
            }
        })
        .into_any_element()
}

fn runs(call: &PersonCall, action: &str, t: &Tokens) -> gpui_kit::Div {
    div()
        .flex()
        .flex_col()
        .gap(SPACE_1H)
        .child(
            div()
                .text_size(theme::ui_text(12.))
                .text_color(t.text_tertiary)
                .child(t!("What runs")),
        )
        .child(
            div()
                .px(SPACE_3_PX)
                .py(px(9.))
                .rounded(px(8.))
                .border(crate::theme::border())
                .border_color(t.line_soft)
                .bg(t.surface_sunken)
                .font_family(theme::mono_font())
                .text_size(theme::ui_text(12.))
                .line_height(relative(1.55))
                .text_color(t.text_secondary)
                .child(selectable::plain(
                    SharedString::from(format!("call-page-action-{}", call.id)),
                    action.to_owned(),
                )),
        )
}

fn deck_actions(
    call: &PersonCall,
    hold_progress: f32,
    page: &WeakEntity<Page>,
    through: Through,
    cx: &App,
) -> gpui_kit::Div {
    let t = Tokens::get(cx);
    let bench = through.bench;
    let (chosen, sending, active_opt) = {
        let cards = through.cards.read(cx);
        (
            cards.chosen(call),
            cards.sending(&call.id),
            cards.effective_pick(call).cloned(),
        )
    };
    let composer_busy = bench
        .upgrade()
        .is_some_and(|b| b.read(cx).composer_busy(&call.id, cx));
    let takeover_state = call.tab.as_ref().and_then(|tab| {
        bench
            .upgrade()
            .map(|strong| tab_takeover_state(strong.read(cx), through.target.place(), tab, cx))
    });
    let hover = t.surface_hover;
    let ink = t.text_primary;

    let later = (!call.snoozed()).then(|| {
        let (page_snz, id_snz) = (page.clone(), call.id.clone());
        BaseButton::new(SharedString::from(format!("call-deck-later-{}", call.id)))
            .h(px(30.))
            .px(px(12.))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(7.))
            .rounded(px(7.))
            .text_size(theme::ui_text(13.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.text_secondary)
            .hover(move |s| s.bg(hover).text_color(ink))
            .disabled(sending)
            .on_click(move |_, _, cx| {
                let _ = page_snz.update(cx, |page, cx| page.snooze_to_next_deck(&id_snz, cx));
            })
            .child(t!("Later"))
            .child(kbd_chip("S", false, t))
            .into_any_element()
    });

    let main_btn: Option<AnyElement> = if composer_busy {
        let (bench_send, id_send) = (bench.clone(), call.id.clone());
        let label = if is_gated(call) {
            t!("Ask @{name}", name = call.asker.name)
        } else if call.kind == CallKind::Do && chosen.is_empty() {
            t!("Message @{name}", name = call.asker.name)
        } else if let Some(opt) = chosen
            .first()
            .and_then(|id| call.options.iter().find(|o| &o.id == id))
        {
            t!("Send with {label}", label = short_option_label(opt))
        } else {
            t!("Send reply").to_owned()
        };
        Some(
            accent_deck_button(
                SharedString::from(format!("call-deck-send-{}", call.id)),
                label,
                Some("⏎"),
                sending,
                t,
            )
            .on_click(move |_, window, cx| {
                let _ = bench_send.update(cx, |bench, cx| bench.reply(&id_send, window, cx));
            })
            .into_any_element(),
        )
    } else if call.kind == CallKind::Look {
        let (bench_look, id_look, has_page) = (bench.clone(), call.id.clone(), call.page.is_some());
        let label = if has_page {
            t!("Open artifact").to_owned()
        } else {
            t!("Seen").to_owned()
        };
        Some(
            accent_deck_button(
                SharedString::from(format!("call-deck-look-{}", call.id)),
                label,
                Some("⏎"),
                sending,
                t,
            )
            .on_click(move |_, _, cx| {
                let _ = bench_look.update(cx, |bench, cx| {
                    if has_page {
                        bench.open_look(&id_look, cx);
                    } else {
                        bench.seen_look(&id_look, cx);
                    }
                });
            })
            .into_any_element(),
        )
    } else if let (CallKind::Do, Some(tab), true) =
        (call.kind, call.tab.as_ref(), chosen.is_empty())
    {
        match takeover_state {
            Some(TabTakeoverState::Projected) => {
                let (bench_done, id_done, owner_done, tab_done) = (
                    bench.clone(),
                    call.id.clone(),
                    tab.agent_id.clone(),
                    tab.tab_id.clone(),
                );
                Some(
                    accent_deck_button(
                        SharedString::from(format!("call-deck-done-{}", call.id)),
                        t!("Done, hand back to @{name}", name = call.asker.name),
                        Some("⏎"),
                        sending,
                        t,
                    )
                    .on_click(move |_, _, cx| {
                        let _ = bench_done.update(cx, |bench, cx| {
                            bench.finish_takeover(Some(&id_done), &owner_done, &tab_done, cx)
                        });
                    })
                    .into_any_element(),
                )
            }
            _ => {
                let (bench_take, id_take) = (bench.clone(), call.id.clone());
                Some(
                    accent_deck_button(
                        SharedString::from(format!("call-deck-take-{}", call.id)),
                        t!("Take over live").to_owned(),
                        Some("⏎"),
                        sending,
                        t,
                    )
                    .on_click(move |_, _, cx| {
                        let _ = bench_take
                            .update(cx, |bench, cx| bench.take_over_call_tab(&id_take, cx));
                    })
                    .into_any_element(),
                )
            }
        }
    } else if let Some(opt) = active_opt.as_ref() {
        let short = short_option_label(opt);
        if option_requires_hold(call, Some(opt)) {
            let (page_down, page_up, page_out) = (page.clone(), page.clone(), page.clone());
            let (id_down, id_up, id_out) = (call.id.clone(), call.id.clone(), call.id.clone());
            let hold_label = t!("Hold to {label}", label = short);
            let fill_pct = (hold_progress * 100.).clamp(0., 100.);
            let fill = (hold_progress > 0.).then(|| {
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .bottom_0()
                    .w(gpui_kit::relative(fill_pct / 100.))
                    .bg(Hsla {
                        a: 0.28,
                        ..t.on_accent
                    })
            });
            Some(
                div()
                    .id(SharedString::from(format!("call-deck-hold-{}", call.id)))
                    .relative()
                    .h(px(30.))
                    .px(px(12.))
                    .min_w_0()
                    .overflow_hidden()
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .rounded(px(7.))
                    .bg(t.accent)
                    .text_size(theme::ui_text(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.on_accent)
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        let _ = page_down.update(cx, |page, cx| {
                            page.start_hold(id_down.clone(), cx);
                        });
                    })
                    .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                        let _ = page_up.update(cx, |page, cx| page.cancel_hold(&id_up, cx));
                    })
                    .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                        let _ = page_out.update(cx, |page, cx| page.cancel_hold(&id_out, cx));
                    })
                    .children(fill)
                    .child(div().relative().min_w_0().truncate().child(hold_label))
                    .into_any_element(),
            )
        } else {
            let (bench_go, id_go) = (bench.clone(), call.id.clone());
            let is_not_doing = opt.id == DO_NOT_DOING;
            let label = match call.kind {
                CallKind::Taste => t!("Go with {label}", label = short),
                CallKind::Do if is_not_doing => t!("Send Not doing").to_owned(),
                CallKind::Do => t!("Mark as done").to_owned(),
                _ => short,
            };
            Some(
                accent_deck_button(
                    SharedString::from(format!("call-deck-go-{}", call.id)),
                    label,
                    Some("⏎"),
                    sending,
                    t,
                )
                .on_click(move |_, window, cx| {
                    let _ = bench_go.update(cx, |bench, cx| {
                        if is_not_doing {
                            bench.reply(&id_go, window, cx);
                        } else {
                            bench.commit_deck_pick(&id_go, cx);
                        }
                    });
                })
                .into_any_element(),
            )
        }
    } else {
        None
    };

    div()
        .flex_none()
        .w_full()
        .min_w_0()
        .pt(px(10.))
        .pb(px(10.))
        .flex()
        .items_center()
        .justify_end()
        .gap(px(8.))
        .children(later)
        .children(main_btn)
}

fn accent_deck_button(
    id: SharedString,
    label: String,
    kbd: Option<&str>,
    disabled: bool,
    t: &Tokens,
) -> BaseButton {
    let hover = Hsla {
        l: (t.accent.l + 0.04).min(1.),
        ..t.accent
    };
    BaseButton::new(id)
        .h(px(30.))
        .px(px(12.))
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(px(7.))
        .bg(t.accent)
        .text_size(theme::ui_text(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t.on_accent)
        .disabled(disabled)
        .when(!disabled, |b| b.hover(move |s| s.bg(hover)))
        .child(div().min_w_0().truncate().child(label))
        .children(kbd.map(|k| kbd_chip(k, true, t)))
}

/// What a call for a secret is answered with, in the composer's place: its masked field, which
/// takes no files, and the composer's own arrow.
fn secret_field(
    call: &PersonCall,
    field: &Entity<InputState>,
    through: Through,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let (chosen, sending) = {
        let cards = through.cards.read(cx);
        (cards.chosen(call), cards.sending(&call.id))
    };
    let typed = !field.read(cx).value().trim().is_empty();
    let lit = typed || field.read(cx).focus_handle(cx).is_focused(window);
    let on_send: Act = {
        let (bench, id) = (through.bench.clone(), call.id.clone());
        Rc::new(move |_: &mut Window, cx: &mut App| {
            bench.update(cx, |bench, cx| bench.go_with(&id, cx)).ok();
        })
    };
    let on_stop: Act = Rc::new(|_: &mut Window, _: &mut App| {});
    let ready = (typed || !chosen.is_empty()) && !sending;
    let send = composer::send(false, ready, None, (on_send, false), on_stop, 0., cx);
    div()
        .px(theme::SPACE_4)
        .pb(theme::SPACE_4)
        .child(
            div()
                .p(SPACE_2)
                .pl(SPACE_3_PX)
                .flex()
                .items_center()
                .gap(SPACE_2)
                .rounded(theme::radius_3())
                .border(crate::theme::border())
                .border_color(t.border)
                .bg(t.surface_composer)
                .child(ui::icon(Icon::Lock, 12.).text_color(t.text_tertiary))
                .child(hinted_field(field, note_hint(call, &chosen), lit, t))
                .child(send),
        )
        .children(kept_line(call, t))
        .into_any_element()
}

/// What the asker opened for the call, drawn in full: its files, its changes and its evidence
/// pictures, each opening where it lives.
fn opened_by(call: &PersonCall, through: Through, t: &Tokens, cx: &mut App) -> Option<AnyElement> {
    let bench = through.bench;
    let owner = call.about.as_ref().unwrap_or(&call.asker);
    let pictures = (call.evidence.iter().enumerate()).filter_map(|(ix, evidence)| {
        let path = evidence.picture.as_deref()?;
        let shown = picture(
            SharedString::from(format!("call-page-evidence-{}-{ix}", call.id)),
            path,
            evidence.what.clone(),
            Fill::Contain,
            bench,
            t,
        )
        .w_full()
        .h(px(ATTACHMENT_HEIGHT))
        .rounded_none()
        .border_0();
        Some(
            attachment(
                div().id(SharedString::from(format!("call-shot-{}-{ix}", call.id))),
                shown,
                Icon::Image,
                evidence.what.clone(),
                t,
            )
            .into_any_element(),
        )
    });
    let opened = (call.opened.iter().enumerate())
        .filter_map(|(ix, opened)| opened_one(call, ix, opened, through, t));
    let shown: Vec<AnyElement> = opened.chain(pictures).collect();
    if shown.is_empty() {
        return None;
    }
    let label = t!("What @{name} opened", name = owner.name);
    Some(
        div()
            .mt(px(24.))
            .child(section(&label, Some(shown.len()), t, cx))
            .child(
                div()
                    .mt(px(12.))
                    .flex()
                    .flex_wrap()
                    .items_start()
                    .gap(px(10.))
                    .children(shown),
            )
            .into_any_element(),
    )
}

/// A file as it read where the asker opened it, or the changes of its checkout; a click opens it.
fn opened_one(
    call: &PersonCall,
    ix: usize,
    opened: &CallOpened,
    through: Through,
    t: &Tokens,
) -> Option<AnyElement> {
    let id = SharedString::from(format!("call-opened-{}-{ix}", call.id));
    let hover = t.surface_hover;
    let frame = div()
        .id(id)
        .cursor_pointer()
        .hover(move |style| style.bg(hover));
    let bench = through.bench.clone();
    let shown = match opened {
        CallOpened::File {
            path,
            line,
            first,
            excerpt,
        } => {
            let (opening, at) = (PathBuf::from(path), *line);
            let (place, held) = (through.target.place().clone(), call.clone());
            let frame = frame.clicks(move |_, _, cx| {
                bench
                    .update(cx, |bench, cx| {
                        let desk = bench.desk_showing(&place, &held);
                        bench.open_file_on_desk(&desk, opening.clone(), at, None, cx)
                    })
                    .ok();
            });
            let name = Path::new(path)
                .file_name()
                .map_or_else(|| path.clone(), |name| name.to_string_lossy().into_owned());
            let caption = match line {
                Some(line) => format!("{name}:{line}"),
                None => name,
            };
            attachment(
                frame,
                file_lines(excerpt, *first, *line, t),
                Icon::File,
                caption,
                t,
            )
        }
        CallOpened::Diff { files, .. } => {
            let frame = frame.clicks(move |_, _, cx| {
                bench.update(cx, |bench, cx| bench.open_git(cx)).ok();
            });
            let caption = t!("Changes · {count} files", count = files.len());
            attachment(frame, changed_files(files, t), Icon::Git, caption, t)
        }
        CallOpened::Unknown => return None,
    };
    Some(shown.into_any_element())
}

fn file_lines(excerpt: &str, first: u32, opened_at: Option<u32>, t: &Tokens) -> gpui_kit::Div {
    let rows = excerpt.lines().enumerate().map(|(ix, text)| {
        let number = first + ix as u32;
        div()
            .flex()
            .gap(SPACE_3_PX)
            .px(SPACE_3_PX)
            .when(opened_at == Some(number), |row| row.bg(t.surface_chosen))
            .child(
                div()
                    .w(px(28.))
                    .flex_none()
                    .text_right()
                    .text_color(t.text_disabled)
                    .child(number.to_string()),
            )
            .child(
                div()
                    .min_w_0()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_color(t.text_secondary)
                    .child(text.to_owned()),
            )
    });
    div()
        .h(px(ATTACHMENT_HEIGHT))
        .w_full()
        .py(SPACE_2)
        .overflow_hidden()
        .bg(t.surface_sunken)
        .font_family(crate::theme::mono_font())
        .text_size(theme::ui_text(11.5))
        .line_height(px(18.))
        .children(rows)
}

fn changed_files(files: &[CallChangedFile], t: &Tokens) -> gpui_kit::Div {
    let rows = files.iter().map(|file| {
        let (mark, colour) = match file.change {
            CallChange::Added => ("A", t.git_added),
            CallChange::Deleted => ("D", t.git_deleted),
            CallChange::Renamed => ("R", t.git_renamed),
            CallChange::Modified | CallChange::Unknown => ("M", t.git_modified),
        };
        div()
            .h(px(22.))
            .px(SPACE_3_PX)
            .flex()
            .items_center()
            .gap(SPACE_2)
            .child(
                div()
                    .w(px(12.))
                    .flex_none()
                    .font_family(crate::theme::mono_font())
                    .text_color(colour)
                    .child(mark),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(t.text_secondary)
                    .child(file.path.clone()),
            )
    });
    div()
        .max_h(px(ATTACHMENT_HEIGHT))
        .w_full()
        .py(SPACE_2)
        .overflow_hidden()
        .bg(t.surface_sunken)
        .text_size(theme::ui_text(12.))
        .children(rows)
}

/// One thing the asker opened: `shown` over a line naming it.
fn attachment(
    frame: gpui_kit::Stateful<gpui_kit::Div>,
    shown: impl IntoElement,
    icon: Icon,
    name: String,
    t: &Tokens,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    frame
        .flex_1()
        .min_w(px(220.))
        .flex()
        .flex_col()
        .rounded(px(10.))
        .overflow_hidden()
        .border(crate::theme::border())
        .border_color(t.line)
        .child(shown)
        .child(
            div()
                .h(px(32.))
                .px(SPACE_3_PX)
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .border_t(crate::theme::border())
                .border_color(t.line)
                .text_size(theme::ui_text(12.))
                .text_color(t.text_secondary)
                .child(ui::icon(icon, 11.).text_color(t.text_tertiary))
                .child(div().min_w_0().truncate().child(name)),
        )
}

/// A section's name in spaced capitals, with its count, over a hairline to the edge.
fn section(name: &str, count: Option<usize>, t: &Tokens, cx: &App) -> gpui_kit::Div {
    div()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(ui::caps(name, cx))
        .children(count.map(|count| {
            ui::caps(&count.to_string(), cx)
                .text_color(t.text_disabled)
                .font_features(theme::tabular())
        }))
        .child(div().flex_1().h(px(1.)).bg(t.line))
}

/// A chat's open calls when more than one waits: one row with their count and the newest
/// question, which opens into a block of their rows.
pub(super) fn chat_fold(
    calls: &[PersonCall],
    open: bool,
    toggle: impl Fn(&mut App) + 'static,
    agent: &str,
    through: Through,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let Some(newest) = calls.iter().max_by_key(|call| call.raised_at) else {
        return div().into_any_element();
    };
    let one_asker = (calls.iter()).all(|call| call.asker.agent_id == newest.asker.agent_id);
    let dot = || div().text_color(t.text_disabled).child("·");
    let chevron = ui::icon(Icon::Chevron, 10.)
        .text_color(t.text_tertiary)
        .with_transformation(gpui_kit::Transformation::rotate(gpui_kit::Radians(
            match open {
                true => -std::f32::consts::FRAC_PI_2,
                false => std::f32::consts::FRAC_PI_2,
            },
        )));
    let folded = (!open).then(|| {
        [
            dot().into_any_element(),
            list::asker_pill(newest, through.target, through.bench, cx),
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(t.text_secondary)
                .child(t!(
                    "Newest: {question}",
                    question = prose::plain_headline(newest)
                ))
                .into_any_element(),
            div()
                .text_size(theme::ui_text(11.5))
                .font_features(theme::tabular())
                .text_color(t.text_tertiary)
                .child(ui::time::age(newest.raised_at))
                .into_any_element(),
        ]
    });
    let unfolded = open.then(|| {
        let asker = one_asker.then(|| {
            [
                dot().into_any_element(),
                list::asker_pill(newest, through.target, through.bench, cx),
            ]
        });
        (asker.into_iter().flatten()).chain([div().flex_1().into_any_element()])
    });
    let hover = t.surface_hover;
    let count = t!("{count} asks", count = calls.len());
    let head = BaseButton::new("call-chat-fold")
        .accessibility_label(count.clone())
        .w_full()
        .h(px(36.))
        .pl(SPACE_2)
        .pr(px(10.))
        .flex()
        .items_center()
        .gap(px(9.))
        .text_size(theme::ui_text(13.))
        .text_color(t.text_primary)
        .hover(move |style| style.bg(hover))
        .on_click(move |_, _, cx| toggle(cx))
        .child(ui::icon(Icon::Bell, 12.).text_color(t.warn))
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .child(count),
        )
        .children(folded.into_iter().flatten())
        .children(unfolded.into_iter().flatten())
        .child(chevron);
    let rows = (open.then_some(calls).into_iter().flatten())
        .enumerate()
        .map(|(ix, call)| {
            let frame = match ix + 1 == calls.len() {
                true => RowFrame::LastInBlock,
                false => RowFrame::InBlock,
            };
            div()
                .border_t(crate::theme::border())
                .border_color(t.line)
                .child(chat_row(call, agent, through, frame, cx))
        });
    div()
        .w_full()
        .flex()
        .flex_col()
        .rounded(radius_4())
        .border(crate::theme::border())
        .border_color(t.line)
        .bg(t.surface_raised)
        .overflow_hidden()
        .child(head)
        .children(rows)
        .into_any_element()
}

/// Where a call's row in a chat sits: on its own, or inside the open calls' block, whose
/// rounded bottom its last row's hover has to follow.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum RowFrame {
    Own,
    InBlock,
    LastInBlock,
}

/// A call in its asker's chat, folded to one row: who asks, the question and its age, which
/// offers Open in Asks while hovered and opens it on the agent's desk. Inside the open calls'
/// block it drops its own frame and leaves its bell to the block's first row.
pub(super) fn chat_row(
    call: &PersonCall,
    agent: &str,
    through: Through,
    frame: RowFrame,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let (id, bench_to, agent) = (call.id.clone(), through.bench.clone(), agent.to_owned());
    let hover = t.surface_hover;
    let open_in_label = || {
        div()
            .flex()
            .items_center()
            .gap(SPACE_1)
            .whitespace_nowrap()
            .text_size(theme::ui_text(12.))
            .child(t!("Open in Asks"))
            .child(ui::icon(Icon::Chevron, 10.))
    };
    let room_for_label = open_in_label().invisible();
    let open_in_calls = open_in_label()
        .absolute()
        .right_0()
        .top_0()
        .bottom_0()
        .text_color(t.text_secondary)
        .opacity(0.)
        .group_hover(CHAT_ROW, |style| style.opacity(1.));
    let age = div()
        .absolute()
        .right_0()
        .top_0()
        .bottom_0()
        .flex()
        .items_center()
        .text_size(theme::ui_text(11.5))
        .font_features(theme::tabular())
        .text_color(t.text_tertiary)
        .group_hover(CHAT_ROW, |style| style.opacity(0.))
        .child(ui::time::age(call.raised_at));
    let bell = match frame {
        RowFrame::InBlock | RowFrame::LastInBlock => {
            div().w(px(12.)).flex_none().into_any_element()
        }
        RowFrame::Own => ui::icon(Icon::Bell, 12.)
            .text_color(t.warn)
            .into_any_element(),
    };
    let headline = prose::plain_headline(call);
    let (tab_profile, tab_action) =
        match list::tab_row_controls(call, through.target, through.bench, "call-chat", t, cx) {
            Some((profile, action)) => (profile, Some(action)),
            None => (None, None),
        };
    BaseButton::new(SharedString::from(format!("call-chat-row-{}", call.id)))
        .accessibility_label(SharedString::from(headline.clone()))
        .group(CHAT_ROW)
        .w_full()
        .h(px(36.))
        .pl(SPACE_2)
        .pr(px(10.))
        .flex()
        .items_center()
        .gap(px(9.))
        .when(frame == RowFrame::LastInBlock, |row| {
            row.rounded_b(radius_4())
        })
        .when(frame == RowFrame::Own, |row| {
            row.rounded(radius_4())
                .border(crate::theme::border())
                .border_color(t.line)
                .bg(t.surface_raised)
        })
        .text_size(theme::ui_text(13.))
        .text_color(t.text_primary)
        .hover(move |style| style.bg(hover))
        .on_click(move |_, _, cx| {
            bench_to
                .update(cx, |bench, cx| bench.open_in_asks(&id, &agent, cx))
                .ok();
        })
        .child(bell)
        .child(list::asker_pill(call, through.target, through.bench, cx))
        .child(div().flex_1().min_w_0().truncate().child(headline))
        .children(tab_profile)
        .map(|row| match tab_action {
            Some(action) => row.child(div().flex_none().child(action)),
            None => row.child(
                div()
                    .relative()
                    .flex_none()
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_end()
                    .min_w(px(48.))
                    .child(room_for_label)
                    .child(age)
                    .child(open_in_calls),
            ),
        })
        .into_any_element()
}
