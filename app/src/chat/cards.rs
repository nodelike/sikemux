//! A permission the turn waits on the person for: what the agent asks to do, and the answers.

use std::ops::Range;

use super::*;

use gpui_kit::component::ThemeStyled;
use gpui_kit::{font, FocusHandle, Font, Pixels, RenderOnce, StyledText, TextRun};

use super::asked::{typed, Asked, CardRoom};
use crate::theme::{SPACE_0, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3, SPACE_3H, TEXT_XS};
use crate::ui::OnClick;

/// Words with less room than this beside the shield go under it.
const HEAD_WIDTH: f32 = 120.;

/// One part of the sheet on the message box. The main answer of the `top` one is the solid button.
pub(super) fn permission(
    agent: &str,
    ask: &PermissionAsk,
    busy: bool,
    top: bool,
    room: &Rc<CardRoom>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = Tokens::get(cx).clone();
    let asked = Asked {
        request: ask.request_id.clone().into(),
        text: ask.tool_call.title.clone().into(),
        command: ask.tool_call.kind.as_deref() == Some("execute"),
        room: Rc::clone(room),
    };
    let why = div()
        .text_size(theme::ui_text(TEXT_XS))
        .line_height(px(18.))
        .text_color(t.text_tertiary)
        .child(t!("Agent needs permission before this tool can continue."));
    let words = div()
        .flex_grow(1.)
        .flex_basis(px(HEAD_WIDTH))
        .min_w_0()
        .flex()
        .flex_col()
        .gap(SPACE_0);
    let (words, well) = match asked.command {
        true => (words.child(why), Some(asked)),
        false => (words.child(asked).child(why), None),
    };
    let shield = ui::icon(Icon::ShieldBolt, 14.)
        .flex_none()
        .ml_auto()
        .mr(-SPACE_0)
        .mt(SPACE_0)
        .text_color(t.warn);
    div()
        .px(if room.tight() { SPACE_2 } else { SPACE_3 })
        .py(SPACE_2H)
        .child(
            div()
                .flex()
                .flex_wrap_reverse()
                .items_end()
                .gap_x(SPACE_3)
                .gap_y(SPACE_1)
                .child(words)
                .child(shield),
        )
        .children(well)
        .child(Answers {
            request: ask.request_id.clone().into(),
            answers: answers(agent, ask, cx),
            busy,
            top,
            room: Rc::clone(room),
        })
}

/// The request's answers, main one first. An answer that lasts is main only when all of them do.
fn answers(agent: &str, ask: &PermissionAsk, cx: &mut Context<Workbench>) -> Vec<Answer> {
    let answer = |name: &str, option: Option<&str>, allows: bool| {
        let (agent, request) = (agent.to_owned(), ask.request_id.clone());
        let option = option.map(str::to_owned);
        let id = format!("permission-{request}-{}", option.as_deref().unwrap_or(""));
        let (name, code) = coded(name);
        Answer {
            id: id.into(),
            name,
            code,
            allows,
            on_click: Rc::new(cx.listener(move |bench, _, _, cx| {
                if let Some(chat) = bench.chats.open.get_mut(&agent) {
                    chat.replying = Some(request.clone());
                }
                bench.parts.redraw_stage(cx);
                bench.ask_chat(ChatAsk::Permission {
                    agent: agent.clone(),
                    request: request.clone(),
                    option: option.clone(),
                })
            })),
        }
    };
    let mut answers: Vec<_> = (ask.options.iter())
        .map(|option| {
            let allows = !option.kind.is_reject();
            answer(&option.name, Some(&option.option_id), allows)
        })
        .collect();
    if !ask.options.iter().any(|option| option.kind.is_reject()) {
        answers.push(answer(t!("Cancel"), None, false));
    }
    let main = ask.options.iter().position(|option| {
        !matches!(
            option.kind,
            PermissionKind::AllowAlways | PermissionKind::RejectAlways
        )
    });
    if let Some(up_to_main) = answers.get_mut(..=main.unwrap_or(0)) {
        up_to_main.rotate_right(1);
    }
    answers
}

/// An answer's name without its backticks, and where the code they held stands in it.
fn coded(name: &str) -> (SharedString, Vec<Range<usize>>) {
    if name.matches('`').count() % 2 == 1 {
        return (name.to_owned().into(), Vec::new());
    }
    let (mut text, mut code) = (String::new(), Vec::new());
    for (at, piece) in name.split('`').enumerate() {
        let from = text.len();
        text.push_str(piece);
        if at % 2 == 1 {
            code.push(from..text.len());
        }
    }
    (text.into(), code)
}

struct Answer {
    id: SharedString,
    name: SharedString,
    code: Vec<Range<usize>>,
    allows: bool,
    on_click: OnClick,
}

