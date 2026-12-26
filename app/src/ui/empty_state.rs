use gpui_kit::{
    div, prelude::FluentBuilder, px, AnyElement, App, FontWeight, IntoElement, ParentElement,
    RenderOnce, SharedString, Styled, Window,
};

use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_1, SPACE_2, SPACE_2H, SPACE_4, SPACE_6, TEXT_MD, TEXT_SM};

/// What a list or page says when it holds nothing: a mark, a line, why, and what to do about it.
#[derive(IntoElement)]
pub struct EmptyState {
    icon: Icon,
    title: SharedString,
    why: Option<SharedString>,
    action: Option<AnyElement>,
    filling: bool,
}

impl EmptyState {
    pub fn new(icon: Icon, title: impl Into<SharedString>) -> Self {
        Self {
            icon,
            title: title.into(),
            why: None,
            action: None,
            filling: false,
        }
    }

    pub fn why(mut self, why: impl Into<SharedString>) -> Self {
        self.why = Some(why.into());
        self
    }

    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.action = Some(action.into_any_element());
        self
    }

    /// Stands in the middle of all the room its page has left.
    pub fn filling(mut self) -> Self {
        self.filling = true;
        self
    }
}

impl RenderOnce for EmptyState {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Tokens::get(cx);
        div()
            .w_full()
            .when(self.filling, |state| {
                state.flex_1().min_h_0().justify_center()
            })
            .px(SPACE_4)
            .py(SPACE_6)
            .flex()
            .flex_col()
            .items_center()
            .gap(SPACE_1)
            .text_center()
            .child(
                div()
                    .size(px(34.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(theme::radius_3())
                    .border(theme::border())
                    .border_color(t.line)
                    .bg(t.surface_raised)
                    .child(super::icon(self.icon, 16.).text_color(t.text_secondary)),
            )
            .child(
                div()
                    .mt(SPACE_2)
                    .text_size(theme::ui_text(TEXT_MD))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.text_primary)
                    .child(self.title),
            )
            .children(self.why.map(|why| {
                div()
                    .max_w(px(270.))
                    .text_size(theme::ui_text(TEXT_SM))
                    .line_height(theme::ui_text(18.))
                    .text_color(t.text_tertiary)
                    .child(why)
            }))
            .children(self.action.map(|action| div().mt(SPACE_2H).child(action)))
    }
}
