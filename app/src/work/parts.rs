//! The small pieces the Work list and memo share, kept here so the look moves in one place.

use std::sync::Arc;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Div, FontWeight, Hsla, Image, IntoElement, ParentElement, Styled,
};

use sikemux_view::chat::TriggerWhen;
use sikemux_view::work::RunOutcome;

use super::model::{Holder, Lifecycle, With, WorkItem, WorkState};
use crate::agents::rows::AgentRow;
use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_1, SPACE_1H, SPACE_2};
use crate::ui;

/// What every project's chief is called.
const CHIEF: &str = "Chief";

/// The person's own picture, drawn where they hold a Work.
pub(super) type Me = Option<Arc<Image>>;

/// The State column's words: the state alone, nothing chained after it.
pub(super) fn state_words(state: WorkState) -> &'static str {
    match state {
        WorkState::NeedsYou => t!("Needs you"),
        WorkState::Running => t!("Running"),
        WorkState::WithOthers => t!("Waiting"),
        WorkState::BlockedExternal => t!("Blocked"),
        WorkState::Watching => t!("Watching"),
        WorkState::Paused => t!("Paused"),
        WorkState::Done => t!("Done"),
    }
}

/// What a row says of its state, snoozed and dropped Work included.
pub(super) fn state_label(item: &WorkItem) -> &'static str {
    match (item.snoozed_until, &item.dropped) {
        (Some(_), _) => t!("Snoozed"),
        (_, Some(_)) => t!("Dropped"),
        _ => state_words(item.state),
    }
}

pub(super) fn state_color(state: WorkState, t: &Tokens) -> Hsla {
    match state {
        WorkState::NeedsYou => t.warn,
        WorkState::Running => t.accent,
        WorkState::WithOthers => t.text_secondary,
        WorkState::BlockedExternal => t.danger,
        WorkState::Watching => t.text_secondary,
        WorkState::Paused => t.text_tertiary,
        WorkState::Done => t.live,
    }
}

/// The words of a state as a row says them: only the ones asking for the eye wear colour.
pub(super) fn state_text_color(state: WorkState, t: &Tokens) -> Hsla {
    match state {
        WorkState::NeedsYou | WorkState::BlockedExternal => state_color(state, t),
        WorkState::WithOthers | WorkState::Watching => t.text_secondary,
        WorkState::Paused | WorkState::Done => t.text_tertiary,
        WorkState::Running => t.text_primary,
    }
}

/// A row's state mark, the only icon a row carries for its state.
pub(super) fn state_mark(state: WorkState, size: f32, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let color = state_color(state, t);
    let glyph = match state {
        WorkState::NeedsYou => {
            return div()
                .size(px(size))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border(px(1.5))
                .border_color(color)
                .child(div().size(px(size * 0.4)).rounded_full().bg(color))
                .into_any_element();
        }
        WorkState::Running => Icon::CircleMoving,
        WorkState::WithOthers => Icon::Hourglass,
        WorkState::BlockedExternal => Icon::CircleSlash,
        WorkState::Watching => Icon::Eye,
        WorkState::Paused => Icon::Pause,
        WorkState::Done => Icon::CheckCircle,
    };
    ui::icon(glyph, size).text_color(color).into_any_element()
}

/// A Work's live state as the memo's one pill.
pub(super) fn state_pill(item: &WorkItem, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let color = state_color(item.state, t);
    pill()
        .bg(color.opacity(0.14))
        .text_color(color)
        .child(div().size(px(6.)).rounded_full().bg(color))
        .child(state_label(item))
}

/// Said only when a yes changes something outside: Internal Work wears nothing.
pub(super) fn trust_badge(production: bool, cx: &App) -> Option<Div> {
    let t = Tokens::get(cx);
    production.then(|| {
        pill()
            .border_1()
            .border_color(t.line)
            .text_color(t.text_secondary)
            .child(ui::icon(Icon::ShieldBolt, 11.).text_color(t.warn))
            .child(t!("Production"))
    })
}

pub(super) fn holder_words(holder: &Holder) -> String {
    match holder {
        Holder::You => t!("You").to_owned(),
        Holder::Person(name) => name.clone(),
        Holder::PersonsAgents(name) => t!("{person}'s agents", person = name),
        Holder::Agents => t!("Agents").to_owned(),
    }
}

/// A holder as the memo says them: an agent by its own name, a teammate's as theirs.
pub(super) fn named_words(holder: &Holder, agent: Option<&str>) -> String {
    match (holder, agent) {
        (Holder::Agents, Some(agent)) => format!("@{agent}"),
        (Holder::Person(person) | Holder::PersonsAgents(person), Some(agent)) => {
            t!("{person}'s @{agent}", person = person, agent = agent)
        }
        _ => holder_words(holder),
    }
}

