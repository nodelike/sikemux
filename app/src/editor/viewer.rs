//! Files that are not text, shown for what they are: a picture to zoom, a workbook's
//! sheets as a table, a deck's slides, a document in macOS's own viewer, and anything else
//! as the first of its bytes. A bar over each opens or reveals it; a workbook's also says
//! what the chosen cell holds, finds text in the sheet and shares it, and a deck's shows its
//! speaker's notes and presents it. Another host's pictures and documents are shown from a
//! read-only copy brought over to this disk.

use crate::ui::Clicks;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use base64::Engine;
use gpui::{PinchEvent, ScrollEvent};
use gpui_kit::component::table::TableState;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, img, point, px, size, uniform_list, Anchor, AnyElement, App, AsyncApp, Bounds,
    ClipboardItem, Context, Div, Entity, Focusable, FontWeight, HighlightStyle, ImgResourceLoader,
    InteractiveElement, IntoElement, ObjectFit, ParentElement, Pixels, Point, RenderOnce, Resource,
    SharedString, Size, StatefulInteractiveElement, Styled, StyledImage, StyledText, Task,
    WeakEntity, Window,
};

use super::deck::{self, Slides};
use super::sheet::{self, Sheet};
use super::{copies, Editors, FileKey};
use crate::core::Target;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::send_to::SendSubject;
use crate::theme::{
    self, Tokens, SPACE_0, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3, SPACE_4, TEXT_2XS_H,
    TEXT_SM, TEXT_XS, TEXT_XS_H,
};
use crate::toast;
use crate::ui::{self, MenuRow};
use crate::workbench::Workbench;
use sikemux_calls::call;
use sikemux_calls::harness::DeliverableInfoParams;
use sikemux_view::chat::DeliverableShare;
use sikemux_view::files::FileBytesParams;
use sikemux_view::files::FilePreviewParams;

/// How much of a file the byte view shows.
const SHOWN_BYTES: u64 = 64 * 1024;
const BYTES_PER_ROW: usize = 16;

/// Extensions that are never text, so the file goes straight to a viewer.
const NOT_TEXT: &[&str] = &[
    "psd", "pdf", "ttf", "otf", "woff", "woff2", "mp4", "m4v", "mov", "webm", "mkv", "avi", "mp3",
    "m4a", "aac", "wav", "flac", "aif", "aiff", "ogg", "oga", "opus", "doc", "docx", "xls", "xlsx",
    "ppt", "pptx", "rtf", "odt", "ods", "odp", "xlsb", "xlsm", "pages", "numbers", "epub", "zip",
    "gz", "tgz", "bz2", "xz", "7z", "rar", "tar", "jar", "dmg", "iso", "exe", "dll", "so", "dylib",
    "o", "a", "class", "pyc", "wasm", "sqlite", "sqlite3",
];

/// Whether a file is shown in a viewer without being read as text first.
pub(super) fn not_text(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .is_some_and(|extension| {
            let extension = extension.as_str();
            NOT_TEXT.contains(&extension) || crate::ui::path::IMAGE_EXTENSIONS.contains(&extension)
        })
}

/// A file shown for what it is, once the core says what that is.
#[derive(Default)]
pub(super) struct Viewer {
    about: Option<About>,
    zoom: Zoom,
    /// Where a scaled picture's top left corner sits in its room.
    pan: Point<Pixels>,
    /// The room a picture is shown in, in the window, as last drawn.
    room: Rc<Cell<Bounds<Pixels>>>,
    bytes: Option<Vec<u8>>,
    /// Where a picture or document is read from on this disk: the file itself, or
    /// the copy of another host's.
    local: Option<PathBuf>,
    failed: Option<SharedString>,
    /// A workbook's sheets drawn as a table, once there is a window to make it in.
    sheet: Option<Entity<TableState<Sheet>>>,
    /// A deck's slides and where its reader is in them.
    deck: Option<Entity<Slides>>,
    /// Active public share link for a deck, kept in sync with the host's deliverable shares.
    share: Option<DeliverableShare>,
    /// Whether a public link action for this viewer is in flight.
    share_busy: bool,
    /// Whether a workbook or deck that cannot be read here is shown in macOS's viewer.
    quick_look: bool,
    /// A document's viewer, which macOS draws under the window's overlays; none inside
    /// once macOS would not make one.
    #[cfg(target_os = "macos")]
    document: Option<Option<Opened>>,
}

impl Viewer {
    pub(super) fn has_keys(&self, window: &Window, cx: &App) -> bool {
        if (self.sheet.as_ref())
            .is_some_and(|table| table.focus_handle(cx).contains_focused(window, cx))
        {
            return true;
        }
        if (self.deck.as_ref())
            .is_some_and(|slides| slides.focus_handle(cx).contains_focused(window, cx))
        {
            return true;
        }
        #[cfg(target_os = "macos")]
        if (self.document.as_ref().and_then(Option::as_ref))
            .is_some_and(|(_, _, focus)| focus.contains_focused(window, cx))
        {
            return true;
        }
        false
    }

    pub(super) fn share_of(&self) -> Option<&DeliverableShare> {
        self.share.as_ref()
    }

    pub(super) fn set_share(&mut self, share: Option<DeliverableShare>) {
        self.share = share;
    }

    pub(super) fn share_busy(&self) -> bool {
        self.share_busy
    }

    pub(super) fn set_share_busy(&mut self, busy: bool) {
        self.share_busy = busy;
    }
}

struct About {
    mime: SharedString,
    size: u64,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Zoom {
    #[default]
    Fit,
    /// So many points to one of the picture's pixels, scrolled when larger.
    Scale(f32),
}

const ZOOM_STEP: f32 = 1.25;
const ZOOM_RANGE: (f32, f32) = (0.1, 8.);

/// A picture fitted to the pane, or at a scale of its own size placed where it was panned.
#[derive(IntoElement)]
struct Picture {
    path: PathBuf,
    zoom: Zoom,
    pan: Point<Pixels>,
    room: Size<Pixels>,
}

impl RenderOnce for Picture {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let picture = img(self.path.clone());
        let Zoom::Scale(scale) = self.zoom else {
            return picture.size_full().object_fit(ObjectFit::Contain);
        };
        let resource = Resource::Path(Arc::from(self.path.as_path()));
        let natural = window
            .use_asset::<ImgResourceLoader>(&resource, cx)
            .and_then(Result::ok)
            .map(|image| image.size(0));
        match natural {
            Some(natural) => {
                let shown = scaled(natural, scale);
                let at = clamp_pan(self.pan, shown, self.room);
                picture
                    .absolute()
                    .left(at.x)
                    .top(at.y)
                    .w(shown.width)
                    .h(shown.height)
                    .object_fit(ObjectFit::Fill)
            }
            None => picture.object_fit(ObjectFit::None),
        }
    }
}

