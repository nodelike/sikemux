//! The lines under a thought's words: where each part of it went, is about to go, or waits.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Context, ElementId, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window,
};
use sikemux_view::intake::{
    RoutedPartView, ThoughtAction, ThoughtDispatchState, ThoughtReceiptActionKind,
    ThoughtReceiptView,
};

use super::menus::{self, Places};
use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_1H, TEXT_XS_H};
use crate::ui::{self, Clicks};
use crate::workbench::Workbench;

/// The hover group of one thought, which brightens its lines and shows what they offer.
pub(super) const ENTRY: &str = "thought";
/// How long the core holds a thought before it sends it, which the ring counts down.
const HOLD_MS: f64 = 4_000.;
const LINE: f32 = 26.;
const MARK: f32 = 14.;

/// The lines under `receipt`'s words, one for each part of it.
pub(super) fn of(
    receipt: &ThoughtReceiptView,
    places: &Places,
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> Vec<AnyElement> {
    let held: Vec<&RoutedPartView> = (receipt.parts.iter())
        .filter(|part| part.state == ThoughtDispatchState::GraceHold)
        .collect();
    let together = held.len() > 1;
    let mut lines = Vec::with_capacity(receipt.parts.len() + 1);
    if together {
        lines.push(held_together(receipt, &held, t, cx));
    }
    for part in &receipt.parts {
        lines.push(match part.state {
            ThoughtDispatchState::GraceHold if together => held_part(receipt, part, places, t, cx),
            ThoughtDispatchState::GraceHold => held_alone(receipt, part, places, t, cx),
            ThoughtDispatchState::Dispatched | ThoughtDispatchState::Moved => {
                sent(receipt, part, places, t, cx)
            }
            ThoughtDispatchState::Disambiguate | ThoughtDispatchState::TriageDraft => {
                asked(receipt, part, places, t, cx)
            }
            ThoughtDispatchState::SavedNote
            | ThoughtDispatchState::Undone
            | ThoughtDispatchState::AwaitingConfirmation
            | ThoughtDispatchState::BlockedBoundary => kept(receipt, part, places, t, cx),
        });
    }
    lines
}

/// The line under a thought the core has not answered yet.
pub(super) fn routing(number: u64, t: &Tokens, cx: &App) -> AnyElement {
    line(t)
        .child(ui::run_mark(
            SharedString::from(format!("thought-routing-{number}")),
            "running",
            MARK,
            cx,
        ))
        .child(t!("Routing"))
        .into_any_element()
}

fn line(t: &Tokens) -> gpui_kit::Div {
    div()
        .min_h(px(LINE))
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .text_size(theme::ui_text(TEXT_XS_H))
        .text_color(t.text_tertiary)
}

fn key(receipt: &ThoughtReceiptView, part: &RoutedPartView, what: &str) -> ElementId {
    ElementId::Name(format!("thought-{what}-{}-{}", receipt.receipt_id, part.part_idx).into())
}

/// The mark of the agent a chief runs on, else the chief's own.
pub(super) fn chief_mark(cli: Option<&str>, size: f32, cx: &App) -> AnyElement {
    match cli.filter(|cli| !cli.is_empty()) {
        Some(cli) => ui::mark(cli, size, cx),
        None => ui::chief_mark(size),
    }
}

/// A chief as every line and menu names it: `@Chief · Place`.
pub(super) fn chief_label(name: Option<&str>, place: &str) -> String {
    let name = name.map_or("Chief", |name| name.trim_start_matches('@'));
    match place.is_empty() {
        true => format!("@{name}"),
        false => format!("@{name} · {place}"),
    }
}

fn place_of(part: &RoutedPartView) -> &str {
    (part.project_label.as_deref())
        .or(part.space_label.as_deref())
        .unwrap_or_default()
}

/// Whether `part` went to a Work rather than to a chief's chat.
pub(super) fn is_work(part: &RoutedPartView) -> bool {
    matches!(
        part.action,
        ThoughtAction::AppendWork | ThoughtAction::SpawnWork
    )
}

/// What stands for where `part` goes: a mark, then its name.
fn destination(part: &RoutedPartView, t: &Tokens, cx: &App) -> (AnyElement, String) {
    if is_work(part) {
        let title = part.target_work_title.as_deref().unwrap_or_default();
        let work = match part.target_work_id {
            Some(id) => format!("#{id} {title}"),
            None => title.to_owned(),
        };
        let name = match place_of(part) {
            "" => work,
            place => format!("{work} · {place}"),
        };
        let mark = ui::icon(Icon::ListTodo, MARK).text_color(t.text_tertiary);
        return (mark.into_any_element(), name);
    }
    (
        chief_mark(part.target_agent_cli.as_deref(), MARK, cx),
        chief_label(part.target_chief_name.as_deref(), place_of(part)),
    )
}

/// Draws the ring of a thought being held, emptying until `until`.
struct Countdown {
    until: u64,
}

impl Render for Countdown {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let left = self.until.saturating_sub(ui::time::now_ms()) as f64 / HOLD_MS;
        if left > 0. {
            ui::clock::tick(window, cx);
        }
        let t = Tokens::get(cx);
        ui::ring(
            Some((left.min(1.) * 100., t.accent)),
            16.,
            2.,
            t.surface_hover,
        )
    }
}