/// Everyone whose own face the memo can draw.
#[derive(Default)]
pub(super) struct Faces {
    pub me: Me,
    /// The project's open agents.
    pub agents: Vec<AgentRow>,
}

/// A holder's face in the memo: a named agent's own, or the Sikemux mark for a chief.
pub(super) fn named_face(
    holder: &Holder,
    agent: Option<&str>,
    size: f32,
    faces: &Faces,
    cx: &App,
) -> Div {
    let marked = |mark: AnyElement| disc(size, Tokens::get(cx)).child(mark);
    match (holder, agent) {
        (Holder::Agents, Some(agent)) => {
            let row = (faces.agents.iter()).find(|row| row.name.as_deref() == Some(agent));
            match row {
                Some(row) if row.chief || row.face.is_some() => marked(row.mark(size, cx)),
                None if agent == CHIEF => marked(ui::chief_mark(size)),
                _ => face(holder, size, &faces.me, cx),
            }
        }
        (Holder::Person(_) | Holder::PersonsAgents(_), Some(CHIEF)) => marked(ui::chief_mark(size)),
        (Holder::Person(_), Some(_)) => face(&Holder::Agents, size, &faces.me, cx),
        _ => face(holder, size, &faces.me, cx),
    }
}

pub(super) fn with_words(with: &With) -> String {
    match with {
        With::Holder(holder) => holder_words(holder),
        With::Outside { label, .. } | With::Check { label, .. } | With::Work(label) => {
            label.clone()
        }
        With::Nobody => t!("No owner").to_owned(),
    }
}

/// A holder's face: the person's picture (or quiet person glyph), a teammate's initials, or the
/// agents' mark.
pub(super) fn face(holder: &Holder, size: f32, me: &Me, cx: &App) -> Div {
    let t = Tokens::get(cx);
    match holder {
        Holder::You => match me {
            Some(picture) => disc(size, t).child(ui::photo(
                crate::picture::sharp_cover(picture.clone(), size),
                size,
            )),
            None => disc(size, t)
                .bg(t.surface_raised)
                .border_1()
                .border_color(t.line)
                .child(ui::icon(Icon::User, size * 0.56).text_color(t.text_secondary)),
        },
        Holder::Person(name) => ui::initials(name, name, size, cx),
        Holder::Agents | Holder::PersonsAgents(_) => disc(size, t)
            .bg(t.accent.opacity(0.16))
            .child(ui::icon(Icon::Agent, size * 0.6).text_color(t.accent)),
    }
}

/// Who has a Work right now, or the mark of what it waits for.
pub(super) fn with_face(with: &With, size: f32, me: &Me, cx: &App) -> Div {
    let t = Tokens::get(cx);
    let brand = |hint: &Option<String>| Icon::named(&hint.as_deref()?.to_lowercase());
    let glyph = match with {
        With::Holder(holder) => return face(holder, size, me, cx),
        With::Outside { hint, .. } => brand(hint).unwrap_or(Icon::Globe),
        With::Check { hint, .. } => brand(hint).unwrap_or(Icon::Timer),
        With::Work(_) => Icon::Link,
        With::Nobody => {
            return disc(size, t)
                .bg(gpui_kit::transparent_black())
                .border_1()
                .border_dashed()
                .border_color(t.text_tertiary)
        }
    };
    disc(size, t)
        .border_1()
        .border_color(t.line)
        .child(ui::picture(glyph, size * 0.58, t.text_secondary))
}

fn disc(size: f32, t: &Tokens) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .rounded_full()
        .bg(t.surface_raised)
}

/// Up to four overlapping faces, then how many more.
pub(super) fn facepile(people: &[Holder], size: f32, me: &Me, cx: &App) -> Option<Div> {
    const CAP: usize = 4;
    if people.is_empty() {
        return None;
    }
    let t = Tokens::get(cx);
    let more = people.len().saturating_sub(CAP);
    Some(
        div()
            .flex()
            .items_center()
            .children(people.iter().take(CAP).enumerate().map(|(at, who)| {
                face(who, size, me, cx)
                    .border_2()
                    .border_color(t.surface)
                    .when(at > 0, |it| it.ml(px(-size * 0.3)))
            }))
            .when(more > 0, |it| {
                it.child(
                    div()
                        .ml(SPACE_1)
                        .text_size(theme::ui_text(theme::TEXT_2XS_H))
                        .text_color(t.text_tertiary)
                        .font_features(theme::tabular())
                        .child(t!("+{count}", count = more)),
                )
            }),
    )
}

pub(super) fn pill() -> Div {
    div()
        .flex_none()
        .h(px(20.))
        .px(SPACE_2)
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .rounded_full()
        .text_size(theme::ui_text(theme::TEXT_2XS_H))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
}

