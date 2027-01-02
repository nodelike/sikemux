//! Files and artifacts an agent handed over with `page_show`, as tiles in its reply: each one's
//! first page, its name over what it holds, and Share, Stop sharing, Open in its own app and
//! Open, which shows it on the agent's desk as a click anywhere on the tile does. Several come
//! in one frame under a header that shares them all as one link.

mod thumb;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::WindowExt;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, img, px, AnyElement, App, AppContext, ClipboardItem, Global, Image, InteractiveElement,
    IntoElement, ObjectFit, ParentElement, Pixels, SharedString, Styled, StyledImage, WeakEntity,
    Window,
};
use gpui_transcript::{FileKind, FilePress};
use sikemux_calls::harness::{
    DeliverableInfoParams, ShareDeliverableParams, ShareSource, StopDeliverableShareParams,
};
use sikemux_view::chat::{
    DeliverableKind, DeliverableRef, DeliverableSet, DeliverableShare, PageRef,
};

use self::thumb::Band;
use super::page::{self, Opens, Row};
use super::{files, Looks, Reading};
use crate::core::Target;
use crate::editor::deck::Cover;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::theme::Tokens;
use crate::toast;
use crate::ui::{self, IconButton};
use crate::workbench::Workbench;

const HEADER_HEIGHT: f32 = 30.;
/// How far a deck's first slide stays from the edges of its tile's picture frame.
const SLIDE_INSET: f32 = 5.;
/// The narrowest frame whose tiles keep Open and Open in its own app beside the name. A click
/// on a narrower tile still opens it, and its viewer opens it in its own app.
const ROOMY: f32 = 480.;

/// Every set of deliverables the window has drawn, and the pictures of their files.
#[derive(Default)]
struct Deliverables {
    /// By the chat's agent and the part that showed the set.
    sets: HashMap<String, Held>,
    /// By the file's path and size: `None` while it is drawn, and for a file with no picture.
    thumbs: HashMap<String, Option<Thumb>>,
}

/// What a tile shows of its file.
#[derive(Clone)]
enum Thumb {
    Picture(Arc<Image>),
    /// A deck's first slide, which Ledger draws at the tile's size.
    Slide(Arc<Cover>),
}

impl Global for Deliverables {}

/// A set as the core last described it, which is newer than what the chat folded.
struct Held {
    set: DeliverableSet,
    target: Target,
    reader: WeakEntity<Reading>,
    bench: WeakEntity<Workbench>,
    /// Whether the core is asked about the set again when it is next drawn.
    stale: bool,
    /// What of the set the core is sharing or unsharing now.
    busy: HashSet<Slot>,
}

/// What a share control acts on: the whole set as one link, or one of its items alone.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Slot {
    Set,
    Item(usize),
}

impl Held {
    fn shared(&self, slot: Slot) -> Option<&DeliverableShare> {
        match slot {
            Slot::Set => self.set.shared.as_ref(),
            Slot::Item(at) => self.set.items.get(at)?.shared.as_ref(),
        }
    }

    fn set_shared(&mut self, slot: Slot, shared: Option<DeliverableShare>) {
        let alone = self.set.items.len() == 1;
        if slot == Slot::Set || alone {
            self.set.shared = shared.clone();
        }
        if let Slot::Item(at) = slot {
            if let Some(item) = self.set.items.get_mut(at) {
                item.shared = shared;
            }
        }
    }

    fn sources(&self, slot: Slot) -> Vec<ShareSource> {
        let items = match slot {
            Slot::Set => self.set.items.as_slice(),
            Slot::Item(at) => self.set.items.get(at).map_or(&[][..], std::slice::from_ref),
        };
        items.iter().filter_map(source).collect()
    }

    /// Takes what the core says of the set now: its files in the order asked, then its pages.
    fn take(&mut self, now: DeliverableSet) {
        let (mut files, mut pages): (VecDeque<_>, VecDeque<_>) =
            (now.items.into_iter()).partition(|item| item.path.is_some());
        for item in &mut self.set.items {
            let from = match item.path {
                Some(_) => &mut files,
                None => &mut pages,
            };
            if let Some(now) = from.pop_front() {
                *item = now;
            }
        }
        self.set.shared = now.shared;
    }
}

