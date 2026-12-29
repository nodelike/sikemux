use super::super::prose;
use super::super::*;

const CHAT_ROW: &str = "call-chat-row";

pub(crate) fn chat_fold(
    calls: &[PersonCall],
    open: bool,
    toggle: impl Fn(&mut App) + 'static,
    agent: &str,
    through: Through,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let waits = (calls.iter()).filter(|call| !call.is_updating()).count();
    let waiting = waits > 0;
    let newest = (calls.iter()).max_by_key(|call| (!call.is_updating(), call.raised_at));
    let Some(newest) = newest else {
        return div().into_any_element();
    };
    let one_asker = (calls.iter()).all(|call| call.asker.agent_id == newest.asker.agent_id);
    let dot = || div().text_color(t.text_disabled).child("·");
    let chevron = ui::icon(Icon::Chevron, 10.)
        .text_color(t.text_tertiary)
        .with_transformation(gpui_kit::Transformation::rotate(gpui_kit::Radians(
            match open {
                true => -std::f32::consts::FRAC_PI_2,
                false => std::f32::consts::FRAC_PI_2,
            },
        )));
    let folded = (!open).then(|| {
        [
            dot().into_any_element(),
            list::asker_pill(newest, through.target, through.bench, cx),
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(t.text_secondary)
                .child(t!(
                    "Newest: {question}",
                    question = prose::plain_headline(newest)
                ))
                .into_any_element(),
            div()
                .text_size(theme::ui_text(11.5))
                .font_features(theme::tabular())
                .text_color(t.text_tertiary)
                .child(prose::age(newest))
                .into_any_element(),
        ]
    });
    let unfolded = open.then(|| {
        let asker = one_asker.then(|| {
            [
                dot().into_any_element(),
                list::asker_pill(newest, through.target, through.bench, cx),
            ]
        });
        (asker.into_iter().flatten()).chain([div().flex_1().into_any_element()])
    });
    let hover = t.surface_hover;
    let count = match waits {
        1 => t!("1 ask").to_owned(),
        2.. => t!("{count} asks", count = waits),
        0 => t!("{count} asks being updated", count = calls.len()),
    };
    let head = BaseButton::new("call-chat-fold")
        .accessibility_label(count.clone())
        .w_full()
        .h(px(36.))
        .pl(SPACE_2)
        .pr(px(10.))
        .flex()
        .items_center()
        .gap(px(9.))
        .text_size(theme::ui_text(13.))
        .line_height(relative(ui::LABEL_LINE))
        .text_color(t.text_primary)
        .hover(move |style| style.bg(hover))
        .on_click(move |_, _, cx| toggle(cx))
        .child(match waiting {
            true => ui::icon(Icon::Bell, 12.)
                .text_color(t.warn)
                .into_any_element(),
            false => updating::bell_dots("fold", t).into_any_element(),
        })
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .child(count),
        )
        .children(folded.into_iter().flatten())
        .children(unfolded.into_iter().flatten())
        .child(chevron);
    let rows = (open.then_some(calls).into_iter().flatten())
        .enumerate()
        .map(|(ix, call)| {
            let frame = match ix + 1 == calls.len() {
                true => RowFrame::LastInBlock,
                false => RowFrame::InBlock,
            };
            div()
                .border_t(crate::theme::border())
                .border_color(t.line)
                .child(chat_row(call, agent, through, frame, cx))
        });
    div()
        .w_full()
        .flex()
        .flex_col()
        .rounded(radius_4())
        .border(crate::theme::border())
        .border_color(t.line)
        .bg(t.surface_raised)
        .overflow_hidden()
        .child(head)
        .children(rows)
        .into_any_element()
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum RowFrame {
    Own,
    /// On its own under a header that already names the asker.
    Unnamed,
    InBlock,
    LastInBlock,
}

