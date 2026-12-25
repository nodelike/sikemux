//! Toasts as the Mac draws them: a ringed mark, one line, then the toast's button and its ×, on
//! a raised island at the bottom centre, as wide as what they say, in GPUI Kit's notifications.

use std::collections::HashMap;

use std::rc::Rc;

use gpui_kit::component::notification::Notification;
use gpui_kit::component::{h_flex, WindowExt};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, relative, App, EntityId, FontWeight, Global, InteractiveElement, IntoElement,
    ParentElement, Pixels, SharedString, StyleRefinement, Styled, WeakEntity, Window, WindowId,
};

use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_1H, TEXT_XS};
use crate::ui::dialog::Answer;
use crate::ui::{self, Button, IconButton, Variant};
use crate::workbench::Workbench;

const TEXT: f32 = 12.5;
const MARK: f32 = 15.;
const GAP: Pixels = px(10.);
const LEFT: Pixels = px(12.);
const RIGHT: Pixels = px(6.);
const HEIGHT: Pixels = px(40.);
const CLOSE: f32 = 24.;
const BORDER: Pixels = px(1.);
/// Spare room after a measured line, so text that just fits is not cut short by rounding.
const SLACK: Pixels = px(4.);
const WIDEST: Pixels = px(540.);
const BUTTON_HEIGHT: f32 = 26.;
const BUTTON_PADDING: f32 = 11.;
/// What a window keeps clear on each side of its toasts.
const MARGIN: Pixels = px(16.);
/// The hover group of a toast's own row. The row takes the pointer from GPUI Kit's toast
/// beneath it, which keeps Kit's own × hidden in favour of the one drawn here.
const ROW: &str = "toast";

/// Puts `note` up from something that holds the workbench only weakly. It waits until the current
/// update ends, since callers may be running inside the workbench's own update.
pub fn show(bench: &WeakEntity<Workbench>, note: Notification, cx: &mut App) {
    let bench = bench.clone();
    cx.defer(move |cx| {
        let _ = bench.update(cx, |bench, cx| bench.notify(note, cx));
    });
}

pub fn info(text: impl Into<SharedString>) -> Notification {
    toast(Kind::Info, text.into(), None)
}

pub fn success(text: impl Into<SharedString>) -> Notification {
    toast(Kind::Success, text.into(), None)
}

pub fn error(text: impl Into<SharedString>) -> Notification {
    toast(Kind::Error, text.into(), None)
}

/// Says what was just done, with Undo to take it back.
pub fn undoable(
    text: impl Into<SharedString>,
    undo: impl Fn(&mut Window, &mut App) + 'static,
) -> Notification {
    let act = Action {
        label: t!("Undo"),
        variant: Variant::Outline,
        act: Rc::new(undo),
    };
    toast(Kind::Success, text.into(), Some(act)).autohide(true)
}

/// Says `text` with a filled button that does `act` and puts the toast away.
pub fn acting(
    text: impl Into<SharedString>,
    label: &'static str,
    act: impl Fn(&mut Window, &mut App) + 'static,
) -> Notification {
    let act = Action {
        label,
        variant: Variant::Primary,
        act: Rc::new(act),
    };
    toast(Kind::Info, text.into(), Some(act))
}

#[derive(Clone)]
struct Action {
    label: &'static str,
    variant: Variant,
    act: Answer,
}

#[derive(Clone, Copy)]
enum Kind {
    Info,
    Success,
    Error,
}

impl Kind {
    fn mark(self, t: &Tokens) -> impl IntoElement {
        let (glyph, tint) = match self {
            Kind::Info => (Icon::InfoCircle, t.accent),
            Kind::Success => (Icon::CheckCircle, t.live),
            Kind::Error => (Icon::AlertCircle, t.danger),
        };
        ui::icon(glyph, MARK).text_color(tint)
    }
}

/// Toasts saying the same words share one place, so a repeated one replaces the last.
struct Said;