fn source(item: &DeliverableRef) -> Option<ShareSource> {
    match (&item.path, &item.page_id) {
        (Some(path), _) => Some(ShareSource::File {
            path: path.clone(),
            title: None,
        }),
        (None, Some(id)) => Some(ShareSource::Page {
            id: id.clone(),
            title: None,
        }),
        (None, None) => None,
    }
}

/// Asks the core again about every set held on `place` when it is next drawn, as after that
/// core says a share began or ended.
pub(crate) fn moved(place: &Place, cx: &mut App) {
    if !cx.has_global::<Deliverables>() {
        return;
    }
    let mut readers: Vec<WeakEntity<Reading>> = Vec::new();
    for held in cx.global_mut::<Deliverables>().sets.values_mut() {
        if held.target.place() == place {
            held.stale = true;
            if !readers.contains(&held.reader) {
                readers.push(held.reader.clone());
            }
        }
    }
    for reader in readers {
        redraw(&reader, cx);
    }
}

fn redraw(reader: &WeakEntity<Reading>, cx: &mut App) {
    let _ = reader.update(cx, |_, cx| cx.notify());
}

/// The set the chat's part `part` showed, as the core describes it now, with what of it is
/// being shared or unshared.
fn live(
    key: &str,
    folded: &DeliverableSet,
    looks: &Looks,
    window: &mut Window,
    cx: &mut App,
) -> Option<(DeliverableSet, HashSet<Slot>, bool)> {
    if !cx.has_global::<Deliverables>() {
        cx.set_global(Deliverables::default());
    }
    if !cx.global::<Deliverables>().sets.contains_key(key) {
        let target = looks.bench.upgrade()?.read(cx).chat_target(&looks.agent);
        let held = Held {
            set: folded.clone(),
            target,
            reader: looks.reader.downgrade(),
            bench: looks.bench.clone(),
            stale: true,
            busy: HashSet::new(),
        };
        (cx.global_mut::<Deliverables>().sets).insert(key.to_owned(), held);
    }
    if cx.global::<Deliverables>().sets.get(key)?.stale {
        ask(key, window, cx);
    }
    let held = cx.global::<Deliverables>().sets.get(key)?;
    let here = *held.target.place() == Place::This;
    Some((held.set.clone(), held.busy.clone(), here))
}

/// Asks the core what the set holds now and which of it is shared.
fn ask(key: &str, window: &mut Window, cx: &mut App) {
    let Some(held) = cx.global_mut::<Deliverables>().sets.get_mut(key) else {
        return;
    };
    held.stale = false;
    let items = &held.set.items;
    let params = DeliverableInfoParams {
        paths: items.iter().filter_map(|item| item.path.clone()).collect(),
        page_ids: (items.iter())
            .filter(|item| item.path.is_none())
            .filter_map(|item| item.page_id.clone())
            .collect(),
        title: None,
    };
    let answer = held.target.deliverable_info(params);
    let key = key.to_owned();
    window
        .spawn(cx, async move |cx| {
            let Ok(now) = answer.await else {
                return;
            };
            let _ = cx.update(|_, cx| {
                let Some(held) = cx.global_mut::<Deliverables>().sets.get_mut(&key) else {
                    return;
                };
                held.take(now);
                let reader = held.reader.clone();
                redraw(&reader, cx);
            });
        })
        .detach();
}

/// The deliverables the chat's part `part` showed: one tile, or several under a header.
pub(super) fn tiles(
    part: &str,
    folded: &DeliverableSet,
    width: Option<Pixels>,
    looks: &Looks,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let key = format!("{}:{part}", looks.agent);
    let roomy = width.is_none_or(|width| {
        let frame = width.min(super::column::rows(cx)) - px(2. * super::rows::ROW_SIDE);
        frame >= px(ROOMY)
    });
    let Some((set, busy, here)) = live(&key, folded, looks, window, cx) else {
        return div().into_any_element();
    };
    let several = set.items.len() > 1;
    let mut rows = Vec::with_capacity(set.items.len() + 1);
    if several {
        rows.push(header(&key, &set, busy.contains(&Slot::Set), cx));
    }
    for (at, item) in set.items.iter().enumerate() {
        let tile = Tile {
            key: &key,
            at,
            item,
            several,
            last: at + 1 == set.items.len(),
            busy: busy.contains(&Slot::Item(at)),
            here,
            roomy,
        };
        rows.push(tile.render(looks, window, cx));
    }
    page::tab_frame(format!("deliverables-{key}").into(), rows, cx)
}

