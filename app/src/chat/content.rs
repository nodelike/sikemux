//! What an agent put in its reply besides text, as its protocol gave it: a picture, or a
//! link to a file or page.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use crate::ui::Clicks;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, InteractiveElement, IntoElement, MouseButton, ParentElement,
    SharedString, Styled, WeakEntity,
};
use gpui_transcript::FilePress;
use sikemux_view::chat::{media_reply_quote, ContentBlock, REPLY_URI};
use tokio::sync::mpsc::UnboundedSender;

use super::{link, Drawn, Looks};
use crate::core::Ask;
use crate::icons::Icon;
use crate::picture::{self, MediaReply, Picture, Remote};
use crate::theme::{SPACE_2, TEXT_2XS, TEXT_XS_H};
use crate::ui;
use crate::workbench::Workbench;

const WIDTH: f32 = 620.;
const HEIGHT: f32 = 440.;

/// A picture a reply's markdown shows: a file on this host, or a page's picture the core
/// fetches.
fn shown(
    src: &str,
    files: &Rc<RefCell<super::files::Files>>,
    asks: &UnboundedSender<Ask>,
) -> Picture {
    let local = {
        let files = files.borrow();
        link::local_path_in(src, files.cwd(), files.home())
    };
    match local {
        Some(path) => Picture::File(path),
        None => Picture::Remote(Remote::new(src.to_owned(), asks.clone())),
    }
}

/// A picture a reply's markdown shows, filling its place in the reply, which opens over the
/// window when clicked.
pub fn image(
    src: &str,
    files: &Rc<RefCell<super::files::Files>>,
    bench: &WeakEntity<Workbench>,
    asks: &UnboundedSender<Ask>,
    reply: Option<MediaReply>,
    cx: &mut App,
) -> AnyElement {
    picture::tile(
        SharedString::from(format!("image:{src}")),
        shown(src, files, asks),
        bench.clone(),
        reply,
        cx,
    )
}

/// Resolves `src` to a local file path when it points to a file on this host.
pub(super) fn resolved_local_path(
    src: &str,
    files: &Rc<RefCell<super::files::Files>>,
) -> Option<std::path::PathBuf> {
    let files = files.borrow();
    link::local_path_in(src, files.cwd(), files.home())
}

/// Builds a concise, human-readable label for an inline image from its alt text/caption or
/// filename/host fallback.
pub(super) fn image_label(caption: &str, src: &str) -> String {
    let caption = caption.trim();
    if !caption.is_empty() {
        let lower = caption.to_ascii_lowercase();
        if lower.starts_with("image:") || lower.starts_with("screenshot:") {
            return caption.to_owned();
        }
        return format!("Image: {caption}");
    }
    let clean = src.split(['?', '#']).next().unwrap_or(src).trim();
    let filename = clean
        .rsplit(['/', '\\'])
        .next()
        .map(str::trim)
        .filter(|name| !name.is_empty() && *name != "." && *name != "..");
    if let Some(filename) = filename {
        return format!("Image: {filename}");
    }
    if let Some(host) = url::Url::parse(src)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
    {
        return format!("Image: {}", host.trim_start_matches("www."));
    }
    "Inline image".to_owned()
}

/// Formats the reply context text for an inline markdown image.
pub(super) fn markdown_image_quote(
    pic: &gpui_transcript::Picture,
    src: &str,
    local: Option<&Path>,
) -> String {
    let label = image_label(&pic.alt, src);
    let source = local.map_or_else(
        || src.to_owned(),
        |path| path.to_string_lossy().into_owned(),
    );
    let mut details: Vec<(&str, &str)> = Vec::new();
    let alt = pic.alt.trim();
    if !alt.is_empty() {
        details.push(("Caption", alt));
    }
    details.push(("Source", &source));
    if let Some(link) = pic.link.as_deref().map(str::trim).filter(|l| !l.is_empty()) {
        details.push(("Link", link));
    }
    media_reply_quote(&label, &details)
}

/// Formats the reply context text for a diagram or math fence (`mermaid`, `dbml`, `math`).
pub(super) fn fence_reply_quote(lang: &str, code: &str) -> String {
    let trimmed = code.trim();
    let label = if lang.eq_ignore_ascii_case("mermaid") {
        "Mermaid diagram".to_owned()
    } else if lang.eq_ignore_ascii_case("dbml") {
        "DBML schema".to_owned()
    } else if lang.eq_ignore_ascii_case(sikemux_markdown::MATH) {
        let first = trimmed.lines().next().map(str::trim).unwrap_or_default();
        if first.is_empty() {
            "Math formula".to_owned()
        } else {
            format!("Math: {first}")
        }
    } else {
        format!("{lang} diagram")
    };
    let mut out = media_reply_quote(&label, &[("Language", lang)]);
    if !trimmed.is_empty() {
        out.push('\n');
        out.push_str(trimmed);
    }
    out
}

