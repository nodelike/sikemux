//! Files that are not text, shown for what they are: a picture to zoom, a document
//! in macOS's own viewer, and anything else as the first of its bytes. A bar over
//! each names the file and opens or reveals it. Another host's pictures and documents
//! are shown from a read-only copy brought over to this disk.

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
    canvas, div, img, point, px, size, uniform_list, AnyElement, App, AsyncApp, Bounds, Context,
    Entity, Focusable, FontWeight, ImgResourceLoader, InteractiveElement, IntoElement, ObjectFit,
    ParentElement, Pixels, Point, RenderOnce, Resource, SharedString, Size,
    StatefulInteractiveElement, Styled, StyledImage, Task, WeakEntity, Window,
};

use super::sheet::{self, Sheet};
use super::{copies, Editors, FileKey};
use crate::core::Target;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::theme::{
    self, Tokens, SPACE_0, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3, SPACE_4, TEXT_SM, TEXT_XS,
};
use crate::ui;
use crate::workbench::Workbench;
use sikemux_calls::call;
use sikemux_git::files::FileBytesParams;
use sikemux_git::files::FilePreviewParams;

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
    /// Whether a workbook is shown in macOS's viewer rather than as a table.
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
        #[cfg(target_os = "macos")]
        if (self.document.as_ref().and_then(Option::as_ref))
            .is_some_and(|(_, _, focus)| focus.contains_focused(window, cx))
        {
            return true;
        }
        false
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
fn clamp_pan(pan: Point<Pixels>, shown: Size<Pixels>, room: Size<Pixels>) -> Point<Pixels> {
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
        let shown_here = matches!(kind, Kind::Image | Kind::Document | Kind::Sheet);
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
            cx.notify();
        });
    })
    .detach();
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
                if viewer.sheet.is_none() {
                    viewer.quick_look = false;
                }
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

/// Shows the workbook's sheet tabs once it is read, or macOS's viewer when it cannot be.
async fn read_workbook(
    editors: WeakEntity<Editors>,
    key: FileKey,
    opened: Task<Result<(), String>>,
    cx: &mut AsyncApp,
) {
    let read = opened.await;
    let _ = editors.update(cx, |editors, cx| match read {
        Ok(()) => cx.notify(),
        Err(_) => {
            if let Some(viewer) = editors.viewers.get_mut(&key) {
                viewer.sheet = None;
            }
            show_quick_look(editors, &key, true, cx);
        }
    });
}

/// Shows the workbook in macOS's viewer, or back as a table.
fn show_quick_look(editors: &mut Editors, key: &FileKey, shown: bool, cx: &mut Context<Editors>) {
    let Some(viewer) = editors.viewers.get_mut(key) else {
        return;
    };
    viewer.quick_look = shown;
    #[cfg(target_os = "macos")]
    let opened = viewer.document.is_some();
    #[cfg(not(target_os = "macos"))]
    let opened = true;
    if shown && !opened {
        show_document(editors, key.clone(), cx);
    }
    cx.notify();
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
        (None, Some(Kind::Sheet)) => match &viewer.sheet {
            _ if viewer.quick_look => document(viewer, key, &t),
            Some(table) => sheet::view(table),
            None => message(t!("Opening…").into(), &t),
        },
        (None, Some(Kind::Elsewhere)) => card(viewer, key, &t),
        (None, Some(Kind::Bytes)) => bytes(viewer.bytes.clone().unwrap_or_default(), &t),
    };
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(bar(this, key, viewer, cx))
        .children(
            (kind == Some(Kind::Sheet) && viewer.failed.is_none())
                .then(|| sheets_bar(this, key, viewer, cx))
                .flatten(),
        )
        .child(div().flex_1().min_h_0().flex().flex_col().child(body))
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

/// The bar under a workbook's: its sheets on the left, and whether it is shown as a table or
/// in macOS's viewer on the right.
fn sheets_bar(
    this: &Entity<Workbench>,
    key: &FileKey,
    viewer: &Viewer,
    cx: &App,
) -> Option<AnyElement> {
    let t = Tokens::get(cx).clone();
    let tab = |id: (&'static str, usize), chosen: bool| {
        div()
            .id(id)
            .flex_none()
            .px(SPACE_2)
            .h(px(20.))
            .flex()
            .items_center()
            .rounded(theme::radius_2())
            .cursor_pointer()
            .whitespace_nowrap()
            .text_color(if chosen {
                t.text_primary
            } else {
                t.text_tertiary
            })
            .when(chosen, |tab| tab.bg(t.surface_chosen))
    };
    let sheets = (viewer.sheet.as_ref())
        .filter(|_| !viewer.quick_look)
        .and_then(|table| {
            let (names, shown) = sheet::sheets(table.read(cx))?;
            Some((table.clone(), names.to_vec(), shown))
        });
    let tabs = sheets.map(|(table, names, shown)| {
        div()
            .id("viewer-sheets")
            .flex()
            .items_center()
            .gap(SPACE_0)
            .min_w_0()
            .overflow_x_scroll()
            .children(names.into_iter().enumerate().map(|(ix, name)| {
                let table = table.clone();
                tab(("viewer-sheet", ix), ix == shown)
                    .clicks({
                        let this = this.clone();
                        move |_, _, cx| {
                            sheet::show_sheet(&table, ix, cx);
                            this.update(cx, |bench, cx| {
                                bench.editors.update(cx, |_, cx| cx.notify())
                            });
                        }
                    })
                    .child(name)
            }))
    });
    #[cfg(target_os = "macos")]
    let toggle = viewer.sheet.is_some().then(|| {
        let look = |id: &'static str, label: &'static str, quick_look: bool| {
            let (this, key) = (this.clone(), key.clone());
            tab((id, 0), viewer.quick_look == quick_look)
                .clicks(move |_, _, cx| {
                    this.update(cx, |bench, cx| {
                        bench.editors.update(cx, |editors, cx| {
                            show_quick_look(editors, &key, quick_look, cx)
                        })
                    })
                })
                .child(label)
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(SPACE_0)
            .child(look("viewer-table", t!("Table"), false))
            .child(look("viewer-quick-look", t!("Quick Look"), true))
    });
    #[cfg(not(target_os = "macos"))]
    let toggle: Option<gpui_kit::Div> = {
        let _ = key;
        None
    };
    if tabs.is_none() && toggle.is_none() {
        return None;
    }
    Some(
        div()
            .flex()
            .items_center()
            .gap(SPACE_2)
            .h(px(28.))
            .px(SPACE_2)
            .border_b(crate::theme::border())
            .border_color(t.border)
            .text_size(crate::theme::ui_text(TEXT_XS))
            .children(tabs)
            .child(div().flex_1())
            .children(toggle)
            .into_any_element(),
    )
}

/// The bar over a viewer: the file's name, size and type, the picture's
/// zoom, and buttons that read it again, open it in its own app, or show it
/// in Finder.
fn bar(this: &Entity<Workbench>, key: &FileKey, viewer: &Viewer, cx: &App) -> impl IntoElement {
    let t = Tokens::get(cx).clone();
    let path = key.path.as_path();
    let name = crate::ui::path::file_name(path);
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
        .h(px(32.))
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
