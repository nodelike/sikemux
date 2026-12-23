//! Inline cleaned dictation strip rendered inside a chat's composer card.

use std::rc::Rc;

use gpui_kit::base::Button as BaseButton;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, FontWeight, Hsla, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window,
};
use sikemux_view::voice::DictationProvider;

use crate::icons::Icon;
use crate::theme::{
    self, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, TEXT_2XS, TEXT_2XS_H, TEXT_XS,
};
use crate::ui::{self, IconButton};
use crate::voice::orb::{format_elapsed_ms, waveform_bars};

pub type Act = Rc<dyn Fn(&mut Window, &mut App)>;

/// Snapshot of an active inline dictation session for a single composer.
pub struct InlineDictation {
    pub partial: SharedString,
    pub polishing: bool,
    pub provider: DictationProvider,
    pub polish_enabled: bool,
    pub elapsed_ms: u64,
    pub phase_t: f32,
    pub on_discard: Act,
    pub on_keep: Act,
    pub on_send: Act,
}

/// Renders the inline dictation card inside the composer when recording or polishing.
pub fn panel(info: InlineDictation, cx: &App) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let accent_tint = Hsla {
        a: 0.10,
        ..t.accent
    };
    let accent_edge = Hsla {
        a: 0.28,
        ..t.accent
    };
    let is_local = info.provider == DictationProvider::LocalParakeet;
    let hint_text = if info.polishing {
        t!("Cleaning up with your team's words…")
    } else if info.polish_enabled {
        t!("Cleaning up with your team's words")
    } else {
        t!("Listening")
    };

    let preview = if info.partial.is_empty() {
        ui::text(
            if info.polishing {
                t!("Finishing transcript…")
            } else {
                t!("Speak naturally…")
            },
            13.5,
            FontWeight::NORMAL,
        )
        .text_color(t.text_tertiary)
        .into_any_element()
    } else {
        div()
            .text_size(px(14.))
            .line_height(px(21.))
            .text_color(t.text_primary)
            .child(info.partial.clone())
            .into_any_element()
    };

    let on_discard = info.on_discard;
    let on_keep = info.on_keep;
    let on_send = info.on_send;

    div()
        .mb(SPACE_2)
        .px(SPACE_2H)
        .py(SPACE_2)
        .rounded(theme::radius_2())
        .bg(accent_tint)
        .border(crate::theme::border())
        .border_color(accent_edge)
        .flex()
        .flex_col()
        .gap(SPACE_1H)
        .child(
            // Header row: cleanup hint + offline/local Parakeet badge if active.
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(SPACE_2)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(SPACE_1H)
                        .child(ui::icon(Icon::Sparkle, 12.).text_color(t.accent))
                        .child(
                            ui::text(hint_text, TEXT_2XS_H, FontWeight::MEDIUM)
                                .text_color(t.accent),
                        ),
                )
                .when(is_local, |row| {
                    row.child(
                        div()
                            .px(SPACE_1H)
                            .py(px(1.5))
                            .rounded_full()
                            .bg(t.surface_raised)
                            .border(crate::theme::border())
                            .border_color(t.border)
                            .child(
                                ui::text(t!("Local Parakeet"), TEXT_2XS, FontWeight::MEDIUM)
                                    .text_color(t.text_tertiary),
                            ),
                    )
                }),
        )
        .child(preview)
        .child(
            // Controls row: animated waveform + elapsed timer on left, Discard / Keep / Send on right.
            div()
                .pt(SPACE_1)
                .flex()
                .items_center()
                .justify_between()
                .gap(SPACE_2)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(SPACE_2)
                        .child(waveform_bars(
                            &[7., 13., 17., 11., 8.],
                            2.5,
                            2.5,
                            if info.polishing { t.warn } else { t.accent },
                            (!info.polishing).then_some(info.phase_t),
                        ))
                        .child(
                            ui::text(
                                format_elapsed_ms(info.elapsed_ms),
                                TEXT_XS,
                                FontWeight::MEDIUM,
                            )
                            .font_features(theme::tabular())
                            .text_color(t.text_secondary),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(SPACE_1)
                        .child(
                            IconButton::new(
                                "dictation-discard",
                                Icon::Close,
                                t!("Discard dictation"),
                            )
                            .glyph(14.)
                            .width(28.)
                            .on_click(move |_, window, cx| on_discard(window, cx)),
                        )
                        .child(
                            IconButton::new("dictation-keep", Icon::Check, t!("Keep in draft"))
                                .glyph(14.)
                                .width(28.)
                                .disabled(info.polishing)
                                .on_click(move |_, window, cx| on_keep(window, cx)),
                        )
                        .child(
                            BaseButton::new("dictation-send")
                                .accessibility_label(t!("Clean up and send"))
                                .disabled(info.polishing)
                                .h(px(28.))
                                .px(SPACE_2)
                                .rounded(theme::radius_2())
                                .bg(t.accent)
                                .flex()
                                .items_center()
                                .justify_center()
                                .gap(SPACE_1)
                                .tooltip(ui::tooltip(t!("Clean up and send")))
                                .on_click(move |_, window, cx| on_send(window, cx))
                                .child(ui::icon(Icon::ArrowUp, 13.).text_color(t.surface_sunken))
                                .child(
                                    ui::text(t!("Send"), TEXT_2XS_H, FontWeight::SEMIBOLD)
                                        .text_color(t.surface_sunken),
                                ),
                        ),
                ),
        )
        .child(
            div()
                .pt(px(2.))
                .border_t(crate::theme::border())
                .border_color(Hsla {
                    a: 0.14,
                    ..t.border
                })
                .child(
                    ui::text(
                        t!("Works in any app too: hold Fn and talk, release to paste."),
                        TEXT_2XS,
                        FontWeight::NORMAL,
                    )
                    .text_color(t.text_tertiary),
                ),
        )
        .into_any_element()
}
