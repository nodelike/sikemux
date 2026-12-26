//! The first choice: join a team, or start with what is already on this host.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, relative, AnyElement, App, Div, Entity, FontWeight, InteractiveElement, IntoElement,
    MouseButton, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled,
};

use super::layout::{Room, LABEL_LINE};
use super::nav::{activate, go, keep_press};
use super::{Stop, Welcome};
use crate::icons::Icon;
use crate::theme::{self, Tokens};
use crate::ui::{self, Clicks};
use crate::workbench::Workbench;

pub(super) const TEAM: usize = 0;
pub(super) const LOCAL: usize = 1;

struct Choice {
    at: usize,
    icon: Icon,
    title: &'static str,
    words: &'static str,
    action: &'static str,
}

fn choices() -> [Choice; 2] {
    [
        Choice {
            at: TEAM,
            icon: Icon::Users,
            title: t!("Sign in to your team"),
            words: t!("Open the projects your team shares. No folders to set up."),
            action: t!("Sign in"),
        },
        Choice {
            at: LOCAL,
            icon: Icon::Folder,
            title: t!("Start locally on this host"),
            words: t!("Bring folders you already work in. You can join a team later."),
            action: t!("Start"),
        },
    ]
}

fn tile(
    choice: Choice,
    lit: bool,
    fade: f32,
    room: Room,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let (edge, left) = (room.fit(40., 16.), room.fit(44., 16.));
    let first = choice.at == TEAM;
    let act = {
        let this = this.clone();
        let at = choice.at;
        move |window: &mut gpui_kit::Window, cx: &mut App| {
            this.update(cx, |bench, cx| {
                go(bench, Stop::Row(at), window, cx);
                activate(bench, false, window, cx);
            })
        }
    };
    let pressed = act.clone();
    let mark = room.fit(40., 26.);
    let width = (room.pane_width() - 1.) / 2.;
    let dots = ui::grain::WallDots {
        colour: if first { t.accent } else { t.text_secondary },
        density: if first { 0.42 } else { 0.24 },
        opacity: if first { 0.6 } else { 0.4 } * fade,
        seed: if first { 311. } else { 72. },
        feather: room.fit(48., 30.),
        anchor: [0.6, 0.4, 0.5, 0.34],
        mark_right: left + mark,
        mark_bottom: edge + mark,
        label_right: width,
        label_height: room.fit(290., 190.),
        pill_width: 0.,
        pill_bottom: 0.,
        running: false,
    };
    let variant = if first {
        ui::Variant::Primary
    } else {
        ui::Variant::Outline
    };
    div()
        .id(SharedString::from(format!("welcome-start-{}", choice.at)))
        .role(Role::Button)
        .aria_label(SharedString::from(format!(
            "{}. {}",
            choice.title, choice.words
        )))
        .relative()
        .flex_1()
        .min_w_0()
        .h_full()
        .overflow_hidden()
        .flex()
        .flex_col()
        .justify_between()
        .py(px(edge))
        .pl(px(left))
        .pr(px(room.fit(36., 14.)))
        .cursor_pointer()
        .bg(t.surface_sunken)
        .on_mouse_down(MouseButton::Left, keep_press)
        .clicks(move |_, window, cx| act(window, cx))
        .child(
            ui::grain::wall_dots(dots, cx)
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
        )
        .child(ui::icon(choice.icon, mark).relative().text_color(if first {
            t.accent
        } else {
            t.text_secondary
        }))
        .child(
            div()
                .relative()
                .flex()
                .flex_col()
                .items_start()
                .child(
                    div()
                        .text_size(theme::ui_text(room.fit(30., 18.)))
                        .font_weight(FontWeight::SEMIBOLD)
                        .letter_spacing(-0.02)
                        .line_height(relative(1.2))
                        .text_color(t.text_primary)
                        .child(choice.title),
                )
                .child(
                    div()
                        .mt(px(room.fit(10., 6.)))
                        .min_h(px(
                            (room.fit(17., 13.) * LABEL_LINE * room.pick(3., 4.)).ceil()
                        ))
                        .text_size(theme::ui_text(room.fit(17., 13.)))
                        .line_height(relative(LABEL_LINE))
                        .text_color(t.text_secondary)
                        .child(choice.words),
                )
                .child(
                    div().mt(px(room.fit(22., 12.))).child(
                        ui::Button::new(
                            SharedString::from(format!("welcome-start-go-{}", choice.at)),
                            choice.action,
                            variant,
                        )
                        .when(!first, |button| {
                            button.solid(t.text_primary.opacity(0.09), t.text_primary.opacity(0.14))
                        })
                        .when(lit, |button| button.keys(Some("↩".into())))
                        .sized(
                            room.primary_height(),
                            room.fit(22., 14.),
                            room.fit(18., 13.5),
                        )
                        .on_click(move |_, window, cx| pressed(window, cx)),
                    ),
                ),
        )
        .when(lit, |tile| {
            tile.child(
                div()
                    .absolute()
                    .inset_0()
                    .border_2()
                    .border_color(t.border_selected),
            )
        })
        .into_any_element()
}

pub(super) fn start_pane(
    welcome: &Welcome,
    lit: Option<Stop>,
    keyboard: bool,
    room: Room,
    this: &Entity<Workbench>,
    cx: &App,
) -> Div {
    let t = Tokens::get(cx);
    let fade = welcome.fade.get();
    let tiles = choices().map(|choice| {
        let on = keyboard && lit == Some(Stop::Row(choice.at));
        tile(choice, on, fade, room, this, cx)
    });
    div()
        .size_full()
        .flex()
        .gap(px(1.))
        .bg(t.border)
        .children(tiles)
}
