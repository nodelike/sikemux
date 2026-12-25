//! A custom command run in a terminal floating over the window. Closing it ends the command,
//! once the person says so while that still runs.

use gpui_kit::{
    actions, div, hsla, px, AnyElement, App, Context, InteractiveElement, IntoElement, KeyBinding,
    MouseButton, ParentElement, SharedString, Styled,
};
use sikemux_calls::call;
use sikemux_calls::session::SessionParams;
use sikemux_wire::protocol::SessionId;

use crate::core::{Ask, Target, TerminalAsk};
use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_1H, SPACE_2, SPACE_3, SPACE_4, TEXT_SM};
use crate::ui;
use crate::workbench::Workbench;

actions!(command_popup, [ClosePopup]);

const CONTEXT: &str = "CommandPopup";

pub fn install(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", ClosePopup, Some(CONTEXT))]);
}

pub struct Popup {
    title: SharedString,
    session: SessionId,
    /// Whether it asks to stop the command, which still runs.
    asking: bool,
    /// The popup this one opened over, which closing it brings back.
    under: Option<Box<Popup>>,
}

impl Workbench {
    pub fn show_command_popup(
        &mut self,
        title: impl Into<SharedString>,
        session: SessionId,
        cx: &mut Context<Self>,
    ) {
        let under = self.overlays.command_popup.take().map(Box::new);
        self.overlays.command_popup = Some(Popup {
            title: title.into(),
            session,
            asking: false,
            under,
        });
        self.redraw_command_popup(cx);
    }

    /// Closes the popup, asking first while its command still runs.
    pub fn close_command_popup(&mut self, cx: &mut Context<Self>) {
        let Some(popup) = (self.overlays.command_popup.as_ref()).filter(|popup| !popup.asking)
        else {
            return;
        };
        let session = popup.session;
        let idle = Target::here(&self.asks)
            .request_typed::<call::TerminalIdle>(SessionParams { id: session });
        cx.spawn(async move |bench, cx| {
            let idle = idle.await.unwrap_or(false);
            let _ = bench.update(cx, |bench, cx| {
                let Some(popup) = (bench.overlays.command_popup.as_mut())
                    .filter(|popup| popup.session == session)
                else {
                    return;
                };
                if idle {
                    return bench.stop_command_popup(cx);
                }
                popup.asking = true;
                bench.redraw_command_popup(cx);
            });
        })
        .detach();
    }

    fn stop_command_popup(&mut self, cx: &mut Context<Self>) {
        if let Some(popup) = self.overlays.command_popup.take() {
            let _ = self
                .asks
                .send(Ask::Terminal(popup.session, TerminalAsk::Kill));
            self.overlays.command_popup = popup.under.map(|under| *under);
            self.redraw_command_popup(cx);
        }
    }

    fn keep_command_popup(&mut self, cx: &mut Context<Self>) {
        if let Some(popup) = self.overlays.command_popup.as_mut() {
            popup.asking = false;
            self.redraw_command_popup(cx);
        }
    }

    fn redraw_command_popup(&mut self, cx: &mut Context<Self>) {
        self.redraw(
            crate::workbench::PartSet::OVER | crate::workbench::PartSet::SHELL,
            cx,
        );
    }
}

/// The popup's foot while it asks whether its command stops.
fn stop_question(title: &SharedString, t: &Tokens, cx: &mut Context<Workbench>) -> AnyElement {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(SPACE_2)
        .pl(SPACE_4)
        .pr(SPACE_2)
        .py(SPACE_2)
        .border_t(crate::theme::border())
        .border_color(t.border)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(crate::theme::ui_text(TEXT_SM))
                .text_color(t.text_primary)
                .child(t!(
                    "{title} is still running. Closing this stops it.",
                    title = title
                )),
        )
        .child(
            ui::Button::new(
                "command-popup-keep",
                t!("Keep running"),
                ui::Variant::Primary,
            )
            .on_click(cx.listener(|bench, _, _, cx| bench.keep_command_popup(cx))),
        )
        .child(
            ui::Button::new(
                "command-popup-stop",
                t!("Stop and close"),
                ui::Variant::Outline,
            )
            .on_click(cx.listener(|bench, _, _, cx| bench.stop_command_popup(cx))),
        )
        .into_any_element()
}

pub fn overlay(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let popup = bench.overlays.command_popup.as_ref()?;
    let t = Tokens::get(cx).clone();
    let this = cx.entity();
    let terminal = crate::terminal::pane(
        bench,
        &this,
        &crate::hosts::Place::This,
        &popup.session.to_string(),
        cx,
    );
    let question = (popup.asking).then(|| stop_question(&popup.title, &t, cx));
    let asking = popup.asking;
    let close = cx.listener(move |bench, _: &ClosePopup, _, cx| match asking {
        true => bench.keep_command_popup(cx),
        false => bench.close_command_popup(cx),
    });
    let card = div()
        .id("command-popup")
        .key_context(format!("{CONTEXT} Modal").as_str())
        .on_action(close)
        .w(px(760.))
        .h(px(480.))
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(t.surface_overlay)
        .border(crate::theme::border())
        .border_color(t.border)
        .rounded(theme::radius_4())
        .shadow(t.shadow_float())
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .flex()
                .items_center()
                .gap(SPACE_3)
                .pl(SPACE_4)
                .pr(SPACE_2)
                .py(SPACE_1H)
                .border_b(crate::theme::border())
                .border_color(t.border)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(crate::theme::ui_text(TEXT_SM))
                        .text_color(t.text_primary)
                        .child(popup.title.clone()),
                )
                .child(
                    ui::IconButton::new("command-popup-close", Icon::Close, t!("Close"))
                        .small()
                        .on_click(cx.listener(|bench, _, _, cx| bench.close_command_popup(cx))),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .bg(t.surface_sunken)
                .child(terminal),
        )
        .children(question);
    Some(
        div()
            .id("command-popup-backdrop")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(hsla(0., 0., 0., 0.55))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|bench, _, _, cx| bench.close_command_popup(cx)),
            )
            .child(card)
            .into_any_element(),
    )
}