fn toast(kind: Kind, text: SharedString, action: Option<Action>) -> Notification {
    let one_per_text = Notification::new().id1::<Said>(text.clone());
    one_per_text.content(move |note, window, cx| {
        let rem = window.rem_size();
        let said = ui::text_width(&text, TEXT, FontWeight::NORMAL, window, cx);
        let button = action.as_ref().map_or(px(0.), |action| {
            let label = action.label.into();
            ui::text_width(&label, TEXT_XS, FontWeight::NORMAL, window, cx)
                + px(BUTTON_PADDING * 2.)
                + GAP
        });
        let chrome = LEFT + px(MARK) + GAP * 3. + BORDER + px(CLOSE) + RIGHT + BORDER * 2.;
        let needs = chrome + said.ceil() + SLACK + button;
        let width = fit(cx.entity_id(), needs, window, cx);
        let t = Tokens::get(cx);
        *note.style() = island(t, width);
        let close = cx.listener(|note, _, window, cx| note.dismiss(window, cx));
        h_flex()
            .id("toast")
            .occlude()
            .group(ROW)
            .relative()
            .w_full()
            .min_h(HEIGHT)
            .py(SPACE_1H)
            .pl(LEFT)
            .pr(RIGHT)
            .gap(GAP)
            .text_color(t.text_primary)
            .child(kind.mark(t))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when(!matches!(kind, Kind::Error), |said| {
                        said.overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .group_hover(ROW, |this| this.whitespace_normal())
                    })
                    .text_size(theme::ui_text(TEXT).to_pixels(rem))
                    .line_height(relative(1.4))
                    .child(text.clone()),
            )
            .children(action.clone().map(|action| {
                let act = action.act.clone();
                Button::new("act", action.label, action.variant)
                    .sized(BUTTON_HEIGHT, BUTTON_PADDING, TEXT_XS)
                    .on_click(cx.listener(move |note, _, window, cx| {
                        act(window, cx);
                        note.dismiss(window, cx);
                    }))
            }))
            .child(div().w(BORDER).h(px(18.)).flex_none().bg(t.border))
            .child(
                IconButton::new("close", Icon::Close, t!("Dismiss"))
                    .height(CLOSE)
                    .width(CLOSE)
                    .glyph(12.)
                    .on_click(close),
            )
            .into_any_element()
    })
}

/// The Mac's toast: a raised island with a hairline and a soft shadow. Its row draws all of
/// what is inside, so GPUI Kit's own padding is taken away.
fn island(t: &Tokens, width: Pixels) -> StyleRefinement {
    StyleRefinement::default()
        .w(width)
        .max_w_full()
        .mx_auto()
        .p_0()
        .gap(px(0.))
        .rounded(px(12.))
        .bg(crate::see_through::overlay(t.surface_raised, t))
        .border_color(t.border)
}

#[derive(Default)]
struct WindowToasts {
    items: HashMap<EntityId, Pixels>,
    width: Pixels,
}

/// For each window, the width each visible toast wants and the resolved stack width for that
/// window, so windows never fight over GPUI Kit's global notification width.
#[derive(Default)]
struct Wanted(HashMap<WindowId, WindowToasts>);

impl Global for Wanted {}

/// Drops per-window toast width tracking when a window closes.
pub(crate) fn forget_window(window_id: WindowId, cx: &mut App) {
    if cx.has_global::<Wanted>() {
        cx.global_mut::<Wanted>().0.remove(&window_id);
    }
}

/// Records the width toast `id` needs in `window`, prunes dismissed toasts in that window, and
/// returns the stack width that fits the widest toast currently shown in that window.
fn fit(id: EntityId, needs: Pixels, window: &mut Window, cx: &mut App) -> Pixels {
    let window_id = window.window_handle().window_id();
    let shown = window.notifications(cx);
    let room = window.viewport_size().width - MARGIN * 2.;
    let min_width = LEFT + px(MARK) + RIGHT + BORDER * 2.;
    let state = cx
        .default_global::<Wanted>()
        .0
        .entry(window_id)
        .or_default();
    state
        .items
        .retain(|kept, _| shown.iter().any(|note| note.entity_id() == *kept));
    state.items.insert(id, needs);
    let widest = state.items.values().copied().fold(px(0.), Pixels::max);
    let width = widest.min(WIDEST).min(room).max(min_width);
    if (state.width - width).abs() >= px(0.5) {
        state.width = width;
        window.refresh();
    }
    width
}
