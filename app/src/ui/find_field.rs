//! A find field set into a bar, with no box of its own: a search glyph, what to find, how
//! many places it was found and a bare cross, over one hairline that takes the accent while
//! the field has the keys. Enter, ⇧Enter and Esc are the find bar's actions.

use std::rc::Rc;

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::{
    div, px, App, Entity, Focusable, InteractiveElement, IntoElement, ParentElement, RenderOnce,
    SharedString, Styled, Window,
};

use super::find_bar::{Act, CloseFind, FindNext, FindPrevious, Step, CONTEXT};
use super::{icon, IconButton};
use crate::icons::Icon;
use crate::theme::{self, Tokens, TEXT_2XS, TEXT_XS};

#[derive(IntoElement)]
pub struct FindField {
    input: Entity<InputState>,
    found: SharedString,
    width: f32,
    on_step: Step,
    on_close: Act,
}

impl FindField {
    pub fn new(input: &Entity<InputState>, found: impl Into<SharedString>) -> Self {
        Self {
            input: input.clone(),
            found: found.into(),
            width: 188.,
            on_step: Rc::new(|_, _, _| {}),
            on_close: Rc::new(|_, _| {}),
        }
    }

    pub fn width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }

    /// Moves to the next place found, or with `false` the one before.
    pub fn on_step(mut self, step: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_step = Rc::new(step);
        self
    }

    pub fn on_close(mut self, close: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_close = Rc::new(close);
        self
    }
}

impl RenderOnce for FindField {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Tokens::get(cx);
        let typing = self.input.focus_handle(cx).contains_focused(window, cx);
        let (next, previous) = (self.on_step.clone(), self.on_step);
        let (closing, close) = (self.on_close.clone(), self.on_close);
        div()
            .key_context(CONTEXT)
            .on_action(move |_: &FindNext, window, cx| next(true, window, cx))
            .on_action(move |_: &FindPrevious, window, cx| previous(false, window, cx))
            .on_action(move |_: &CloseFind, window, cx| closing(window, cx))
            .flex_none()
            .w(px(self.width))
            .h_full()
            .flex()
            .items_center()
            .gap(px(6.))
            .pl(px(2.))
            .border_b(theme::border())
            .border_color(if typing { t.accent } else { t.border_strong })
            .child(icon(Icon::Search, 13.).text_color(t.text_tertiary))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(theme::ui_text(TEXT_XS))
                    .text_color(t.text_primary)
                    .child(Input::new(&self.input).appearance(false).bordered(false)),
            )
            .child(
                div()
                    .flex_none()
                    .whitespace_nowrap()
                    .text_size(theme::ui_text(TEXT_2XS))
                    .text_color(t.text_tertiary)
                    .child(self.found),
            )
            .child(
                IconButton::new("find-field-close", Icon::Close, t!("Close"))
                    .small()
                    .bare()
                    .focusable(false)
                    .on_click(move |_, window, cx| close(window, cx)),
            )
    }
}
