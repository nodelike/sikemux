//! The last page when there is nothing to import, or a new project was asked for: its name, with a
//! folder or code for the few that start with one.

use gpui_kit::component::input::Input;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, relative, Context, Div, Entity, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Role, SharedString, StatefulInteractiveElement, Styled,
};

use super::layout::{Room, LABEL_LINE};
use super::nav::{activate, go, keep_press};
use super::projects::{field_box, head, pinned};
use super::{Stop, Welcome};
use crate::icons::Icon;
use crate::new_project::{chevron, choices, Making};
use crate::theme::{self, Tokens};
use crate::ui::{self, Clicks};
use crate::workbench::Workbench;

/// What a project is called when it is started without a name.
pub(super) fn unnamed() -> String {
    t!("My first project").to_owned()
}

fn to_list(lit: Option<Stop>, room: Room, this: &Entity<Workbench>, t: &Tokens) -> Div {
    let this = this.clone();
    let ink = t.text_primary;
    div().flex().pb(px(room.fit(16., 6.))).child(
        div()
            .id("welcome-import")
            .role(Role::Button)
            .aria_label(SharedString::from(t!("Import projects")))
            .flex()
            .gap(px(room.fit(9., 6.)))
            .cursor_pointer()
            .text_size(theme::ui_text(room.fit(15., 12.5)))
            .text_color(match lit == Some(Stop::List) {
                true => t.text_primary,
                false => t.text_secondary,
            })
            .hover(move |link| link.text_color(ink))
            .clicks(move |_, window, cx| {
                this.update(cx, |bench, cx| {
                    go(bench, Stop::List, window, cx);
                    activate(bench, false, window, cx);
                })
            })
            .child("‹")
            .child(t!("Import projects")),
    )
}

fn attach(
    making: &Making,
    lit: Option<Stop>,
    room: Room,
    this: &Entity<Workbench>,
    t: &Tokens,
) -> impl IntoElement {
    let said =
        (making.attached().filter(|_| !making.open)).unwrap_or_else(|| t!("Optional").to_owned());
    pinned("welcome-attach", Stop::Attach, lit, room, this, t)
        .aria_label(SharedString::from(t!("Attach a folder or code")))
        .test_support()
        .aria_expanded(making.open)
        .child(ui::icon(Icon::FolderPlus, room.fit(20., 15.)).text_color(t.text_secondary))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(theme::ui_text(room.fit(16., 13.)))
                .text_color(t.text_secondary)
                .child(t!("Attach a folder or code")),
        )
        .child(
            div()
                .flex_none()
                .text_size(theme::ui_text(room.fit(14., 12.)))
                .text_color(t.text_tertiary)
                .child(said),
        )
        .child(chevron(making.open, room.fit(16., 13.)).text_color(t.text_tertiary))
}

pub(super) fn naming_pane(
    welcome: &Welcome,
    lit: Option<Stop>,
    room: Room,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = Tokens::get(cx).clone();
    let pane = div().size_full().bg(t.surface_sunken);
    let Some(making) = welcome.making.as_ref() else {
        return pane;
    };
    let listed = !welcome.rows.is_empty();
    let title = match listed {
        true => t!("Start a new project"),
        false => t!("Start your first project"),
    };
    let edge = px(room.list_edge());
    let opened = making.open.then(|| {
        choices(making, room.fit(1.24, 1.), cx)
            .flex_none()
            .px(edge)
            .pt(px(room.fit(12., 6.)))
            .pb(px(room.fit(32., 14.)))
            .on_mouse_down(MouseButton::Left, keep_press)
    });
    pane.child(
        div()
            .id("welcome-naming")
            .track_scroll(&welcome.scroll)
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .pt(px(room.head_top()))
                    .px(edge)
                    .flex()
                    .flex_col()
                    .on_mouse_down(MouseButton::Left, keep_press)
                    .when(listed, |top| top.child(to_list(lit, room, this, &t)))
                    .child(head(
                        title,
                        t!("A project keeps its chats, tasks and files together."),
                        room,
                        &t,
                    ))
                    .child(
                        field_box(room, &t).mt(px(room.fit(18., 8.))).child(
                            div().flex_1().min_w_0().child(
                                Input::new(&making.name)
                                    .appearance(false)
                                    .bordered(false)
                                    .px_0(),
                            ),
                        ),
                    )
                    .child(
                        div()
                            .mt(px(room.fit(10., 6.)))
                            .text_size(theme::ui_text(room.fit(14., 12.)))
                            .line_height(relative(LABEL_LINE))
                            .text_color(t.text_tertiary)
                            .when(!making.typed(cx).is_empty(), Styled::invisible)
                            .child(t!("Leave it empty to start in “{name}”.", name = unnamed())),
                    ),
            )
            .child(div().flex_1().min_h(px(room.fit(24., 12.))))
            .child(attach(making, lit, room, this, &t))
            .children(opened),
    )
}
