//! Freeze all, the brake at the end of the Swarm page's spend line. It is held for half a
//! second, so a stray click never stops everyone.

use std::time::Duration;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, relative, Animation, AnimationExt, AnyElement, Context, FontWeight,
    InteractiveElement, IntoElement, MouseButton, ParentElement, StatefulInteractiveElement,
    Styled,
};

use crate::icons::Icon;
use crate::theme::{self, radius_2, Tokens, SPACE_1H, SPACE_2H, TEXT_XS};
use crate::toast;
use crate::ui;
use crate::workbench::actions;
use crate::workbench::Workbench;

/// How long Freeze all is held before it freezes.
const HOLD: Duration = Duration::from_millis(560);

/// Freeze all: pressed and held, it fills, and freezes once it is full.
pub fn freeze(bench: &Workbench, t: &Tokens, cx: &mut Context<Workbench>) -> AnyElement {
    let held = bench.swarm.hold;
    let tip = match crate::keymap::hint(actions::ToggleFreeze::ID, cx) {
        Some(keys) => t!(
            "Hold to stop every agent on every host · {keys}",
            keys = keys
        ),
        None => t!("Hold to stop every agent on every host").to_owned(),
    };
    div()
        .id("swarm-freeze")
        .role(gpui::Role::Button)
        .aria_label(t!("Freeze all"))
        .test_support()
        .relative()
        .flex_none()
        .h(px(24.))
        .px(SPACE_2H)
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .rounded(radius_2())
        .overflow_hidden()
        .cursor_pointer()
        .border(theme::border())
        .border_color(t.border)
        .text_color(t.text_secondary)
        .hover(|chip| chip.bg(t.surface_hover))
        .when(held.is_none(), |chip| chip.tooltip(ui::tooltip(tip)))
        .children(held.map(|press| {
            div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .bg(t.accent.opacity(0.32))
                .with_animation(
                    ("swarm-freeze-fill", press as usize),
                    Animation::new(HOLD),
                    |fill, held| fill.w(relative(held)),
                )
        }))
        .child(ui::icon(Icon::Snowflake, 12.))
        .child(ui::text(t!("Freeze all"), TEXT_XS, FontWeight::MEDIUM))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|bench, _, _, cx| bench.hold_freeze(cx)),
        )
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|bench, _, _, cx| bench.let_go_of_freeze(true, cx)),
        )
        .on_hover(cx.listener(|bench, over: &bool, _, cx| {
            if !over {
                bench.let_go_of_freeze(false, cx);
            }
        }))
        .into_any_element()
}

impl Workbench {
    /// Starts the hold on Freeze all: it freezes when the hold lasts, and not if it is let go.
    fn hold_freeze(&mut self, cx: &mut Context<Self>) {
        self.swarm.holds += 1;
        let press = self.swarm.holds;
        self.swarm.hold = Some(press);
        self.parts.redraw_stage(cx);
        cx.spawn(async move |bench, cx| {
            cx.background_executor().timer(HOLD).await;
            let _ = bench.update(cx, |bench, cx| {
                if bench.swarm.hold == Some(press) {
                    bench.swarm.hold = None;
                    bench.freeze_all(cx);
                }
            });
        })
        .detach();
    }

    /// Ends a hold that has not frozen yet; one let go by a click says how to freeze.
    fn let_go_of_freeze(&mut self, clicked: bool, cx: &mut Context<Self>) {
        if self.swarm.hold.take().is_none() {
            return;
        }
        self.parts.redraw_stage(cx);
        if clicked {
            self.notify(
                toast::info(t!("Hold Freeze all for half a second to freeze")),
                cx,
            );
        }
    }
}
