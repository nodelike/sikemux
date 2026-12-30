//! The cards a turn waits on the person with: a permission to grant and a secret to give.

use super::*;

use gpui_kit::component::ThemeStyled;
use gpui_kit::{FocusHandle, RenderOnce};

use super::asked::{Asked, CardRoom};
use crate::theme::{SPACE_0, SPACE_1, SPACE_1H, SPACE_2H, SPACE_3, TEXT_2XS, TEXT_3XS_H, TEXT_XS};

/// Words with less room than this beside the shield go under it.
const HEAD_WIDTH: f32 = 120.;

/// What stands where the composer would, in a chat that can only be read here.
pub(super) fn permission(
    agent: &str,
    ask: &PermissionAsk,
    busy: bool,
    room: &Rc<CardRoom>,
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
    let command = ask.tool_call.kind.as_deref() == Some("execute");
    let asked = Asked {
        request: ask.request_id.clone().into(),
        text: ask.tool_call.title.clone().into(),
        command,
        room: Rc::clone(room),
    };
    let why = div().child(t!("Agent needs permission before this tool can continue."));
    let head = div()
        .flex_grow(1.)
        .flex_basis(px(HEAD_WIDTH))
        .min_w_0()
        .flex()
        .flex_col()
        .gap(SPACE_0);
    let (head, well) = match command {
        true => (
            head.child(
                why.text_size(crate::theme::ui_text(TEXT_XS))
                    .text_color(t.text_primary)
                    .font_weight(FontWeight::SEMIBOLD),
            ),
            Some(asked),
        ),
        false => (
            head.child(asked).child(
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
            .children(well)
            .child(Answers {
                request: ask.request_id.clone().into(),
                buttons,
                room: Rc::clone(room),
            }),
    )
}

/// A permission's answers: one row at the right, or full-width lines once they don't fit on one.
#[derive(IntoElement)]
struct Answers {
    request: SharedString,
    buttons: Vec<BaseButton>,
    room: Rc<CardRoom>,
}

/// What a card's answers keep from one drawing to the next.
struct Kept {
    wrapped: Cell<bool>,
    focus: RefCell<Vec<FocusHandle>>,
    /// The answer the keys were on.
    keyed: Cell<Option<usize>>,
}

impl RenderOnce for Answers {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = SharedString::from(format!("permission-answers-{}", self.request));
        let kept = window
            .use_keyed_state(id, cx, |_, _| {
                Rc::new(Kept {
                    wrapped: Cell::default(),
                    focus: RefCell::default(),
                    keyed: Cell::default(),
                })
            })
            .read(cx)
            .clone();
        let fill = kept.wrapped.get();
        let focus = {
            let mut focus = kept.focus.borrow_mut();
            focus.resize_with(self.buttons.len(), || cx.focus_handle());
            focus.clone()
        };
        let keyed = (focus.iter())
            .position(|focus| focus.is_focused(window))
            .filter(|_| window.last_input_was_keyboard());
        let buttons: Vec<_> = (self.buttons.into_iter().zip(&focus).enumerate())
            .map(|(at, (button, focus))| {
                button
                    .track_focus(focus)
                    .when(fill, |button| button.flex_grow(1.))
                    .when(keyed == Some(at), |button| {
                        button.focus_ring_style(window, cx)
                    })
            })
            .collect();
        let room = self.room;
        div()
            .mt(px(11.))
            .flex()
            .flex_wrap()
            .justify_end()
            .gap(SPACE_1H)
            .children(buttons)
            .on_children_prepainted(move |bounds, window, cx| {
                let now = match (bounds.first(), bounds.last()) {
                    (Some(first), Some(last)) => last.top() >= first.bottom(),
                    _ => false,
                };
                if kept.wrapped.replace(now) != now {
                    ui::redraw_after_paint(window, cx);
                }
                if kept.keyed.replace(keyed) != keyed {
                    if let Some(at) = keyed.and_then(|at| bounds.get(at)) {
                        room.reveal(*at, window, cx);
                    }
                }
            })
    }
}
