//! Dictation written inline in a chat's composer: the words where the draft is and one row of
//! controls where its bar is, in the composer's own box with nothing boxed inside it.

use std::rc::Rc;
use std::time::Instant;

use gpui_kit::base::Button as BaseButton;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, fill, point, px, size, App, Bounds, Context, Div, ElementId, FontWeight,
    HighlightStyle, InteractiveElement, IntoElement, ParentElement, Pixels, Render, SharedString,
    StatefulInteractiveElement, Styled, StyledText, Window,
};

use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_1H, SPACE_2, TEXT_2XS_H};
use crate::ui::{self, clock, IconButton};
use crate::voice::orb::{format_elapsed_ms, speech_strip, Speech};

pub type Act = Rc<dyn Fn(&mut Window, &mut App)>;

/// What the row's controls do.
pub struct Acts {
    pub on_discard: Act,
    pub on_keep: Act,
    pub on_send: Act,
}

/// What a composer shows while words are spoken into it, and while they are cleaned up on
/// their way to its draft.
pub struct InlineDictation {
    /// The words heard so far, as they came.
    pub heard: SharedString,
    /// The speaking is over and the words are being cleaned up.
    pub cleaning: bool,
    /// The words are cleaned up with the team's own.
    pub polish: bool,
    pub started_at: Option<Instant>,
    pub speech: Speech,
    pub acts: Acts,
}

/// How many bars the strip has where there is room for them all.
const BARS: usize = 56;
/// How many lines of words show before the first of them scroll out above, as many as the
/// draft grows to.
const LINES: f32 = 12.;
/// The room the draft keeps above and below its lines.
const INSET: Pixels = px(8.);

impl InlineDictation {
    /// The line over the composer's box that says what happens to the words. It hangs above
    /// the box without taking room, so the transcript holds still as dictation comes and goes.
    pub fn promise(&self, cx: &App) -> Option<Div> {
        let t = Tokens::get(cx);
        let says = match self.cleaning {
            true => t!("Cleaning up with your team's words…"),
            false => t!("Cleaning up with your team's words"),
        };
        self.polish.then(|| {
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_full()
                .pb(SPACE_1H)
                .flex()
                .items_center()
                .justify_center()
                .gap(SPACE_1H)
                .child(ui::icon(Icon::Sparkle, 12.).text_color(t.accent))
                .child(ui::text(says, TEXT_2XS_H, FontWeight::NORMAL).text_color(t.text_tertiary))
        })
    }

    /// The draft with the words heard so far where its caret is, set as the draft is and at
    /// least its `lines` tall: what was drafted `before` and `after` the caret in the primary
    /// ink, what was heard quieter until it is cleaned up.
    pub fn words(
        &self,
        (before, after): (&str, &str),
        text_size: Pixels,
        lines: f32,
        cx: &App,
    ) -> Div {
        let t = Tokens::get(cx);
        let quiet = HighlightStyle {
            color: Some(t.text_tertiary),
            ..HighlightStyle::default()
        };
        let mut all = String::with_capacity(before.len() + self.heard.len() + after.len() + 1);
        all.push_str(before);
        let spaced = before.chars().next_back().is_none_or(char::is_whitespace);
        if !(spaced || self.heard.is_empty()) {
            all.push(' ');
        }
        let heard = all.len()..all.len() + self.heard.len();
        all.push_str(&self.heard);
        all.push_str(after);
        let (all, quiet_part, caret) = match all.is_empty() {
            false => (SharedString::from(all), heard.clone(), heard.end),
            true => {
                let asks: SharedString = match self.cleaning {
                    true => t!("Finishing transcript…").into(),
                    false => t!("Speak naturally…").into(),
                };
                let whole = 0..asks.len();
                (asks, whole, 0)
            }
        };
        let marks = (!quiet_part.is_empty()).then_some((quiet_part, quiet));
        let text = StyledText::new(all).with_highlights(marks);
        let layout = text.layout().clone();
        let accent = t.accent;
        let caret = canvas(
            |_, _, _| {},
            move |_, (), window, _| {
                let Some(at) = layout.position_for_index(caret) else {
                    return;
                };
                let tall = layout.line_height();
                // Clear of the letter it stands before or after.
                let aside = if caret == 0 { px(-2.) } else { px(1.) };
                let bar = Bounds::new(
                    point(at.x + aside, at.y + tall * 0.2),
                    size(px(2.), tall * 0.6),
                );
                window.paint_quad(fill(bar, accent));
            },
        )
        .absolute()
        .size_full();
        // Bottom-anchored, so in a long dictation the newest words are the ones that show.
        // Rounded as text lines are, so the box is as tall as the draft's own.
        let line = (text_size * 1.75).round();
        div()
            .min_h(line * lines + INSET * 2.)
            .max_h(line * LINES + INSET * 2.)
            .overflow_hidden()
            .flex()
            .flex_col()
            .justify_end()
            .child(
                div()
                    .relative()
                    .flex_none()
                    .min_h(line * lines + INSET * 2.)
                    .py(INSET)
                    .px(px(10.))
                    .text_size(text_size)
                    .line_height(gpui_kit::relative(1.75))
                    .text_color(t.text_primary)
                    .child(text)
                    .child(caret),
            )
    }

