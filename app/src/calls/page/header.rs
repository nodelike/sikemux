use gpui_kit::StatefulInteractiveElement;

use super::super::prose;
use super::super::*;
use super::Page;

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
                .px(px(12.))
                .flex()
                .items_center()
                .gap(px(6.)),
        )
}

/// The way back from an ask: to the Work the page was opened from, else to the list of asks.
fn back_button(from_work: bool, page: &WeakEntity<Page>, t: &Tokens) -> impl IntoElement {
    let hover = t.surface_hover;
    let ink = t.text_primary;
    let page_back = page.clone();
    BaseButton::new("calls-detail-back")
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
            let _ = page_back.update(cx, |page, cx| {
                if !page.back_to_work(cx) {
                    page.back_to_list(cx);
                }
            });
        })
        .child(ui::icon(Icon::ArrowLeft, 13.))
        .child(match from_work {
            true => t!("Work"),
            false => t!("Asks"),
        })
}

pub(super) fn list_header(
    active_count: usize,
    from_work: bool,
    page: &WeakEntity<Page>,
    t: &Tokens,
) -> gpui_kit::Div {
    header_bar(
        div()
            .flex()
            .items_center()
            .children(from_work.then(|| back_button(true, page, t)))
            .child(list::header_label(active_count, t).pl(px(10.))),
        t,
    )
}

pub(super) fn detail_header(
    call: &PersonCall,
    nav: Option<&(usize, usize, Option<String>, Option<String>)>,
    snooze_open: bool,
    from_work: bool,
    page: &WeakEntity<Page>,
    bench: &WeakEntity<Workbench>,
    cx: &App,
) -> gpui_kit::Div {
    let t = &Tokens::get(cx).clone();
    let hover = t.surface_hover;
    let ink = t.text_primary;
    let back = back_button(from_work, page, t);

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
                .line_height(relative(ui::LABEL_LINE))
                .text_size(theme::ui_text(12.5))
                .text_color(t.text_secondary)
                .child(prose::plain_name(call)),
        );

    let right: AnyElement = match nav {
        Some((pos, total, prev, next)) => {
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
                    row.child(pager(*pos, *total, prev.clone(), next.clone(), page, t))
                })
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

/// The open ask's place among the others, between the arrows that step through them. At either end
/// the arrow that leads nowhere stays, dimmed, so nothing beside it moves.
fn pager(
    pos: usize,
    total: usize,
    prev: Option<String>,
    next: Option<String>,
    page: &WeakEntity<Page>,
    t: &Tokens,
) -> impl IntoElement {
    div()
        .flex_none()
        .flex()
        .items_center()
        .child(step_button(prev, false, page, t))
        .child(
            div()
                .px(px(3.))
                .text_size(theme::ui_text(11.5))
                .font_features(theme::tabular())
                .text_color(t.text_secondary)
                .whitespace_nowrap()
                .child(t!("{pos} / {total}", pos = pos, total = total)),
        )
        .child(step_button(next, true, page, t))
}

fn step_button(
    target: Option<String>,
    forward: bool,
    page: &WeakEntity<Page>,
    t: &Tokens,
) -> impl IntoElement {
    let (id, glyph, tip) = match forward {
        true => ("calls-detail-next", Icon::Chevron, t!("Next ask")),
        false => ("calls-detail-prev", Icon::ChevronLeft, t!("Previous ask")),
    };
    let hover = t.surface_hover;
    let page = page.clone();
    BaseButton::new(id)
        .accessibility_label(tip)
        .disabled(target.is_none())
        .size(px(24.))
        .flex_none()
        .rounded(radius_2())
        .text_color(match target {
            Some(_) => t.text_primary,
            None => t.text_tertiary,
        })
        .tooltip(ui::tooltip(tip))
        .when_some(target, |button, target| {
            button
                .hover(move |style| style.bg(hover))
                .on_click(move |_, window, cx| {
                    let _ = page.update(cx, |page, cx| {
                        page.open_detail(&target, cx);
                        // Back to the ask, so ← and → go on from here.
                        page.focus.focus(window, cx);
                    });
                })
        })
        .child(ui::icon(glyph, 14.))
}