fn countdown(id: ElementId, until: Option<u64>) -> AnyElement {
    let until = until.unwrap_or_default();
    ui::clock::Slot::new(id, Countdown { until }).into_any_element()
}

fn cancel(
    id: ElementId,
    receipt: &ThoughtReceiptView,
    parts: Vec<u16>,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let receipt = receipt.receipt_id.clone();
    ui::Button::new(id, t!("Cancel"), ui::Variant::Ghost)
        .sized(22., 7., TEXT_XS_H)
        .on_click(cx.listener(move |bench, _, _, cx| {
            let last = parts.len().saturating_sub(1);
            for (at, part) in parts.iter().enumerate() {
                let request = menus::request(&receipt, *part, ThoughtReceiptActionKind::SaveNote);
                let done = (at == last).then(|| t!("Not sent, saved here").into());
                bench.act_on_thought(request, done, cx);
            }
        }))
}

/// A thought on its way to one chief: the ring, who it goes to, and Cancel.
fn held_alone(
    receipt: &ThoughtReceiptView,
    part: &RoutedPartView,
    places: &Places,
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let (mark, name) = destination(part, t, cx);
    line(t)
        .child(countdown(key(receipt, part, "ring"), part.grace_until_ms))
        .child(t!("Routing to"))
        .child(menus::route_pill(receipt, part, mark, name, places, cx))
        .child(cancel(
            key(receipt, part, "cancel"),
            receipt,
            vec![part.part_idx],
            cx,
        ))
        .into_any_element()
}

/// The head of a thought going to several chiefs at once: one ring and one Cancel for them all.
fn held_together(
    receipt: &ThoughtReceiptView,
    held: &[&RoutedPartView],
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let Some(first) = held.first() else {
        return div().into_any_element();
    };
    let until = held.iter().filter_map(|part| part.grace_until_ms).min();
    let parts = held.iter().map(|part| part.part_idx).collect();
    line(t)
        .child(countdown(key(receipt, first, "ring"), until))
        .child(t!("Routing {count} parts", count = held.len()))
        .child(cancel(key(receipt, first, "cancel"), receipt, parts, cx))
        .into_any_element()
}

/// One part of a thought going to several chiefs: who gets it, then its words.
fn held_part(
    receipt: &ThoughtReceiptView,
    part: &RoutedPartView,
    places: &Places,
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let (mark, name) = destination(part, t, cx);
    line(t)
        .min_h(px(30.))
        .pl(px(22.))
        .gap(theme::SPACE_2)
        .child(menus::route_pill(receipt, part, mark, name, places, cx))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(t.text_secondary)
                .child(part.cleaned_segment.clone()),
        )
        .into_any_element()
}

/// Where a part went, which opens it; what else can be done with it shows under the pointer.
fn sent(
    receipt: &ThoughtReceiptView,
    part: &RoutedPartView,
    places: &Places,
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    use gpui_kit::component::menu::ContextMenuExt;
    let (mark, name) = destination(part, t, cx);
    let (id, at) = (receipt.receipt_id.clone(), part.part_idx);
    let (ink, bright) = (t.text_primary, t.text_secondary);
    let link = div()
        .id(key(receipt, part, "to"))
        .min_w_0()
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .hover(move |link| link.text_color(ink).underline())
        .child(mark)
        .child(div().min_w_0().truncate().child(name))
        .clicks(cx.listener(move |bench, _, _, cx| bench.open_thought_target(&id, at, cx)))
        .context_menu(ui::menu(menus::more_items(receipt, part, places, cx)));
    line(t)
        .group_hover(ENTRY, move |line| line.text_color(bright))
        .child(
            ui::icon(Icon::ArrowRight, 13.)
                .text_color(t.text_tertiary)
                .opacity(0.75),
        )
        .child(link)
        .child(under_pointer(menus::more(receipt, part, places, cx)))
        .into_any_element()
}

