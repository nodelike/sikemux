//! An answered ask as a chat shows it: one quiet surface holding what was asked and, under it,
//! what the person said. It stands under the chat until the answer is a row there, and then is
//! that row, so both draw it from here.

use gpui_kit::{
    div, px, AnyElement, Div, FontWeight, IntoElement, ParentElement, SharedString, Styled,
};

use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_3, SPACE_3H};
use crate::theme::{TEXT_2XS_H, TEXT_MD, TEXT_SM};
use crate::ui;

/// How wide the column of marks beside the words is.
const GUTTER: f32 = 14.;

/// One question of an answered ask, and what the person said to it.
pub(crate) struct Answered {
    /// Who asked, as its mark.
    pub mark: AnyElement,
    /// The question: a line of it, or all of it once opened.
    pub asked: AnyElement,
    /// What the person said.
    pub said: Option<AnyElement>,
    /// What the person sent along.
    pub files: Vec<AnyElement>,
}

pub(crate) fn card(answers: Vec<Answered>, t: &Tokens) -> Div {
    let pairs = answers.into_iter().map(|answer| {
        let sent = (!answer.files.is_empty()).then(|| {
            div()
                .flex()
                .flex_wrap()
                .items_end()
                .gap(SPACE_2)
                .children(answer.files)
        });
        let answered = div()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(SPACE_1H)
            .children(answer.said)
            .children(sent);
        let check = ui::icon(Icon::Check, 12.).text_color(t.live);
        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(SPACE_1)
            .child(beside(div().mt(px(3.)).child(answer.mark), answer.asked))
            .child(beside(div().mt(px(5.)).child(check), answered))
    });
    div()
        .w_full()
        .min_w_0()
        .px(SPACE_3H)
        .py(px(11.))
        .rounded(theme::radius_3())
        .bg(t.surface_raised)
        .border(theme::border())
        .border_color(t.border)
        .flex()
        .flex_col()
        .gap(SPACE_3)
        .children(pairs)
}

/// A mark in the gutter with what it marks beside it.
fn beside(mark: Div, words: impl IntoElement) -> Div {
    div()
        .w_full()
        .min_w_0()
        .flex()
        .items_start()
        .gap(SPACE_2)
        .child(mark.w(px(GUTTER)).flex_none().flex().justify_center())
        .child(div().flex_1().min_w_0().child(words))
}

/// A question on one line, quiet enough that the answer under it leads.
pub(crate) fn asked_line(question: impl Into<SharedString>, t: &Tokens) -> Div {
    div()
        .min_w_0()
        .truncate()
        .text_size(theme::ui_text(TEXT_SM))
        .text_color(t.text_secondary)
        .child(question.into())
}

/// What the person said, in the chat's own ink.
pub(crate) fn said(words: impl Into<SharedString>, t: &Tokens) -> Div {
    div()
        .min_w_0()
        .text_size(theme::ui_text(TEXT_MD))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.text_primary)
        .child(words.into())
}

/// When the person answered, at the end of the question's line.
pub(crate) fn clock(when: impl Into<SharedString>, t: &Tokens) -> Div {
    div()
        .flex_none()
        .text_size(theme::ui_text(TEXT_2XS_H))
        .text_color(t.text_tertiary)
        .child(when.into())
}
