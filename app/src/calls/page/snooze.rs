use chrono::{Duration as ChronoDuration, Local, NaiveTime, TimeZone};
use gpui_kit::MouseButton;

use super::super::*;
use super::Page;

const CUSTOM_SNOOZE_TIMES: [(u32, u32, &str); 4] = [
    (9, 0, "09:00"),
    (13, 0, "13:00"),
    (17, 30, "17:30"),
    (21, 0, "21:00"),
];

pub(super) fn next_deck_until(bench: &WeakEntity<Workbench>, cx: &App) -> u64 {
    if let Some(until) = bench.upgrade().and_then(|bench| {
        let read = bench.read(cx);
        read.view_at(&read.place())
            .and_then(|v| v.attention.as_ref())
            .and_then(|a| a.next_deck_at)
    }) {
        if until > ui::time::now_ms() {
            return until;
        }
    }
    let now = Local::now();
    let today = now.date_naive();
    for (h, m) in [(10, 30), (17, 30)] {
        if let Some(naive) = NaiveTime::from_hms_opt(h, m, 0).map(|t| today.and_time(t)) {
            if let Some(dt) = Local.from_local_datetime(&naive).single() {
                if dt > now {
                    return dt.timestamp_millis().max(0) as u64;
                }
            }
        }
    }
    let tomorrow = today + ChronoDuration::days(1);
    NaiveTime::from_hms_opt(10, 30, 0)
        .and_then(|t| Local.from_local_datetime(&tomorrow.and_time(t)).single())
        .map(|dt| dt.timestamp_millis().max(0) as u64)
        .unwrap_or_else(|| ui::time::now_ms() + 3_600_000)
}

fn tomorrow_morning_until() -> u64 {
    let tomorrow = Local::now().date_naive() + ChronoDuration::days(1);
    NaiveTime::from_hms_opt(9, 0, 0)
        .and_then(|t| Local.from_local_datetime(&tomorrow.and_time(t)).single())
        .map(|dt| dt.timestamp_millis().max(0) as u64)
        .unwrap_or_else(|| ui::time::now_ms() + 12 * 3_600_000)
}

fn custom_snooze_days() -> Vec<(String, chrono::NaiveDate)> {
    let today = Local::now().date_naive();
    (0..4)
        .map(|offset| {
            let date = today + ChronoDuration::days(offset);
            let label = date.format("%a %-d").to_string();
            (label, date)
        })
        .collect()
}