/// A part the core could not place: the places it might mean, to pick one, or keep it as a note.
fn asked(
    receipt: &ThoughtReceiptView,
    part: &RoutedPartView,
    places: &Places,
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let chips = part.chips.iter().map(|chip| {
        let mut request = menus::request(
            &receipt.receipt_id,
            part.part_idx,
            ThoughtReceiptActionKind::ConfirmChip,
        );
        request.chip_id = Some(chip.chip_id.clone());
        let place = (chip.project_label.as_deref())
            .or(chip.space_label.as_deref())
            .unwrap_or(&chip.label);
        let done: SharedString = t!("Sent to {place}", place = chief_label(None, place)).into();
        let mark = chief_mark(chip.target_agent_cli.as_deref(), MARK, cx);
        div()
            .id(ElementId::Name(
                format!("thought-chip-{}-{}", receipt.receipt_id, chip.chip_id).into(),
            ))
            .child(menus::Pill::new(place.to_owned()).lead(mark))
            .clicks(cx.listener(move |bench, _, _, cx| {
                bench.act_on_thought(request.clone(), Some(done.clone()), cx);
            }))
            .into_any_element()
    });
    let note = menus::request(
        &receipt.receipt_id,
        part.part_idx,
        ThoughtReceiptActionKind::SaveNote,
    );
    // A delivery that failed says so, with the core's reason under the pointer; picking retries it.
    let why: Option<SharedString> = part.blocked_reason.clone().map(Into::into);
    let said = if why.is_some() {
        t!("Not sent")
    } else {
        t!("Which project?")
    };
    line(t)
        .flex_wrap()
        .py(px(2.))
        .child(
            div()
                .id(key(receipt, part, "asked"))
                .child(ui::text(said, TEXT_XS_H, FontWeight::MEDIUM).text_color(t.text_secondary))
                .when_some(why, |said, why| said.tooltip(ui::tooltip(why))),
        )
        .children(chips)
        .when(part.chips.is_empty(), |line| {
            line.child(menus::choose_pill(receipt, part, places, cx))
        })
        .child(
            div()
                .id(key(receipt, part, "note"))
                .child(menus::Pill::new(t!("Save as note")).ghost())
                .clicks(cx.listener(move |bench, _, _, cx| {
                    bench.act_on_thought(note.clone(), Some(t!("Saved as a note").into()), cx);
                })),
        )
        .into_any_element()
}

/// A part that stayed here: a note, or one the core would not send, with why under the pointer.
fn kept(
    receipt: &ThoughtReceiptView,
    part: &RoutedPartView,
    places: &Places,
    t: &Tokens,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let (said, why) = match part.state {
        ThoughtDispatchState::AwaitingConfirmation => (
            t!("Not sent"),
            Some(t!(
                "Production work takes nothing from here on its own. Send it to a @Chief to carry on."
            )),
        ),
        ThoughtDispatchState::BlockedBoundary => (
            t!("Not sent"),
            Some(t!(
                "It named more than one organization, so it stayed here."
            )),
        ),
        _ => (t!("Saved"), None),
    };
    let sends = part.state != ThoughtDispatchState::BlockedBoundary;
    line(t)
        .child(ui::icon(Icon::Bookmark, 13.).text_color(t.text_tertiary))
        .child(
            div()
                .id(key(receipt, part, "kept"))
                .child(said)
                .when_some(why, |said, why| said.tooltip(ui::tooltip(why))),
        )
        .when(sends, |line| {
            line.child(under_pointer(menus::send_to(receipt, part, places, cx)))
        })
        .into_any_element()
}

/// What a line offers only while the pointer is over its thought.
fn under_pointer(offered: impl IntoElement) -> gpui_kit::Div {
    div()
        .flex_none()
        .opacity(0.)
        .group_hover(ENTRY, |offered| offered.opacity(1.))
        .child(offered)
}
