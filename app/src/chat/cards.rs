//! The cards a turn waits on the person with: a permission to grant and a secret to give.

use super::*;

use gpui_kit::{Pixels, RenderOnce};

use crate::theme::{
    SPACE_0, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3, TEXT_2XS, TEXT_3XS_H, TEXT_XS,
};

/// The least and most of a long command or path that shows before it scrolls.
const ASKED_HEIGHTS: (f32, f32) = (54., 168.);

/// What the composer takes of a chat, and what each card takes beside its command.
const COMPOSER_TAKES: f32 = 182.;
const CARD_TAKES: f32 = 118.;

/// Words with less room than this beside the shield go under it.
const HEAD_WIDTH: f32 = 120.;

/// How much of a command shows on each of `cards` in a chat `tall` high, so the answers and the
/// composer stay in view.
pub(super) fn asked_most(tall: Option<Pixels>, cards: usize) -> Pixels {
    let (least, most) = ASKED_HEIGHTS;
    tall.map_or(px(most), |tall| {
        let each = (tall - px(COMPOSER_TAKES)) / cards.max(1) as f32;
        (each - px(CARD_TAKES)).clamp(px(least), px(most))
    })
}

/// What stands where the composer would, in a chat that can only be read here.
pub(super) fn permission(
    agent: &str,
    ask: &PermissionAsk,
    busy: bool,
    most: Pixels,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let t = Tokens::get(cx).clone();
    let mut answers: Vec<(String, Option<String>, bool)> = ask
        .options
        .iter()
        .map(|option| {
            (
                option.name.clone(),
                Some(option.option_id.clone()),
                !option.kind.is_reject(),
            )
        })
        .collect();
    if !ask.options.iter().any(|option| option.kind.is_reject()) {
        answers.push((t!("Cancel").into(), None, false));
    }
    let buttons: Vec<_> = answers
        .into_iter()
        .map(|(name, option, allow)| {
            let (agent, request) = (agent.to_owned(), ask.request_id.clone());
            let id = SharedString::from(format!(
                "permission-{request}-{}",
                option.as_deref().unwrap_or("")
            ));
            BaseButton::new(id)
                .min_h(px(28.))
                .max_w_full()
                .px(SPACE_2H)
                .py(SPACE_1)
                .flex()
                .items_center()
                .justify_center()
                .border(crate::theme::border())
                .border_color(if allow {
                    Hsla { a: 0.45, ..t.warn }
                } else {
                    t.line
                })
                .rounded(theme::radius_2())
                .bg(crate::see_through::lifted(t.line_soft, &t))
                .when(!busy, |button| {
                    button.hover(move |style| style.bg(t.surface_chosen))
                })
                .text_size(crate::theme::ui_text(TEXT_3XS_H))
                .text_color(if allow {
                    t.text_primary
                } else {
                    t.text_tertiary
                })
                .disabled(busy)
                .on_click(cx.listener(move |bench, _, _, cx| {
                    if let Some(chat) = bench.chats.open.get_mut(&agent) {
                        chat.replying = Some(request.clone());
                    }
                    bench.parts.redraw_stage(cx);
                    bench.ask_chat(ChatAsk::Permission {
                        agent: agent.clone(),
                        request: request.clone(),
                        option: option.clone(),
                    })
                }))
                .child(
                    div()
                        .min_w_0()
                        .text_center()
                        .line_height(relative(1.4))
                        .child(name),
                )
        })
        .collect();
    let asked = div()
        .id(SharedString::from(format!(
            "permission-asked-{}",
            ask.request_id
        )))
        .max_h(most)
        .overflow_y_scroll()
        .text_size(crate::theme::ui_text(TEXT_XS))
        .text_color(t.text_primary)
        .child(ask.tool_call.title.clone());
    let why = div().child(t!("Agent needs permission before this tool can continue."));
    let head = div()
        .flex_grow(1.)
        .flex_basis(px(HEAD_WIDTH))
        .min_w_0()
        .flex()
        .flex_col()
        .gap(SPACE_0);
    let (head, command) = match ask.tool_call.kind.as_deref() {
        Some("execute") => (
            head.child(
                why.text_size(crate::theme::ui_text(TEXT_XS))
                    .text_color(t.text_primary)
                    .font_weight(FontWeight::SEMIBOLD),
            ),
            Some(
                div()
                    .mt(SPACE_2)
                    .rounded(theme::radius_2())
                    .border(crate::theme::border())
                    .border_color(t.border)
                    .bg(t.surface_sunken)
                    .overflow_hidden()
                    // A command that runs on below fades out, so a cut never reads as its end.
                    .child(
                        div().fade_edges(px(0.), SPACE_2).child(
                            asked
                                .px(SPACE_2H)
                                .py(SPACE_2)
                                .font(theme::mono())
                                .line_height(px(18.)),
                        ),
                    ),
            ),
        ),
        _ => (
            head.child(asked.font_weight(FontWeight::SEMIBOLD)).child(
                why.text_size(crate::theme::ui_text(TEXT_2XS))
                    .text_color(t.text_tertiary),
            ),
            None,
        ),
    };
    column().child(
        div()
            .w_full()
            .max_w(px(sikemux_browser::REPLY_COLUMN_WIDTH))
            .mt(SPACE_3)
            .mb(SPACE_3)
            .p(SPACE_3)
            .border(crate::theme::border())
            .border_color(Hsla { a: 0.44, ..t.warn })
            .rounded(theme::radius_3())
            .bg(Hsla { a: 0.07, ..t.warn })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x(px(9.))
                    .gap_y(SPACE_1)
                    .child(
                        ui::icon(Icon::ShieldBolt, 16.)
                            .flex_none()
                            .text_color(t.warn),
                    )
                    .child(head),
            )
            .children(command)
            .child(Answers {
                request: ask.request_id.clone().into(),
                buttons,
            }),
    )
}

/// A permission's answers: one row at the right, or full-width lines once they don't fit on one.
#[derive(IntoElement)]
struct Answers {
    request: SharedString,
    buttons: Vec<BaseButton>,
}

impl RenderOnce for Answers {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = SharedString::from(format!("permission-answers-{}", self.request));
        let wrapped = window
            .use_keyed_state(id, cx, |_, _| Rc::new(Cell::new(false)))
            .read(cx)
            .clone();
        let fill = wrapped.get();
        div()
            .mt(px(11.))
            .flex()
            .flex_wrap()
            .justify_end()
            .gap(SPACE_1H)
            .children(
                (self.buttons.into_iter())
                    .map(move |button| button.when(fill, |button| button.flex_grow(1.))),
            )
            .on_children_prepainted(move |bounds, window, cx| {
                let now = match (bounds.first(), bounds.last()) {
                    (Some(first), Some(last)) => last.top() >= first.bottom(),
                    _ => false,
                };
                if wrapped.replace(now) != now {
                    ui::redraw_after_paint(window, cx);
                }
            })
    }
}