/// How many files the set holds, then Share for them all as one link.
fn header(key: &str, set: &DeliverableSet, busy: bool, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let count = set.items.len();
    div()
        .h(px(HEADER_HEIGHT))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(10.))
        .pl(px(14.))
        .pr(px(6.))
        .border_b(crate::theme::border())
        .border_color(t.border)
        .child(ui::caps(&t!("{count} files", count = count), cx))
        .children((set.shared.is_some()).then(|| shared_badge(cx)))
        .child(div().flex_1().h(crate::theme::border()).bg(t.border))
        .child(share_controls(
            key,
            Slot::Set,
            set.shared.is_some(),
            busy,
            cx,
        ))
        .into_any_element()
}

/// One deliverable's row in the frame.
struct Tile<'a> {
    key: &'a str,
    at: usize,
    item: &'a DeliverableRef,
    several: bool,
    last: bool,
    busy: bool,
    here: bool,
    roomy: bool,
}

impl Tile<'_> {
    fn render(&self, looks: &Looks, window: &mut Window, cx: &mut App) -> AnyElement {
        let Tile { key, at, item, .. } = *self;
        let id: SharedString = format!("deliverable-{key}-{at}").into();
        let shared = item.shared.is_some();
        let thumb = self.thumb(looks, window, cx);
        let (open, open_pinned, glyph) = self.opens(looks);
        let own_app = (item.path.clone().filter(|_| self.here && self.roomy)).map(|path| {
            let label = t!("Open in its own app");
            IconButton::new(format!("{id}-own-app"), Icon::ExternalLink, label)
                .compact()
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    cx.open_with_system(Path::new(&path));
                })
        });
        let controls = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(2.))
            .child(share_controls(key, Slot::Item(at), shared, self.busy, cx))
            .children(own_app);
        // In a set the controls wait for the pointer, unless the item is shared or at work.
        let quiet = self.several && !shared && !self.busy;
        let actions = controls
            .when(quiet, |controls| {
                (controls.invisible()).group_hover(id.clone(), |controls| controls.visible())
            })
            .into_any_element();
        // A lone item's share is the set's, so its badge says so here; a set's is in its header.
        let status = shared.then(|| shared_badge(cx));
        // A narrow tile has room for the badge or for what the item holds, in its shorter words.
        let meta = match (self.roomy, shared) {
            (true, _) => item.summary.clone(),
            (false, false) => item.short_summary.clone(),
            (false, true) => String::new(),
        };
        Row {
            id,
            thumb,
            title: item.name.clone().into(),
            wraps: false,
            mark: Some(crate::file_icons::glyph(&self.named(), 13., cx)),
            meta: meta.into(),
            status,
            actions: Some(actions),
            button: (open.is_some() && self.roomy).then(|| (t!("Open").into(), glyph)),
            below_another: at > 0,
            at_top: !self.several,
            at_foot: self.last,
            open,
            open_pinned,
        }
        .render(cx)
    }

    /// What a click on the tile does: an artifact opens in a tab of the agent's desk, a file as
    /// a click on its name in the chat does.
    fn opens(&self, looks: &Looks) -> (Option<Opens>, Option<Opens>, Icon) {
        match (&self.item.path, &self.item.page_id) {
            (Some(path), _) => {
                let (bench, agent, files) = (
                    looks.bench.clone(),
                    looks.agent.clone(),
                    looks.files.clone(),
                );
                let path = path.clone();
                let open: Opens = Rc::new(move |window, cx| {
                    let pressed = (path.as_str(), FileKind::File, FilePress::Open);
                    files::pressed(&agent, &files, &bench, pressed, window, cx);
                });
                (Some(open), None, Icon::PanelRight)
            }
            (None, Some(id)) => (
                Some(page::opens_page(id, looks)),
                Some(page::opens_page_pinned(id, looks)),
                Icon::Presentation,
            ),
            (None, None) => (None, None, Icon::File),
        }
    }

    /// The item's name with its extension, which picks its kind's icon.
    fn named(&self) -> String {
        match &self.item.extension {
            Some(extension) => format!("{}.{extension}", self.item.name),
            None => self.item.name.clone(),
        }
    }

    /// The item's first page: its kind's icon until the page is drawn, and for one with none.
    fn thumb(&self, looks: &Looks, window: &mut Window, cx: &mut App) -> AnyElement {
        let item = self.item;
        let thumb = match (&item.path, &item.page_id) {
            (Some(path), _) if self.here => file_thumb(path, item, looks, window, cx),
            (None, Some(id)) => {
                let page = PageRef {
                    id: id.clone(),
                    title: item.name.clone(),
                };
                page::picture(&page, looks, window, cx).map(Thumb::Picture)
            }
            _ => None,
        };
        let inset = 2. * SLIDE_INSET;
        let drawn = match thumb {
            Some(Thumb::Picture(picture)) => Some(
                img(picture)
                    .size_full()
                    .rounded(px(6.))
                    .object_fit(ObjectFit::Cover)
                    .into_any_element(),
            ),
            // The whole slide, clear of the frame: a child is not cut to its rounded corners.
            Some(Thumb::Slide(cover)) => cover
                .draw(page::THUMB_WIDTH - inset, page::THUMB_HEIGHT - inset)
                .map(|slide| slide.rounded(px(2.)).into_any_element()),
            None => None,
        };
        drawn.unwrap_or_else(|| crate::file_icons::glyph(&self.named(), 22., cx))
    }
}

