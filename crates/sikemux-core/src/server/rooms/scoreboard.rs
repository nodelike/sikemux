use std::collections::HashSet;

use sikemux_board::server::board;
use sikemux_calls::board::CardStatus;
use sikemux_view::rooms::{RoomPost, RoomScoreboard};

use super::store::{goal_id_of_topic, verified_metrics_for};
use crate::server::chat_state::ChatParts;
use crate::server::Core;

pub(super) fn fold(
    core: &Core,
    project: &str,
    topic: &str,
    posts: &[RoomPost],
) -> Option<RoomScoreboard> {
    let goal_id = goal_id_of_topic(topic);
    let verified_metrics = verified_metrics_for(posts, topic);
    let card_facts = goal_id.and_then(|id| board::scoreboard_facts(core, project, id));

    if card_facts.is_none() && verified_metrics.is_empty() {
        return None;
    }

    let mut participating: HashSet<String> = posts
        .iter()
        .filter(|post| post.topic == topic)
        .filter_map(|post| post.author_id.clone())
        .collect();
    if let Some(facts) = &card_facts {
        participating.extend(facts.agents.iter().cloned());
    }

    let mut spend_usd = 0.0_f64;
    for agent_id in &participating {
        if let Some(chat) = core.chats().get(agent_id) {
            if let Some(cost) = chat.feed.cost_usd() {
                spend_usd += cost;
            }
        }
    }

    let person_calls = if participating.is_empty() {
        0
    } else {
        crate::server::person_calls::history(core, project)
            .unwrap_or_default()
            .into_iter()
            .filter(|call| {
                participating.contains(&call.asker.agent_id)
                    || call
                        .joined
                        .iter()
                        .any(|joined| participating.contains(&joined.agent_id))
            })
            .count() as u32
    };

    let (title, status, checked_commit, ci_summary, commits, reverts) = match card_facts {
        Some(facts) => (
            Some(facts.title),
            Some(card_status_label(facts.status).to_owned()),
            facts.checked_commit,
            facts.ci_summary,
            facts.commits,
            facts.reverts,
        ),
        None => (None, None, None, Vec::new(), 0, 0),
    };

    Some(RoomScoreboard {
        goal_id,
        title,
        status,
        checked_commit,
        ci_failures: ci_summary.len() as u32,
        ci_summary,
        commits,
        reverts,
        spend_usd: (spend_usd * 100.0).round() / 100.0,
        person_calls,
        verified_metrics,
    })
}

fn card_status_label(status: CardStatus) -> &'static str {
    match status {
        CardStatus::Open => "open",
        CardStatus::Progress => "progress",
        CardStatus::Done => "done",
    }
}
