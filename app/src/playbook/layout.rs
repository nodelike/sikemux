use gpui_kit::base::Button as BaseButton;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Div, Hsla, InteractiveElement, IntoElement, ParentElement,
    SharedString, Styled,
};

use crate::playbook::section_head;
use crate::theme::{
    self, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, TEXT_2XS, TEXT_2XS_H, TEXT_SM, TEXT_XS,
    TEXT_XS_H,
};
use crate::ui;

pub(super) const GUTTER_WIDTH: f32 = 168.;
pub(super) const GUTTER_GAP: f32 = 28.;

#[allow(clippy::too_many_arguments)]
pub(super) fn gutter_group(
    title: &str,
    count: Option<SharedString>,
    desc: &str,
    action: Option<AnyElement>,
    rows: Vec<AnyElement>,
    wide: bool,
    first: bool,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let body = hairline_stack(rows, t.line_soft);
    if wide {
        div()
            .w_full()
            .min_w_0()
            .when(!first, |sec| {
                sec.border_t(theme::border())
                    .border_color(t.border)
                    .pt(px(16.))
            })
            .pb(px(20.))
            .flex()
            .items_start()
            .gap(px(GUTTER_GAP))
            .child(
                div()
                    .w(px(GUTTER_WIDTH))
                    .flex_none()
                    .pt(px(6.))
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(SPACE_1H)
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .items_baseline()
                            .gap(SPACE_2)
                            .child(ui::caps(title, cx).min_w_0().whitespace_normal())
                            .children(count.map(|c| {
                                div()
                                    .flex_none()
                                    .text_size(theme::ui_text(TEXT_2XS))
                                    .font_features(theme::tabular())
                                    .text_color(t.text_tertiary)
                                    .child(c)
                            })),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(theme::ui_text(TEXT_2XS_H))
                            .line_height(theme::ui_text(16.))
                            .text_color(t.text_tertiary)
                            .whitespace_normal()
                            .child(desc.to_owned()),
                    )
                    .children(action),
            )
            .child(div().flex_1().min_w_0().mx(px(-10.)).child(body))
            .into_any_element()
    } else {
        div()
            .w_full()
            .min_w_0()
            .pb(px(22.))
            .flex()
            .flex_col()
            .child(section_head(title, count, None, action, cx))
            .child(div().min_w_0().mx(px(-10.)).child(body))
            .into_any_element()
    }
}

fn hairline_stack(rows: Vec<AnyElement>, line: Hsla) -> AnyElement {
    let mut children = Vec::with_capacity(rows.len() * 2);
    for (ix, row) in rows.into_iter().enumerate() {
        if ix > 0 {
            children.push(
                div()
                    .mx(px(10.))
                    .h(theme::border())
                    .bg(line)
                    .into_any_element(),
            );
        }
        children.push(row);
    }
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .children(children)
        .into_any_element()
}

pub(super) fn setting_row(
    label: impl Into<SharedString>,
    hint: Option<SharedString>,
    keep_hint: bool,
    narrow: bool,
    control: AnyElement,
    cx: &App,
) -> AnyElement {
    layout_row(label, hint, keep_hint, narrow, false, control, cx)
}

pub(super) fn value_row(
    label: impl Into<SharedString>,
    hint: Option<SharedString>,
    narrow: bool,
    control: AnyElement,
    cx: &App,
) -> AnyElement {
    layout_row(label, hint, false, narrow, true, control, cx)
}