/// Whether `uri` is already quoted as a reply token in `looks.agent`'s draft.
pub(super) fn reply_chosen(uri: &str, looks: &Looks, cx: &App) -> bool {
    looks.bench.upgrade().is_some_and(|bench| {
        bench
            .read(cx)
            .composing(&looks.agent)
            .is_some_and(|composing| {
                composing
                    .draft
                    .read(cx)
                    .tokens()
                    .iter()
                    .any(|span| span.token().id().as_ref() == uri)
            })
    })
}

/// Builds a `MediaReply` callback that toggles the reply pill for `(message, part, quote)` in
/// the composer draft and notifies the transcript reader so the chosen tint updates immediately.
pub(super) fn media_reply(
    message: &str,
    part: String,
    quote: String,
    looks: &Looks,
    cx: &App,
) -> MediaReply {
    let uri = format!("{REPLY_URI}{message}#{part}");
    let chosen = reply_chosen(&uri, looks, cx);
    let (bench, agent, reader, message) = (
        looks.bench.clone(),
        looks.agent.clone(),
        looks.reader.clone(),
        message.to_owned(),
    );
    MediaReply {
        id: SharedString::from(format!("reply:{message}:{part}")),
        chosen,
        on_click: Rc::new(move |window, cx| {
            bench
                .update(cx, |bench, cx| {
                    bench.reply_to(
                        &agent,
                        &message,
                        super::draft::Quoted::Part(&part),
                        &quote,
                        window,
                        cx,
                    )
                })
                .ok();
            reader.update(cx, |_, cx| cx.notify());
        }),
    }
}

fn mime_short(mime: &str) -> String {
    mime.split('/')
        .nth(1)
        .and_then(|sub| sub.split('+').next())
        .filter(|sub| !sub.is_empty())
        .map_or_else(|| "image".to_owned(), |sub| sub.to_ascii_uppercase())
}

fn content_image_quote(content: &ContentBlock, part_id: &str, local: Option<&Path>) -> String {
    match content {
        ContentBlock::Image { mime_type, uri, .. } => {
            let source = local
                .map(|path| path.to_string_lossy().into_owned())
                .or_else(|| uri.as_deref().and_then(filled).map(str::to_owned));
            let label = match source.as_deref() {
                Some(src) => image_label("", src),
                None => format!("Inline image ({})", mime_short(mime_type)),
            };
            let mut details: Vec<(&str, &str)> = Vec::new();
            if let Some(src) = source.as_deref() {
                details.push(("Source", src));
            }
            if !mime_type.trim().is_empty() {
                details.push(("MIME", mime_type));
            }
            details.push(("Part", part_id));
            media_reply_quote(&label, &details)
        }
        ContentBlock::ResourceLink {
            uri,
            name,
            title,
            mime_type,
            ..
        } => {
            let caption = title
                .as_deref()
                .and_then(filled)
                .or_else(|| filled(name))
                .unwrap_or_default();
            let source =
                local.map_or_else(|| uri.clone(), |path| path.to_string_lossy().into_owned());
            let label = image_label(caption, &source);
            let mut details = vec![("Source", source.as_str())];
            if let Some(mime) = mime_type.as_deref().and_then(filled) {
                details.push(("MIME", mime));
            }
            details.push(("Part", part_id));
            media_reply_quote(&label, &details)
        }
        _ => media_reply_quote("Inline image", &[("Part", part_id)]),
    }
}

/// The own size of a picture a reply's markdown shows, while it is known.
pub fn natural(
    src: &str,
    files: &Rc<RefCell<super::files::Files>>,
    asks: &UnboundedSender<Ask>,
    cx: &mut App,
) -> Option<gpui_kit::Size<gpui_kit::Pixels>> {
    shown(src, files, asks).natural(cx)
}

fn filled(text: &str) -> Option<&str> {
    Some(text).filter(|text| !text.is_empty())
}