pub(crate) fn chat_row(
    call: &PersonCall,
    agent: &str,
    through: Through,
    frame: RowFrame,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let (id, bench_to, agent) = (call.id.clone(), through.bench.clone(), agent.to_owned());
    let hover = t.surface_hover;
    let open_in_label = || {
        div()
            .flex()
            .items_center()
            .gap(SPACE_1)
            .whitespace_nowrap()
            .text_size(theme::ui_text(12.))
            .child(t!("Open ask"))
            .child(ui::icon(Icon::Chevron, 10.))
    };
    let room_for_label = open_in_label().invisible();
    let open_in_calls = open_in_label()
        .absolute()
        .right_0()
        .top_0()
        .bottom_0()
        .text_color(t.text_secondary)
        .opacity(0.)
        .group_hover(CHAT_ROW, |style| style.opacity(1.));
    let tag = updating::row_tag(call, t);
    let tagged = tag.is_some();
    let age = div()
        .when(!tagged, |age| age.absolute().right_0().top_0().bottom_0())
        .flex()
        .items_center()
        .text_size(theme::ui_text(11.5))
        .font_features(theme::tabular())
        .text_color(t.text_tertiary)
        .group_hover(CHAT_ROW, |style| style.opacity(0.))
        .child(match (tag, updating::elapsed(call)) {
            (Some(tag), _) => tag.into_any_element(),
            (None, Some(elapsed)) => elapsed.into_any_element(),
            (None, None) => prose::age(call).into_any_element(),
        });
    let alone = matches!(frame, RowFrame::Own | RowFrame::Unnamed);
    let asker = (frame != RowFrame::Unnamed)
        .then(|| list::asker_pill(call, through.target, through.bench, cx));
    let bell = alone.then(|| match call.is_updating() {
        true => updating::bell_dots(&call.id, t).into_any_element(),
        false => ui::icon(Icon::Bell, 12.)
            .text_color(t.warn)
            .into_any_element(),
    });
    let face = PillFace::on_raised(11.5);
    let status = updating::tail(
        call,
        !alone,
        |_| updating::pill(call, through.target, face, through.bench, cx),
        t,
    );
    let headline = prose::plain_headline(call);
    let (tab_profile, tab_action) =
        match list::tab_row_controls(call, through.target, through.bench, "call-chat", t, cx) {
            Some((profile, action)) => (profile, Some(action)),
            None => (None, None),
        };
    BaseButton::new(SharedString::from(format!("call-chat-row-{}", call.id)))
        .accessibility_label(SharedString::from(headline.clone()))
        .group(CHAT_ROW)
        .w_full()
        .h(px(36.))
        .pl(SPACE_2)
        .pr(px(10.))
        .flex()
        .items_center()
        .gap(px(9.))
        .when(frame == RowFrame::LastInBlock, |row| {
            row.rounded_b(radius_4())
        })
        .when(alone, |row| {
            row.rounded(radius_4())
                .border(crate::theme::border())
                .border_color(t.line)
                .bg(t.surface_raised)
        })
        .text_size(theme::ui_text(13.))
        .line_height(relative(ui::LABEL_LINE))
        .text_color(t.text_primary)
        .hover(move |style| style.bg(hover))
        .on_click(move |_, _, cx| {
            bench_to
                .update(cx, |bench, cx| bench.open_in_asks(&id, &agent, cx))
                .ok();
        })
        .children(bell)
        .children(asker)
        .child(
            div()
                .flex_1()
                .when(status.is_some(), |words| {
                    words.flex_basis(px(updating::WORDS_ROOM))
                })
                .min_w_0()
                .truncate()
                .child(headline),
        )
        .children(super::work_tag(call, true, t))
        .children(tab_profile)
        .children(status)
        .map(|row| match tab_action {
            Some(action) => row.child(div().flex_none().child(action)),
            None => row.child(
                div()
                    .relative()
                    .flex_none()
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_end()
                    .min_w(px(48.))
                    .children((!tagged).then_some(room_for_label))
                    .child(age)
                    .child(open_in_calls),
            ),
        })
        .into_any_element()
}
