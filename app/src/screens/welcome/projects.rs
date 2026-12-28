use std::f32::consts::FRAC_PI_2;

use gpui_kit::base::{ScrollbarMode, ScrollbarThumbStyle};
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, radians, relative, transparent_black, AnyElement, App, Context, Div, Entity,
    FontWeight, Hsla, InteractiveElement, IntoElement, MouseButton, ParentElement, Role,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Transformation,
};

use super::layout::{Room, HEAD_LINE, LABEL_LINE, NAME_SHARE};
use super::nav::{activate, go, keep_press, toggle, visible_rows};
use super::{Candidate, Stop, Welcome};
use crate::icons::Icon;
use crate::theme::{self, Tokens};
use crate::ui::{self, Clicks};
use crate::workbench::Workbench;

fn tick(on: bool, t: &Tokens) -> Div {
    let tick = div()
        .flex_none()
        .size(px(18.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.));
    match on {
        true => tick
            .bg(t.accent)
            .child(ui::icon(Icon::Check, 12.).text_color(t.on_accent)),
        false => tick
            .border(crate::theme::border())
            .border_color(t.border_strong),
    }
}

fn project_row(
    at: usize,
    candidate: &Candidate,
    lit: bool,
    room: Room,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let this = this.clone();
    let lift = t.surface_sunken.blend(t.surface_chosen);
    let hovered = t.surface_sunken.blend(t.surface_hover);
    let chats = match candidate.chats {
        0 => String::new(),
        1 => t!("1 chat").to_owned(),
        chats => t!("{count} chats", count = chats),
    };
    let right = |width: f32, text: String, ink: Hsla| {
        div()
            .flex_none()
            .w(px(width))
            .flex()
            .justify_end()
            .whitespace_nowrap()
            .text_size(theme::ui_text(room.fit(14., 12.5)))
            .text_color(ink)
            .child(text)
    };
    let columns = room.fit(30., 24.) + room.fit(86., 60.) + room.fit(84., 62.);
    let longest_name = (room.pane_width() - room.list_edge() * 2. - columns) * NAME_SHARE;
    div()
        .id(SharedString::from(format!("welcome-project-{at}")))
        .flex_none()
        .h(px(room.row_height()))
        .px(px(room.list_edge()))
        .flex()
        .items_center()
        .cursor_pointer()
        .map(|row| match lit {
            true => row.bg(lift),
            false => row.hover(move |row| row.bg(hovered)),
        })
        .on_mouse_down(MouseButton::Left, keep_press)
        .clicks(move |_, window, cx| {
            this.update(cx, |bench, cx| {
                go(bench, Stop::Row(at), window, cx);
                toggle(bench, at, cx);
            })
        })
        .child(
            div()
                .flex_none()
                .w(px(room.fit(30., 24.)))
                .child(tick(candidate.ticked, &t)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_baseline()
                .gap(px(room.fit(14., 8.)))
                .child(
                    div()
                        .flex_none()
                        .max_w(px(longest_name))
                        .truncate()
                        .text_size(theme::ui_text(room.fit(17., 13.5)))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child(candidate.name.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(theme::mono_font())
                        .text_size(theme::ui_text(room.fit(13., 11.5)))
                        .text_color(t.text_tertiary)
                        .child(candidate.shown.clone()),
                ),
        )
        .child(right(room.fit(86., 60.), chats, t.text_secondary))
        .child(right(
            room.fit(84., 62.),
            candidate.ago.clone().unwrap_or_default(),
            t.text_tertiary,
        ))
        .into_any_element()
}

fn project_list(
    welcome: &Welcome,
    lit: Option<Stop>,
    room: Room,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = Tokens::get(cx).clone();
    let visible = visible_rows(welcome);
    let mut rows: Vec<AnyElement> = visible
        .iter()
        .filter_map(|&at| {
            Some(project_row(
                at,
                welcome.rows.get(at)?,
                lit == Some(Stop::Row(at)),
                room,
                this,
                cx,
            ))
        })
        .collect();
    let note = |note: AnyElement| {
        div()
            .flex_none()
            .h(px(room.row_height()))
            .px(px(room.list_edge()))
            .flex()
            .items_center()
            .text_size(theme::ui_text(room.fit(15., 12.5)))
            .text_color(t.text_tertiary)
            .child(note)
            .into_any_element()
    };
    if welcome.looking {
        rows.push(note(ui::shimmer::shimmer(
            "welcome-projects-looking",
            t!("Reading your agents' history…"),
        )));
    } else if rows.is_empty() {
        let words = t!("Nothing here matches. Type a whole path to add it.");
        rows.push(note(words.into_any_element()));
    }
    let inset = room.list_inset();
    let overflows =
        rows.len() as f32 * room.row_height() + inset * 2. + room.list_top() + room.pinned_height()
            > room.height;
    let thumb_ink = t.border_strong;
    div()
        .relative()
        .flex_1()
        .min_h_0()
        .child(
            div()
                .id("welcome-rows")
                .track_scroll(&welcome.scroll)
                .relative()
                .size_full()
                .py(px(inset))
                .flex()
                .flex_col()
                .overflow_y_scroll()
                .children(rows),
        )
        .when(overflows, |list| {
            list.child(
                Scrollbar::vertical(&welcome.scroll)
                    .mode(ScrollbarMode::Always)
                    .styles(|styles| {
                        let thumb = |style: ScrollbarThumbStyle| {
                            style
                                .width(px(4.))
                                .inset(px(4.))
                                .radius(px(2.))
                                .bg(thumb_ink)
                        };
                        styles
                            .track(|track| track.bg(transparent_black()))
                            .thumb(thumb)
                            .thumb_hover(thumb)
                            .thumb_active(thumb)
                    }),
            )
        })
}

/// The heading of a last page, and the line under it.
pub(super) fn head(title: &'static str, words: &'static str, room: Room, t: &Tokens) -> Div {
    div()
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(room.head_gap()))
        .child(
            div()
                .text_size(theme::ui_text(room.head_size()))
                .line_height(relative(HEAD_LINE))
                .font_weight(FontWeight::SEMIBOLD)
                .letter_spacing(-0.015)
                .text_color(t.text_primary)
                .child(title),
        )
        .child(
            div()
                .text_size(theme::ui_text(room.sub_size()))
                .line_height(relative(LABEL_LINE))
                .text_color(t.text_secondary)
                .child(words),
        )
}

/// The box a last page's field is typed in.
pub(super) fn field_box(room: Room, t: &Tokens) -> Div {
    div()
        .min_w_0()
        .h(px(room.fit(48., 32.)))
        .px(px(room.fit(16., 10.)))
        .flex()
        .items_center()
        .rounded(px(room.fit(9., 6.)))
        .bg(t.surface_raised)
        .text_size(theme::ui_text(room.fit(15., 13.)))
}

/// The row pinned to the bottom of a last page.
pub(super) fn pinned(
    id: &'static str,
    stop: Stop,
    lit: Option<Stop>,
    room: Room,
    this: &Entity<Workbench>,
    t: &Tokens,
) -> Stateful<Div> {
    let this = this.clone();
    let hovered = t.surface_sunken.blend(t.surface_hover);
    div()
        .id(id)
        .role(Role::Button)
        .flex_none()
        .h(px(room.pinned_height()))
        .px(px(room.list_edge()))
        .flex()
        .items_center()
        .gap(px(room.fit(14., 9.)))
        .border_t(theme::border())
        .border_color(t.border)
        .cursor_pointer()
        .map(|row| match lit == Some(stop) {
            true => row.bg(t.surface_sunken.blend(t.surface_chosen)),
            false => row.hover(move |row| row.bg(hovered)),
        })
        .on_mouse_down(MouseButton::Left, keep_press)
        .clicks(move |_, window, cx| {
            this.update(cx, |bench, cx| {
                go(bench, stop, window, cx);
                activate(bench, false, window, cx);
            })
        })
}

fn start_new(lit: Option<Stop>, room: Room, this: &Entity<Workbench>, t: &Tokens) -> AnyElement {
    pinned("welcome-new-project", Stop::Fresh, lit, room, this, t)
        .aria_label(SharedString::from(t!("Start a new project")))
        .test_support()
        .child(ui::icon(Icon::Plus, room.fit(20., 15.)).text_color(t.accent))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_size(theme::ui_text(room.fit(17., 13.5)))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child(t!("Start a new project")),
                )
                .child(
                    div()
                        .text_size(theme::ui_text(room.fit(14., 12.)))
                        .text_color(t.text_tertiary)
                        .child(t!("Just a name. No folder needed.")),
                ),
        )
        .child(
            ui::icon(Icon::ChevronDown, room.fit(16., 13.))
                .with_transformation(Transformation::rotate(radians(-FRAC_PI_2)))
                .text_color(t.text_tertiary),
        )
        .into_any_element()
}

