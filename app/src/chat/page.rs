//! A page an agent showed with `page_show`, as a card in its reply. The core keeps the page and a
//! picture of it; a click opens it on its agent's desk.

use crate::ui::Clicks;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, img, px, AnyElement, App, FontWeight, Global, Image, InteractiveElement, IntoElement,
    MouseButton, ObjectFit, ParentElement, SharedString, StatefulInteractiveElement, Styled,
    StyledImage, WeakEntity, Window,
};
use sikemux_view::chat::PageRef;

use super::{Looks, Reading};
use crate::icons::Icon;
use crate::theme::Tokens;
use crate::ui;
use sikemux_calls::call;
use sikemux_calls::harness::PageParams;

const ROW_HEIGHT: f32 = 72.;
/// The corners of the frame around a page's row.
const FRAME_CORNER: f32 = 10.;
pub(super) const THUMB_WIDTH: f32 = 136.;
/// The least a row's picture and its title are left with where the row is short of room.
const THUMB_NARROW: f32 = 48.;
const TITLE_NARROW: f32 = 88.;
/// How tall a row's framed picture is.
pub(super) const THUMB_HEIGHT: f32 = THUMB_WIDTH / THUMB_KEPT_SHAPE;
/// How wide the picture a row shows is kept, sharp on a Retina screen.
const THUMB_KEPT_WIDTH: u32 = 408;
/// The picture keeps only the top of the page, as wide as this is to its height.
const THUMB_KEPT_SHAPE: f32 = 2.4;

/// Every page card the window has drawn, by id, so a chat drawn again asks the core once.
#[derive(Default)]
struct Pages {
    shown: HashMap<String, Shown>,
    next_gen: u64,
}

impl Global for Pages {}

/// Evicts cached chat page-card thumbnails and notifies every chat transcript that rendered them
/// so overwritten artifacts re-fetch fresh previews.
pub(crate) fn invalidate(ids: Option<&[String]>, cx: &mut App) {
    if !cx.has_global::<Pages>() {
        return;
    }
    let mut readers: Vec<WeakEntity<Reading>> = Vec::new();
    let shown = &mut cx.global_mut::<Pages>().shown;
    match ids {
        Some(ids) => {
            for id in ids {
                if let Some(entry) = shown.remove(id) {
                    for reader in entry.readers {
                        if !readers.contains(&reader) {
                            readers.push(reader);
                        }
                    }
                }
            }
        }
        None => {
            for (_, entry) in shown.drain() {
                for reader in entry.readers {
                    if !readers.contains(&reader) {
                        readers.push(reader);
                    }
                }
            }
        }
    }
    for reader in readers {
        let _ = reader.update(cx, |_, cx| cx.notify());
    }
}

#[derive(Default)]
struct Shown {
    gen: u64,
    picture: Option<Arc<Image>>,
    failed: Option<SharedString>,
    readers: Vec<WeakEntity<Reading>>,
}

fn shown<'a>(page: &PageRef, looks: &Looks, window: &mut Window, cx: &'a mut App) -> &'a Shown {
    if !cx.has_global::<Pages>() {
        cx.set_global(Pages::default());
    }
    let weak_reader = looks.reader.downgrade();
    let start_fetch = {
        let pages = cx.global_mut::<Pages>();
        if let Some(entry) = pages.shown.get_mut(&page.id) {
            entry.readers.retain(|reader| reader.upgrade().is_some());
            if !entry.readers.contains(&weak_reader) {
                entry.readers.push(weak_reader);
            }
            None
        } else {
            pages.next_gen = pages.next_gen.wrapping_add(1);
            let gen = pages.next_gen;
            pages.shown.insert(
                page.id.clone(),
                Shown {
                    gen,
                    picture: None,
                    failed: None,
                    readers: vec![weak_reader],
                },
            );
            Some(gen)
        }
    };
    if let Some(gen) = start_fetch {
        fetch(page, gen, looks, window, cx);
    }
    const NOT_YET: &Shown = &Shown {
        gen: 0,
        picture: None,
        failed: None,
        readers: Vec::new(),
    };
    cx.global::<Pages>().shown.get(&page.id).unwrap_or(NOT_YET)
}

/// The picture of the page's tab, once the core has sent it.
pub(super) fn picture(
    page: &PageRef,
    looks: &Looks,
    window: &mut Window,
    cx: &mut App,
) -> Option<Arc<Image>> {
    shown(page, looks, window, cx).picture.clone()
}