impl Answer {
    /// The name's runs of type, its code in the mono face.
    fn runs(&self, weight: FontWeight, color: Hsla) -> Vec<TextRun> {
        let run = |len: usize, font: Font| TextRun {
            len,
            font,
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let plain = Font {
            weight,
            ..font(theme::ui_font())
        };
        let mut runs = Vec::new();
        let mut from = 0;
        for code in &self.code {
            let mono = Font {
                scale: gpui::FontScale(0.92),
                ..typed()
            };
            runs.push(run(code.start - from, plain.clone()));
            runs.push(run(code.len(), mono));
            from = code.end;
        }
        runs.push(run(self.name.len() - from, plain));
        runs.retain(|run| run.len > 0);
        runs
    }
}

/// A permission's answers. The main one is at the right end of a row, or on top of full-width
/// lines once they don't fit on one.
#[derive(IntoElement)]
struct Answers {
    request: SharedString,
    answers: Vec<Answer>,
    busy: bool,
    top: bool,
    room: Rc<CardRoom>,
}

/// What the answers keep from one drawing to the next.
#[derive(Default)]
struct Kept {
    /// How much room they had.
    width: Cell<Option<Pixels>>,
    focus: RefCell<Vec<FocusHandle>>,
    /// The answer the keys were on.
    keyed: Cell<Option<usize>>,
}

impl RenderOnce for Answers {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            request,
            answers,
            busy,
            top,
            room,
        } = self;
        let id = SharedString::from(format!("permission-answers-{request}"));
        let kept = window
            .use_keyed_state(id, cx, |_, _| Rc::new(Kept::default()))
            .read(cx)
            .clone();
        let t = Tokens::get(cx).clone();
        let focus = {
            let mut focus = kept.focus.borrow_mut();
            focus.resize_with(answers.len(), || cx.focus_handle());
            focus.clone()
        };
        let keyed = (focus.iter())
            .position(|focus| focus.is_focused(window))
            .filter(|_| window.last_input_was_keyboard());

        let tight = room.tight();
        let size = theme::ui_text(TEXT_XS);
        let drawn: Vec<_> = (answers.into_iter().enumerate())
            .map(|(at, answer)| {
                let solid = top && at == 0;
                let (weight, side, ink) = match (solid, at == 0 || answer.allows) {
                    (true, _) => (FontWeight::SEMIBOLD, SPACE_3H, t.surface_sunken),
                    (false, true) => (FontWeight::MEDIUM, px(11.), t.text_primary),
                    (false, false) => (FontWeight::MEDIUM, px(11.), t.text_secondary),
                };
                let runs = answer.runs(weight, ink);
                let text = window
                    .text_system()
                    .shape_line(
                        answer.name.clone(),
                        size.to_pixels(window.rem_size()),
                        &runs,
                        None,
                    )
                    .width;
                (answer, solid, runs, side, text.ceil() + side * 2.)
            })
            .collect();
        let gaps = SPACE_1H * drawn.len().saturating_sub(1) as f32;
        let needs = drawn.iter().map(|(.., width)| *width).sum::<Pixels>() + gaps;
        let stacked = kept.width.get().is_some_and(|width| needs > width);

        let buttons: Vec<_> = (drawn.into_iter().zip(&focus).enumerate())
            .map(|(at, ((answer, solid, runs, side, _), focus))| {
                let filled = at == 0 || answer.allows;
                let (fill, over) = match (solid, filled, stacked) {
                    (true, ..) => (t.text_primary, t.text_primary.opacity(0.88)),
                    (_, true, _) => (t.surface_chosen, t.text_primary.opacity(0.16)),
                    (_, _, true) => (t.surface_hover, t.surface_chosen),
                    (_, _, false) => (t.surface_hover.opacity(0.), t.surface_hover),
                };
                let on_click = answer.on_click;
                BaseButton::new(answer.id)
                    .accessibility_label(answer.name.clone())
                    .min_h(px(28.))
                    .max_w_full()
                    .px(match stacked {
                        true if tight => SPACE_1H,
                        true => px(11.),
                        false => side,
                    })
                    .py(px(5.))
                    .flex()
                    .items_center()
                    .when(stacked, |button| button.w_full().justify_start())
                    .rounded(theme::radius_2())
                    .bg(fill)
                    .when(!busy, |button| button.hover(move |style| style.bg(over)))
                    .disabled(busy)
                    .on_click(move |event, window, cx| on_click(event, window, cx))
                    .track_focus(focus)
                    .when(keyed == Some(at), |button| {
                        button.focus_ring_style(window, cx)
                    })
                    .child(
                        div()
                            .min_w_0()
                            .text_size(size)
                            .line_height(relative(1.4))
                            .child(StyledText::new(answer.name).with_runs(runs)),
                    )
            })
            .collect();
        let row = div().w_full().flex().gap(SPACE_1H);
        let row = match stacked {
            true => row.flex_col(),
            false => row.flex_row_reverse().flex_wrap(),
        };
        let measured = Rc::clone(&kept);
        div()
            .mt(SPACE_2H)
            .on_children_prepainted(move |bounds, window, cx| {
                let width = bounds.first().map(|row| row.size.width);
                measured.width.set(width);
                if width.is_some_and(|width| needs > width) != stacked {
                    ui::redraw_after_paint(window, cx);
                }
            })
            .child(
                row.children(buttons)
                    .on_children_prepainted(move |bounds, window, cx| {
                        if kept.keyed.replace(keyed) != keyed {
                            if let Some(at) = keyed.and_then(|at| bounds.get(at)) {
                                room.reveal(*at, window, cx);
                            }
                        }
                    }),
            )
    }
}