fn custom_snooze_until(day_ix: usize, time_ix: usize) -> (u64, String) {
    let days = custom_snooze_days();
    let (day_label, date) = days
        .get(day_ix)
        .or_else(|| days.first())
        .cloned()
        .unwrap_or_else(|| (String::new(), Local::now().date_naive()));
    let (h, m, time_label) = CUSTOM_SNOOZE_TIMES
        .get(time_ix)
        .copied()
        .unwrap_or(CUSTOM_SNOOZE_TIMES[0]);
    let ts = NaiveTime::from_hms_opt(h, m, 0)
        .and_then(|t| Local.from_local_datetime(&date.and_time(t)).single())
        .map(|dt| dt.timestamp_millis().max(0) as u64)
        .unwrap_or_else(|| ui::time::now_ms() + 3_600_000);
    let short_day = day_label.split_whitespace().next().unwrap_or(&day_label);
    (ts, format!("{short_day} {time_label}"))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn snooze_dropdown(
    call: &PersonCall,
    custom_open: bool,
    day_ix: usize,
    time_ix: usize,
    page: &WeakEntity<Page>,
    bench: &WeakEntity<Workbench>,
    t: &Tokens,
    cx: &App,
) -> AnyElement {
    let hover = t.surface_hover;
    let ink = t.text_primary;
    let deck_until = next_deck_until(bench, cx);
    let deck_clock = ui::time::clock(deck_until);
    let hour_until = ui::time::now_ms() + 3_600_000;
    let hour_clock = ui::time::clock(hour_until);
    let tom_until = tomorrow_morning_until();
    let tom_clock = ui::time::clock(tom_until);

    let preset_row = |id: &'static str, title: String, hint: String, until: u64, toast: String| {
        let (page, bench, call_id) = (page.clone(), bench.clone(), call.id.clone());
        BaseButton::new(id)
            .w_full()
            .h(px(30.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(8.))
            .rounded(px(5.))
            .text_size(theme::ui_text(13.))
            .text_color(t.text_primary)
            .hover(move |s| s.bg(hover))
            .on_click(move |_, _, cx| {
                let _ = page.update(cx, |page, cx| page.close_overlays(cx));
                let _ = bench.update(cx, |bench, cx| {
                    bench.snooze_call_deck(&call_id, until, toast.clone(), cx);
                });
            })
            .child(div().flex_1().child(title))
            .child(
                div()
                    .text_size(theme::ui_text(12.))
                    .font_features(theme::tabular())
                    .text_color(t.text_tertiary)
                    .child(hint),
            )
    };

    let page_custom = page.clone();
    let custom_toggle = BaseButton::new("calls-snooze-custom-toggle")
        .w_full()
        .h(px(30.))
        .px(px(10.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(px(5.))
        .text_size(theme::ui_text(13.))
        .text_color(t.text_primary)
        .hover(move |s| s.bg(hover))
        .on_click(move |_, _, cx| {
            let _ = page_custom.update(cx, |page, cx| {
                page.snooze_custom = !page.snooze_custom;
                cx.notify();
            });
        })
        .child(div().flex_1().child(t!("Custom")))
        .child(
            ui::icon(Icon::Chevron, 11.)
                .text_color(t.text_tertiary)
                .when(custom_open, |ic| {
                    ic.with_transformation(gpui_kit::Transformation::rotate(gpui_kit::Radians(
                        std::f32::consts::FRAC_PI_2,
                    )))
                }),
        );

    let custom_panel = custom_open.then(|| {
        let days = custom_snooze_days();
        let day_btns = days.into_iter().enumerate().map(|(ix, (label, _))| {
            let on = ix == day_ix;
            let page = page.clone();
            BaseButton::new(SharedString::from(format!("calls-snz-day-{ix}")))
                .flex_1()
                .h(px(26.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .border(theme::border())
                .text_size(theme::ui_text(12.))
                .map(|b| match on {
                    true => b
                        .bg(t.surface_chosen)
                        .border_color(t.border_strong)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ink),
                    false => b
                        .bg(t.surface_sunken)
                        .border_color(t.line_soft)
                        .text_color(t.text_secondary)
                        .hover(move |s| s.bg(hover)),
                })
                .on_click(move |_, _, cx| {
                    let _ = page.update(cx, |page, cx| {
                        page.snooze_day = ix;
                        cx.notify();
                    });
                })
                .child(label)
        });
        let time_btns = CUSTOM_SNOOZE_TIMES
            .iter()
            .enumerate()
            .map(|(ix, (_, _, label))| {
                let on = ix == time_ix;
                let page = page.clone();
                BaseButton::new(SharedString::from(format!("calls-snz-time-{ix}")))
                    .flex_1()
                    .h(px(26.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .border(theme::border())
                    .text_size(theme::ui_text(12.))
                    .font_features(theme::tabular())
                    .map(|b| match on {
                        true => b
                            .bg(t.surface_chosen)
                            .border_color(t.border_strong)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(ink),
                        false => b
                            .bg(t.surface_sunken)
                            .border_color(t.line_soft)
                            .text_color(t.text_secondary)
                            .hover(move |s| s.bg(hover)),
                    })
                    .on_click(move |_, _, cx| {
                        let _ = page.update(cx, |page, cx| {
                            page.snooze_time = ix;
                            cx.notify();
                        });
                    })
                    .child(*label)
            });
        let (until, chosen_label) = custom_snooze_until(day_ix, time_ix);
        let (page_apply, bench_apply, call_id) = (page.clone(), bench.clone(), call.id.clone());
        let accent = t.accent;
        let apply = BaseButton::new("calls-snz-custom-apply")
            .h(px(26.))
            .px(px(6.))
            .flex()
            .items_center()
            .rounded(px(5.))
            .text_size(theme::ui_text(12.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(accent)
            .hover(move |s| s.bg(hover))
            .child(t!("Snooze until {when}", when = chosen_label.clone()))
            .on_click(move |_, _, cx| {
                let _ = page_apply.update(cx, |page, cx| page.close_overlays(cx));
                let toast = t!("Snoozed until {when}", when = chosen_label);
                let _ = bench_apply.update(cx, |bench, cx| {
                    bench.snooze_call_deck(&call_id, until, toast, cx);
                });
            });
        div()
            .pt(px(6.))
            .mt(px(4.))
            .border_t(theme::border())
            .border_color(t.line_soft)
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(div().flex().gap(px(4.)).children(day_btns))
            .child(div().flex().gap(px(4.)).children(time_btns))
            .child(div().pt(px(2.)).flex().justify_end().child(apply))
    });

    let page_bg = page.clone();
    div()
        .id("calls-snooze-backdrop")
        .absolute()
        .inset_0()
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            let _ = page_bg.update(cx, |page, cx| page.close_overlays(cx));
        })
        .child(
            div()
                .id("calls-snooze-menu")
                .absolute()
                .top(px(40.))
                .right(px(10.))
                .w(px(210.))
                .p(px(5.))
                .rounded(px(10.))
                .bg(t.surface_raised)
                .border(theme::border())
                .border_color(t.border_strong)
                .shadow(t.shadow_float())
                .flex()
                .flex_col()
                .gap(px(2.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(preset_row(
                    "calls-snz-deck",
                    t!("Next deck").to_owned(),
                    deck_clock.clone(),
                    deck_until,
                    t!("Snoozed to the {time} deck", time = deck_clock),
                ))
                .child(preset_row(
                    "calls-snz-1h",
                    t!("In 1 hour").to_owned(),
                    hour_clock.clone(),
                    hour_until,
                    t!("Snoozed for 1 hour, back at {time}", time = hour_clock),
                ))
                .child(preset_row(
                    "calls-snz-tom",
                    t!("Tomorrow").to_owned(),
                    tom_clock.clone(),
                    tom_until,
                    t!("Snoozed until tomorrow {time}", time = tom_clock),
                ))
                .child(custom_toggle)
                .children(custom_panel),
        )
        .into_any_element()
}