/// Pages the agent showed, one row each in a shared frame: the top of the page, its title, and
/// Open, which opens it on the agent's desk, as a click anywhere on the row does.
pub(super) fn tabs(
    first: &str,
    pages: &[&PageRef],
    looks: &Looks,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let rows: Vec<AnyElement> = pages
        .iter()
        .enumerate()
        .map(|(at, page)| {
            let shown = shown(page, looks, window, cx);
            let (picture, failed) = (shown.picture.clone(), shown.failed.clone());
            let place: SharedString = match failed {
                Some(failed) => t!("Could not show it: {failed}", failed = failed).into(),
                None => t!("In a tab on the desk").into(),
            };
            let open = opens_page(&page.id, looks);
            let open_pinned = opens_page_pinned(&page.id, looks);
            let mut row =
                tab_row_with_pin(page, picture, place, at > 0, open, Some(open_pinned), cx);
            row.at_foot = at + 1 == pages.len();
            row.render(cx)
        })
        .collect();
    tab_frame(frame_id(first, looks), rows, cx)
}

/// The frame of the pages a chat's part `first` starts.
fn frame_id(first: &str, looks: &Looks) -> SharedString {
    format!("pages-{}-{first}", looks.agent).into()
}

/// The shared frame page rows sit in. Two frames drawn at once need an `id` each: rows of one
/// page in both would share a press, and only one of them would hear a click.
pub(crate) fn tab_frame(id: SharedString, rows: Vec<AnyElement>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .id(id)
        .w_full()
        .flex()
        .flex_col()
        .rounded(px(FRAME_CORNER))
        .overflow_hidden()
        .border(crate::theme::border())
        .border_color(t.border)
        .bg(t.surface_card)
        .children(rows)
        .into_any_element()
}

/// What a click on a page's row does.
pub(crate) type Opens = Rc<dyn Fn(&mut Window, &mut App)>;

/// A page's row: the top of the page, its title over `place`, and Open, which runs `open`, as a
/// click anywhere on the row does.
pub(crate) fn tab_row(
    page: &PageRef,
    picture: Option<Arc<Image>>,
    place: SharedString,
    below_another: bool,
    open: Opens,
    cx: &App,
) -> Row {
    tab_row_with_pin(page, picture, place, below_another, open, None, cx)
}

pub(crate) fn tab_row_with_pin(
    page: &PageRef,
    picture: Option<Arc<Image>>,
    place: SharedString,
    below_another: bool,
    open: Opens,
    open_pinned: Option<Opens>,
    cx: &App,
) -> Row {
    let t = Tokens::get(cx);
    let thumb = match picture {
        Some(picture) => img(picture)
            .size_full()
            .rounded(px(6.))
            .object_fit(ObjectFit::Cover)
            .into_any_element(),
        None => ui::icon(Icon::Presentation, 16.)
            .text_color(t.text_tertiary)
            .into_any_element(),
    };
    Row {
        id: format!("page-card-{}", page.id).into(),
        thumb,
        title: page.title.clone().into(),
        wraps: true,
        mark: None,
        meta: place,
        status: None,
        actions: None,
        button: Some((t!("Open").into(), Icon::Presentation)),
        below_another,
        at_top: !below_another,
        at_foot: true,
        open: Some(open),
        open_pinned,
    }
}

/// A row in the look of a page's: `thumb` framed at the left, `title` over `mark`, `meta` and
/// `status`, then `actions` and `button`, which runs `open`, as a click anywhere on the row
/// does. With no `open`, the row only shows. The row is a hover group named by its `id`. A
/// long `title` goes on to a second line where it `wraps`, and is cut short where it does not.
/// A row `at_top` or `at_foot` of its frame lights up to the frame's own round corners.
pub(crate) struct Row {
    pub id: SharedString,
    pub thumb: AnyElement,
    pub title: SharedString,
    pub wraps: bool,
    pub mark: Option<AnyElement>,
    pub meta: SharedString,
    pub status: Option<AnyElement>,
    pub actions: Option<AnyElement>,
    pub button: Option<(SharedString, Icon)>,
    pub below_another: bool,
    pub at_top: bool,
    pub at_foot: bool,
    pub open: Option<Opens>,
    pub open_pinned: Option<Opens>,
}

