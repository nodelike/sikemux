//! The line under each of the Playbook's rows: who said it and where, with Open, which jumps to
//! that moment in the chat, and Undo.

use gpui_kit::Context;
use sikemux_view::memory::Learned;

use crate::core::ChatAsk;
use crate::workbench::Workbench;

#[derive(Clone)]
pub(crate) struct Moment {
    agent: String,
    feed: Option<String>,
    turn: Option<u64>,
}

impl Moment {
    pub(crate) fn new(agent: String, feed: Option<String>, turn: Option<u64>) -> Self {
        Self { agent, feed, turn }
    }

    /// Where `learned` was said, when it was said in a chat.
    pub(super) fn of(learned: &Learned) -> Option<Self> {
        let agent = (learned.agent.clone())
            .or_else(|| learned.with.as_ref().map(|with| with.agent.clone()))?;
        Some(Self {
            agent,
            feed: learned.feed.clone(),
            turn: learned.turn,
        })
    }
}

/// Who said it, as the line opens: "You, in chat with @Ivo", "You" or "@Ada".
pub(super) fn who(learned: &Learned) -> String {
    match (&learned.agent, &learned.with) {
        (Some(_), _) => at_name(learned.name.as_deref()),
        (None, Some(with)) => t!(
            "You, in chat with {name}",
            name = at_name(with.name.as_deref())
        ),
        (None, None) => t!("You").to_owned(),
    }
}

pub(super) fn at_name(name: Option<&str>) -> String {
    name.map_or_else(|| t!("An agent").to_owned(), |name| format!("@{name}"))
}

/// The day something was said, as "9 Nov".
pub(super) fn day(at: u64) -> String {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_millis_opt(at as i64)
        .single()
        .map(|at| at.format("%-d %b").to_string())
        .unwrap_or_default()
}

/// Brings the agent's chat forward and scrolls it to the turn, opening a closed chat again.
pub(crate) fn open_moment(bench: &mut Workbench, moment: Moment, cx: &mut Context<Workbench>) {
    let opening = bench.bring_agent(&moment.agent, cx);
    cx.spawn(async move |bench, cx| {
        let Some(agent) = opening.await else {
            return;
        };
        let (Some(feed), Some(around)) = (moment.feed, moment.turn) else {
            return;
        };
        let _ = bench.update(cx, |bench, _| {
            bench.ask_chat(ChatAsk::Around {
                agent,
                feed,
                around,
            })
        });
    })
    .detach();
}
