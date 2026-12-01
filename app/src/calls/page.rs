//! The desk's Calls page: the open call of a project from the top of the pane, the page it links
//! under its question, then why it came up and what its asker opened; pinned at the bottom, its
//! choices as tiles with Go under them, over the composer it is answered with. The desk's tabs
//! name the other calls waiting.

use super::prose::{self, Prose, ProseStyles, RenderedCall};
use super::*;
use crate::chat::composer::{self, Act};
use crate::ui::selectable;
use crate::ui::Clicks;
use gpui_kit::{FocusHandle, ScrollHandle, StatefulInteractiveElement};
use gpui_transcript::DocSelect;
use sikemux_view::calls::{
    CallChange, CallChangedFile, CallLink, CallOpened, CallOption, DO_NOT_DOING,
};
use std::path::Path;
use std::rc::Rc;

const COLUMN: f32 = 720.;
const SIDE: f32 = 24.;
const PROSE: f32 = 620.;
const ATTACHMENT_HEIGHT: f32 = 240.;
const OPTION_PICTURE_HEIGHT: f32 = 176.;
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

/// The active calls waiting on the person in agent `agent`'s chat, oldest first.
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

/// The Calls page of one agent's desk: Option A Linear queue (list view → detail view with back
/// navigation, prev/next stepping, inline hover snooze, and collapsed Snoozed fold).
pub struct Page {
    bench: WeakEntity<Workbench>,
    cards: Entity<Cards>,
    agent: String,
    /// When set, the ask open in the detail view; when none, the queue list is shown.
    detail: Option<String>,
    /// Whether `detail` was an active (non-snoozed) ask on the last render, so answering or
    /// snoozing it returns cleanly to the list.
    detail_was_active: bool,
    /// Whether the collapsed Snoozed section in the list is expanded.
    snoozed_open: bool,
    list_scroll: ScrollHandle,
    scroll: ScrollHandle,
    focus: FocusHandle,
    select: DocSelect,
    rendered: Option<Rc<RenderedCall>>,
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
                snoozed_open: false,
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
        self.rendered = None;
        self.select.clear();
        self.scroll.set_offset(gpui_kit::point(px(0.), px(0.)));
        self.cards.update(cx, |cards, cx| cards.open(id, cx));
        cx.notify();
    }

    pub(crate) fn back_to_list(&mut self, cx: &mut Context<Self>) {
        self.detail = None;
        self.detail_was_active = false;
        self.rendered = None;
        self.select.clear();
        cx.notify();
    }
}

impl Render for Page {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Tokens::get(cx).clone();
        let Some(bench) = self.bench.upgrade() else {
            return div().into_any_element();
        };
        let (calls, snoozed, target, vault_cards) = {
            let read = bench.read(cx);
            (
                on_desk(read, &self.agent),
                snoozed_on_desk(read, &self.agent),
                read.target(),
                crate::chat::vault_cards::cards_for(read, &self.agent, bench.downgrade(), cx),
            )
        };
        let through = Through {
            target: &target,
            cards: &self.cards,
            bench: &self.bench,
        };
        let this = cx.entity().downgrade();