fn scaled(natural: Size<gpui::DevicePixels>, scale: f32) -> Size<Pixels> {
    size(
        px(natural.width.0 as f32 * scale),
        px(natural.height.0 as f32 * scale),
    )
}

/// Keeps a picture larger than its room covering it, and centres one smaller.
pub(super) fn clamp_pan(
    pan: Point<Pixels>,
    shown: Size<Pixels>,
    room: Size<Pixels>,
) -> Point<Pixels> {
    let axis = |pan: Pixels, shown: Pixels, room: Pixels| {
        let (pan, shown, room) = (f32::from(pan), f32::from(shown), f32::from(room));
        px(if shown <= room {
            (room - shown) / 2.
        } else {
            pan.clamp(room - shown, 0.)
        })
    };
    point(
        axis(pan.x, shown.width, room.width),
        axis(pan.y, shown.height, room.height),
    )
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Image,
    /// A spreadsheet workbook, drawn as a table of one sheet at a time.
    Sheet,
    /// A deck of slides, drawn one at a time beside all of them small.
    Deck,
    /// A document, video or sound macOS's PDF or Quick Look viewer shows, and elsewhere a
    /// card opens.
    Document,
    /// Sound and video Quick Look cannot play, such as WebM.
    Elsewhere,
    Bytes,
}

fn kind_of(mime: &str) -> Kind {
    let sheets = mime == "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
        || mime == "application/vnd.oasis.opendocument.spreadsheet"
        || mime == "application/vnd.ms-excel"
        || mime.starts_with("application/vnd.ms-excel.");
    if sheets {
        return Kind::Sheet;
    }
    if mime == "application/vnd.openxmlformats-officedocument.presentationml.presentation" {
        return Kind::Deck;
    }
    let documents = mime == "application/pdf"
        || mime.starts_with("application/vnd.openxmlformats-")
        || mime.starts_with("application/vnd.oasis.opendocument.")
        || matches!(
            mime,
            "application/rtf"
                | "application/msword"
                | "application/vnd.ms-powerpoint"
                | "application/vnd.apple.pages"
                | "application/vnd.apple.numbers"
                | "application/vnd.apple.keynote"
                | "application/epub+zip"
                | "image/vnd.adobe.photoshop"
                | "video/mp4"
                | "video/quicktime"
                | "audio/mpeg"
                | "audio/mp4"
                | "audio/aac"
                | "audio/wav"
                | "audio/aiff"
                | "audio/flac"
        );
    if documents {
        return Kind::Document;
    }
    if mime.starts_with("audio/") || mime.starts_with("video/") {
        return Kind::Elsewhere;
    }
    if mime.starts_with("image/") {
        return Kind::Image;
    }
    Kind::Bytes
}

/// Asks the core what the file is, and reads the bytes a byte view shows.
pub(super) fn load(bench: &mut Workbench, key: FileKey, cx: &mut Context<Workbench>) {
    let added = bench.editors.update(cx, |editors, _| {
        let added = !editors.viewers.contains_key(&key);
        editors.viewers.entry(key.clone()).or_default();
        added
    });
    if added {
        super::show_files(bench, &key.place, cx);
    }
    let target = Target::new(&bench.asks, key.place.clone());
    let editors = bench.editors.downgrade();
    cx.spawn(async move |_, cx| {
        let name = key.path.to_string_lossy().into_owned();
        let about = target
            .request_typed::<call::FilesPreview>(FilePreviewParams { path: name.clone() })
            .await;
        let about = match about {
            Ok(about) => About {
                mime: about.mime.into(),
                size: about.size,
            },
            Err(error) => {
                let _ = editors.update(cx, |editors, cx| {
                    if let Some(viewer) = editors.viewers.get_mut(&key) {
                        viewer.failed = Some(error.into());
                    }
                    cx.notify();
                });
                return;
            }
        };
        let kind = kind_of(&about.mime);
        let shown_here = matches!(
            kind,
            Kind::Image | Kind::Document | Kind::Sheet | Kind::Deck
        );
        let local = match &key.place {
            _ if !shown_here => None,
            Place::This => Some(key.path.clone()),
            Place::Account(_) => {
                match copies::bring(editors.clone(), target.clone(), key.clone(), about.size, cx)
                    .await
                {
                    Ok(copy) => Some(copy),
                    Err(error) => {
                        let _ = editors.update(cx, |editors, cx| {
                            if let Some(viewer) = editors.viewers.get_mut(&key) {
                                viewer.failed = Some(error.into());
                            }
                            cx.notify();
                        });
                        return;
                    }
                }
            }
        };
        let bytes = match kind {
            Kind::Bytes => {
                let read = FileBytesParams {
                    path: name,
                    at: 0,
                    length: SHOWN_BYTES,
                };
                target
                    .request_typed::<call::FilesBytes>(read)
                    .await
                    .ok()
                    .and_then(|read| {
                        base64::engine::general_purpose::STANDARD
                            .decode(read.base64)
                            .ok()
                    })
            }
            _ => None,
        };
        let document = kind == Kind::Document;
        let workbook = kind == Kind::Sheet;
        let is_deck = kind == Kind::Deck;
        let _ = editors.update(cx, |editors, cx| {
            if let Some(viewer) = editors.viewers.get_mut(&key) {
                viewer.about = Some(about);
                viewer.bytes = bytes;
                viewer.local = local;
                viewer.failed = None;
            }
            if document {
                show_document(editors, key.clone(), cx);
            }
            if workbook {
                show_workbook(editors, key.clone(), cx);
            }
            if is_deck {
                show_deck(editors, key.clone(), cx);
            }
            cx.notify();
        });
        if is_deck {
            refresh_share(editors, target, key, cx).await;
        }
    })
    .detach();
}

/// Reads the active public link for a deck from its host's deliverable shares.
async fn refresh_share(
    editors: WeakEntity<Editors>,
    target: Target,
    key: FileKey,
    cx: &mut AsyncApp,
) {
    let info = target
        .deliverable_info(DeliverableInfoParams {
            paths: vec![key.path.to_string_lossy().into_owned()],
            page_ids: Vec::new(),
            title: None,
        })
        .await;
    let Ok(info) = info else {
        return;
    };
    let shared = info
        .items
        .into_iter()
        .next()
        .and_then(|item| item.shared)
        .or(info.shared);
    let _ = editors.update(cx, |editors, cx| {
        if let Some(viewer) = editors.viewers.get_mut(&key) {
            if viewer.share != shared {
                viewer.share = shared;
                cx.notify();
            }
        }
    });
}

