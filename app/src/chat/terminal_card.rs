//! A command an agent suggests for a terminal, with a button that puts it there; and the lines
//! of a terminal the person handed to an agent.

use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::base::Button as BaseButton;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Div, ElementId, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window,
};
use gpui_transcript::{Fence, Fences};
use sikemux_view::chat::TERMINAL_FENCE;

use super::mermaid;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::terminal::{Suggested, Suggestion, Used};
use crate::theme::{self, Tokens, SPACE_2, SPACE_3, TEXT_XS};
use crate::ui;
use crate::workbench::Workbench;

/// Draws the terminal lines the person quoted as a quiet well, and every other block as `rest`
/// does.
pub(super) fn quoted(rest: Fences) -> Fences {
    let draw = rest.draw.clone();
    Fences {
        langs: rest.langs,
        wraps: Some(TERMINAL_FENCE),
        draw: Rc::new(move |fence, window, cx| {
            match fence.lang.eq_ignore_ascii_case(TERMINAL_FENCE) {
                true => well(fence, Tokens::get(cx)),
                false => draw(fence, window, cx),
            }
        }),
    }
}

fn well(fence: Fence, t: &Tokens) -> AnyElement {
    div()
        .rounded(px(7.))
        .bg(t.surface_sunken)
        .border(theme::border())
        .border_color(t.border)
        .overflow_hidden()
        .child(div().pt(px(7.)).mx(px(-7.)).mb(px(-7.)).child(fence.lines))
        .into_any_element()
}

pub(super) fn block(
    fence: Fence,
    bench: &WeakEntity<Workbench>,
    agent: &str,
    running: bool,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let kept = mermaid::kept(&fence, TERMINAL_FENCE, running, window, cx);
    let written = kept.read(cx).settled.as_ref() == Some(&fence.code);
    let suggested = Suggested {
        agent: agent.to_owned(),
        block: fence.id.clone(),
    };
    let suggestion = bench.upgrade().and_then(|bench| {
        let session = fence.name.as_ref()?.parse().ok()?;
        bench.read(cx).suggestion(&suggested, session, &fence.code)
    });
    let t = Tokens::get(cx).clone();
    let Some(suggestion) = suggestion else {
        return plain(fence, &t);
    };
    let command = suggestion.command.clone();
    let foot = foot(&suggestion, &t).map(|foot| match suggestion.used {
        Some(used) => foot.child(outcome(used, &t)),
        None => foot.child(fence.copy).when(written, |foot| {
            foot.child(button(suggestion, suggested, bench, &t))
        }),
    });
    div()
        .id(ElementId::NamedChild(
            Arc::new(fence.id),
            "terminal-card".into(),
        ))
        .rounded(px(9.))
        .bg(t.surface_sunken)
        .border(theme::border())
        .border_color(t.border)
        .overflow_hidden()
        .child(
            div()
                .flex()
                .gap(px(7.))
                .px(SPACE_3)
                .py(px(10.))
                .font(theme::mono())
                .text_size(theme::ui_text(TEXT_XS))
                .line_height(px(18.))
                .child(div().flex_none().text_color(t.text_disabled).child("$"))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(t.text_primary)
                        .child(command),
                ),
        )
        .child(foot)
        .into_any_element()
}

/// Which terminal the command is for.
fn foot(suggestion: &Suggestion, t: &Tokens) -> Div {
    let icon = match suggestion.over_ssh {
        true => ui::icon(Icon::Server, 13.).text_color(t.ssh),
        false => ui::icon(Icon::Terminal, 13.).text_color(t.icon_quiet),
    };
    div()
        .min_h(px(38.))
        .pl(SPACE_3)
        .pr(px(6.))
        .flex()
        .items_center()
        .gap(SPACE_2)
        .bg(t.surface)
        .border_t(theme::border())
        .border_color(t.border)
        .font_family(theme::ui_font())
        .text_size(theme::ui_text(TEXT_XS))
        .text_color(t.text_tertiary)
        .child(icon.flex_none())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(suggestion.whose.clone()),
        )
}

fn button(
    suggestion: Suggestion,
    suggested: Suggested,
    bench: &WeakEntity<Workbench>,
    t: &Tokens,
) -> AnyElement {
    let (icon, label, hint) = match suggestion.over_ssh {
        true => (
            Icon::ClipboardPaste,
            t!("Paste"),
            t!("Puts it at the prompt, for you to run"),
        ),
        false => (
            Icon::Run,
            t!("Run"),
            t!("Runs in this terminal, or in a new one while this one is busy"),
        ),
    };
    let bench = bench.clone();
    BaseButton::new("use-suggestion")
        .focusable(false)
        .tab_stop(false)
        .accessibility_label(label)
        .flex_none()
        .h(px(26.))
        .px(px(11.))
        .flex()
        .items_center()
        .gap(px(6.))
        .rounded(px(6.))
        .cursor_pointer()
        .bg(t.text_primary)
        .hover(|button| button.opacity(0.88))
        .text_color(t.surface)
        .text_size(theme::ui_text(12.5))
        .font_weight(FontWeight::MEDIUM)
        .tooltip(ui::tooltip(hint))
        .on_click(move |_, _, cx| {
            let _ = bench.update(cx, |bench, cx| {
                bench.use_suggestion(&suggested, &suggestion, cx)
            });
        })
        .child(ui::icon(icon, 12.).text_color(t.surface))
        .child(label)
        .into_any_element()
}

/// What became of a command the person used.
fn outcome(used: Used, t: &Tokens) -> Div {
    let said: SharedString = match used {
        Used::Pasted => t!("Pasted · ↵ runs it").into(),
        Used::Ran { code: None, .. } => t!("Ran").into(),
        Used::Ran {
            code: Some(code), ..
        } => t!("Ran · exit {code}", code = code).into(),
    };
    let failed = matches!(used, Used::Ran { code: Some(code), .. } if code != 0);
    let (icon, ink) = match failed {
        true => (Icon::Close, t.danger),
        false => (Icon::Check, t.live),
    };
    div()
        .flex_none()
        .pr(px(6.))
        .flex()
        .items_center()
        .gap(px(6.))
        .text_color(t.text_secondary)
        .child(ui::icon(icon, 13.).text_color(ink))
        .child(said)
}

/// The block as ordinary code, for one that cannot go to a terminal.
fn plain(fence: Fence, t: &Tokens) -> AnyElement {
    let card = crate::reading::code_card(t);
    div()
        .rounded(card.radius)
        .bg(card.ground)
        .overflow_hidden()
        .child(super::schema::head(fence.icon, fence.lang, t).child(fence.copy))
        .child(fence.lines)
        .into_any_element()
}

/// Where a suggested command's terminal runs, in the words its card shows.
pub(crate) fn whose(bench: &Workbench, name: &str, place: &Place, over_ssh: bool) -> SharedString {
    if over_ssh {
        return format!("{name} · SSH").into();
    }
    let host = match place {
        Place::This => crate::hosts::this_device().into(),
        Place::Account(host) => bench.host_name(host),
    };
    format!("{name} · {host}").into()
}
