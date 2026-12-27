use sikemux_view::calls::CallOption;

use super::super::*;
use super::{kbd_chip, Page};
use crate::theme::{TEXT_SM, TEXT_XS};
use crate::ui::selectable;

/// The height of an option's first line, which its mark, tag and key centre on.
const LINE: f32 = 20.;

pub(super) fn format_option_label(ix: usize, label: &str) -> String {
    format!(
        "{} · {}",
        sikemux_view::calls::option_letter(ix),
        sikemux_view::calls::strip_option_prefix(ix, label)
    )
}

pub(super) fn tiles(
    call: &PersonCall,
    chosen: &[String],
    sending: bool,
    through: Through,
    t: &Tokens,
) -> gpui_kit::Div {
    let tiles = call.options.iter().enumerate().map(|(ix, option)| {
        let on = chosen.contains(&option.id);
        tile(call, (ix, option), on, sending, through, t)
    });
    div().flex().flex_col().gap(px(6.)).children(tiles)
}

fn tile(
    call: &PersonCall,
    (ix, option): (usize, &CallOption),
    on: bool,
    sending: bool,
    through: Through,
    t: &Tokens,
) -> AnyElement {
    let Through { cards, .. } = through;
    let picked = call.pick.as_ref() == Some(&option.id);
    let num_key = (ix < 9).then(|| kbd_chip(&(ix + 1).to_string(), false, t));
    let (cards, held, id) = (cards.clone(), call.clone(), option.id.clone());
    let hover = t.surface_hover;
    let title = div()
        .w_full()
        .flex()
        .items_start()
        .gap(px(8.))
        .child(
            div()
                .flex()
                .items_center()
                .h(theme::ui_text(LINE))
                .child(radio(on, t)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(theme::ui_text(TEXT_SM))
                .line_height(theme::ui_text(LINE))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(format_option_label(ix, &option.label)),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.))
                .h(theme::ui_text(LINE))
                .children(picked.then(|| pick_tag(t)))
                .children(num_key),
        );
    let reason = option.detail.as_ref().map(|detail| {
        div()
            .w_full()
            .mt(px(2.))
            .pl(px(22.))
            .text_size(theme::ui_text(TEXT_XS))
            .line_height(theme::ui_text(17.))
            .text_color(t.text_tertiary)
            .child(selectable::plain(
                SharedString::from(format!("call-option-detail-{}-{ix}", call.id)),
                detail.clone(),
            ))
    });
    BaseButton::new(SharedString::from(format!("call-option-{}-{ix}", call.id)))
        .w_full()
        .px(px(11.))
        .py(SPACE_2)
        .flex()
        .flex_col()
        .rounded(radius_2())
        .border(theme::border())
        .disabled(sending)
        .map(|tile| match on {
            true => tile.bg(t.accent.opacity(0.12)).border_color(t.accent),
            false => (tile.bg(t.surface_composer).border_color(t.line))
                .hover(move |style| style.bg(hover)),
        })
        .on_click(move |click, window, cx| {
            if selectable::selected_by(click, window, cx) {
                return;
            }
            cards.update(cx, |cards, cx| cards.choose(&held, &id, cx));
        })
        .child(title)
        .children(reason)
        .into_any_element()
}

fn pick_tag(t: &Tokens) -> ui::Tag {
    ui::Tag::new(t!("Pick"))
        .mark(ui::chief_mark(11.))
        .ink(t.accent)
}