/// Refreshes active public share links for open decks on `place` after `Topic::Pages` moves.
pub(super) fn pages_moved(bench: &Workbench, place: &Place, cx: &mut Context<Workbench>) {
    let keys: Vec<FileKey> = bench
        .editors
        .read(cx)
        .viewers
        .iter()
        .filter(|(key, viewer)| key.place == *place && viewer.deck.is_some())
        .map(|(key, _)| key.clone())
        .collect();
    if keys.is_empty() {
        return;
    }
    let target = Target::new(&bench.asks, place.clone());
    let editors = bench.editors.downgrade();
    for key in keys {
        let (editors, target) = (editors.clone(), target.clone());
        cx.spawn(async move |_, cx| refresh_share(editors, target, key, cx).await)
            .detach();
    }
}

/// Opens the document in macOS's own viewer, which needs the window to live in.
fn show_document(editors: &mut Editors, key: FileKey, cx: &mut Context<Editors>) {
    #[cfg(target_os = "macos")]
    {
        let Some(handle) = editors.window else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let _ = handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |editors, cx| {
                    let Some(viewer) = editors.viewers.get_mut(&key) else {
                        return;
                    };
                    let Some(local) = viewer.local.as_deref() else {
                        return;
                    };
                    let document = gpui_native_view::document::Document::new(local, window)
                        .map(std::rc::Rc::new);
                    let focus = cx.focus_handle();
                    viewer.document = Some(document.map(|document| {
                        let surface = gpui_native_view::NativeSurface::new(Shown(document.clone()));
                        (document, surface, focus)
                    }));
                    cx.notify();
                });
            });
        })
        .detach();
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (editors, key, cx);
}

/// Reads the workbook into its table, which needs the window to be made in, or shows it in
/// macOS's viewer when it cannot be read.
fn show_workbook(editors: &mut Editors, key: FileKey, cx: &mut Context<Editors>) {
    let Some(handle) = editors.window else {
        return;
    };
    cx.spawn(async move |this, cx| {
        let opened = handle.update(cx, |_, window, cx| {
            this.update(cx, |editors, cx| {
                let viewer = editors.viewers.get_mut(&key)?;
                let local = viewer.local.clone()?;
                let table = (viewer.sheet)
                    .get_or_insert_with(|| sheet::table(window, cx))
                    .clone();
                cx.notify();
                Some(sheet::show_book(&table, local, cx))
            })
        });
        let Ok(Ok(Some(opened))) = opened else {
            return;
        };
        read_workbook(this, key, opened, cx).await;
    })
    .detach();
}

/// Reads the deck's slides, or shows it in macOS's viewer when they cannot be read.
fn show_deck(editors: &mut Editors, key: FileKey, cx: &mut Context<Editors>) {
    let Some(viewer) = editors.viewers.get_mut(&key) else {
        return;
    };
    let Some(local) = viewer.local.clone() else {
        return;
    };
    let slides = (viewer.deck).get_or_insert_with(|| deck::open(cx)).clone();
    let read = deck::read(&slides, local, cx);
    cx.spawn(async move |this, cx| read_here(this, key, read, cx).await)
        .detach();
}

/// Shows the workbook's sheet once it is read, or macOS's viewer when it cannot be.
async fn read_workbook(
    editors: WeakEntity<Editors>,
    key: FileKey,
    opened: Task<Result<(), String>>,
    cx: &mut AsyncApp,
) {
    read_here(editors, key, async { opened.await.is_ok() }, cx).await
}

/// Waits for a workbook or deck to say whether it was `read`, and shows the file in macOS's
/// viewer when it was not.
async fn read_here(
    editors: WeakEntity<Editors>,
    key: FileKey,
    read: impl std::future::Future<Output = bool>,
    cx: &mut AsyncApp,
) {
    let read = read.await;
    let _ = editors.update(cx, |editors, cx| {
        let Some(viewer) = editors.viewers.get_mut(&key) else {
            return;
        };
        viewer.quick_look = !read;
        if !read {
            viewer.sheet = None;
            viewer.deck = None;
            #[cfg(target_os = "macos")]
            let opened = viewer.document.is_some();
            #[cfg(not(target_os = "macos"))]
            let opened = true;
            if !opened {
                show_document(editors, key.clone(), cx);
            }
        }
        cx.notify();
    });
}

/// Shows a picture or document again after its file changed on its host's disk,
/// bringing another host's over again.
pub(super) fn reopen(bench: &mut Workbench, keys: &[FileKey], cx: &mut Context<Workbench>) {
    for key in keys {
        let shown_here =
            (bench.editors.read(cx).viewers.get(key)).is_some_and(|viewer| viewer.local.is_some());
        if shown_here && key.place != Place::This {
            load(bench, key.clone(), cx);
        }
    }
    let viewers = &bench.editors.read(cx).viewers;
    let pictures: Vec<&FileKey> = (keys.iter())
        .filter(|key| key.place == Place::This)
        .filter(|key| {
            (viewers.get(*key))
                .and_then(|viewer| viewer.about.as_ref())
                .is_some_and(|about| kind_of(&about.mime) == Kind::Image)
        })
        .collect();
    for key in &pictures {
        forget_picture(&key.path, cx);
    }
    if !pictures.is_empty() {
        bench.editors.update(cx, |_, cx| cx.notify());
    }
    for key in keys.iter().filter(|key| key.place == Place::This) {
        let table =
            (bench.editors.read(cx).viewers.get(key)).and_then(|viewer| viewer.sheet.clone());
        if let Some(table) = table {
            let opened = sheet::show_book(&table, key.path.clone(), cx);
            let (editors, key) = (bench.editors.downgrade(), key.clone());
            cx.spawn(async move |_, cx| read_workbook(editors, key, opened, cx).await)
                .detach();
        }
        let slides =
            (bench.editors.read(cx).viewers.get(key)).and_then(|viewer| viewer.deck.clone());
        if let Some(slides) = slides {
            let read = deck::read(&slides, key.path.clone(), cx);
            let (editors, key) = (bench.editors.downgrade(), key.clone());
            cx.spawn(async move |_, cx| read_here(editors, key, read, cx).await)
                .detach();
        }
    }
    #[cfg(target_os = "macos")]
    for key in keys.iter().filter(|key| key.place == Place::This) {
        if let Some((document, _, _)) = (bench.editors.read(cx).viewers.get(key))
            .and_then(|viewer| viewer.document.as_ref()?.as_ref())
        {
            document.open(&key.path);
        }
    }
}