/// A live dot and Shared, beside what the item holds.
fn shared_badge(cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(6.))
        .text_size(crate::theme::ui_text(crate::theme::TEXT_2XS))
        .text_color(t.text_secondary)
        .child(div().size(px(6.)).rounded_full().bg(t.live))
        .child(t!("Shared"))
        .into_any_element()
}

/// Share, which makes the public link and copies it, or copies the one there is; beside it
/// while shared, Stop sharing.
fn share_controls(key: &str, slot: Slot, shared: bool, busy: bool, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let id = match slot {
        Slot::Set => format!("deliverable-{key}-set"),
        Slot::Item(at) => format!("deliverable-{key}-{at}"),
    };
    let tip = match shared {
        true => t!("Copy public link"),
        false => t!("Share"),
    };
    let share = {
        let key = key.to_owned();
        IconButton::new(format!("{id}-share"), Icon::Share, tip)
            .compact()
            .disabled(busy)
            .when(shared, |button| button.tint(t.accent))
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                share(&key, slot, window, cx);
            })
    };
    let stop = shared.then(|| {
        let key = key.to_owned();
        IconButton::new(format!("{id}-stop"), Icon::Unlink, t!("Stop sharing"))
            .compact()
            .disabled(busy)
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                stop(&key, slot, window, cx);
            })
    });
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(2.))
        .children(busy.then(|| {
            div()
                .size(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .child(ui::working(12., t.text_tertiary))
        }))
        // Share stays where it was pressed, so a second press copies the link again.
        .children(stop)
        .child(share)
        .into_any_element()
}

/// Copies the public link there is, or asks before making the first one.
fn share(key: &str, slot: Slot, window: &mut Window, cx: &mut App) {
    let Some(held) = cx.global_mut::<Deliverables>().sets.get_mut(key) else {
        return;
    };
    if let Some(shared) = held.shared(slot) {
        let url = shared.url.clone();
        return copied(url, window, cx);
    }
    if held.sources(slot).is_empty() || held.busy.contains(&slot) {
        return;
    }
    let (bench, key) = (held.bench.clone(), key.to_owned());
    let _ = bench.update(cx, |bench, cx| {
        bench.confirm(
            t!("Create a public link?"),
            crate::i18n::tr(crate::public_links::PUBLIC_LINK_BODY),
            t!("Create public link"),
            false,
            move |_, yes, window, cx| {
                if yes {
                    publish(&key, slot, window, cx);
                }
            },
            cx,
        );
    });
}