impl Row {
    pub(crate) fn render(self, cx: &App) -> AnyElement {
        let t = Tokens::get(cx);
        let Row {
            id,
            thumb,
            title,
            wraps,
            mark,
            meta,
            status,
            actions,
            button,
            below_another,
            at_top,
            at_foot,
            open,
            open_pinned,
        } = self;
        // In a narrow pane the picture gives up width so the title keeps room to read.
        let thumb = div()
            .w(px(THUMB_WIDTH))
            .min_w(px(THUMB_NARROW))
            .h(px(THUMB_HEIGHT))
            .rounded(px(6.))
            .overflow_hidden()
            .border(crate::theme::border())
            .border_color(t.border)
            .bg(t.surface)
            .flex()
            .items_center()
            .justify_center()
            .child(thumb);
        let runs = |open: Opens, open_pinned: Option<Opens>| {
            move |event: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                let pin = event.modifiers().platform || event.modifiers().control;
                if pin {
                    if let Some(pinned) = &open_pinned {
                        return pinned(window, cx);
                    }
                }
                open(window, cx)
            }
        };
        let button = (button.zip(open.clone())).map(|((label, icon), open)| {
            let run = runs(open, open_pinned.clone());
            ui::Button::new(
                SharedString::from(format!("{id}-open")),
                label,
                ui::Variant::Outline,
            )
            .icon(icon)
            .sized(24., 10., 11.5)
            .on_click(move |event, window, cx| {
                cx.stop_propagation();
                run(event, window, cx)
            })
        });
        div()
            .id(id.clone())
            .group(id.clone())
            .min_h(px(ROW_HEIGHT))
            .py(px(6.))
            .flex()
            .items_center()
            .gap(px(14.))
            .pl(px(8.))
            .pr(px(14.))
            .when(below_another, |row| {
                row.border_t(crate::theme::border()).border_color(t.border)
            })
            .when(at_top, |row| row.rounded_t(px(FRAME_CORNER - 1.)))
            .when(at_foot, |row| row.rounded_b(px(FRAME_CORNER - 1.)))
            .when_some(open.clone(), |row, open| {
                row.role(gpui::Role::Button)
                    .aria_label(title.clone())
                    .hover(|row| row.bg(t.surface_hover))
                    .clicks(runs(open, open_pinned.clone()))
            })
            .when_some(open_pinned, |row, pinned| {
                row.on_mouse_down(MouseButton::Middle, move |_, window, cx| {
                    cx.stop_propagation();
                    pinned(window, cx);
                })
            })
            .children(ui::spot(|| id.to_string()))
            .child(thumb)
            .child(
                div()
                    .flex_1()
                    .min_w(px(TITLE_NARROW))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        ui::text(title, 14., FontWeight::MEDIUM)
                            .text_color(t.text_primary)
                            .map(|title| match wraps {
                                true => title.whitespace_normal().line_clamp(2).text_ellipsis(),
                                false => title.truncate(),
                            }),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_x(px(10.))
                            .child(
                                div()
                                    .min_w_0()
                                    .max_w_full()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .children(mark)
                                    .when(!meta.is_empty(), |line| {
                                        line.child(ui::meta(meta, cx).min_w_0().truncate())
                                    }),
                            )
                            .children(status),
                    ),
            )
            .children(actions)
            .children(button)
            .into_any_element()
    }
}

/// Opens page `id` on the desk of the chat that `looks` draws.
pub(super) fn opens_page(id: &str, looks: &Looks) -> Opens {
    let id = id.to_owned();
    let (bench, agent) = (looks.bench.clone(), looks.agent.clone());
    Rc::new(move |_, cx| {
        let _ = bench.update(cx, |bench, cx| {
            let at = bench.chat_target(&agent);
            bench.open_page(&id, Some(&agent), at, cx)
        });
    })
}

pub(super) fn opens_page_pinned(id: &str, looks: &Looks) -> Opens {
    let id = id.to_owned();
    let (bench, agent) = (looks.bench.clone(), looks.agent.clone());
    Rc::new(move |_, cx| {
        let _ = bench.update(cx, |bench, cx| {
            let at = bench.chat_target(&agent);
            bench.open_page_pinned(&id, Some(&agent), at, cx)
        });
    })
}

/// The top of a desk tab's picture, as its row in the reply shows it, in base64.
pub(crate) fn thumbnail(jpeg: &[u8]) -> Option<String> {
    use base64::Engine as _;
    let decoded = crate::picture::decode_slice(jpeg, Some(image::ImageFormat::Jpeg)).ok()?;
    let width = decoded.width();
    let top = (width as f32 / THUMB_KEPT_SHAPE) as u32;
    let kept = decoded.crop_imm(0, 0, width, top.min(decoded.height()));
    let small = if width > THUMB_KEPT_WIDTH {
        kept.resize(
            THUMB_KEPT_WIDTH,
            u32::MAX,
            image::imageops::FilterType::Triangle,
        )
    } else {
        kept
    }
    .into_rgb8();
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 80)
        .encode_image(&small)
        .ok()?;
    Some(base64::engine::general_purpose::STANDARD.encode(bytes))
}