        // Resolve Detail view vs List view; if an active detail ask was answered or snoozed,
        // return cleanly to the list.
        let detail_view = if let Some(id) = self.detail.clone() {
            if let Some(pos) = calls.iter().position(|call| call.id == id) {
                self.detail_was_active = true;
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
            } else {
                self.detail = None;
                self.detail_was_active = false;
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
            let show_list = !calls.is_empty() || !snoozed.is_empty() || !has_vault;
            let list = show_list
                .then(|| queue_list(&calls, &snoozed, self.snoozed_open, &this, through, &t, cx));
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

        let header = detail_header(&open, nav.as_ref(), &this, &self.bench, &t, cx);
        let next = nav.as_ref().and_then(|(_, _, _, next)| next.clone());
        let (rendered, changed) = RenderedCall::sync(&mut self.rendered, &open);
        if changed {
            self.select.clear();
        }
        let styles = ProseStyles::page(&open, through, window, cx);
        let prose = Prose::new(&rendered, styles, self.select.clone(), self.focus.clone());
        let question = question(&open, through, &prose, window, cx);
        let answering = Answering::new(&open, next, &this, through, &prose, window, cx);
        let shown = div()
            .id(SharedString::from(format!("calls-page-{}", open.id)))
            .key_context(prose::CONTEXT)
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .track_focus(&self.focus)
            .on_action(prose.copy_action())
            .child(
                div()
                    .w_full()
                    .max_w(px(COLUMN + 2. * SIDE))
                    .min_h_full()
                    .mx_auto()
                    .px(px(SIDE))
                    .pt(px(SIDE))
                    .flex()
                    .flex_col()
                    .child(ui::pinned_foot(question, answering.choices)),
            );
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
            .child(body);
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
        .h(px(38.))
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
        div()
            .child(
                div()
                    .pl(px(10.))
                    .text_size(theme::ui_text(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.text_primary)
                    .child(t!("Asks")),
            )
            .child(
                div()
                    .text_size(theme::ui_text(12.))
                    .font_features(theme::tabular())
                    .text_color(t.text_tertiary)
                    .child(t!("{count} waiting on you", count = active_count)),
            ),
        t,
    )
}

fn detail_header(
    call: &PersonCall,
    nav: Option<&(usize, usize, Option<String>, Option<String>)>,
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
                .text_color(t.text_tertiary)
                .child(prose::plain_name(call)),
        );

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
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(
                    div()
                        .px(px(2.))
                        .text_size(theme::ui_text(11.5))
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
                .child(super::snooze_control(call, bench, "call-detail", 22., cx))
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

fn queue_list(
    calls: &[PersonCall],
    snoozed: &[PersonCall],
    snoozed_open: bool,
    page: &WeakEntity<Page>,
    through: Through,
    t: &Tokens,
    cx: &App,
) -> gpui_kit::Div {
    let active_body: AnyElement = if calls.is_empty() {
        div()
            .w_full()
            .pt(px(72.))
            .pb(px(40.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(SPACE_2)
            .child(ui::icon(Icon::Bell, 18.).text_color(t.text_disabled))
            .child(ui::meta(t!("Nothing waits on you"), cx))
            .into_any_element()
    } else {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(1.))
            .children(
                calls
                    .iter()
                    .map(|call| active_list_row(call, page, through, t, cx)),
            )
            .into_any_element()
    };

    let snoozed_block = (!snoozed.is_empty()).then(|| {
        let rows: Vec<AnyElement> = snoozed
            .iter()
            .map(|call| snoozed_list_row(call, page, through, t, cx))
            .collect();
        let page_toggle = page.clone();
        div().mt(px(10.)).child(super::snoozed_disclosure(
            "calls-page-snoozed",
            snoozed.len(),
            snoozed_open,
            move |cx| {
                let _ = page_toggle.update(cx, |page, cx| {
                    page.snoozed_open = !page.snoozed_open;
                    cx.notify();
                });
            },
            rows,
            cx,
        ))
    });

    div()
        .w_full()
        .max_w(px(COLUMN + 2. * SIDE))
        .mx_auto()
        .px(px(12.))
        .pt(px(8.))
        .pb(px(48.))
        .flex()
        .flex_col()
        .child(active_body)
        .children(snoozed_block)
}

fn active_list_row(
    call: &PersonCall,
    page: &WeakEntity<Page>,
    through: Through,
    t: &Tokens,
    cx: &App,
) -> AnyElement {
    let row_group = SharedString::from(format!("ask-list-row-{}", call.id));
    let hover = t.surface_hover;
    let (page_open, id_open) = (page.clone(), call.id.clone());
    let title = prose::plain_name(call);
    let prod = (call.kind == CallKind::Production)
        .then(|| ui::icon(Icon::Rocket, 12.).text_color(t.warn).flex_none());
    let teammate = call
        .from_person
        .as_ref()
        .map(|person| super::teammate_chip(person, true, through.bench, cx));
    let tab_action = tab_row_controls(call, through, "call-list", t, cx);
    let (tab_profile, tab_btn) = match tab_action {
        Some((profile, action)) => (profile, Some(action)),
        None => (None, None),
    };
    let age = div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_end()
        .text_size(theme::ui_text(11.5))
        .font_features(theme::tabular())
        .text_color(t.text_tertiary)
        .whitespace_nowrap()
        .group_hover(row_group.clone(), |style| style.opacity(0.))
        .child(ui::time::age(call.raised_at));
    let snooze = div()
        .absolute()
        .right(px(-2.))
        .top_0()
        .bottom_0()
        .flex()
        .items_center()
        .opacity(0.)
        .group_hover(row_group.clone(), |style| style.opacity(1.))
        .child(super::snooze_icon_control(call, through.bench, "call-list"));
    let tail = div()
        .relative()
        .w(px(28.))
        .h(px(24.))
        .flex_none()
        .child(age)
        .child(snooze);

    div()
        .id(SharedString::from(format!("ask-row-{}", call.id)))
        .group(row_group)
        .w_full()
        .h(px(44.))
        .px(px(10.))
        .flex()
        .items_center()
        .gap(px(10.))
        .rounded(radius_2())
        .hover(move |style| style.bg(hover))
        .clicks(move |_, _, cx| {
            let _ = page_open.update(cx, |page, cx| page.open_detail(&id_open, cx));
        })
        .child(
            div()
                .id(SharedString::from(format!("ask-row-asker-{}", call.id)))
                .min_w(px(84.))
                .flex_none()
                .flex()
                .items_center()
                .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .clicks_keep_cursor(|_, _, cx| cx.stop_propagation())
                .child(asker_pill(call, through, cx)),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(theme::ui_text(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(title),
        )
        .children(prod)
        .child(div().flex_1().min_w(px(8.)))
        .children(teammate)
        .children(tab_profile)
        .children(tab_btn.map(|btn| div().flex_none().child(btn)))
        .child(tail)
        .into_any_element()
}

fn snoozed_list_row(
    call: &PersonCall,
    page: &WeakEntity<Page>,
    through: Through,
    t: &Tokens,
    cx: &App,
) -> AnyElement {
    let hover = t.surface_hover;
    let ink = t.text_primary;
    let (page_open, id_open) = (page.clone(), call.id.clone());
    let (bench_wake, id_wake) = (through.bench.clone(), call.id.clone());
    let title = prose::plain_name(call);
    let teammate = call.from_person.as_ref().map(|person| {
        div().opacity(0.55).flex_none().child(super::teammate_chip(
            person,
            false,
            through.bench,
            cx,
        ))
    });
    let until = call.snoozed_until.map(|until| {
        div()
            .flex_none()
            .text_size(theme::ui_text(11.5))
            .font_features(theme::tabular())
            .text_color(t.text_tertiary)
            .whitespace_nowrap()
            .child(t!("Until {time}", time = ui::time::clock(until)))
    });
    let unsnooze = BaseButton::new(SharedString::from(format!(
        "call-list-unsnooze-{}",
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
        cx.stop_propagation();
        let _ = bench_wake.update(cx, |bench, cx| bench.snooze_call(&id_wake, None, cx));
    })
    .child(t!("Unsnooze"));

    div()
        .id(SharedString::from(format!("ask-snoozed-row-{}", call.id)))
        .w_full()
        .h(px(44.))
        .px(px(10.))
        .flex()
        .items_center()
        .gap(px(10.))
        .rounded(radius_2())
        .hover(move |style| style.bg(hover))
        .clicks(move |_, _, cx| {
            let _ = page_open.update(cx, |page, cx| page.open_detail(&id_open, cx));
        })
        .child(
            div()
                .id(SharedString::from(format!("ask-snoozed-asker-{}", call.id)))
                .min_w(px(84.))
                .flex_none()
                .flex()
                .items_center()
                .opacity(0.55)
                .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .clicks_keep_cursor(|_, _, cx| cx.stop_propagation())
                .child(asker_pill(call, through, cx)),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .opacity(0.55)
                .text_size(theme::ui_text(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(title),
        )
        .child(div().flex_1().min_w(px(8.)))
        .children(teammate)
        .children(until)
        .child(unsnooze)
        .into_any_element()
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
            None => listed.pop(),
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
        let made = self.bench.update(cx, |bench, cx| {
            let page = bench.page_on_desk(&self.agent, cx)?;
            let hint = match bench.asked_about(&page, &self.agent, cx) {
                Some(call) => t!("Message @{name} about this ask", name = call.asker.name),
                None => {
                    let name = bench.agent_by_id(&self.agent)?.name.unwrap_or_default();
                    t!("Message @{name} about this artifact", name = name)
                }
            };
            let owner = reply::page_owner(&page, &self.agent);
            let view = bench.reply_view(&owner, hint.into(), window, cx)?;
            Some((owner, view))
        });
        let Some((owner, view)) = made.ok().flatten() else {
            return div().into_any_element();
        };
        let composer = view.into_element().isolated().into_any_element();
        let words = t!("Drop files to send with your message");
        let column = takes_files(column(composer).occlude(), &owner, words, &self.bench, cx);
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
                let Some(bench) = bench.upgrade() else { return };
                bench.read(cx).with_engine(cx, |engine| {
                    engine.set_foot(&agent, height);
                    Ok(())
                });
            })
            .child(column)
            .into_any_element()
    }
}

/// What answers an open call: its choices, and under them its composer or the field its secret
/// is typed in.
struct Answering {
    choices: gpui_kit::Div,
    with: With,
}

enum With {
    Composer(AnyElement),
    Secret(AnyElement),
}

impl Answering {
    fn new(
        open: &PersonCall,
        next: Option<String>,
        page: &WeakEntity<Page>,
        through: Through,
        prose: &Prose<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let (field, seen) = {
            let cards = through.cards.read(cx);
            (cards.held_field(&open.id), cards.has_seen(&open.id))
        };
        if !seen || (open.secret && field.is_none()) {
            let (cards, open, target) =
                (through.cards.clone(), open.clone(), through.target.clone());
            window.defer(cx, move |window, cx| {
                cards.update(cx, |cards, cx| {
                    cards.saw(&open, &target);
                    if open.secret && cards.held_field(&open.id).is_none() {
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
        let choices = choices(open, next, page, through, prose, window, cx).pb(SPACE_3_PX);
        let with = match reply {
            Some(view) => With::Composer(view.into_element().isolated().into_any_element()),
            None => match &field {
                Some(field) => With::Secret(secret_field(open, field, through, window, cx)),
                None => With::Secret(div().into_any_element()),
            },
        };
        Self { choices, with }
    }
}

/// A composer or a field in line with the column above it: a composer keeps a margin of its own
/// inside.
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

/// `area` taking files dropped on it into the composer named `owner`, `words` saying so while
/// they are dragged.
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

/// What the empty composer of `call` says: what its words will be, and how files join them.
fn reply_hint(call: &PersonCall, chosen: &[String]) -> &'static str {
    let production = call.kind == CallKind::Production;
    let worded = call.options.is_empty() || call.kind == CallKind::Look;
    if not_doing(chosen) {
        return t!("Say why you're not doing it…");
    }
    match (worded, chosen.is_empty(), production) {
        (true, ..) => t!("Answer or drop a screenshot · ⏎ sends and closes · ⌘⏎ keeps it open"),
        (false, true, _) => t!("Pick one above, or answer in your own words…"),
        (false, false, true) => t!("Add a note, then click Go…"),
        (false, false, false) => t!("Add a note · ⏎ sends and closes · ⌘⏎ keeps it open"),
    }
}

/// Whether the choice made is not to do what a do call asks, which takes a reason.
fn not_doing(chosen: &[String]) -> bool {
    chosen.iter().any(|id| id == DO_NOT_DOING)
}

fn markdown_block(drawn: AnyElement) -> gpui_kit::Div {
    prose::block(drawn, Some(px(PROSE)))
}

/// What the open call asks: who asks, the question, what it links, why it came up and what its
/// asker opened.
fn question(
    call: &PersonCall,
    through: Through,
    prose: &Prose<'_>,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::Div {
    let t = Tokens::get(cx).clone();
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
    let tab = call.tab.as_ref().map(|tab| {
        div().mt(px(16.)).child(tab_tile(
            SharedString::from(format!("call-page-tab-{}", call.id)),
            call,
            tab,
            None,
            through,
            &t,
            cx,
        ))
    });
    let link = (call.link.as_ref())
        .filter(|link| !call.tab.as_ref().is_some_and(|tab| tab.url == link.url))
        .map(|link| div().mt(px(16.)).child(link_tile(call, link, through, &t)));
    let pages = SharedString::from(format!("call-page-pages-{}", call.id));
    let page =
        linked_page(pages, call, None, through, cx).map(|page| div().mt(px(16.)).child(page));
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
    let why: Vec<gpui_kit::Div> = context.into_iter().chain(evidence).collect();
    let why = (!why.is_empty()).then(|| {
        div()
            .mt(px(28.))
            .child(section(t!("Why it came up"), None, &t, cx))
            .child(
                prose.selectable(
                    div()
                        .mt(px(10.))
                        .flex()
                        .flex_col()
                        .gap(SPACE_2)
                        .children(why),
                ),
            )
    });
    let opened = opened_by(call, through, &t, cx);
    let question = prose
        .question("call-page", &call.id, px(10.), Some(px(PROSE)), window, cx)
        .mt(px(14.));
    div()
        .flex_none()
        .pb(px(6.))
        .flex()
        .flex_col()
        .child(who)
        .child(question)
        .children(tab)
        .children(link)
        .children(page)
        .children(why)
        .children(opened)
}

/// What answers the open call: its choices, the point against its pick, what a yes runs, and Go.
fn choices(
    call: &PersonCall,
    next: Option<String>,
    page: &WeakEntity<Page>,
    through: Through,
    prose: &Prose<'_>,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::Div {
    let t = Tokens::get(cx).clone();
    let (chosen, sending) = {
        let cards = through.cards.read(cx);
        (cards.chosen(call), cards.sending(&call.id))
    };
    let noted = (through.bench.upgrade()).is_some_and(|bench| bench.read(cx).noted(&call.id, cx));
    let tiles = (!call.options.is_empty() && call.kind != CallKind::Look)
        .then(|| tiles(call, &chosen, sending, through, &t));
    let against = prose
        .against_row(
            SharedString::from(format!("call-page-against-{}", call.id)),
            window,
            cx,
        )
        .map(|row| row.max_w(px(PROSE)));
    let runs = (call.kind == CallKind::Production)
        .then_some(call.action.as_deref())
        .flatten()
        .map(|action| runs(call, action, &t));
    let go = go_row(call, (&chosen, noted), sending, next, page, through, cx);
    div()
        .flex_none()
        .pt(px(14.))
        .flex()
        .flex_col()
        .gap(px(14.))
        .children(tiles)
        .children(against)
        .children(runs)
        .children(go)
}

/// Says a call changes production, and where, beside who asks it.
fn changes(call: &PersonCall, t: &Tokens) -> Option<gpui_kit::Div> {
    let words = match &call.place {
        Some(place) => t!("Production · {place}", place = place.name),
        None if call.kind == CallKind::Production => t!("Production").to_owned(),
        None => return None,
    };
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

/// The call's choices as tiles, each a full-width row.
fn tiles(
    call: &PersonCall,
    chosen: &[String],
    sending: bool,
    through: Through,
    t: &Tokens,
) -> gpui_kit::Div {
    let pictured = !call.secret && call.options.iter().any(|option| option.picture.is_some());
    let tiles = call.options.iter().enumerate().map(|(ix, option)| {
        let on = chosen.contains(&option.id);
        tile(call, (ix, option), (on, pictured), sending, through, t)
    });
    div().flex().flex_col().gap(px(10.)).children(tiles)
}

/// One choice of `call`, its picture over its words when the call's choices have pictures. A
/// click chooses it and sends nothing; a click on its picture opens that full size.
fn tile(
    call: &PersonCall,
    (ix, option): (usize, &CallOption),
    (on, pictured): (bool, bool),
    sending: bool,
    through: Through,
    t: &Tokens,
) -> AnyElement {
    let Through { cards, bench, .. } = through;
    let picked = call.pick.as_ref() == Some(&option.id);
    let preview = pictured.then(|| {
        let shown = option.picture.as_deref().map(|path| {
            picture(
                SharedString::from(format!("call-option-picture-{}-{ix}", call.id)),
                path,
                option.label.clone(),
                Fill::Contain,
                bench,
                t,
            )
            .size_full()
            .rounded(px(3.))
            .border_0()
        });
        let pick = picked.then(|| {
            div()
                .absolute()
                .top(SPACE_2)
                .right(SPACE_2)
                .h(px(20.))
                .px(SPACE_1H)
                .flex()
                .items_center()
                .rounded(radius_2())
                .bg(t.surface_raised)
                .child(pick_mark(t))
        });
        div()
            .relative()
            .h(px(OPTION_PICTURE_HEIGHT))
            .w_full()
            .p(SPACE_3_PX)
            .bg(t.surface_sunken)
            .border_b(crate::theme::border())
            .border_color(t.line_soft)
            .children(shown)
            .children(pick)
    });
    let name = div()
        .flex()
        .items_center()
        .gap(px(9.))
        .child(radio(on, t))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(theme::ui_text(13.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(selectable::plain(
                    SharedString::from(format!("call-option-label-{}-{ix}", call.id)),
                    option.label.clone(),
                )),
        )
        .children((picked && !pictured).then(|| pick_mark(t)));
    let detail = option.detail.clone().map(|detail| {
        div()
            .mt(px(5.))
            .text_size(theme::ui_text(12.5))
            .line_height(relative(1.5))
            .text_color(t.text_tertiary)
            .child(selectable::plain(
                SharedString::from(format!("call-option-detail-{}-{ix}", call.id)),
                detail,
            ))
    });
    let (cards, held, id) = (cards.clone(), call.clone(), option.id.clone());
    let hover = crate::see_through::hovered_surface(t);
    BaseButton::new(SharedString::from(format!("call-option-{}-{ix}", call.id)))
        .w_full()
        .flex()
        .flex_col()
        .justify_start()
        .overflow_hidden()
        .rounded(theme::radius_3())
        .border(crate::theme::border())
        .disabled(sending)
        .map(|tile| match on {
            true => tile
                .bg(crate::see_through::chosen_surface(t))
                .border_color(t.border_strong),
            false => (tile.bg(t.surface_composer).border_color(t.border))
                .hover(move |style| style.bg(hover)),
        })
        .on_click(move |click, window, cx| {
            if selectable::selected_by(click, window, cx) {
                return;
            }
            cards.update(cx, |cards, cx| cards.choose(&held, &id, cx));
        })
        .children(preview)
        .child(
            div()
                .w_full()
                .px(px(14.))
                .pt(SPACE_3_PX)
                .pb(px(13.))
                .child(name)
                .children(detail),
        )
        .into_any_element()
}

/// The place a call links, as a row: a click opens it as a link in the asker's chat opens, and
/// clears a look call.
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

/// What a production call runs on a yes, in full under its name.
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

/// Under the choices: Next call, which turns to the next one waiting, and the button that
/// answers this one with the choice made. A call with no choices is answered from its composer.
fn go_row(
    call: &PersonCall,
    (chosen, noted): (&[String], bool),
    sending: bool,
    next: Option<String>,
    page: &WeakEntity<Page>,
    through: Through,
    cx: &App,
) -> Option<gpui_kit::Div> {
    let bench = through.bench;
    let takeover_state = call.tab.as_ref().and_then(|tab| {
        bench
            .upgrade()
            .map(|strong| tab_takeover_state(strong.read(cx), through.target.place(), tab, cx))
    });
    let mut extra: Option<Button> = None;
    let go = match (call.kind, &call.page, &call.tab, takeover_state) {
        (CallKind::Look, Some(_), ..) => Some(go_button(
            call,
            t!("Open artifact").into(),
            true,
            sending,
            bench,
            Workbench::open_look,
        )),
        (CallKind::Look, None, ..) => Some(go_button(
            call,
            t!("Seen").into(),
            true,
            sending,
            bench,
            Workbench::seen_look,
        )),
        (CallKind::Do, _, Some(tab), Some(TabTakeoverState::Waiting)) if !not_doing(chosen) => {
            let (bench_done, id_done, owner_done, tab_done) = (
                bench.clone(),
                call.id.clone(),
                tab.agent_id.clone(),
                tab.tab_id.clone(),
            );
            extra = Some(
                Button::new(
                    SharedString::from(format!("call-page-done-quiet-{}", call.id)),
                    t!("Done"),
                    Variant::Ghost,
                )
                .sized(30., 10., 12.5)
                .disabled(sending)
                .on_click(move |_, _, cx| {
                    bench_done
                        .update(cx, |bench, cx| {
                            bench.finish_takeover(Some(&id_done), &owner_done, &tab_done, cx)
                        })
                        .ok();
                }),
            );
            let (bench_take, id_take) = (bench.clone(), call.id.clone());
            Some(
                Button::new(
                    SharedString::from(format!("call-page-takeover-{}", call.id)),
                    t!("Take over tab"),
                    Variant::Primary,
                )
                .icon(Icon::Hand)
                .disabled(sending)
                .on_click(move |_, _, cx| {
                    bench_take
                        .update(cx, |bench, cx| bench.take_over_call_tab(&id_take, cx))
                        .ok();
                }),
            )
        }
        (CallKind::Do, _, Some(tab), Some(TabTakeoverState::Projected)) if !not_doing(chosen) => {
            let (bench_ret, owner_ret, tab_ret) =
                (bench.clone(), tab.agent_id.clone(), tab.tab_id.clone());
            extra = Some(
                Button::new(
                    SharedString::from(format!("call-page-return-{}", call.id)),
                    t!("Return unfinished"),
                    Variant::Ghost,
                )
                .sized(30., 10., 12.5)
                .disabled(sending)
                .on_click(move |_, _, cx| {
                    bench_ret
                        .update(cx, |bench, cx| {
                            bench.return_takeover_unfinished(&owner_ret, &tab_ret, cx)
                        })
                        .ok();
                }),
            );
            let (bench_done, id_done, owner_done, tab_done) = (
                bench.clone(),
                call.id.clone(),
                tab.agent_id.clone(),
                tab.tab_id.clone(),
            );
            Some(
                Button::new(
                    SharedString::from(format!("call-page-done-{}", call.id)),
                    t!("Done"),
                    Variant::Primary,
                )
                .icon(Icon::Check)
                .disabled(sending)
                .on_click(move |_, _, cx| {
                    bench_done
                        .update(cx, |bench, cx| {
                            bench.finish_takeover(Some(&id_done), &owner_done, &tab_done, cx)
                        })
                        .ok();
                }),
            )
        }
        (CallKind::Do, ..) => {
            let option =
                (chosen.first()).and_then(|id| call.options.iter().find(|option| &option.id == id));
            let words: SharedString = match option {
                Some(option) => option.label.clone().into(),
                None => t!("Done").into(),
            };
            let ready = option.is_some() && (noted || !not_doing(chosen));
            Some(go_button(
                call,
                words,
                ready,
                sending,
                bench,
                Workbench::reply,
            ))
        }
        _ => (!call.options.is_empty()).then(|| {
            let (words, ready) = (t!("Go with this").into(), !chosen.is_empty());
            go_button(call, words, ready, sending, bench, Workbench::reply)
        }),
    }
    .map(|go| go.sized(30., 14., 13.));
    let next = next.map(|next| {
        let page = page.clone();
        Button::new(
            SharedString::from(format!("call-next-{}", call.id)),
            t!("Next ask"),
            Variant::Ghost,
        )
        .sized(30., 10., 12.5)
        .on_click(move |_, _, cx| {
            let _ = page.update(cx, |page, cx| page.open_detail(&next, cx));
        })
    });
    (go.is_some() || next.is_some()).then(|| {
        div()
            .flex()
            .items_center()
            .justify_end()
            .gap(SPACE_1H)
            .children(next)
            .children(extra)
            .children(go)
    })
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
    let by_mouse = call.kind == CallKind::Production;
    let send = composer::send(false, ready, None, (on_send, by_mouse), on_stop, 0., cx);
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

/// The pill naming who asks `call`, which opens that agent.
fn asker_pill(call: &PersonCall, through: Through, cx: &App) -> AnyElement {
    let Through { target, bench, .. } = through;
    let asker = (bench.upgrade())
        .map(|strong| asker_mark(strong.read(cx), call, 12., cx))
        .unwrap_or_else(|| ui::mark(&call.asker.cli, 12., cx));
    crate::chat::agent_pill_of(
        &call.asker.agent_id,
        &call.asker.name,
        asker,
        11.5,
        target.clone(),
        bench,
        cx,
    )
    .into_any_element()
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
            asker_pill(newest, through, cx),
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
        let asker = one_asker.then(|| [dot().into_any_element(), asker_pill(newest, through, cx)]);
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

fn tab_row_controls(
    call: &PersonCall,
    through: Through,
    id_prefix: &str,
    t: &Tokens,
    cx: &App,
) -> Option<(Option<gpui_kit::Div>, AnyElement)> {
    let tab = call.tab.as_ref()?;
    let strong = through.bench.upgrade()?;
    let bench_read = strong.read(cx);
    let state = tab_takeover_state(bench_read, through.target.place(), tab, cx);
    let profile = bench_read
        .non_default_profile_name(tab.profile_id.as_deref())
        .map(|name| profile_badge(name, t));
    let action = match state {
        TabTakeoverState::Waiting => {
            let (bench_take, id_take) = (through.bench.clone(), call.id.clone());
            Button::new(
                SharedString::from(format!("{id_prefix}-takeover-{}", call.id)),
                t!("Take over tab"),
                Variant::Primary,
            )
            .icon(Icon::Hand)
            .sized(22., 8., 11.5)
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                bench_take
                    .update(cx, |bench, cx| bench.take_over_call_tab(&id_take, cx))
                    .ok();
            })
            .into_any_element()
        }
        TabTakeoverState::Projected => {
            let (bench_take, id_take) = (through.bench.clone(), call.id.clone());
            BaseButton::new(SharedString::from(format!(
                "{id_prefix}-on-desk-{}",
                call.id
            )))
            .h(px(22.))
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(5.))
            .rounded(radius_2())
            .bg(t.surface_hover)
            .text_size(theme::ui_text(11.5))
            .text_color(t.text_secondary)
            .child(div().size(px(6.)).rounded_full().bg(t.live))
            .child(t!("On desk"))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                bench_take
                    .update(cx, |bench, cx| bench.take_over_call_tab(&id_take, cx))
                    .ok();
            })
            .into_any_element()
        }
        TabTakeoverState::Remote(host) => div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.))
            .text_size(theme::ui_text(11.5))
            .text_color(t.text_tertiary)
            .child(ui::icon(Icon::Laptop, 11.).text_color(t.text_tertiary))
            .child(t!("On {host}", host = host))
            .into_any_element(),
    };
    Some((profile, action))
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
    let (tab_profile, tab_action) = match tab_row_controls(call, through, "call-chat", t, cx) {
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
        .child(asker_pill(call, through, cx))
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
