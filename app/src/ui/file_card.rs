//! A changed file's card head: borderless soft pill with a rotating chevron, file icon,
//! quiet directory path before a medium filename, and whatever trailing items the caller adds.

use crate::ui::Clicks;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, App, Div, FontWeight, InteractiveElement, ParentElement, Pixels, SharedString,
    Stateful, Styled, Window,
};

use crate::icons::Icon;
use crate::motion;
use crate::theme::{self, Tokens, SPACE_2, SPACE_2H, TEXT_XS_H};

const FILE_HEAD_HEIGHT: Pixels = px(36.);

/// What clicking a file head's name does: opens the file.
pub type Opens = Box<dyn Fn(&mut Window, &mut App)>;

/// The soft-pill head of the card for `path`, open or folded. A click on the name calls
/// `open_file`, and anywhere else on the head is left to the caller, which folds the card.
pub fn file_head(
    id: impl Into<SharedString>,
    path: &str,
    open: bool,
    open_file: Option<Opens>,
    cx: &App,
) -> Stateful<Div> {
    let t = Tokens::get(cx).clone();
    let id = id.into();
    let (dir, base) = match path.trim_end_matches('/').rsplit_once('/') {
        Some((dir, base)) => (Some(dir.to_owned()), base.to_owned()),
        None => (None, path.to_owned()),
    };
    let name = div()
        .id(SharedString::from(format!("{id}-name")))
        .min_w_0()
        .flex()
        .truncate()
        .text_size(theme::ui_text(TEXT_XS_H))
        .when_some(dir, |name, dir| {
            name.child(
                div()
                    .flex_none()
                    .text_color(t.text_tertiary)
                    .child(format!("{dir}/")),
            )
        })
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(base.clone()),
        )
        .when_some(open_file, |name, open_file| {
            name.hover(|name| name.underline())
                .clicks(move |_, window, cx| {
                    cx.stop_propagation();
                    open_file(window, cx);
                })
        });
    div()
        .id(id.clone())
        .h(FILE_HEAD_HEIGHT)
        .pl(SPACE_2H)
        .pr(SPACE_2)
        .flex()
        .items_center()
        .gap(SPACE_2)
        .rounded(px(7.))
        .bg(crate::see_through::lifted(t.surface_overlay, &t))
        .hover(move |head| head.bg(t.surface_raised))
        .font_family(theme::ui_font())
        .cursor_pointer()
        .child(motion::turn(
            format!("{id}:chevron"),
            motion::fold_angle(open),
            motion::DETAIL_FOLD,
            super::icon(Icon::Chevron, 12.).text_color(t.text_tertiary),
        ))
        .child(crate::file_icons::glyph(&base, 14., cx))
        .child(name)
}