/// Drops the picture drawn from `path`, so the next frame reads the file again.
fn forget_picture(path: &Path, cx: &mut App) {
    let resource = Resource::Path(Arc::from(path));
    if let Some(Ok(drawn)) = cx.fetch_asset::<ImgResourceLoader>(&resource) {
        cx.drop_image(drawn, None);
    }
    cx.remove_asset::<ImgResourceLoader>(&resource);
}

/// A document's viewer, and the surface its element places.
#[cfg(target_os = "macos")]
type Opened = (
    std::rc::Rc<gpui_native_view::document::Document>,
    gpui_native_view::NativeSurface,
    gpui_kit::FocusHandle,
);

/// A document the editor keeps, placed where its element is laid out.
#[cfg(target_os = "macos")]
struct Shown(std::rc::Rc<gpui_native_view::document::Document>);

#[cfg(target_os = "macos")]
impl gpui_native_view::Surface for Shown {
    fn place(&self, frame: Option<gpui_native_view::Frame>) {
        gpui_native_view::Surface::place(&*self.0, frame)
    }

    fn responder(&self) -> Option<gpui_native_view::Retained<gpui_native_view::NSView>> {
        gpui_native_view::Surface::responder(&*self.0)
    }
}

/// The viewer of the file at `path`.
pub(super) fn pane(
    bench: &Workbench,
    this: &Entity<Workbench>,
    key: &FileKey,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let path = key.path.as_path();
    let Some(viewer) = bench.editors.read(cx).viewers.get(key) else {
        return div().size_full().into_any_element();
    };
    let kind = viewer.about.as_ref().map(|about| kind_of(&about.mime));
    let table = (viewer.sheet.as_ref())
        .filter(|_| kind == Some(Kind::Sheet) && viewer.failed.is_none() && !viewer.quick_look);
    let slides = (viewer.deck.as_ref())
        .filter(|_| kind == Some(Kind::Deck) && viewer.failed.is_none() && !viewer.quick_look)
        .filter(|slides| slides.read(cx).place().is_some());
    if let Some(slides) = slides.filter(|slides| slides.read(cx).is_showing()) {
        return deck::view(slides, cx);
    }
    let body: AnyElement = match (&viewer.failed, kind) {
        (Some(error), _) => message(error.clone(), &t),
        (None, None) => message(t!("Reading…").into(), &t),
        (None, Some(Kind::Image)) => {
            let picture = Picture {
                path: viewer.local.clone().unwrap_or_else(|| path.to_owned()),
                zoom: viewer.zoom,
                pan: viewer.pan,
                room: viewer.room.get().size,
            };
            let room = viewer.room.clone();
            let (pinched, pinching) = (key.clone(), this.clone());
            let (panned, panning) = (key.clone(), this.clone());
            div()
                .id("viewer-image")
                .size_full()
                .relative()
                .overflow_hidden()
                .on_pinch(move |event: &PinchEvent, _, cx| {
                    let factor = 1. + event.delta;
                    pinching.update(cx, |bench, cx| {
                        rescale(
                            bench,
                            &pinched,
                            |scale| Some(scale * factor),
                            Some(event.position),
                            cx,
                        )
                    })
                })
                .on_scroll(move |event: &ScrollEvent, window, cx| {
                    let delta = event.delta.pixel_delta(window.line_height());
                    panning.update(cx, |bench, cx| pan(bench, &panned, delta, cx))
                })
                .child(
                    canvas(move |bounds, _, _| room.set(bounds), |_, _, _, _| {})
                        .absolute()
                        .size_full(),
                )
                .child(picture)
                .into_any_element()
        }
        (None, Some(Kind::Document)) => document(viewer, key, &t),
        (None, Some(Kind::Sheet)) => match table {
            _ if viewer.quick_look => document(viewer, key, &t),
            Some(table) => sheet::view(table),
            None => message(t!("Opening…").into(), &t),
        },
        (None, Some(Kind::Deck)) => match slides {
            _ if viewer.quick_look => document(viewer, key, &t),
            Some(slides) => deck::view(slides, cx),
            None => message(t!("Opening…").into(), &t),
        },
        (None, Some(Kind::Elsewhere)) => card(viewer, key, &t),
        (None, Some(Kind::Bytes)) => bytes(viewer.bytes.clone().unwrap_or_default(), &t),
    };
    div()
        .size_full()
        .flex()
        .flex_col()
        .when_some(table.cloned(), |pane, table| {
            pane.on_action(move |_: &sheet::FindInSheet, window, cx| {
                sheet::open_find(&table, window, cx)
            })
        })
        .child(match (table, slides) {
            (Some(table), _) => sheet_bar(this, key, viewer, table, cx),
            (None, Some(slides)) => deck_bar(this, key, viewer, slides, cx),
            (None, None) => {
                let name = bench.desks.read(cx).file_title(path);
                bar(this, key, viewer, name, cx).into_any_element()
            }
        })
        .child(div().flex_1().min_h_0().flex().flex_col().child(body))
        .children(table.map(|table| status_bar(this, table, cx)))
        .into_any_element()
}

fn natural_size(
    editors: &Editors,
    key: &FileKey,
    cx: &mut App,
) -> Option<Size<gpui::DevicePixels>> {
    let viewer = editors.viewers.get(key)?;
    let path = viewer.local.clone().unwrap_or_else(|| key.path.clone());
    let resource = Resource::Path(Arc::from(path.as_path()));
    cx.fetch_asset::<ImgResourceLoader>(&resource)
        .and_then(Result::ok)
        .map(|image| image.size(0))
}

/// Zooms the picture to the scale `to` picks from its current one, or fits it on
/// none, keeping the point under `toward` (in the window) still, or the room's
/// centre without one.
fn rescale(
    bench: &mut Workbench,
    key: &FileKey,
    to: impl FnOnce(f32) -> Option<f32>,
    toward: Option<Point<Pixels>>,
    cx: &mut Context<Workbench>,
) {
    bench.editors.update(cx, |editors, cx| {
        let Some(natural) = natural_size(editors, key, cx) else {
            return;
        };
        let Some(viewer) = editors.viewers.get_mut(key) else {
            return;
        };
        let room = viewer.room.get();
        let (scale, pan) = match viewer.zoom {
            Zoom::Scale(scale) => (scale, viewer.pan),
            Zoom::Fit => {
                let wide = f32::from(room.size.width) / natural.width.0 as f32;
                let tall = f32::from(room.size.height) / natural.height.0 as f32;
                (wide.min(tall), point(px(0.), px(0.)))
            }
        };
        let pan = clamp_pan(pan, scaled(natural, scale), room.size);
        let Some(next) = to(scale) else {
            viewer.zoom = Zoom::Fit;
            cx.notify();
            return;
        };
        let (least, most) = ZOOM_RANGE;
        let next = next.clamp(least, most);
        let anchor = toward.map_or(point(room.size.width / 2., room.size.height / 2.), |at| {
            at - room.origin
        });
        let kept = next / scale;
        let moved = point(
            anchor.x - (anchor.x - pan.x) * kept,
            anchor.y - (anchor.y - pan.y) * kept,
        );
        viewer.zoom = Zoom::Scale(next);
        viewer.pan = clamp_pan(moved, scaled(natural, next), room.size);
        cx.notify();
    });
}