/// Has the core make the public link, then copies it.
fn publish(key: &str, slot: Slot, window: &mut Window, cx: &mut App) {
    let Some(held) = cx.global_mut::<Deliverables>().sets.get_mut(key) else {
        return;
    };
    let items = held.sources(slot);
    if items.is_empty() || !held.busy.insert(slot) {
        return;
    }
    let title = match slot {
        Slot::Set => held.set.title.clone(),
        Slot::Item(_) => None,
    };
    let answer = held.target.share_deliverable(ShareDeliverableParams {
        items,
        title,
        told: true,
        strip_speaker_notes: true,
        share_id: None,
        access_level: None,
        org_id: None,
        project_id: None,
    });
    let reader = held.reader.clone();
    redraw(&reader, cx);
    let key = key.to_owned();
    window
        .spawn(cx, async move |cx| {
            let answer = answer.await;
            let _ = cx.update(|window, cx| {
                if let Some(held) = cx.global_mut::<Deliverables>().sets.get_mut(&key) {
                    held.busy.remove(&slot);
                    if let Ok(made) = &answer {
                        held.set_shared(slot, Some(made.share.clone()));
                    }
                }
                match answer {
                    Ok(made) => copied(made.share.url, window, cx),
                    Err(error) => window.push_notification(toast::error(error), cx),
                }
                redraw(&reader, cx);
            });
        })
        .detach();
}

fn copied(url: String, window: &mut Window, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(url));
    window.push_notification(toast::success(t!("Public link copied")), cx);
}

/// Ends the public link, which stops working at once.
fn stop(key: &str, slot: Slot, window: &mut Window, cx: &mut App) {
    let Some(held) = cx.global_mut::<Deliverables>().sets.get_mut(key) else {
        return;
    };
    let Some(share_id) = held.shared(slot).map(|shared| shared.share_id.clone()) else {
        return;
    };
    if !held.busy.insert(slot) {
        return;
    }
    let answer = held
        .target
        .stop_deliverable_share(StopDeliverableShareParams {
            share_id: Some(share_id),
            path: None,
            items: held.sources(slot),
        });
    let reader = held.reader.clone();
    redraw(&reader, cx);
    let key = key.to_owned();
    window
        .spawn(cx, async move |cx| {
            let answer = answer.await;
            let _ = cx.update(|window, cx| {
                if let Some(held) = cx.global_mut::<Deliverables>().sets.get_mut(&key) {
                    held.busy.remove(&slot);
                    if answer.is_ok() {
                        held.set_shared(slot, None);
                    }
                }
                let said = match answer {
                    Ok(()) => toast::success(t!("Stopped sharing")),
                    Err(error) => toast::error(error),
                };
                window.push_notification(said, cx);
                redraw(&reader, cx);
            });
        })
        .detach();
}

/// What to show of the file at `path` on this host, drawn once off the UI thread.
fn file_thumb(
    path: &str,
    item: &DeliverableRef,
    looks: &Looks,
    window: &mut Window,
    cx: &mut App,
) -> Option<Thumb> {
    let band = match item.kind {
        DeliverableKind::Deck | DeliverableKind::Image | DeliverableKind::Video => Band::Middle,
        DeliverableKind::Audio | DeliverableKind::Archive => return None,
        _ => Band::Top,
    };
    let key = format!("{path}:{}", item.size);
    if let Some(known) = cx.global::<Deliverables>().thumbs.get(&key) {
        return known.clone();
    }
    (cx.global_mut::<Deliverables>().thumbs).insert(key.clone(), None);
    let (path, fonts) = (PathBuf::from(path), cx.text_system().clone());
    let deck = item.kind == DeliverableKind::Deck;
    let drawn = cx.background_spawn(async move {
        // Ledger reads decks that Quick Look gives up on, and reads them off a Mac too.
        let cover = deck.then(|| Cover::read(&path, fonts.all_font_names()));
        match cover.flatten() {
            Some(cover) => Some(Thumb::Slide(Arc::new(cover))),
            None => thumb::of(path, band).await.map(Thumb::Picture),
        }
    });
    let reader = looks.reader.downgrade();
    window
        .spawn(cx, async move |cx| {
            let Some(thumb) = drawn.await else {
                return;
            };
            let _ = cx.update(|_, cx| {
                (cx.global_mut::<Deliverables>().thumbs).insert(key, Some(thumb));
                redraw(&reader, cx);
            });
        })
        .detach();
    None
}