    /// The one row of controls, where the composer's bar is: discard, the strip of bars for
    /// what the mic takes in, how long it has listened, keep to edit, and send.
    pub fn controls(self, key: impl Into<ElementId>, cx: &App) -> Div {
        let t = Tokens::get(cx).clone();
        let Acts {
            on_discard,
            on_keep,
            on_send,
        } = self.acts;
        let hover = t.surface_hover;
        let listening = Listening {
            speech: self.speech,
            started_at: self.started_at,
        };
        div()
            .min_h(px(34.))
            .pt(SPACE_2)
            .px(px(3.))
            .pb(px(1.))
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .child(
                // As tall as the composer bar's own quiet buttons, so the box keeps its height.
                IconButton::new("dictation-discard", Icon::Close, t!("Discard"))
                    .glyph(16.)
                    .width(31.)
                    .height(31.)
                    .on_click(move |_, window, cx| on_discard(window, cx)),
            )
            .child(clock::Slot::new(key, listening))
            .child(
                BaseButton::new("dictation-keep")
                    .accessibility_label(t!("Keep to edit"))
                    .disabled(self.cleaning)
                    .size(px(30.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(theme::radius_2())
                    .bg(t.surface_raised)
                    .border(theme::border())
                    .border_color(t.border_strong)
                    .when(self.cleaning, |keep| keep.opacity(0.4))
                    .when(!self.cleaning, |keep| {
                        keep.hover(move |keep| keep.bg(hover))
                    })
                    .tooltip(ui::tooltip(t!("Keep to edit")))
                    .on_click(move |_, window, cx| on_keep(window, cx))
                    .child(ui::icon(Icon::Check, 16.).text_color(t.text_primary)),
            )
            .child(
                BaseButton::new("dictation-send")
                    .accessibility_label(t!("Send now"))
                    .disabled(self.cleaning)
                    .size(px(30.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(theme::radius_2())
                    .bg(t.text_primary)
                    .when(self.cleaning, |send| send.opacity(0.28))
                    .tooltip(ui::tooltip(t!("Send now")))
                    .on_click(move |_, window, cx| on_send(window, cx))
                    .child(ui::icon(Icon::ArrowUp, 15.).text_color(t.surface_sunken)),
            )
    }
}

/// The line under the composer's box, where its context line is: dictation works outside
/// Sikemux too.
pub fn anywhere(full_width: bool, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let words = |words: &'static str| {
        ui::text(words, TEXT_2XS_H, FontWeight::NORMAL).text_color(t.text_tertiary)
    };
    div()
        .w_full()
        .when(!full_width, |line| {
            line.max_w(crate::chat::column::composer(cx))
        })
        .h(px(24.))
        .mt(SPACE_1H)
        .flex()
        .items_center()
        .justify_center()
        .gap(SPACE_1H)
        .child(words(t!("Works in any app too: hold")))
        .child(ui::keycap("Fn", cx))
        .child(words(t!("and talk, release to paste.")))
}

/// The strip of bars and the count of seconds beside it. A view of its own, so the count
/// draws again each second without the composer around it.
struct Listening {
    speech: Speech,
    started_at: Option<Instant>,
}

impl Render for Listening {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        clock::second(window, cx);
        let t = Tokens::get(cx);
        let run = (self.started_at).map_or(0, |started| started.elapsed().as_millis() as u64);
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(SPACE_1H)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .child(speech_strip(
                        &self.speech,
                        BARS,
                        t.text_primary.opacity(0.85),
                        cx,
                    )),
            )
            .child(
                div()
                    .flex_none()
                    .min_w(px(30.))
                    .flex()
                    .justify_end()
                    .font(theme::mono())
                    .text_size(theme::ui_text(TEXT_2XS_H))
                    .text_color(t.text_tertiary)
                    .child(format_elapsed_ms(run)),
            )
    }
}
