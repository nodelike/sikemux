use sikemux_view::calls::CallOption;

use super::super::prose::{dragged_over, InPick};
use super::super::*;
use super::Page;
use crate::theme::{TEXT_2XS, TEXT_SM, TEXT_XS};
use crate::ui::selectable;

/// The height of an option's first line, which its mark and tag centre on.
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
    mut in_pick: Option<InPick>,
    through: Through,
    t: &Tokens,
    cx: &App,
) -> gpui_kit::Div {
    let waiting = through.cards.read(cx).waits_for_update(call);
    let tiles = call.options.iter().enumerate().map(|(ix, option)| {
        let on = chosen.contains(&option.id);
        let against = match call.pick.as_ref() == Some(&option.id) {
            true => in_pick.take(),
            false => None,
        };
        let state = (on, waiting, sending);
        tile(call, (ix, option), state, against, through, t)
    });
    div().flex().flex_col().gap(px(6.)).children(tiles)
}

fn tile(
    call: &PersonCall,
    (ix, option): (usize, &CallOption),
    (on, waiting, sending): (bool, bool, bool),
    against: Option<InPick>,
    through: Through,
    t: &Tokens,
) -> AnyElement {
    let Through { cards, .. } = through;
    let picked = call.pick.as_ref() == Some(&option.id);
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
                .text_color(match waiting {
                    true => t.text_tertiary,
                    false => t.text_primary,
                })
                .child(format_option_label(ix, &option.label)),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.))
                .h(theme::ui_text(LINE))
                .children(picked.then(|| pick_tag(waiting, t))),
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
    let select = against.as_ref().map(|against| against.select.clone());
    let against = against.map(|against| against.line.w_full().mt(px(5.)).pl(px(22.)));
    BaseButton::new(SharedString::from(format!("call-option-{}-{ix}", call.id)))
        .w_full()
        .px(px(11.))
        .py(SPACE_2)
        .flex()
        .flex_col()
        .rounded(radius_2())
        .border(theme::border())
        .disabled(sending || waiting)
        .bg(t.surface_composer)
        .border_color(t.line)
        .hover(move |style| style.bg(hover))
        .on_click(move |click, window, cx| {
            if selectable::selected_by(click, window, cx) || dragged_over(select.as_ref(), click) {
                return;
            }
            cards.update(cx, |cards, cx| cards.choose(&held, &id, cx));
        })
        .child(title)
        .children(reason)
        .children(against)
        .into_any_element()
}

fn pick_tag(waiting: bool, t: &Tokens) -> AnyElement {
    if waiting {
        return div()
            .flex()
            .items_center()
            .gap(px(5.))
            .px(px(7.))
            .text_size(theme::ui_text(TEXT_2XS))
            .font_weight(FontWeight::MEDIUM)
            .text_color(t.text_tertiary)
            .child(ui::chief_mark(11.))
            .child(t!("Pick"))
            .into_any_element();
    }
    ui::Tag::new(t!("Pick"))
        .mark(ui::chief_mark(11.))
        .ink(t.accent)
        .into_any_element()
}

/// The room the updating line keeps; on a narrower desk the buttons go under it.
const STATUS_LEAST: f32 = 240.;

pub(super) fn deck_actions(
    call: &PersonCall,
    page: &WeakEntity<Page>,
    through: Through,
    cx: &App,
) -> Option<gpui_kit::Div> {
    let t = Tokens::get(cx);
    let bench = through.bench;
    // While an answer is being written, the composer's own buttons are the ones to press.
    if (bench.upgrade()).is_some_and(|bench| bench.read(cx).composer_busy(&call.id, cx)) {
        return None;
    }
    let (chosen, sending, active_opt, waiting) = {
        let cards = through.cards.read(cx);
        (
            cards.chosen(call),
            cards.sending(&call.id),
            cards.effective_pick(call).cloned(),
            cards.waits_for_update(call),
        )
    };
    let takeover_state = call.tab.as_ref().and_then(|tab| {
        bench
            .upgrade()
            .map(|strong| tab_takeover_state(strong.read(cx), through.target.place(), tab, cx))
    });
    let later = later_button(call, page, sending, t);

    let main_btn: Option<AnyElement> = if waiting {
        Some(answer_anyway_button(call, through.cards, t).into_any_element())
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

    let status = updating::pill(call, through.target, 11.5_f32.into(), bench, cx)
        .and_then(|agent| updating::status(call, agent, None, 11.5_f32.into(), bench, cx));
    Some(
        div()
            .flex_none()
            .w_full()
            .min_w_0()
            .pt(px(10.))
            .pb(px(10.))
            .flex()
            .flex_wrap()
            .items_center()
            .justify_end()
            .gap(px(8.))
            .children(status.map(|status| {
                div()
                    .flex()
                    .flex_grow(1.)
                    .flex_basis(px(STATUS_LEAST))
                    .min_w_0()
                    .child(status)
            }))
            .child(
                div()
                    .max_w_full()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .children(later)
                    .children(main_btn),
            ),
    )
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
            .into_any_element(),
    )
}

fn answer_anyway_button(call: &PersonCall, cards: &Entity<Cards>, t: &Tokens) -> BaseButton {
    let hover = t.surface_hover;
    let (cards, call) = (cards.clone(), call.clone());
    BaseButton::new(SharedString::from(format!("call-deck-anyway-{}", call.id)))
        .h(px(30.))
        .px(px(12.))
        .flex()
        .flex_none()
        .items_center()
        .rounded(px(7.))
        .border(theme::border())
        .border_color(t.border)
        .text_size(theme::ui_text(13.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(t.text_primary)
        .hover(move |style| style.bg(hover))
        .on_click(move |_, _, cx| {
            cards.update(cx, |cards, cx| cards.answer_anyway(&call, cx));
        })
        .accessibility_label(t!("Answer anyway"))
        .child(t!("Answer anyway"))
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
        .line_height(gpui::relative(crate::ui::LABEL_LINE))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t.on_accent)
        .disabled(disabled)
        .when(!disabled, |b| b.hover(move |s| s.bg(hover)))
        .child(div().min_w_0().truncate().child(label))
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
