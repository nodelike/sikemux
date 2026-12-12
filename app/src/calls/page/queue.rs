use std::rc::Rc;

use super::super::prose;
use super::super::*;
use super::{Page, COLUMN, SIDE};

#[allow(clippy::too_many_arguments)]
pub(super) fn queue_list(
    calls: &[PersonCall],
    snoozed: &[PersonCall],
    forwarded: &[PersonCall],
    snoozed_open: bool,
    waiting_open: bool,
    page: &WeakEntity<Page>,
    through: Through,
    cx: &App,
) -> gpui_kit::Div {
    let page_open = page.clone();
    let on_open: list::OnOpen = Rc::new(move |id, cx| {
        let _ = page_open.update(cx, |page, cx| page.open_detail(id, cx));
    });
    let page_toggle = page.clone();
    let on_toggle: list::OnToggle = Rc::new(move |cx| {
        let _ = page_toggle.update(cx, |page, cx| {
            page.snoozed_open = !page.snoozed_open;
            cx.notify();
        });
    });
    let Some(bench) = through.bench.upgrade() else {
        return div();
    };
    let t = Tokens::get(cx);
    let waiting = waiting_on_teammates_tray(
        "call-list-waiting",
        forwarded,
        waiting_open,
        page,
        through.bench,
        t,
        cx,
    );
    let content = list::AsksList::new(
        "call-list",
        calls,
        through.target,
        through.bench,
        bench.read(cx),
        on_open,
        list::snooze_on_bench(through.bench),
    )
    .snoozed(snoozed, snoozed_open, on_toggle)
    .empty_state(forwarded.is_empty())
    .render(cx);

    div()
        .w_full()
        .max_w(px(COLUMN + 2. * SIDE))
        .mx_auto()
        .px(px(12.))
        .pt(px(4.))
        .pb(px(40.))
        .child(content)
        .children(waiting)
}

fn waiting_on_teammates_tray(
    id_prefix: &'static str,
    forwarded: &[PersonCall],
    open: bool,
    page: &WeakEntity<Page>,
    bench: &WeakEntity<Workbench>,
    t: &Tokens,
    cx: &App,
) -> Option<AnyElement> {
    if forwarded.is_empty() {
        return None;
    }
    let hover = t.surface_hover;
    let ink = t.text_primary;
    let page_toggle = page.clone();
    let head = BaseButton::new(SharedString::from(format!("{id_prefix}-toggle")))
        .w_full()
        .h(px(30.))
        .px(px(2.))
        .flex()
        .items_center()
        .gap(px(8.))
        .on_click(move |_, _, cx| {
            let _ = page_toggle.update(cx, |page, cx| {
                page.waiting_open = !page.waiting_open;
                cx.notify();
            });
        })
        .child(
            div()
                .text_size(theme::ui_text(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_tertiary)
                .child(t!("WAITING ON TEAMMATES")),
        )
        .child(
            div()
                .text_size(theme::ui_text(11.))
                .font_features(theme::tabular())
                .text_color(t.text_secondary)
                .child(forwarded.len().to_string()),
        )
        .child(div().flex_1().h(theme::border()).bg(t.border))
        .child(
            ui::icon(Icon::Chevron, 11.)
                .text_color(t.text_tertiary)
                .when(open, |ic| {
                    ic.with_transformation(gpui_kit::Transformation::rotate(gpui_kit::Radians(
                        std::f32::consts::FRAC_PI_2,
                    )))
                }),
        );

    let read = bench.upgrade();
    let rows: Vec<AnyElement> = if open {
        forwarded
            .iter()
            .map(|call| {
                let Some(fwd) = &call.forwarded else {
                    return div().into_any_element();
                };
                let face = read
                    .as_ref()
                    .map(|b| crate::task_list::face(&fwd.to, 18., &b.read(cx).asks, cx))
                    .unwrap_or_else(|| {
                        ui::initials(&fwd.to.name, &fwd.to.member, 18., cx).into_any_element()
                    });
                let first = fwd
                    .to
                    .name
                    .split_whitespace()
                    .next()
                    .unwrap_or(&fwd.to.name);
                let sub = if fwd.queued {
                    t!("queued for {who}, host asleep", who = first)
                } else {
                    t!(
                        "with {who} · {age}",
                        who = first,
                        age = ui::time::age(fwd.at)
                    )
                };
                let (bench_take, call_id, tm_name) =
                    (bench.clone(), call.id.clone(), fwd.to.name.clone());
                let take =
                    BaseButton::new(SharedString::from(format!("{id_prefix}-take-{}", call.id)))
                        .h(px(22.))
                        .px(px(8.))
                        .flex()
                        .flex_none()
                        .items_center()
                        .rounded(radius_2())
                        .border(theme::border())
                        .border_color(t.border)
                        .text_size(theme::ui_text(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .hover(move |s| s.bg(hover).text_color(ink))
                        .on_click(move |_, _, cx| {
                            let _ = bench_take.update(cx, |bench, cx| {
                                bench.reclaim_forwarded_ask(&call_id, &tm_name, cx);
                            });
                        })
                        .child(t!("Answer myself"));
                div()
                    .w_full()
                    .min_h(px(36.))
                    .px(px(4.))
                    .border_b(theme::border())
                    .border_color(t.line_soft)
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .child(
                        div()
                            .size(px(18.))
                            .rounded_full()
                            .overflow_hidden()
                            .flex_none()
                            .child(face),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(theme::ui_text(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.text_primary)
                            .child(prose::plain_name(call)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(theme::ui_text(12.))
                            .text_color(t.text_tertiary)
                            .child(sub),
                    )
                    .child(take)
                    .into_any_element()
            })
            .collect()
    } else {
        Vec::new()
    };

    Some(
        div()
            .w_full()
            .mt(px(12.))
            .flex()
            .flex_col()
            .child(head)
            .children(rows)
            .into_any_element(),
    )
}