pub fn content(
    message: &str,
    part_id: &str,
    id: SharedString,
    content: &ContentBlock,
    looks: &Drawn,
    cx: &mut App,
) -> AnyElement {
    let (uri, label) = match content {
        ContentBlock::Image { uri, .. } => (uri.as_deref().and_then(filled), None),
        ContentBlock::ResourceLink {
            uri, name, title, ..
        } => (
            filled(uri),
            title.as_deref().and_then(filled).or(filled(name)),
        ),
        _ => (None, None),
    };
    let cached = looks.pictures.borrow_mut().get(&id);
    let picture = match cached {
        Some(picture) => picture,
        None => match content {
            ContentBlock::Image {
                mime_type, data, ..
            } => match (filled(mime_type), data.as_deref().and_then(filled)) {
                (Some(mime), Some(data)) => {
                    if looks.pictures.borrow_mut().start_loading(id.clone()) {
                        let (mime, data) = (mime.to_owned(), data.to_owned());
                        let pictures = Rc::downgrade(&looks.pictures);
                        let reader = looks.reader.downgrade();
                        let key = id.clone();
                        cx.spawn(async move |cx| {
                            let decoded = cx
                                .background_executor()
                                .spawn(async move { Picture::sent(&mime, &data) })
                                .await;
                            if let Some(pictures) = pictures.upgrade() {
                                pictures.borrow_mut().insert(key, decoded);
                            }
                            let _ = reader.update(cx, |_, cx| cx.notify());
                        })
                        .detach();
                    }
                    return div()
                        .py(SPACE_2)
                        .w(px(WIDTH))
                        .h(px(120.))
                        .into_any_element();
                }
                _ => {
                    looks.pictures.borrow_mut().insert(id.clone(), None);
                    None
                }
            },
            _ => {
                let picture = uri
                    .and_then(link::local_path)
                    .filter(|path| super::attach::is_image(path))
                    .map(Picture::File);
                looks
                    .pictures
                    .borrow_mut()
                    .insert(id.clone(), picture.clone());
                picture
            }
        },
    };
    if let Some(picture) = picture {
        let local = match &picture {
            Picture::File(path) => Some(path.as_path()),
            _ => None,
        };
        let quote = content_image_quote(content, part_id, local);
        let reply = media_reply(
            message,
            format!("media:{part_id}:content"),
            quote,
            looks.looks,
            cx,
        );
        return div()
            .py(SPACE_2)
            .child(picture::thumb(
                id,
                picture,
                px(WIDTH),
                px(HEIGHT),
                looks.bench.clone(),
                looks.quiet,
                Some(reply),
                cx,
            ))
            .into_any_element();
    }
    if !matches!(
        content,
        ContentBlock::Image { .. } | ContentBlock::ResourceLink { .. }
    ) {
        let shown = match content {
            ContentBlock::Other { block } => serde_json::to_string_pretty(block),
            block => {
                serde_json::to_value(block).and_then(|value| serde_json::to_string_pretty(&value))
            }
        };
        return ui::mono(shown.unwrap_or_default(), TEXT_2XS, cx)
            .text_color(looks.quiet)
            .whitespace_normal()
            .into_any_element();
    }
    let (uri, ink) = (uri.map(str::to_owned), looks.ink);
    let (bench, agent) = (looks.bench.clone(), looks.agent.clone());
    let label = label
        .or(uri.as_deref())
        .unwrap_or(t!("Resource"))
        .to_owned();
    let file = uri
        .as_deref()
        .is_some_and(|uri| super::files::Files::kind_of(&looks.files, uri, cx).is_some());
    let pressed = looks.file_pressed();
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(7.))
        .min_w_0()
        .text_size(crate::theme::ui_text(TEXT_XS_H))
        .text_color(if file { looks.accent } else { looks.quiet })
        .when_some(uri.clone().filter(|_| file), |row, uri| {
            let menu = (uri.clone(), pressed.clone());
            row.cursor_pointer()
                .clicks(move |event, window, cx| {
                    let press = if event.click_count() > 1 {
                        FilePress::OpenTwice
                    } else {
                        FilePress::Open
                    };
                    pressed(&uri, press, window, cx)
                })
                .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                    (menu.1)(&menu.0, FilePress::Menu(event.position), window, cx)
                })
        })
        .when_some(uri.filter(|_| !file), |row, uri| {
            row.cursor_pointer()
                .hover(move |row| row.text_color(ink))
                .clicks(move |_, window, cx| link::open(&uri, &agent, &bench, window, cx))
        })
        .child(ui::icon(Icon::File, 13.).text_color(looks.quiet))
        .child(div().min_w_0().truncate().child(label))
        .into_any_element()
}