fn layout_row(
    label: impl Into<SharedString>,
    hint: Option<SharedString>,
    keep_hint: bool,
    narrow: bool,
    shrink_control: bool,
    control: AnyElement,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let label: SharedString = label.into();
    if narrow && keep_hint {
        div()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .px(px(10.))
            .py(px(6.))
            .flex()
            .flex_col()
            .gap(SPACE_1)
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(SPACE_2H)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(theme::ui_text(TEXT_SM))
                            .text_color(t.text_primary)
                            .child(label),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(SPACE_1H)
                            .child(control),
                    ),
            )
            .children(hint.map(|h| {
                div()
                    .min_w_0()
                    .text_size(theme::ui_text(TEXT_2XS_H))
                    .line_height(theme::ui_text(15.))
                    .text_color(t.text_tertiary)
                    .whitespace_normal()
                    .child(h)
            }))
            .into_any_element()
    } else {
        let shown_hint = (!narrow).then_some(hint).flatten();
        let has_hint = shown_hint.is_some();
        div()
            .w_full()
            .min_w_0()
            .min_h(px(34.))
            .overflow_hidden()
            .px(px(10.))
            .py(px(4.))
            .flex()
            .items_center()
            .gap(SPACE_2H)
            .child(
                div()
                    .when(shrink_control, |el| el.flex_none())
                    .when(!shrink_control && !has_hint, |el| {
                        el.flex_1().min_w_0().truncate()
                    })
                    .when(!shrink_control && has_hint, |el| {
                        el.min_w_0().flex_shrink(1.).truncate()
                    })
                    .text_size(theme::ui_text(TEXT_SM))
                    .text_color(t.text_primary)
                    .whitespace_nowrap()
                    .child(label),
            )
            .children(shown_hint.map(|h| {
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(theme::ui_text(TEXT_2XS_H))
                    .text_color(t.text_tertiary)
                    .child(h)
            }))
            .child(
                div()
                    .when(shrink_control && !has_hint, |el| {
                        el.flex_1().min_w_0().justify_end()
                    })
                    .when(shrink_control && has_hint, |el| {
                        el.min_w_0().flex_shrink(1.).justify_end()
                    })
                    .when(!shrink_control, |el| el.flex_none())
                    .flex()
                    .items_center()
                    .gap(SPACE_1H)
                    .child(control),
            )
            .into_any_element()
    }
}

pub(super) fn value_pill(text: impl Into<SharedString>, mono: bool, cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .h(px(24.))
        .px(px(8.))
        .min_w_0()
        .max_w_full()
        .overflow_hidden()
        .rounded(theme::radius_2())
        .bg(t.surface_hover.opacity(0.75))
        .flex()
        .items_center()
        .when(mono, |el| {
            el.font_family(theme::mono_font())
                .text_size(theme::ui_text(TEXT_2XS_H))
        })
        .when(!mono, |el| el.text_size(theme::ui_text(TEXT_XS)))
        .text_color(t.text_secondary)
        .child(div().min_w_0().truncate().child(text.into()))
}

pub(crate) fn clickable_pill(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    mono: bool,
    on_click: impl Fn(&mut gpui_kit::Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let hover = t.surface_chosen;
    let ink = t.text_primary;
    BaseButton::new(id.into())
        .h(px(24.))
        .px(px(8.))
        .flex()
        .flex_none()
        .items_center()
        .rounded(theme::radius_2())
        .bg(t.surface_hover.opacity(0.75))
        .border(theme::border())
        .border_color(t.line_soft)
        .when(mono, |el| {
            el.font_family(theme::mono_font())
                .text_size(theme::ui_text(TEXT_2XS_H))
        })
        .when(!mono, |el| el.text_size(theme::ui_text(TEXT_XS)))
        .font_features(theme::tabular())
        .text_color(t.text_secondary)
        .hover(move |s| s.bg(hover).text_color(ink))
        .on_click(move |_, window, cx| on_click(window, cx))
        .child(label.into())
        .into_any_element()
}

pub(crate) fn quiet_word_pill(text: &str, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .h(px(24.))
        .px(px(4.))
        .flex()
        .flex_none()
        .items_center()
        .text_size(theme::ui_text(TEXT_2XS_H))
        .text_color(t.text_tertiary)
        .child(text.to_owned())
        .into_any_element()
}

pub(super) fn match_row(query: &str, hay: &str) -> bool {
    query.is_empty() || hay.to_lowercase().contains(query)
}

/// What a tab says when nothing in it matches the filter.
pub(super) fn nothing_matches(tab: &str, query: &str, cx: &App) -> AnyElement {
    div()
        .py(px(24.))
        .text_size(theme::ui_text(TEXT_XS_H))
        .text_color(Tokens::get(cx).text_tertiary)
        .child(t!(
            "Nothing in {tab} matches “{query}”.",
            tab = tab,
            query = query
        ))
        .into_any_element()
}