pub(super) fn projects_pane(
    welcome: &Welcome,
    lit: Option<Stop>,
    room: Room,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = Tokens::get(cx).clone();
    let browse = {
        let this = this.clone();
        ui::Button::new("welcome-browse", t!("Choose folder…"), ui::Variant::Outline)
            .solid(t.text_primary.opacity(0.09), t.text_primary.opacity(0.14))
            .sized(room.fit(48., 32.), room.fit(18., 10.), room.fit(16., 12.5))
            .pressed(lit == Some(Stop::Browse))
            .on_click(move |_, window, cx| {
                this.update(cx, |bench, cx| {
                    go(bench, Stop::Browse, window, cx);
                    activate(bench, false, window, cx);
                })
            })
    };
    let typing = welcome
        .path
        .as_ref()
        .is_some_and(|path| !path.read(cx).value().is_empty());
    let list = project_list(welcome, lit, room, this, cx);
    div()
        .size_full()
        .flex()
        .flex_col()
        .bg(t.surface_sunken)
        .child(
            div()
                .flex_none()
                .pt(px(room.head_top()))
                .pb(px(room.head_bottom()))
                .px(px(room.list_edge()))
                .flex()
                .flex_col()
                .gap(px(room.fit(8., 4.)))
                .on_mouse_down(MouseButton::Left, keep_press)
                .child(head(
                    t!("Import projects"),
                    t!("Folders your agents have already worked in."),
                    room,
                    &t,
                ))
                .child(
                    div()
                        .mt(px(room.fit(10., 4.)))
                        .flex()
                        .items_center()
                        .gap(px(room.fit(10., 8.)))
                        .child(
                            field_box(room, &t)
                                .flex_1()
                                .map(|field| match typing {
                                    true => field
                                        .font_family(theme::mono_font())
                                        .text_size(theme::ui_text(room.fit(15., 12.5))),
                                    false => field.font_family(theme::ui_font()),
                                })
                                .children(welcome.path.as_ref().map(|path| {
                                    div().flex_1().min_w_0().child(
                                        Input::new(path).appearance(false).bordered(false).px_0(),
                                    )
                                })),
                        )
                        .child(div().flex_none().child(browse)),
                )
                .children(welcome.error.as_ref().map(|error| {
                    div()
                        .text_size(theme::ui_text(room.fit(14., 12.)))
                        .line_height(relative(1.3))
                        .text_color(t.warn)
                        .child(error.clone())
                })),
        )
        .child(list)
        .child(start_new(lit, room, this, &t))
}
