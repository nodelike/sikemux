use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, FontWeight, Hsla, IntoElement, ParentElement, RenderOnce,
    SharedString, Styled, Window,
};

use crate::icons::Icon;
use crate::theme::{self, Tokens, TEXT_2XS};

/// A word about the thing beside it. It takes no clicks; its ink says a state, and grey says none.
#[derive(IntoElement)]
pub struct Tag {
    label: SharedString,
    ink: Option<Hsla>,
    icon: Option<Icon>,
    mark: Option<AnyElement>,
    mono: bool,
}

impl Tag {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            ink: None,
            icon: None,
            mark: None,
            mono: false,
        }
    }

    pub fn ink(mut self, ink: Hsla) -> Self {
        self.ink = Some(ink);
        self
    }

    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn mark(mut self, mark: impl IntoElement) -> Self {
        self.mark = Some(mark.into_any_element());
        self
    }

    /// For a name out of the code: a branch, a version, a path.
    pub fn mono(mut self) -> Self {
        self.mono = true;
        self
    }
}

impl RenderOnce for Tag {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Tokens::get(cx);
        let ink = self.ink.unwrap_or(t.text_secondary);
        div()
            .flex_none()
            .max_w(px(220.))
            .h(px(20.))
            .px(px(7.))
            .flex()
            .items_center()
            .gap(px(5.))
            .rounded(theme::radius_1())
            .bg(self.ink.map_or(t.surface_chosen, |ink| ink.opacity(0.13)))
            .text_size(theme::ui_text(TEXT_2XS))
            .line_height(theme::ui_text(14.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(ink)
            .when(self.mono, |tag| {
                tag.font_family(theme::mono_font())
                    .font_weight(FontWeight::NORMAL)
            })
            .children((self.icon).map(|icon| super::icon(icon, 11.).text_color(ink)))
            .children(self.mark)
            .child(div().min_w_0().truncate().child(self.label))
    }
}
