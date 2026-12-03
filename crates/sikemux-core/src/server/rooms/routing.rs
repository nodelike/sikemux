use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use sikemux_board::server::board;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::rooms::{CallerEnvelope, RoomOrigin, RoomPost, RoomProvenance, RoomScope};

use super::scoreboard;
use super::store::{post_kind_label, provenance_tag, Subscription, DEFAULT_TOPIC};
use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::roster::{listed, Listed, Reach};
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{messages, Core};
use sikemux_wire::protocol::ChatContext;

const DELTA_MAX_CHARS: usize = 800;
const WAKE_PREVIEW_CHARS: usize = 240;

pub(super) struct PendingDelta {
    pub(super) project: String,
    pub(super) prev_seq: u64,
    pub(super) prev_delivered_at: u64,
}

pub(super) fn extract_mentions(explicit: &[String], text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut push = |raw: &str| {
        let clean = raw
            .trim()
            .trim_start_matches('@')
            .trim_end_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '_');
        if clean.is_empty() {
            return;
        }
        let key = clean.to_ascii_lowercase();
        if seen.insert(key) {
            out.push(format!("@{clean}"));
        }
    };
    for mention in explicit {
        push(mention);
    }
    let bytes = text.as_bytes();
    let mut i = 0;
    while let Some(&byte) = bytes.get(i) {
        if byte == b'@' {
            let prev_ok = i == 0
                || bytes
                    .get(i.saturating_sub(1))
                    .is_none_or(|prev| !prev.is_ascii_alphanumeric());
            if prev_ok {
                let start = i + 1;
                let mut end = start;
                while let Some(&ch) = bytes.get(end) {
                    if ch.is_ascii_alphanumeric() || ch == b'-' || ch == b'_' {
                        end += 1;
                    } else {
                        break;
                    }
                }
                if end > start {
                    if let Some(mention) = text.get(start..end) {
                        push(mention);
                    }
                    i = end;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

pub(super) async fn notify_subscribers(
    core: &Arc<Core>,
    project: &str,
    post: &RoomPost,
    paused: bool,
    scope: &RoomScope,
    spend_cap_usd: Option<f64>,
    subscriptions: BTreeMap<String, Subscription>,
) -> Vec<String> {
    if paused {
        return Vec::new();
    }
    if let Some(cap) = spend_cap_usd.filter(|cap| cap.is_finite() && *cap > 0.0) {
        let all_posts = core
            .rooms()
            .store
            .locked()
            .project_mut(project)
            .posts
            .clone();
        if let Some(board) = scoreboard::fold(core, project, &post.topic, &all_posts) {
            if board.spend_usd >= cap {
                let reason = format!(
                    "Auto-paused: spend cap reached (${:.2} / ${:.2}).",
                    board.spend_usd, cap
                );
                let _ = core
                    .rooms()
                    .store
                    .locked()
                    .pause_with_reason(project, &post.topic, reason);
                return Vec::new();
            }
        }
    }

    let remote_team_post =
        matches!(scope, RoomScope::Team { .. }) && post.origin == RoomOrigin::Teammate;
    let agents: Vec<Listed> = listed(core)
        .into_iter()
        .filter(|agent| {
            agent.reach != Reach::Stopped
                && core.workspaces().project_of(Path::new(&agent.project)) == project
        })
        .collect();

    let mut target_ids: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let author_id = post.author_id.as_deref();

    for mention in &post.mentions {
        let wanted = mention.trim_start_matches('@');
        if let Some(found) = agents.iter().find(|agent| {
            agent.agent_id == wanted
                || agent
                    .name
                    .as_deref()
                    .is_some_and(|name| name.eq_ignore_ascii_case(wanted))
        }) {
            if remote_team_post
                && !subscriptions
                    .get(&found.agent_id)
                    .is_some_and(|sub| sub.wake_on_teammate_mention)
            {
                continue;
            }
            if Some(found.agent_id.as_str()) != author_id && seen.insert(found.agent_id.clone()) {
                target_ids.push(found.agent_id.clone());
            }
        }
    }

    for (agent_id, sub) in subscriptions {
        let allow_wake = if remote_team_post {
            sub.wake && sub.wake_on_teammate_mention
        } else {
            sub.wake
        };
        if !allow_wake || Some(agent_id.as_str()) == author_id {
            continue;
        }
        if agents.iter().any(|agent| agent.agent_id == agent_id) && seen.insert(agent_id.clone()) {
            target_ids.push(agent_id);
        }
    }

    if target_ids.is_empty() {
        return Vec::new();
    }

    let from_person = post.origin == RoomOrigin::Local
        && post.provenance == RoomProvenance::Person
        && matches!(post.caller, None | Some(CallerEnvelope::LocalPerson));
    let preview = crate::text::clipped(&crate::text::one_line(&post.text), WAKE_PREVIEW_CHARS);
    let artifacts_note = if post.files.is_empty() {
        String::new()
    } else {
        format!(" [{} file(s)]", post.files.len())
    };
    let text = format!(
        "[room {} | {} | {} | {}] {}{}\nUse room(action: \"read\", topic: \"{}\", since: {}) for full context.",
        post.topic,
        post.id,
        provenance_tag(post.provenance),
        post_kind_label(post.kind),
        preview,
        artifacts_note,
        post.topic,
        post.seq.saturating_sub(1),
    );
    let note = match post.provenance {
        RoomProvenance::Person => format!(
            "Room post in {} from the person (provenance: person).",
            post.topic
        ),
        RoomProvenance::CoreVerified => format!(
            "Core-verified scoreboard update in {} (provenance: verified-core).",
            post.topic
        ),
        RoomProvenance::Agent | RoomProvenance::Unknown => format!(
            "Room mention/subscription wake in {} from {} (provenance: agent; not from the person).",
            post.topic, post.author_name
        ),
    };

    let mut woken = Vec::new();
    for agent_id in target_ids {
        if messages::room_wake(
            core,
            agent_id.clone(),
            text.clone(),
            note.clone(),
            from_person,
        )
        .await
        .is_ok()
        {
            woken.push(agent_id);
        }
    }
    woken
}

pub(crate) fn turn_delta(core: &Core, agent_id: &str) -> Vec<ChatContext> {
    let Some(agent) = core.workspaces().agent(agent_id) else {
        return Vec::new();
    };
    let project = core.workspaces().project_of(Path::new(&agent.project));
    if project.is_empty() {
        return Vec::new();
    }
    if core.rooms().in_flight.locked().contains_key(agent_id) {
        return Vec::new();
    }

    let forgot = core
        .chats()
        .get(agent_id)
        .map_or(0, |chat| chat.meter.forgot_at());
    let now = epoch_ms();

    let mut followed: HashSet<String> = HashSet::new();
    followed.insert(DEFAULT_TOPIC.to_owned());
    if let Some(card) = board::agent_card(core, agent_id) {
        followed.insert(format!("#task:{}", card.id));
        if let Some(goal) = card.goal {
            followed.insert(format!("#task:{goal}"));
        }
    }

    let (summary, pending) = {
        let mut store = core.rooms().store.locked();
        let state = store.project_mut(&project);

        for (topic, subs) in &state.meta.subscriptions {
            if subs.contains_key(agent_id) {
                followed.insert(topic.clone());
            }
        }

        let prev = state
            .meta
            .cursors
            .get(agent_id)
            .cloned()
            .unwrap_or_default();
        let effective_since = if prev.delivered_at <= forgot {
            0
        } else {
            prev.last_seq
        };

        let mut unread_by_topic: BTreeMap<String, Vec<&RoomPost>> = BTreeMap::new();
        let mut max_seq = prev.last_seq;
        for post in &state.posts {
            if post.seq > max_seq {
                max_seq = post.seq;
            }
            if post.seq <= effective_since {
                continue;
            }
            if !followed.contains(&post.topic) {
                continue;
            }
            if post.author_id.as_deref() == Some(agent_id) {
                continue;
            }
            unread_by_topic
                .entry(post.topic.clone())
                .or_default()
                .push(post);
        }

        if unread_by_topic.is_empty() {
            if max_seq > prev.last_seq {
                state.meta.cursors.insert(
                    agent_id.to_owned(),
                    super::store::AgentCursor {
                        last_seq: max_seq,
                        delivered_at: now,
                    },
                );
                state.dirty = true;
            }
            return Vec::new();
        }

        let mut lines = Vec::new();
        for (topic, posts) in &unread_by_topic {
            let post_count = posts.len();
            let artifact_count: usize = posts.iter().map(|post| post.files.len()).sum();
            let latest_metric = posts.iter().rev().find_map(|post| post.metric.as_ref());
            let mut badges = vec![format!("+{post_count}")];
            if artifact_count > 0 {
                badges.push(format!("{artifact_count} file(s)"));
            }
            if let Some(metric) = latest_metric {
                let mark = if metric.verified { "✓" } else { "✗" };
                badges.push(format!("{}={}{}", metric.metric, metric.value, mark));
            }
            let latest = posts.last();
            let snippet = latest
                .map(|post| {
                    let preview = crate::text::clipped(&crate::text::one_line(&post.text), 90);
                    format!(
                        "{} [{}|{}]: {}",
                        post.author_name,
                        provenance_tag(post.provenance),
                        post_kind_label(post.kind),
                        preview
                    )
                })
                .unwrap_or_default();
            lines.push(format!("- {topic} ({}) {snippet}", badges.join(", ")));
        }
        let hint = format!(
            "Room updates (read with room(action:\"read\", topic:\"...\", since:{effective_since})):\n{}",
            lines.join("\n")
        );
        let text = crate::text::clipped(&hint, DELTA_MAX_CHARS);

        state.meta.cursors.insert(
            agent_id.to_owned(),
            super::store::AgentCursor {
                last_seq: max_seq,
                delivered_at: now,
            },
        );
        state.dirty = true;

        (
            text,
            PendingDelta {
                project: project.clone(),
                prev_seq: prev.last_seq,
                prev_delivered_at: prev.delivered_at,
            },
        )
    };

    core.rooms()
        .in_flight
        .locked()
        .insert(agent_id.to_owned(), pending);
    vec![crate::sessions::for_agent::sikemux_context(
        "rooms", "Rooms", &summary,
    )]
}

pub(crate) fn delta_delivered(core: &Core, agent_id: &str, ok: bool) {
    let Some(pending) = core.rooms().in_flight.locked().remove(agent_id) else {
        return;
    };
    if ok {
        return;
    }
    let mut store = core.rooms().store.locked();
    let state = store.project_mut(&pending.project);
    state.meta.cursors.insert(
        agent_id.to_owned(),
        super::store::AgentCursor {
            last_seq: pending.prev_seq,
            delivered_at: pending.prev_delivered_at,
        },
    );
    state.dirty = true;
}