/// Asks the core for the picture of the page's tab.
fn fetch(page: &PageRef, gen: u64, looks: &Looks, window: &mut Window, cx: &mut App) {
    let Some(target) = looks
        .bench
        .upgrade()
        .map(|bench| bench.read(cx).chat_target(&looks.agent))
    else {
        return;
    };
    let answer = target.request_typed::<call::ReadPage>(PageParams::new(&page.id).without_html());
    let (id, reader) = (page.id.clone(), looks.reader.clone());
    window
        .spawn(cx, async move |cx| {
            let answer = answer.await;
            let _ = cx.update(|_, cx| {
                let mut readers = Vec::new();
                if let Some(shown) = cx.global_mut::<Pages>().shown.get_mut(&id) {
                    if shown.gen != gen {
                        return;
                    }
                    match answer {
                        Ok(answer) => {
                            shown.picture = answer
                                .picture
                                .and_then(|picture| crate::picture::decode("image/jpeg", &picture));
                        }
                        Err(error) => shown.failed = Some(error.into()),
                    }
                    readers = shown.readers.clone();
                }
                reader.update(cx, |_, cx| cx.notify());
                let own = reader.downgrade();
                for other in readers {
                    if other != own {
                        let _ = other.update(cx, |_, cx| cx.notify());
                    }
                }
            });
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, Modifiers, Render, TestAppContext};
    use gpui_kit::AppContext;
    use std::cell::Cell;

    const PAGE: &str = "caa94d955d1b41af97d9ce4ccf0daba9";

    fn card(opened: &Rc<Cell<u32>>, cx: &App) -> AnyElement {
        let page = PageRef {
            id: PAGE.into(),
            title: "Mockup".into(),
        };
        let opened = opened.clone();
        let open: Opens = Rc::new(move |_, _| opened.set(opened.get() + 1));
        tab_row(&page, None, "In a tab".into(), false, open, cx).render(cx)
    }

    struct Card(Rc<Cell<u32>>);

    impl Render for Card {
        fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
            div().w(px(600.)).child(card(&self.0, cx))
        }
    }

    struct Frames(Rc<Cell<u32>>);

    impl Render for Frames {
        fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
            let frame = |id: &'static str| tab_frame(id.into(), vec![card(&self.0, cx)], cx);
            div()
                .w(px(600.))
                .child(frame("above"))
                .child(frame("below"))
        }
    }

    #[gpui::test]
    fn two_cards_of_one_page_both_open_it(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install(cx);
        });
        let opened = Rc::new(Cell::new(0));
        let frames = Frames(opened.clone());
        let (_, cx) = cx.add_window_view(|_, _| frames);
        for (clicked, y) in [0.5, 1.5].into_iter().enumerate() {
            for (pressed, x) in [300., 566.].into_iter().enumerate() {
                cx.simulate_click(point(px(x), px(ROW_HEIGHT * y)), Modifiers::none());
                let clicks = u32::try_from(2 * clicked + pressed + 1).unwrap_or(0);
                assert_eq!(opened.get(), clicks, "the card {clicked} down, at {x}");
            }
        }
    }

    #[gpui::test]
    fn open_on_a_page_card_shows_the_page_once(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install(cx);
        });
        let opened = Rc::new(Cell::new(0));
        let card = Card(opened.clone());
        let (_, cx) = cx.add_window_view(|_, _| card);
        cx.simulate_click(point(px(566.), px(ROW_HEIGHT / 2.)), Modifiers::none());
        assert_eq!(opened.get(), 1, "Open on the card");
        cx.simulate_click(point(px(300.), px(ROW_HEIGHT / 2.)), Modifiers::none());
        assert_eq!(opened.get(), 2, "a click on the row");
    }

    #[gpui::test]
    fn invalidate_evicts_cached_page_and_notifies_tracked_chat_reader(cx: &mut TestAppContext) {
        let notified = Rc::new(Cell::new(0u32));
        let notified_clone = notified.clone();
        let reader = cx.update(|cx| {
            let reader = cx.new(|_| Reading::default());
            cx.observe(&reader, move |_, _| {
                notified_clone.set(notified_clone.get() + 1);
            })
            .detach();
            cx.set_global(Pages {
                shown: HashMap::from([
                    (
                        PAGE.to_owned(),
                        Shown {
                            gen: 1,
                            picture: None,
                            failed: None,
                            readers: vec![reader.downgrade()],
                        },
                    ),
                    (
                        "other-page".to_owned(),
                        Shown {
                            gen: 2,
                            picture: None,
                            failed: None,
                            readers: vec![reader.downgrade()],
                        },
                    ),
                ]),
                next_gen: 2,
            });
            invalidate(Some(&[PAGE.to_owned()]), cx);
            assert!(!cx.global::<Pages>().shown.contains_key(PAGE));
            assert!(cx.global::<Pages>().shown.contains_key("other-page"));
            reader
        });
        cx.run_until_parked();
        assert_eq!(notified.get(), 1);
        drop(reader);
    }
}