/// Moves a picture larger than its room by a scroll's `delta`.
fn pan(bench: &mut Workbench, key: &FileKey, delta: Point<Pixels>, cx: &mut Context<Workbench>) {
    bench.editors.update(cx, |editors, cx| {
        let Some(natural) = natural_size(editors, key, cx) else {
            return;
        };
        let Some(viewer) = editors.viewers.get_mut(key) else {
            return;
        };
        let Zoom::Scale(scale) = viewer.zoom else {
            return;
        };
        let room = viewer.room.get().size;
        let shown = scaled(natural, scale);
        let pan = clamp_pan(viewer.pan, shown, room);
        let moved = clamp_pan(pan + delta, shown, room);
        if moved != viewer.pan {
            viewer.pan = moved;
            cx.notify();
        }
    });
}

/// A document in macOS's own viewer, once it is open.
fn document(viewer: &Viewer, key: &FileKey, t: &Tokens) -> AnyElement {
    #[cfg(target_os = "macos")]
    match &viewer.document {
        Some(Some((_, surface, focus))) => {
            return gpui_native_view::native_view(
                SharedString::from(format!("document-{}", key.path.display())),
                surface,
            )
            .track_focus(focus)
            .size_full()
            .into_any_element()
        }
        Some(None) => {}
        None => return message(t!("Opening…").into(), t),
    }
    card(viewer, key, t)
}

/// A file the window does not draw: its name, size and type, and the app the system opens
/// it with.
fn card(viewer: &Viewer, key: &FileKey, t: &Tokens) -> AnyElement {
    let about = viewer
        .about
        .as_ref()
        .map(|about| format!("{} · {}", crate::ui::numbers::bytes(about.size), about.mime));
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(SPACE_1H)
        .child(ui::icon(Icon::File, 28.).text_color(t.text_tertiary))
        .child(
            ui::text(
                crate::ui::path::file_name(&key.path),
                TEXT_SM,
                FontWeight::MEDIUM,
            )
            .mt(SPACE_1)
            .text_color(t.text_primary),
        )
        .children(about.map(|about| {
            div()
                .text_size(crate::theme::ui_text(TEXT_XS))
                .text_color(t.text_tertiary)
                .child(about)
        }))
        .children(openable(viewer, key).map(|open| {
            div().mt(SPACE_2).child(
                ui::Button::new(
                    "viewer-open-default",
                    t!("Open in default app"),
                    ui::Variant::Outline,
                )
                .icon(Icon::ExternalLink)
                .on_click(move |_, _, cx| cx.open_with_system(&open)),
            )
        }))
        .into_any_element()
}

/// Where the system can open the file from: its copy here, or the file itself on this host.
fn openable(viewer: &Viewer, key: &FileKey) -> Option<PathBuf> {
    viewer
        .local
        .clone()
        .or_else(|| (key.place == Place::This).then(|| key.path.clone()))
}

fn message(text: SharedString, t: &Tokens) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_size(crate::theme::ui_text(TEXT_SM))
        .text_color(t.text_tertiary)
        .child(text)
        .into_any_element()
}

/// The first bytes of a file, sixteen to a row: where each row starts, the
/// bytes, and the characters they would print as.
fn bytes(bytes: Vec<u8>, t: &Tokens) -> AnyElement {
    let rows = bytes.len().div_ceil(BYTES_PER_ROW);
    let (ink, dim) = (t.text_secondary, t.text_tertiary);
    uniform_list("viewer-bytes", rows, move |range, _, _| {
        range
            .map(|row| {
                let start = row * BYTES_PER_ROW;
                let chunk = (bytes.get(start..(start + BYTES_PER_ROW).min(bytes.len())))
                    .unwrap_or_default();
                let hex: Vec<String> = chunk.iter().map(|byte| format!("{byte:02x}")).collect();
                let printed: String = chunk
                    .iter()
                    .map(|&byte| {
                        if byte.is_ascii_graphic() || byte == b' ' {
                            byte as char
                        } else {
                            '.'
                        }
                    })
                    .collect();
                div()
                    .flex()
                    .gap(SPACE_4)
                    .px(SPACE_4)
                    .h(px(20.))
                    .items_center()
                    .child(
                        div()
                            .w(px(72.))
                            .text_color(dim)
                            .child(format!("{start:08x}")),
                    )
                    .child(div().w(px(392.)).text_color(ink).child(hex.join(" ")))
                    .child(div().text_color(dim).child(printed))
            })
            .collect()
    })
    .size_full()
    .font_family(theme::mono_font())
    .text_size(crate::theme::ui_text(TEXT_XS))
    .into_any_element()
}

/// How tall the bar over a viewer is.
const BAR_HEIGHT: f32 = 32.;

/// The strip a workbook's or a deck's bar is laid out in. Its hairline is a child and not a
/// border, which is drawn over what the bar holds and would hide a find field's underline.
fn ledger_bar(t: &Tokens) -> Div {
    div()
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .h(px(BAR_HEIGHT))
        .pr(SPACE_2)
        .text_size(crate::theme::ui_text(TEXT_XS))
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .h(crate::theme::border())
                .bg(t.border),
        )
}

/// A 24px button of a workbook's or a deck's bar.
fn bar_button(id: &'static str, icon: Icon, label: impl Into<SharedString>) -> ui::IconButton {
    ui::IconButton::new(id, icon, label).compact().glyph(14.)
}

/// The end of a workbook's or a deck's bar: what shares the file, opens it in its own app
/// and shows it in Finder, after a hairline.
fn file_actions(share: AnyElement, key: &FileKey, viewer: &Viewer, t: &Tokens) -> Div {
    let open = openable(viewer, key);
    let reveal = (key.place == Place::This).then(|| key.path.clone());
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(2.))
        .child(div().w(px(1.)).h(px(16.)).mx(px(4.)).bg(t.border))
        .child(share)
        .children(open.map(|open| {
            bar_button("viewer-open", Icon::ExternalLink, t!("Open in its own app"))
                .on_click(move |_, _, cx| cx.open_with_system(&open))
        }))
        .children(reveal.map(|reveal| {
            bar_button(
                "viewer-reveal",
                Icon::Folder,
                crate::i18n::tr(ui::SHOW_IN_FILES),
            )
            .on_click(move |_, _, cx| cx.reveal_path(&reveal))
        }))
}

