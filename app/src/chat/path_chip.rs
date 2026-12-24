//! A file the chat's prose names, drawn as one chip so it moves to the next line whole: its
//! icon, its folder dimmed where there is room, and its name.

use std::rc::Rc;

use gpui_kit::{
    div, px, App, Font, InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels,
    SharedString, StatefulInteractiveElement, Styled,
};
use gpui_transcript::{Chip, FileKind, FilePress, OnFile};

use crate::icons::Icon;
use crate::theme::{self, Tokens};
use crate::ui;

/// The chip's sizes beside the reply text it sits in, which is 14.5.
const TEXT_EMS: f32 = 12. / 14.5;
const HEIGHT_EMS: f32 = 21. / 14.5;
const ICON_EMS: f32 = 12. / 14.5;
/// Left edge to icon, icon to words, and words to right edge, with the border either side.
const FRAME: f32 = 5. + 5. + 7. + 2.;
/// Past this the folder is dropped and the name stands alone.
const WIDEST_WITH_FOLDER: f32 = 340.;
const WIDEST: f32 = 420.;

/// The folder a written name sits in, with its closing slash, and the name itself.
fn folder_and_name(written: &str) -> (&str, &str) {
    match written.trim_end_matches('/').rfind('/') {
        Some(at) => written.split_at(at + 1),
        None => ("", written),
    }
}

fn width_of(text: &str, size: Pixels, font: &Font, cx: &App) -> Pixels {
    let system = cx.text_system();
    let id = system.resolve_font(font);
    let narrow = system.ch_advance(id, size).unwrap_or(size * 0.6);
    text.chars()
        .map(|ch| {
            system
                .advance(id, size, ch)
                .map_or(narrow, |size| size.width)
        })
        .sum()
}

pub(super) fn chip(
    written: &str,
    kind: FileKind,
    text_size: Pixels,
    on_file: OnFile,
    cx: &App,
) -> Chip {
    let font = theme::mono();
    let size = text_size * TEXT_EMS;
    let icon = text_size * ICON_EMS;
    let frame = icon + px(FRAME);
    let (folder, name) = folder_and_name(written);
    let whole = width_of(written, size, &font, cx) + frame;
    let folder = (whole <= px(WIDEST_WITH_FOLDER)).then(|| SharedString::from(folder.to_owned()));
    let width = match folder {
        Some(_) => whole,
        None => (width_of(name, size, &font, cx) + frame).min(px(WIDEST)),
    };
    let (path, name) = (
        SharedString::from(written.to_owned()),
        SharedString::from(name.to_owned()),
    );
    Chip {
        written: path.clone(),
        width: width.ceil() + px(1.),
        draw: Rc::new(move |_, cx| {
            let t = Tokens::get(cx);
            let (ground, edge, hover) = (t.surface_raised, t.border_strong, t.surface_hover);
            let (ink, quiet) = (t.text_primary, t.text_tertiary);
            let glyph = match kind {
                FileKind::Folder => ui::icon(Icon::Folder, f32::from(icon))
                    .flex_none()
                    .text_color(quiet)
                    .into_any_element(),
                FileKind::File => crate::file_icons::glyph(&name, f32::from(icon), cx),
            };
            let (open, menu) = (on_file.clone(), on_file.clone());
            let (opened, asked) = (path.clone(), path.clone());
            let face = div()
                .id(SharedString::from(format!("path:{path}")))
                .w_full()
                .h(text_size * HEIGHT_EMS)
                .min_w_0()
                .pl(px(5.))
                .pr(px(7.))
                .flex()
                .items_center()
                .gap(px(5.))
                .overflow_hidden()
                .rounded(theme::radius_2())
                .bg(ground)
                .border(theme::border())
                .border_color(edge)
                .font(font.clone())
                .text_size(size)
                .text_color(ink)
                .whitespace_nowrap()
                .cursor_pointer()
                .hover(move |chip| chip.bg(crate::see_through::over_tier(hover, ground)))
                .tooltip(ui::tooltip(path.clone()))
                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                    cx.stop_propagation();
                    let press = match event.click_count > 1 {
                        true => FilePress::OpenTwice,
                        false => FilePress::Open,
                    };
                    open(&opened, kind, press, window, cx);
                })
                .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                    cx.stop_propagation();
                    menu(&asked, kind, FilePress::Menu(event.position), window, cx);
                })
                .child(glyph)
                .children(folder.clone().map(|folder| {
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .mr(px(-5.))
                        .text_color(quiet)
                        .child(folder)
                }))
                .child(div().min_w_0().truncate().child(name.clone()));
            div()
                .size_full()
                .flex()
                .items_center()
                .child(face)
                .into_any_element()
        }),
    }
}
