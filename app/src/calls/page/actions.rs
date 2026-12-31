use super::super::*;
use super::Page;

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