/// A block's heading: its name, a quiet count, and whatever sits at its right edge.
pub(super) fn section_head(words: &str, count: Option<usize>, cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .h(px(24.))
        .flex()
        .items_center()
        .gap(SPACE_2)
        .text_size(theme::ui_text(theme::TEXT_SM))
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_secondary)
                .child(words.to_owned()),
        )
        .children(count.map(|count| {
            div()
                .text_color(t.text_tertiary)
                .font_features(theme::tabular())
                .child(count.to_string())
        }))
}

/// A muted line of prose, the shape a Work's context takes in the memo.
pub(super) fn prose(words: impl Into<gpui_kit::SharedString>, lines: usize, cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .text_size(theme::ui_text(theme::TEXT_SM))
        .line_height(theme::ui_text(19.))
        .text_color(t.text_secondary)
        .line_clamp(lines)
        .text_ellipsis()
        .child(words.into())
}

/// A row's right-hand time, in quiet figures.
pub(super) fn stamp(words: impl Into<gpui_kit::SharedString>, cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .flex_none()
        .text_size(theme::ui_text(theme::TEXT_XS_H))
        .text_color(t.text_tertiary)
        .font_features(theme::tabular())
        .whitespace_nowrap()
        .child(words.into())
}

/// How long ago `at` was, `just now` inside a minute.
pub(super) fn ago(at: u64) -> String {
    match ui::time::now_ms().saturating_sub(at) < 60_000 {
        true => t!("just now").to_owned(),
        false => ui::time::ago(at),
    }
}

/// The quiet tag an outside party wears beside its name.
pub(super) fn external_tag(cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .flex_none()
        .px(SPACE_1)
        .rounded(theme::radius_2())
        .border_1()
        .border_color(t.line)
        .text_size(theme::ui_text(theme::TEXT_3XS_H))
        .text_color(t.text_tertiary)
        .child(t!("External"))
}

/// Said only for standing Work, which keeps going after each run: finite Work wears nothing.
pub(super) fn standing_tag(item: &WorkItem, cx: &App) -> Option<Div> {
    let t = Tokens::get(cx);
    (item.lifecycle == Lifecycle::Standing).then(|| {
        pill()
            .border_1()
            .border_color(t.line)
            .text_color(t.text_secondary)
            .child(ui::icon(Icon::Refresh, 11.).text_color(t.text_tertiary))
            .child(t!("Standing"))
    })
}

/// What wakes a trigger, said short; a mail account or webhook address never shows.
pub(super) fn trigger_words(when: &TriggerWhen) -> String {
    match when {
        TriggerWhen::Once { at } => t!("Once at {time}", time = ui::time::clock(*at)),
        TriggerWhen::Every { seconds } => match *seconds {
            604_800 => t!("Every week").to_owned(),
            86_400 => t!("Every day").to_owned(),
            3600 => t!("Every hour").to_owned(),
            s if s % 86_400 == 0 => t!("Every {count} days", count = s / 86_400),
            s if s % 3600 == 0 => t!("Every {count} hours", count = s / 3600),
            s => t!("Every {count} min", count = (s / 60).max(1)),
        },
        TriggerWhen::Daily { minute, weekdays } => {
            let at = format!("{:02}:{:02}", minute / 60, minute % 60);
            let mut days = weekdays.clone();
            days.sort_unstable();
            days.dedup();
            match days.as_slice() {
                [1, 2, 3, 4, 5] => t!("Weekdays at {at}", at = at),
                _ => t!("Daily at {at}", at = at),
            }
        }
        TriggerWhen::Webhook { .. } => t!("Webhook").to_owned(),
        TriggerWhen::Ci { on } => t!("CI on {branch}", branch = on),
        TriggerWhen::Mod { on } => t!("When {collection} changes", collection = on),
        TriggerWhen::Mail { summary, .. } => t!("Mail: {summary}", summary = summary),
    }
}

pub(super) fn trigger_icon(when: &TriggerWhen) -> Icon {
    match when {
        TriggerWhen::Once { .. } | TriggerWhen::Every { .. } | TriggerWhen::Daily { .. } => {
            Icon::Timer
        }
        TriggerWhen::Webhook { .. } | TriggerWhen::Mod { .. } => Icon::Bolt,
        TriggerWhen::Ci { .. } => Icon::Github,
        TriggerWhen::Mail { .. } => Icon::Inbox,
    }
}

/// A run's outcome as its ledger row says it, and the colour only escalations and failures wear.
pub(super) fn outcome_words(outcome: RunOutcome, t: &Tokens) -> (&'static str, Hsla) {
    match outcome {
        RunOutcome::Running => (t!("Running"), t.accent),
        RunOutcome::AutoHandled => (t!("Handled"), t.text_secondary),
        RunOutcome::Steered => (t!("Steered"), t.text_secondary),
        RunOutcome::Escalated => (t!("Escalated"), t.warn),
        RunOutcome::Promoted => (t!("Promoted"), t.warn),
        RunOutcome::Failed => (t!("Failed"), t.danger),
    }
}
