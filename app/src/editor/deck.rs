//! A deck of slides shown one at a time: every slide small in a strip to pick from, the
//! chosen one on a stage, and what its speaker meant to say under it.

mod html;
mod pptx;
mod slide;
mod zoom;

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{PinchEvent, ScrollEvent};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    actions, black, canvas, div, point, px, relative, size, white, AnyElement, App, AppContext,
    BoxShadow, CursorStyle, Entity, FocusHandle, Focusable, FontWeight, Hsla, InteractiveElement,
    IntoElement, KeyBinding, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement, Pixels, ScrollHandle, SharedString, Size, StatefulInteractiveElement, Styled,
    Task, Window,
};

pub(crate) use self::pptx::Deck;
use self::pptx::Faces;
use self::zoom::Zoom;
use crate::theme::{self, Tokens, TEXT_2XS, TEXT_3XS_H, TEXT_XS_H};
use crate::ui::{self, Clicks};
use crate::workbench::actions::{TextSizeDecrease, TextSizeIncrease, TextSizeReset};

actions!(
    deck,
    [NextSlide, PreviousSlide, FirstSlide, LastSlide, LeaveShow]
);

/// A deck's first slide alone, to draw small where the deck is named, as on its tile in a chat.
pub(crate) struct Cover(Deck);

impl Cover {
    /// Reads the deck at `path`, set in those of `fonts` it names: `None` for a file that is
    /// no deck. It reads the whole file, so it is for a background thread.
    pub(crate) fn read(path: &Path, fonts: Vec<String>) -> Option<Cover> {
        let mut deck = Deck::read(path, Faces::new(fonts))?;
        deck.slides.truncate(1);
        Some(Cover(deck))
    }

    /// The slide as large as fits `wide` by `tall`: `None` for a deck with no slide.
    pub(crate) fn draw(&self, wide: f32, tall: f32) -> Option<gpui_kit::Div> {
        let (width, height) = self.0.size;
        let fitted = wide.min(tall * width / height);
        Some(slide::draw(&self.0, self.0.slides.first()?, px(fitted)))
    }
}

const CONTEXT: &str = "Deck";

/// A pane narrower than this has the strip under the stage, not beside it.
const NARROW: f32 = 640.;
const STRIP_WIDTH: f32 = 164.;
const STRIP_HEIGHT: f32 = 66.;
const STAGE_INSET: f32 = 22.;
const NOTES_HEIGHT: f32 = 112.;
const NOTES_HEIGHT_NARROW: f32 = 96.;

pub fn install(cx: &mut App) {
    let context = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("right", NextSlide, context),
        KeyBinding::new("down", NextSlide, context),
        KeyBinding::new("pagedown", NextSlide, context),
        KeyBinding::new("space", NextSlide, context),
        KeyBinding::new("left", PreviousSlide, context),
        KeyBinding::new("up", PreviousSlide, context),
        KeyBinding::new("pageup", PreviousSlide, context),
        KeyBinding::new("home", FirstSlide, context),
        KeyBinding::new("end", LastSlide, context),
        KeyBinding::new("escape", LeaveShow, context),
    ]);
}

/// A deck and where its reader is in it.
pub(crate) struct Slides {
    deck: Option<Arc<Deck>>,
    at: usize,
    notes: bool,
    showing: bool,
    focus: FocusHandle,
    strip: ScrollHandle,
    /// How the strip was last laid out, for bringing the chosen slide into sight.
    strip_laid: Cell<Option<Strip>>,
    zoom: Zoom,
}

/// The strip's slides along its length: where the first starts, how far apart they start
/// and how much of the strip is in sight.
#[derive(Clone, Copy)]
struct Strip {
    upright: bool,
    lead: f32,
    step: f32,
    room: f32,
}

impl Focusable for Slides {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Slides {
    /// Which slide is shown, counted from one, and how many there are.
    pub(crate) fn place(&self) -> Option<(usize, usize)> {
        let deck = self.deck.as_ref()?;
        Some((self.at + 1, deck.slides.len()))
    }

    pub(crate) fn title(&self) -> Option<SharedString> {
        self.deck.as_ref()?.slides.get(self.at)?.title.clone()
    }

    pub(crate) fn shows_notes(&self) -> bool {
        self.notes
    }

    pub(crate) fn is_showing(&self) -> bool {
        self.showing && self.deck.is_some()
    }