/// The bar over a workbook's sheet: the chosen cells' name, what the chosen cell holds,
/// the field that finds text in the sheet, and the file's actions.
fn sheet_bar(
    this: &Entity<Workbench>,
    key: &FileKey,
    viewer: &Viewer,
    table: &Entity<TableState<Sheet>>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let chosen = sheet::chosen(table.read(cx));
    let name = chosen.as_ref().map(|chosen| chosen.name.clone());
    let holds = div()
        .flex_1()
        .min_w_0()
        .truncate()
        .font_family(theme::mono_font())
        .text_size(crate::theme::ui_text(TEXT_2XS_H))
        .text_color(t.text_primary);
    let holds = match chosen.map(|chosen| chosen.holds) {
        Some(sheet::Holds::Formula(formula)) => holds.child(formula_text(formula, &t)),
        Some(sheet::Holds::Value(value)) => holds.child(value),
        Some(sheet::Holds::Nothing) => holds.text_color(t.text_tertiary).child(t!("empty")),
        Some(sheet::Holds::Many) | None => holds,
    };
    let find = match sheet::finding(table.read(cx), cx) {
        Some((input, found)) => {
            let (stepped, closed) = (table.clone(), table.clone());
            div()
                .h_full()
                .mr(px(6.))
                .child(
                    ui::FindField::new(&input, found)
                        .on_step(move |forward, _, cx| sheet::step_find(&stepped, forward, cx))
                        .on_close(move |window, cx| sheet::close_find(&closed, window, cx)),
                )
                .into_any_element()
        }
        None => {
            let table = table.clone();
            bar_button("viewer-find", Icon::Search, t!("Find in sheet"))
                .on_click(move |_, window, cx| sheet::open_find(&table, window, cx))
                .into_any_element()
        }
    };
    ledger_bar(&t)
        .child(
            div()
                .w(px(76.))
                .h_full()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .border_r(crate::theme::border())
                .border_color(t.border)
                .font_family(theme::mono_font())
                .font_weight(FontWeight::MEDIUM)
                .text_size(crate::theme::ui_text(TEXT_2XS_H))
                .text_color(t.text_primary)
                .children(name),
        )
        .child(
            div()
                .flex_none()
                .pl(px(12.))
                .pr(px(10.))
                .italic()
                .text_size(crate::theme::ui_text(TEXT_XS_H))
                .text_color(t.text_tertiary)
                .child("fx"),
        )
        .child(holds)
        .child(find)
        .child(file_actions(
            sheet_share(this, key, viewer, table),
            key,
            viewer,
            &t,
        ))
        .into_any_element()
}

/// A formula with its functions, the cells it reads and its numbers each in a colour of
/// their own.
fn formula_text(formula: String, t: &Tokens) -> StyledText {
    let ink = |color| HighlightStyle {
        color: Some(color),
        ..HighlightStyle::default()
    };
    let mut marks = Vec::new();
    let mut rest = formula.char_indices().peekable();
    while let Some((start, first)) = rest.next() {
        let mut end = start + first.len_utf8();
        let mut take = |rest: &mut std::iter::Peekable<std::str::CharIndices>,
                        holds: fn(char) -> bool| {
            while let Some((at, next)) = rest.next_if(|(_, next)| holds(*next)) {
                end = at + next.len_utf8();
            }
        };
        match first {
            '"' | '\'' => {
                take(&mut rest, |next| next != '"' && next != '\'');
                rest.next();
            }
            first if first.is_ascii_alphabetic() || first == '$' => {
                take(&mut rest, |next| {
                    next.is_ascii_alphanumeric() || matches!(next, '$' | '_' | '.')
                });
                let word = formula.get(start..end).unwrap_or_default();
                let letters = word.trim_start_matches('$');
                let digits = letters.trim_start_matches(|letter: char| letter.is_ascii_uppercase());
                let digits = digits.trim_start_matches('$');
                let is_cell = (1..=3).contains(&(letters.len() - digits.len()))
                    && !digits.is_empty()
                    && digits.bytes().all(|digit| digit.is_ascii_digit());
                if matches!(rest.peek(), Some((_, '('))) {
                    marks.push((start..end, ink(t.accent)));
                } else if is_cell {
                    marks.push((start..end, ink(t.live)));
                }
            }
            first if first.is_ascii_digit() => {
                take(&mut rest, |next| next.is_ascii_digit() || next == '.');
                marks.push((start..end, ink(t.warn)));
            }
            _ => {}
        }
    }
    StyledText::new(formula).with_highlights(marks)
}

/// What shares a workbook's shown sheet: as Markdown, as comma separated text, or with
/// the chat in front.
fn sheet_share(
    this: &Entity<Workbench>,
    key: &FileKey,
    viewer: &Viewer,
    table: &Entity<TableState<Sheet>>,
) -> AnyElement {
    let (this, table) = (this.clone(), table.clone());
    let stem = (key.path.file_stem())
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    let file = openable(viewer, key);
    ui::menu_button(
        "viewer-share",
        Anchor::TopRight,
        bar_button("viewer-share-face", Icon::Share, t!("Share")),
        move |popup, _, cx| {
            let copying = table.clone();
            let (saved, saving, stem) = (this.clone(), table.clone(), stem.clone());
            let (added, file) = (this.clone(), file.clone());
            popup
                .min_w(px(232.))
                .item(copy_row(
                    t!("Copy sheet as Markdown"),
                    t!("Copied the sheet as Markdown"),
                    &this,
                    move |cx| sheet::as_markdown(copying.read(cx)),
                    cx,
                ))
                .item(
                    MenuRow::new(t!("Save sheet as CSV"))
                        .icon(Icon::Download)
                        .item(cx)
                        .on_click(move |_, _, cx| {
                            let shown = saving.read(cx);
                            let Some(text) = sheet::as_csv(shown) else {
                                return;
                            };
                            let name = sheet::sheets(shown)
                                .and_then(|(names, shown)| names.get(shown))
                                .map_or_else(|| stem.clone(), |sheet| format!("{stem} {sheet}"));
                            save_as(&saved, format!("{name}.csv"), text.into_bytes(), cx);
                        }),
                )
                .separator()
                .item(add_to_chat(&added, file.clone(), cx))
        },
    )
    .into_any_element()
}

