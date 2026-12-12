use gpui_kit::StatefulInteractiveElement;

use super::super::prose;
use super::super::*;
use super::{Page, ARROW, ARROW_INSET, COLUMN, SIDE};

fn header_bar(inner: gpui_kit::Div, t: &Tokens) -> gpui_kit::Div {
    div()
        .h(px(36.))
        .flex_none()
        .w_full()
        .border_b(crate::theme::border())
        .border_color(t.border)
        .child(
            inner
                .h_full()
                .w_full()
                .max_w(px(COLUMN + 2. * SIDE))
                .mx_auto()
                .px(px(12.))
                .flex()
                .items_center()
                .gap(px(6.)),
        )
}

pub(super) fn list_header(active_count: usize, t: &Tokens, _cx: &App) -> gpui_kit::Div {
    header_bar(
        div().child(list::header_label(active_count, t).pl(px(10.))),
        t,
    )
}

pub(super) fn detail_header(
    call: &PersonCall,
    nav: Option<&(usize, usize, Option<String>, Option<String>)>,
    snooze_open: bool,
    page: &WeakEntity<Page>,
    bench: &WeakEntity<Workbench>,
    t: &Tokens,
    cx: &App,
) -> gpui_kit::Div {
    let hover = t.surface_hover;
    let ink = t.text_primary;
    let page_back = page.clone();
    let back = BaseButton::new("calls-detail-back")
        .h(px(24.))
        .pl(px(4.))
        .pr(px(8.))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .rounded(radius_2())
        .text_size(theme::ui_text(12.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.text_secondary)
        .hover(move |style| style.bg(hover).text_color(ink))
        .on_click(move |_, _, cx| {
            let _ = page_back.update(cx, |page, cx| page.back_to_list(cx));
        })
        .child(ui::icon(Icon::ArrowLeft, 13.))
        .child(t!("Asks"));

    let proof = call.proof.as_ref().map(|badge| ui::proof_badge(badge, cx));
    let crumb = div()
        .flex()
        .items_center()
        .gap(px(7.))
        .min_w_0()
        .pl(px(8.))
        .border_l(crate::theme::border())
        .border_color(t.border)
        .child(ask_mark(cx))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(theme::ui_text(12.5))
                .text_color(t.text_secondary)
                .child(prose::plain_name(call)),
        )
        .children(proof);

    let right: AnyElement = match nav {
        Some((pos, total, _, _)) => {
            let send_btn = call.can_forward().then(|| {
                let bench_send = bench.clone();
                let call_id = call.id.clone();
                let call_project = (!call.project.is_empty()).then(|| call.project.clone());
                let asker_name = call.asker.name.clone();
                BaseButton::new("calls-detail-send-teammate")
                    .h(px(24.))
                    .px(px(8.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(5.))
                    .rounded(radius_2())
                    .text_size(theme::ui_text(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.text_secondary)
                    .hover(move |s| s.bg(hover).text_color(ink))
                    .tooltip(ui::tooltip(t!("Send to teammate")))
                    .on_click(move |_, window, cx| {
                        let _ = bench_send.update(cx, |bench, cx| {
                            bench.open_send_to_teammate(
                                crate::send_to::SendSubject::Ask {
                                    id: call_id.clone(),
                                    project: call_project.clone(),
                                    asker_name: asker_name.clone(),
                                },
                                window,
                                cx,
                            );
                        });
                    })
                    .child(ui::icon(Icon::Send, 12.5).text_color(t.text_tertiary))
                    .child(t!("Send"))
            });
            let page_snz = page.clone();
            let snz_btn = BaseButton::new("calls-detail-snooze-trigger")
                .h(px(24.))
                .px(px(8.))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(5.))
                .rounded(radius_2())
                .text_size(theme::ui_text(12.))
                .font_weight(FontWeight::MEDIUM)
                .map(|btn| match snooze_open {
                    true => btn.bg(t.surface_chosen).text_color(t.text_primary),
                    false => btn
                        .text_color(t.text_secondary)
                        .hover(move |s| s.bg(hover).text_color(ink)),
                })
                .on_click(move |_, _, cx| {
                    let _ = page_snz.update(cx, |page, cx| page.toggle_snooze(cx));
                })
                .child(ui::icon(Icon::Clock, 12.5).text_color(t.text_tertiary))
                .child(t!("Snooze"));
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(4.))
                .when(*total > 1, |row| {
                    row.child(
                        div()
                            .px(px(6.))
                            .text_size(theme::ui_text(11.5))
                            .font_features(theme::tabular())
                            .text_color(t.text_tertiary)
                            .whitespace_nowrap()
                            .child(t!("{pos} / {total}", pos = pos, total = total)),
                    )
                })
                .children(send_btn)
                .child(snz_btn)
                .into_any_element()
        }
        None => {
            let until = call.snoozed_until.map(|until| {
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .text_size(theme::ui_text(11.5))
                    .font_features(theme::tabular())
                    .text_color(t.text_tertiary)
                    .whitespace_nowrap()
                    .child(ui::icon(Icon::Clock, 12.).text_color(t.text_tertiary))
                    .child(t!("Until {time}", time = ui::time::clock(until)))
            });
            let (bench_wake, id_wake) = (bench.clone(), call.id.clone());
            let unsnooze = BaseButton::new(SharedString::from(format!(
                "call-detail-unsnooze-{}",
                call.id
            )))
            .h(px(22.))
            .px(px(8.))
            .flex()
            .flex_none()
            .items_center()
            .rounded(radius_2())
            .border(crate::theme::border())
            .border_color(t.border)
            .text_size(theme::ui_text(11.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.text_secondary)
            .hover(move |style| style.bg(hover).text_color(ink))
            .on_click(move |_, _, cx| {
                let _ = bench_wake.update(cx, |bench, cx| bench.snooze_call(&id_wake, None, cx));
            })
            .child(t!("Unsnooze"));
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.))
                .children(until)
                .child(unsnooze)
                .into_any_element()
        }
    };

    header_bar(
        div()
            .child(back)
            .child(crumb)
            .child(div().flex_1().min_w(px(8.)))
            .child(right),
        t,
    )
}

pub(super) fn carousel_arrow(
    target: String,
    forward: bool,
    page: &WeakEntity<Page>,
    t: &Tokens,
) -> AnyElement {
    let (id, tip) = match forward {
        true => ("calls-detail-next", t!("Next ask")),
        false => ("calls-detail-prev", t!("Previous ask")),
    };
    let (hover, hover_border, ink) = (t.surface_hover, t.border_strong, t.text_primary);
    let page = page.clone();
    let chevron = ui::icon(Icon::Chevron, 14.).when(!forward, |icon| {
        icon.with_transformation(gpui_kit::Transformation::rotate(gpui_kit::Radians(
            std::f32::consts::PI,
        )))
    });
    let button = BaseButton::new(id)
        .size(px(ARROW))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(t.surface_raised)
        .border(crate::theme::border())
        .border_color(t.border)
        .text_color(t.text_tertiary)
        .hover(move |style| style.bg(hover).border_color(hover_border).text_color(ink))
        .tooltip(ui::tooltip(tip))
        .on_click(move |_, _, cx| {
            let _ = page.update(cx, |page, cx| page.open_detail(&target, cx));
        })
        .child(chevron);
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .when(forward, |side| side.right(px(ARROW_INSET)))
        .when(!forward, |side| side.left(px(ARROW_INSET)))
        .flex()
        .items_center()
        .child(button)
        .into_any_element()
}