    /// The text of the slide shown, a paragraph to a line.
    pub(crate) fn words(&self) -> Option<String> {
        let lines = self.deck.as_ref()?.slides.get(self.at)?.lines();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    /// The whole deck as Markdown under `name`: each slide's title, text and notes.
    pub(crate) fn markdown(&self, name: &str) -> Option<String> {
        Some(self.deck.as_ref()?.markdown(name))
    }

    pub(crate) fn deck(&self) -> Option<Arc<Deck>> {
        self.deck.clone()
    }

    fn go(&mut self, to: usize) {
        let Some(deck) = &self.deck else {
            return;
        };
        let to = to.min(deck.slides.len().saturating_sub(1));
        if to != self.at {
            self.zoom.fit();
        }
        self.at = to;
        let Some(laid) = self.strip_laid.get() else {
            return;
        };
        let offset = self.strip.offset();
        let scrolled = -f32::from(if laid.upright { offset.y } else { offset.x });
        let start = laid.lead + self.at as f32 * laid.step;
        let to = if start - laid.lead < scrolled {
            start - laid.lead
        } else if start + laid.step + laid.lead > scrolled + laid.room {
            start + laid.step + laid.lead - laid.room
        } else {
            return;
        };
        self.strip.set_offset(match laid.upright {
            true => point(px(0.), px(-to)),
            false => point(px(-to), px(0.)),
        });
    }
}

pub(crate) fn to_html(deck: &Deck, title: &str) -> String {
    html::render(deck, title)
}

pub(super) fn open(cx: &mut App) -> Entity<Slides> {
    cx.new(|cx| Slides {
        deck: None,
        at: 0,
        notes: true,
        showing: false,
        focus: cx.focus_handle(),
        strip: ScrollHandle::new(),
        strip_laid: Cell::new(None),
        zoom: Zoom::default(),
    })
}

/// Reads the deck at `path` and shows it, saying whether it could be read.
pub(super) fn read(slides: &Entity<Slides>, path: PathBuf, cx: &mut App) -> Task<bool> {
    let slides = slides.downgrade();
    let fonts = cx.text_system().clone();
    cx.spawn(async move |cx| {
        let deck = cx
            .background_executor()
            .spawn(async move { Deck::read(&path, Faces::new(fonts.all_font_names())) })
            .await;
        let read = deck.is_some();
        let _ = slides.update(cx, |slides, cx| {
            slides.deck = deck.map(Arc::new);
            slides.go(slides.at);
            cx.notify();
        });
        read
    })
}

pub(super) fn toggle_notes(slides: &Entity<Slides>, cx: &mut App) {
    slides.update(cx, |slides, cx| {
        slides.notes = !slides.notes;
        cx.notify();
    });
}

/// Shows the slides alone over the whole pane, from the one chosen.
pub(super) fn present(slides: &Entity<Slides>, window: &mut Window, cx: &mut App) {
    slides.update(cx, |slides, cx| {
        slides.showing = true;
        window.focus(&slides.focus, cx);
        cx.notify();
    });
}

/// What a key of the deck's does to it.
fn acts<A: 'static>(
    slides: &Entity<Slides>,
    act: fn(&mut Slides),
) -> impl Fn(&A, &mut Window, &mut App) {
    let slides = slides.clone();
    move |_, _, cx| {
        slides.update(cx, |slides, cx| {
            act(slides);
            cx.notify();
        })
    }
}

fn jump(slides: &Entity<Slides>, to: usize, window: &mut Window, cx: &mut App) {
    slides.update(cx, |slides, cx| {
        slides.go(to);
        window.focus(&slides.focus, cx);
        cx.notify();
    });
}

/// What a gesture or key does to the slide's zoom, redrawing it when that changed it.
fn zooms(slides: &Entity<Slides>, cx: &mut App, act: impl FnOnce(&mut Zoom) -> bool) {
    slides.update(cx, |slides, cx| {
        if !slides.showing && act(&mut slides.zoom) {
            cx.notify();
        }
    })
}

/// A zoom key's act on the slide, which is the deck's own while it is in focus.
fn zoom_key<A: 'static>(
    slides: &Entity<Slides>,
    act: fn(&mut Zoom) -> bool,
) -> impl Fn(&A, &mut Window, &mut App) {
    let slides = slides.clone();
    move |_, _, cx| zooms(&slides, cx, act)
}