/// A menu row that copies what `text` gives, and says `said` once it has.
fn copy_row(
    label: &'static str,
    said: &'static str,
    this: &Entity<Workbench>,
    text: impl Fn(&App) -> Option<String> + 'static,
    cx: &App,
) -> gpui_kit::component::menu::PopupMenuItem {
    let this = this.clone();
    MenuRow::new(label)
        .icon(Icon::Copy)
        .item(cx)
        .on_click(move |_, _, cx| {
            let Some(text) = text(cx) else {
                return;
            };
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            let note = toast::success(said);
            this.update(cx, |bench, cx| bench.notify(note, cx));
        })
}

/// The menu row that hands the file to the chat in front.
fn add_to_chat(
    this: &Entity<Workbench>,
    file: Option<PathBuf>,
    cx: &App,
) -> gpui_kit::component::menu::PopupMenuItem {
    let this = this.clone();
    MenuRow::new(t!("Add to chat"))
        .icon(Icon::Message)
        .item(cx)
        .disabled(file.is_none())
        .on_click(move |_, window, cx| {
            let Some(file) = file.clone() else {
                return;
            };
            let said = t!("Added {name} to chat", name = ui::path::file_name(&file));
            this.update(cx, |bench, cx| {
                bench.add_file_to_chat(file, said.into(), window, cx)
            });
        })
}

/// Asks where to save `bytes`, offering `suggested` as the name, and writes them there.
fn save_as(this: &Entity<Workbench>, suggested: String, bytes: Vec<u8>, cx: &mut App) {
    let folder = ui::path::export_folder();
    let picked = cx.prompt_for_new_path(&folder, Some(&suggested));
    let bench = this.downgrade();
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(path))) = picked.await else {
            return;
        };
        let name = ui::path::file_name(&path);
        let written = cx
            .background_executor()
            .spawn(async move { std::fs::write(&path, bytes) })
            .await;
        cx.update(|cx| {
            let note = match written {
                Ok(()) => toast::success(t!("Saved {name}", name = name)),
                Err(error) => toast::error(t!(
                    "Could not save {name}: {error}",
                    name = name,
                    error = error
                )),
            };
            toast::show(&bench, note, cx);
        });
    })
    .detach();
}

/// The bar under a workbook's sheet: its sheets on the left, and on the right what the
/// chosen cells add up to, or how large the sheet is.
fn status_bar(this: &Entity<Workbench>, table: &Entity<TableState<Sheet>>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let shown = table.read(cx);
    let tabs = sheet::sheets(shown).map(|(names, chosen)| {
        div()
            .id("viewer-sheets")
            .flex()
            .items_center()
            .gap(SPACE_0)
            .min_w_0()
            .overflow_x_scroll()
            .children(names.iter().enumerate().map(|(ix, name)| {
                let (this, table) = (this.clone(), table.clone());
                div()
                    .id(("viewer-sheet", ix))
                    .flex_none()
                    .px(SPACE_2)
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .rounded(theme::radius_2())
                    .cursor_pointer()
                    .whitespace_nowrap()
                    .text_color(if ix == chosen {
                        t.text_primary
                    } else {
                        t.text_tertiary
                    })
                    .when(ix == chosen, |tab| tab.bg(t.surface_chosen))
                    .when(ix != chosen, |tab| {
                        tab.hover(|tab| tab.text_color(t.text_secondary))
                    })
                    .clicks(move |_, _, cx| {
                        sheet::show_sheet(&table, ix, cx);
                        this.update(cx, |bench, cx| {
                            bench.editors.update(cx, |_, cx| cx.notify())
                        });
                    })
                    .child(name.clone())
            }))
    });
    let stat = |label: String, value: String| {
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(5.))
            .text_color(t.text_tertiary)
            .child(label)
            .child(
                div()
                    .font_family(theme::mono_font())
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(crate::theme::ui_text(TEXT_2XS_H))
                    .text_color(t.text_primary)
                    .child(value),
            )
    };
    let counted = div().flex().flex_none().items_center().gap(px(14.));
    let counted = match (sheet::sums(shown), sheet::size(shown)) {
        (Some(sums), _) => counted
            .child(stat(t!("Sum").into(), sheet::tidy(sums.sum)))
            .child(stat(
                t!("Avg").into(),
                sheet::tidy(sums.sum / sums.count as f64),
            ))
            .child(stat(t!("Count").into(), sheet::tidy(sums.count as f64))),
        (None, Some((rows, columns))) => counted.text_color(t.text_tertiary).child(format!(
            "{} · {}",
            match rows {
                1 => t!("1 row").to_string(),
                rows => t!("{count} rows", count = sheet::tidy(rows as f64)).to_string(),
            },
            match columns {
                1 => t!("1 column").to_string(),
                columns => t!("{count} columns", count = columns).to_string(),
            },
        )),
        (None, None) => counted,
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(SPACE_2)
        .h(px(28.))
        .px(SPACE_2)
        .border_t(crate::theme::border())
        .border_color(t.border)
        .text_size(crate::theme::ui_text(TEXT_XS))
        .children(tabs)
        .child(div().flex_1())
        .child(counted)
        .into_any_element()
}

/// The bar over a deck: which slide is shown and what it is called, what shows the
/// speaker's notes and presents the slides, and the file's actions.
fn deck_bar(
    this: &Entity<Workbench>,
    key: &FileKey,
    viewer: &Viewer,
    slides: &Entity<Slides>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let shown = slides.read(cx);
    let place = (shown.place()).map(|(at, count)| format!("{at} / {count}"));
    let (noted, presented) = (slides.clone(), slides.clone());
    ledger_bar(&t)
        .pl(SPACE_3)
        .gap(SPACE_2H)
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .children(place),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(t.text_secondary)
                .children(shown.title()),
        )
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(2.))
                .child(
                    bar_button("viewer-notes", Icon::PanelBottom, t!("Speaker notes"))
                        .pressed(shown.shows_notes())
                        .on_click(move |_, _, cx| deck::toggle_notes(&noted, cx)),
                )
                .child(
                    bar_button("viewer-present", Icon::Run, t!("Present"))
                        .on_click(move |_, window, cx| deck::present(&presented, window, cx)),
                ),
        )
        .child(file_actions(
            deck_share(this, key, viewer, slides, cx),
            key,
            viewer,
            &t,
        ))
        .into_any_element()
}