pub(super) fn deck_actions(
    call: &PersonCall,
    page: &WeakEntity<Page>,
    through: Through,
    cx: &App,
) -> gpui_kit::Div {
    let t = Tokens::get(cx);
    let bench = through.bench;
    let (chosen, sending, active_opt) = {
        let cards = through.cards.read(cx);
        (
            cards.chosen(call),
            cards.sending(&call.id),
            cards.effective_pick(call).cloned(),
        )
    };
    let composer_busy = bench
        .upgrade()
        .is_some_and(|b| b.read(cx).composer_busy(&call.id, cx));
    let takeover_state = call.tab.as_ref().and_then(|tab| {
        bench
            .upgrade()
            .map(|strong| tab_takeover_state(strong.read(cx), through.target.place(), tab, cx))
    });
    let later = later_button(call, page, sending, t);

    let main_btn: Option<AnyElement> = if composer_busy {
        let (bench_send, owner) = (bench.clone(), reply::owner(&call.id));
        let label = if let Some(opt) = chosen
            .first()
            .and_then(|id| call.options.iter().find(|o| &o.id == id))
        {
            t!("Send with {label}", label = short_option_label(opt))
        } else {
            t!("Send reply").to_owned()
        };
        Some(
            accent_deck_button(
                SharedString::from(format!("call-deck-send-{}", call.id)),
                label,
                Some("⏎"),
                sending,
                t,
            )
            .on_click(move |_, window, cx| {
                let _ = bench_send.update(cx, |bench, cx| bench.send(&owner, false, window, cx));
            })
            .into_any_element(),
        )
    } else if let (Some(tab), true) = (call.tab.as_ref(), chosen.is_empty()) {
        match takeover_state {
            Some(TabTakeoverState::Projected) => {
                let (bench_done, id_done, owner_done, tab_done) = (
                    bench.clone(),
                    call.id.clone(),
                    tab.agent_id.clone(),
                    tab.tab_id.clone(),
                );
                Some(
                    accent_deck_button(
                        SharedString::from(format!("call-deck-done-{}", call.id)),
                        t!("Done, hand back to @{name}", name = call.asker.name),
                        Some("⏎"),
                        sending,
                        t,
                    )
                    .on_click(move |_, _, cx| {
                        let _ = bench_done.update(cx, |bench, cx| {
                            bench.finish_takeover(Some(&id_done), &owner_done, &tab_done, cx)
                        });
                    })
                    .into_any_element(),
                )
            }
            _ => {
                let (bench_take, id_take) = (bench.clone(), call.id.clone());
                Some(
                    accent_deck_button(
                        SharedString::from(format!("call-deck-take-{}", call.id)),
                        t!("Take over live").to_owned(),
                        Some("⏎"),
                        sending,
                        t,
                    )
                    .on_click(move |_, _, cx| {
                        let _ = bench_take
                            .update(cx, |bench, cx| bench.take_over_call_tab(&id_take, cx));
                    })
                    .into_any_element(),
                )
            }
        }
    } else if names_simulator(call) && chosen.is_empty() {
        let (bench_open, id_open) = (bench.clone(), call.id.clone());
        Some(
            accent_deck_button(
                SharedString::from(format!("call-deck-simulator-{}", call.id)),
                t!("Open simulator").to_owned(),
                Some("⏎"),
                sending,
                t,
            )
            .on_click(move |_, _, cx| {
                let _ = bench_open.update(cx, |bench, cx| bench.open_call_front(&id_open, cx));
            })
            .into_any_element(),
        )
    } else if let Some(opt) = active_opt.as_ref() {
        let short = short_option_label(opt);
        let (bench_go, id_go) = (bench.clone(), call.id.clone());
        let label = t!("Go with {label}", label = short);
        Some(
            accent_deck_button(
                SharedString::from(format!("call-deck-go-{}", call.id)),
                label,
                Some("⏎"),
                sending,
                t,
            )
            .on_click(move |_, _, cx| {
                let _ = bench_go.update(cx, |bench, cx| {
                    bench.commit_deck_pick(&id_go, cx);
                });
            })
            .into_any_element(),
        )
    } else {
        None
    };

    div()
        .flex_none()
        .w_full()
        .min_w_0()
        .pt(px(10.))
        .pb(px(10.))
        .flex()
        .items_center()
        .justify_end()
        .gap(px(8.))
        .children(later)
        .children(main_btn)
}

/// Puts the call off to the next deck; a snoozed call has none.
pub(super) fn later_button(
    call: &PersonCall,
    page: &WeakEntity<Page>,
    sending: bool,
    t: &Tokens,
) -> Option<AnyElement> {
    if call.snoozed() {
        return None;
    }
    let (hover, ink) = (t.surface_hover, t.text_primary);
    let (page, id) = (page.clone(), call.id.clone());
    Some(
        BaseButton::new(SharedString::from(format!("call-deck-later-{}", call.id)))
            .h(px(30.))
            .px(px(12.))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(7.))
            .rounded(px(7.))
            .text_size(theme::ui_text(13.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.text_secondary)
            .hover(move |s| s.bg(hover).text_color(ink))
            .disabled(sending)
            .on_click(move |_, _, cx| {
                let _ = page.update(cx, |page, cx| page.snooze_to_next_deck(&id, cx));
            })
            .child(t!("Later"))
            .child(kbd_chip("S", false, t))
            .into_any_element(),
    )
}

pub(super) fn names_simulator(call: &PersonCall) -> bool {
    matches!(
        call.front,
        Some(sikemux_view::calls::CallFront::Simulator { named: true, .. })
    )
}

pub(super) fn accent_deck_button(
    id: SharedString,
    label: String,
    kbd: Option<&str>,
    disabled: bool,
    t: &Tokens,
) -> BaseButton {
    let hover = t.accent.opacity(0.9);
    BaseButton::new(id)
        .h(px(30.))
        .px(px(12.))
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(px(7.))
        .bg(t.accent)
        .text_size(theme::ui_text(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t.on_accent)
        .disabled(disabled)
        .when(!disabled, |b| b.hover(move |s| s.bg(hover)))
        .child(div().min_w_0().truncate().child(label))
        .children(kbd.map(|k| kbd_chip(k, true, t)))
}

#[cfg(test)]
mod tests {
    use super::format_option_label;

    #[test]
    fn format_option_label_never_repeats_leading_letter_or_number_prefix() {
        assert_eq!(format_option_label(0, "A · Drop icons"), "A · Drop icons");
        assert_eq!(
            format_option_label(1, "B. Group by host"),
            "B · Group by host"
        );
        assert_eq!(format_option_label(2, "C) Flat list"), "C · Flat list");
        assert_eq!(format_option_label(0, "Option A: Keep"), "A · Keep");
        assert_eq!(format_option_label(0, "Allow"), "A · Allow");
        assert_eq!(format_option_label(0, "Add a rule"), "A · Add a rule");
        assert_eq!(
            format_option_label(1, "Build Option A"),
            "B · Build Option A"
        );
        assert_eq!(format_option_label(0, "A"), "A · A");
    }
}