/// The deck's pane under its bar, or all of the pane while it is presented.
pub(super) fn view(slides: &Entity<Slides>, cx: &App) -> AnyElement {
    let focus = slides.read(cx).focus.clone();
    let held = slides.clone();
    let left = slides.clone();
    div()
        .id("deck")
        .size_full()
        .track_focus(&focus)
        .key_context(CONTEXT)
        .on_action(acts::<NextSlide>(slides, |slides| slides.go(slides.at + 1)))
        .on_action(acts::<PreviousSlide>(slides, |slides| {
            slides.go(slides.at.saturating_sub(1))
        }))
        .on_action(acts::<FirstSlide>(slides, |slides| slides.go(0)))
        .on_action(acts::<LastSlide>(slides, |slides| slides.go(usize::MAX)))
        .on_action(zoom_key::<TextSizeIncrease>(slides, |zoom| {
            zoom.scale(zoom::STEP, None)
        }))
        .on_action(zoom_key::<TextSizeDecrease>(slides, |zoom| {
            zoom.scale(1. / zoom::STEP, None)
        }))
        .on_action(zoom_key::<TextSizeReset>(slides, Zoom::fit))
        .on_action(move |_: &LeaveShow, _, cx| {
            if !left.read(cx).showing {
                return cx.propagate();
            }
            left.update(cx, |slides, cx| {
                slides.showing = false;
                cx.notify();
            })
        })
        .child(
            canvas(
                move |bounds, window, cx| {
                    let mut laid = laid_out(&held, bounds.size, cx);
                    laid.prepaint_as_root(bounds.origin, bounds.size.into(), window, cx);
                    laid
                },
                |_, mut laid, window, cx| laid.paint(window, cx),
            )
            .size_full(),
        )
        .into_any_element()
}

/// The deck laid out for a pane of `room`.
fn laid_out(held: &Entity<Slides>, room: Size<Pixels>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let slides = held.read(cx);
    let Some(deck) = slides.deck.clone() else {
        return div().into_any_element();
    };
    let Some(shown) = deck.slides.get(slides.at) else {
        return div().into_any_element();
    };
    let (wide, tall) = (f32::from(room.width), f32::from(room.height));
    let shape = deck.size.0 / deck.size.1;
    let fitted = |wide: f32, tall: f32| px(wide.min(tall * shape).max(1.));
    if slides.showing {
        let (stepped, at, count) = (held.clone(), slides.at, deck.slides.len());
        return div()
            .id("deck-show")
            .size_full()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .bg(black())
            .clicks(move |_, _, cx| {
                stepped.update(cx, |slides, cx| {
                    slides.showing = at + 1 < count;
                    slides.go(at + 1);
                    cx.notify();
                })
            })
            .child(slide::draw(&deck, shown, fitted(wide, tall)))
            .child(
                div()
                    .absolute()
                    .top(px(4.))
                    .right(px(8.))
                    .flex()
                    .gap(px(12.))
                    .px(px(8.))
                    .text_size(theme::ui_text(TEXT_2XS))
                    .text_color(white().opacity(0.65))
                    .child(format!("{} / {count}", at + 1))
                    .child(t!("Esc to leave")),
            )
            .into_any_element();
    }
    let narrow = wide < NARROW;
    let notes = shown.notes.clone().filter(|_| slides.notes);
    let notes_tall = match (&notes, narrow) {
        (None, _) => 0.,
        (Some(_), false) => NOTES_HEIGHT,
        (Some(_), true) => NOTES_HEIGHT_NARROW,
    };
    let (stage_wide, stage_tall) = match narrow {
        false => (wide - STRIP_WIDTH, tall - notes_tall),
        true => (wide, tall - notes_tall - STRIP_HEIGHT),
    };
    let stage = stage(
        held,
        slides,
        &deck,
        shown,
        size(px(stage_wide), px(stage_tall)),
        &t,
    );
    let notes = notes.map(|notes| {
        div()
            .id("deck-notes")
            .flex_none()
            .h(px(notes_tall))
            .overflow_y_scroll()
            .border_t(theme::border())
            .border_color(t.border)
            .bg(t.surface)
            .px(px(16.))
            .pt(px(4.))
            .pb(px(12.))
            .child(ui::caps(t!("Speaker notes"), cx))
            .child(
                div()
                    .mt(px(2.))
                    .max_w(px(620.))
                    .text_size(theme::ui_text(TEXT_XS_H))
                    .line_height(relative(1.6))
                    .text_color(t.text_secondary)
                    .child(notes),
            )
    });
    let strip = strip(
        held,
        slides,
        &deck,
        narrow,
        if narrow { wide } else { tall },
        &t,
    );
    let beside = div()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex()
        .flex_col()
        .child(stage)
        .children(notes);
    match narrow {
        false => div().size_full().flex().child(strip).child(beside),
        true => div()
            .size_full()
            .flex()
            .flex_col()
            .child(beside)
            .child(strip),
    }
    .into_any_element()
}