/// What shares a deck: sending to a teammate, copying or stopping its public link, copying
/// the shown slide's text or all of it as Markdown, or adding the file to the chat in front.
fn deck_share(
    this: &Entity<Workbench>,
    key: &FileKey,
    viewer: &Viewer,
    slides: &Entity<Slides>,
    cx: &App,
) -> AnyElement {
    let (this, slides, key) = (this.clone(), slides.clone(), key.clone());
    let name = ui::path::file_name(&key.path);
    let file = openable(viewer, &key);
    let shared = viewer.share.is_some();
    let accent = Tokens::get(cx).accent;
    let tip = match shared {
        true => t!("Shared"),
        false => t!("Share"),
    };
    let trigger = bar_button("viewer-share-face", Icon::Share, tip)
        .when(shared, |button| button.tint(accent));
    ui::menu_button(
        "viewer-share",
        Anchor::TopRight,
        trigger,
        move |popup, _, cx| {
            let (shown, whole, for_team) = (slides.clone(), slides.clone(), slides.clone());
            let (team_bench, link_bench, stop_bench) = (this.clone(), this.clone(), this.clone());
            let (team_key, link_key, stop_key) = (key.clone(), key.clone(), key.clone());
            let (team_name, link_name, md_name) = (name.clone(), name.clone(), name.clone());
            let editors = this.read(cx).editors.read(cx);
            let is_shared = editors.deck_share_of(&key).is_some();
            let busy = editors.deck_share_busy(&key);
            let has_deck = for_team.read(cx).deck().is_some();

            let link_label = match busy && !is_shared {
                true => t!("Making link…"),
                false => t!("Copy public link"),
            };
            let popup = popup
                .min_w(px(232.))
                .item(
                    MenuRow::new(t!("Send to teammate"))
                        .icon(Icon::Send)
                        .item(cx)
                        .disabled(!has_deck)
                        .on_click(move |_, window, cx| {
                            let Some(deck) = for_team.read(cx).deck() else {
                                return;
                            };
                            let (key, title) = (team_key.clone(), team_name.clone());
                            team_bench.update(cx, |bench, cx| {
                                let project = bench
                                    .projects_at(&key.place)
                                    .iter()
                                    .find(|p| key.path.starts_with(&p.path))
                                    .or_else(|| bench.project())
                                    .map(|p| p.path.to_string_lossy().into_owned());
                                bench.open_send_to_teammate(
                                    SendSubject::Deck {
                                        key,
                                        title,
                                        project,
                                        deck,
                                    },
                                    window,
                                    cx,
                                );
                            });
                        }),
                )
                .item(
                    MenuRow::new(link_label)
                        .icon(Icon::Link)
                        .item(cx)
                        .disabled(busy)
                        .on_click(move |_, window, cx| {
                            let (key, title) = (link_key.clone(), link_name.clone());
                            link_bench.update(cx, |bench, cx| {
                                bench.copy_deck_public_link(&key, &title, window, cx)
                            });
                        }),
                );
            let popup = if is_shared {
                let stop_label = match busy {
                    true => t!("Stopping…"),
                    false => t!("Stop sharing"),
                };
                popup.item(
                    MenuRow::new(stop_label)
                        .icon(Icon::Unlink)
                        .item(cx)
                        .disabled(busy)
                        .on_click(move |_, window, cx| {
                            let key = stop_key.clone();
                            stop_bench.update(cx, |bench, cx| {
                                bench.stop_deck_public_link(&key, window, cx)
                            });
                        }),
                )
            } else {
                popup
            };
            popup
                .separator()
                .item(copy_row(
                    t!("Copy slide text"),
                    t!("Copied the slide's text"),
                    &this,
                    move |cx| shown.read(cx).words(),
                    cx,
                ))
                .item(copy_row(
                    t!("Copy deck as Markdown"),
                    t!("Copied the deck as Markdown"),
                    &this,
                    move |cx| whole.read(cx).markdown(&md_name),
                    cx,
                ))
                .separator()
                .item(add_to_chat(&this, file.clone(), cx))
        },
    )
    .into_any_element()
}

/// The bar over a viewer: the file's name, size and type, the picture's
/// zoom, and buttons that read it again, open it in its own app, or show it
/// in Finder.
fn bar(
    this: &Entity<Workbench>,
    key: &FileKey,
    viewer: &Viewer,
    name: String,
    cx: &App,
) -> impl IntoElement {
    let t = Tokens::get(cx).clone();
    let path = key.path.as_path();
    let about = viewer.about.as_ref();
    let zoom = |id: &'static str, label: &'static str, to: fn(f32) -> Option<f32>| {
        let (this, key) = (this.clone(), key.clone());
        div()
            .id(id)
            .px(SPACE_1H)
            .text_color(t.text_secondary)
            .hover(move |style| style.text_color(t.text_primary))
            .clicks(move |_, _, cx| this.update(cx, |bench, cx| rescale(bench, &key, to, None, cx)))
            .child(label)
    };
    let image = about.is_some_and(|about| kind_of(&about.mime) == Kind::Image);
    let reload = key.clone();
    let open = openable(viewer, key);
    let reveal = (key.place == Place::This).then(|| path.to_owned());
    let this_reload = this.clone();
    div()
        .flex()
        .items_center()
        .gap(SPACE_2H)
        .h(px(BAR_HEIGHT))
        .px(SPACE_3)
        .border_b(crate::theme::border())
        .border_color(t.border)
        .text_size(crate::theme::ui_text(TEXT_XS))
        .child(ui::icon(Icon::File, 14.).text_color(t.text_tertiary))
        .child(div().text_color(t.text_primary).child(name))
        .children(about.map(|about| {
            div()
                .text_color(t.text_tertiary)
                .child(crate::ui::numbers::bytes(about.size))
        }))
        .children(about.map(|about| div().text_color(t.text_tertiary).child(about.mime.clone())))
        .child(div().flex_1())
        .when(image, |bar| {
            bar.child(zoom("viewer-fit", t!("Fit"), |_| None))
                .child(zoom("viewer-actual", "1:1", |_| Some(1.)))
                .child(zoom("viewer-out", "−", |scale| Some(scale / ZOOM_STEP)))
                .child(zoom("viewer-in", "+", |scale| Some(scale * ZOOM_STEP)))
        })
        .child(
            ui::IconButton::new("viewer-reload", Icon::Refresh, t!("Read it again"))
                .small()
                .on_click(move |_, _, cx| {
                    let path = reload.clone();
                    this_reload.update(cx, |bench, cx| load(bench, path, cx))
                }),
        )
        .children(open.map(|open| {
            ui::IconButton::new("viewer-open", Icon::ExternalLink, t!("Open in its own app"))
                .small()
                .on_click(move |_, _, cx| cx.open_with_system(&open))
        }))
        .children(reveal.map(|reveal| {
            ui::IconButton::new(
                "viewer-reveal",
                Icon::Folder,
                crate::i18n::tr(ui::SHOW_IN_FILES),
            )
            .small()
            .on_click(move |_, _, cx| cx.reveal_path(&reveal))
        }))
}