/// The chosen slide as large as fits `room` with a margin, or zoomed in on with a pinch or
/// the zoom keys and moved with a scroll or a drag.
fn stage(
    held: &Entity<Slides>,
    slides: &Slides,
    deck: &Deck,
    shown: &pptx::Slide,
    room: Size<Pixels>,
    t: &Tokens,
) -> AnyElement {
    let shape = deck.size.0 / deck.size.1;
    let (wide, tall) = (
        f32::from(room.width) - STAGE_INSET * 2.,
        f32::from(room.height) - STAGE_INSET * 2.,
    );
    let fitted = wide.min(tall * shape).max(1.);
    let fitted = size(px(fitted), px(fitted / shape));
    let zoom = &slides.zoom;
    let (drawn, at) = zoom.placed(room, fitted);
    let slide = match zoom.is_zoomed() {
        true => slide::zoomed(deck, shown, fitted.width, zoom.by()),
        false => slide::draw(deck, shown, drawn.width),
    };
    let laid = held.clone();
    let [pinched, scrolled, pressed, moved, lifted, left, clicked] = [(); 7].map(|()| held.clone());
    div()
        .id("deck-stage")
        .flex_1()
        .min_w_0()
        .min_h_0()
        .relative()
        .overflow_hidden()
        .bg(t.surface_sunken)
        .when(zoom.is_zoomed(), |stage| {
            stage.cursor(match zoom.is_dragged() {
                true => CursorStyle::ClosedHand,
                false => CursorStyle::OpenHand,
            })
        })
        .on_pinch(move |event: &PinchEvent, _, cx| {
            zooms(&pinched, cx, |zoom| {
                zoom.scale(1. + event.delta, Some(event.position))
            })
        })
        .on_scroll(move |event: &ScrollEvent, window, cx| {
            let delta = event.delta.pixel_delta(window.line_height());
            zooms(&scrolled, cx, |zoom| zoom.pan(delta))
        })
        .on_mouse_down(MouseButton::Left, move |event: &MouseDownEvent, _, cx| {
            zooms(&pressed, cx, |zoom| {
                zoom.press(event.position);
                zoom.is_dragged()
            })
        })
        .on_mouse_move(move |event: &MouseMoveEvent, _, cx| {
            if event.pressed_button == Some(MouseButton::Left) {
                zooms(&moved, cx, |zoom| zoom.drag(event.position))
            }
        })
        .on_mouse_up(MouseButton::Left, move |_: &MouseUpEvent, _, cx| {
            zooms(&lifted, cx, Zoom::release)
        })
        .on_mouse_up_out(MouseButton::Left, move |_: &MouseUpEvent, _, cx| {
            zooms(&left, cx, Zoom::release)
        })
        .clicks_keep_cursor(move |event, window, cx| {
            let focus = clicked.read(cx).focus.clone();
            window.focus(&focus, cx);
            if event.click_count() == 2 {
                zooms(&clicked, cx, Zoom::fit);
            }
        })
        .child(
            canvas(
                move |bounds, _, cx| laid.read(cx).zoom.laid(bounds, fitted),
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        )
        .child(
            slide
                .absolute()
                .left(at.x)
                .top(at.y)
                .rounded(px(3.))
                .shadow(theme::shadow_large()),
        )
        .when(zoom.is_zoomed(), |stage| {
            let fit = held.clone();
            stage.child(
                div()
                    .id("deck-zoom")
                    .absolute()
                    .right(px(10.))
                    .bottom(px(10.))
                    .px(px(8.))
                    .py(px(2.))
                    .rounded(theme::radius_2())
                    .border(theme::border())
                    .border_color(t.border)
                    .bg(t.surface)
                    .hover(|chip| chip.bg(t.surface_hover))
                    .text_size(theme::ui_text(TEXT_2XS))
                    .font_family(theme::mono_font())
                    .text_color(t.text_secondary)
                    .child(format!("{:.0}%", zoom.by() * 100.))
                    .clicks(move |_, _, cx| zooms(&fit, cx, Zoom::fit)),
            )
        })
        .into_any_element()
}

/// Every slide small, to pick from: down the pane's side, or along its foot when `narrow`.
/// Only the slides in sight along its `room` are drawn.
fn strip(
    held: &Entity<Slides>,
    slides: &Slides,
    deck: &Arc<Deck>,
    narrow: bool,
    room: f32,
    t: &Tokens,
) -> AnyElement {
    let shape = deck.size.0 / deck.size.1;
    let count = deck.slides.len();
    let digits = count.to_string().len() as f32;
    let number_wide = digits * 6.5;
    let (lead, across, gap) = if narrow { (8., 6., 4.) } else { (8., 6., 2.) };
    let (thumb_wide, thumb_tall, item_wide, item_tall) = if narrow {
        let item_tall = STRIP_HEIGHT - across * 2.;
        let thumb_tall = item_tall - 8.;
        (
            thumb_tall * shape,
            thumb_tall,
            thumb_tall * shape + 8.,
            item_tall,
        )
    } else {
        let item_wide = STRIP_WIDTH - across * 2.;
        let thumb_wide = item_wide - 14. - number_wide - 8.;
        (
            thumb_wide,
            thumb_wide / shape,
            item_wide,
            thumb_wide / shape + 12.,
        )
    };
    let step = if narrow { item_wide } else { item_tall } + gap;
    slides.strip_laid.set(Some(Strip {
        upright: !narrow,
        lead,
        step,
        room,
    }));
    let offset = slides.strip.offset();
    let scrolled = -f32::from(if narrow { offset.x } else { offset.y });
    let first = (((scrolled - lead) / step).floor().max(0.) as usize).min(count);
    let last = ((((scrolled + room - lead) / step).ceil().max(0.) as usize) + 1).min(count);
    let ring = |color: Hsla, wide: f32| {
        vec![BoxShadow {
            color,
            offset: point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: px(wide),
            inset: false,
        }]
    };
    let items = (first..last).filter_map(|ix| {
        let small = deck.slides.get(ix)?;
        let chosen = ix == slides.at;
        let start = px(lead + ix as f32 * step);
        let picked = held.clone();
        let item = div()
            .id(("deck-slide", ix))
            .absolute()
            .w(px(item_wide))
            .h(px(item_tall))
            .flex()
            .rounded(theme::radius_2())
            .when(chosen, |item| item.bg(t.surface_chosen))
            .when(!chosen, |item| item.hover(|item| item.bg(t.surface_hover)))
            .clicks(move |_, window, cx| jump(&picked, ix, window, cx));
        let item = match narrow {
            true => item.left(start).top(px(across)).p(px(4.)),
            false => item
                .top(start)
                .left(px(across))
                .gap(px(8.))
                .pl(px(6.))
                .pr(px(8.))
                .py(px(6.))
                .child(
                    div()
                        .flex_none()
                        .w(px(number_wide))
                        .pt(px(1.))
                        .text_right()
                        .font_family(theme::mono_font())
                        .text_size(theme::ui_text(TEXT_3XS_H))
                        .font_weight(FontWeight::NORMAL)
                        .text_color(if chosen {
                            t.text_primary
                        } else {
                            t.text_tertiary
                        })
                        .child((ix + 1).to_string()),
                ),
        };
        Some(
            item.child(
                div()
                    .flex_none()
                    .w(px(thumb_wide))
                    .h(px(thumb_tall))
                    .rounded(px(3.))
                    .shadow(match chosen {
                        true => ring(t.accent, 1.5),
                        false => ring(t.border_strong, 1.),
                    })
                    .child(slide::draw(deck, small, px(thumb_wide)).rounded(px(3.))),
            ),
        )
    });
    let length = px(lead * 2. + count as f32 * step - gap);
    let laid = div().relative().flex_none().children(items);
    let strip = div()
        .id("deck-strip")
        .flex_none()
        .track_scroll(&slides.strip)
        .border_color(t.border);
    match narrow {
        true => strip
            .h(px(STRIP_HEIGHT))
            .w_full()
            .overflow_x_scroll()
            .border_t(theme::border())
            .child(laid.w(length).h_full()),
        false => strip
            .w(px(STRIP_WIDTH))
            .h_full()
            .overflow_y_scroll()
            .border_r(theme::border())
            .child(laid.h(length).w_full()),
    }
    .into_any_element()
}
