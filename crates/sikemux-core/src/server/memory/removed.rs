//! Rules kept from what the person said in a chat that the person removed again, from the
//! line's Undo or the Playbook. The chat's line says so, also in a chat that was asleep or a core
//! that started since, and its agent hears it with its next turn.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::json;
use sikemux_process::sync::Locked;
use sikemux_view::chat::KeptRule;
use sikemux_view::memory::Store;
use sikemux_wire::protocol::{ChatContext, FOR_AGENT_URI};

use crate::server::chat::feed::Feed;
use crate::server::chat::Chat;
use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::project_move::ProjectMove;
use crate::server::Core;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Removed {
    agent: String,
    project: String,
    id: u64,
    text: String,
    /// The feed its line was last put on.
    feed: Option<String>,
    #[serde(default, skip_serializing_if = "Store::is_project")]
    store: Store,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    sensitive: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    knowledge: bool,
}

impl Removed {
    pub(super) fn id_mut(&mut self) -> &mut u64 {
        &mut self.id
    }

    /// Follows its project into the one it merged into.
    pub(super) fn follow(&mut self, moving: &ProjectMove) {
        moving.repoint(&mut self.project);
    }

    pub(super) fn of(
        agent: &str,
        project: &str,
        id: u64,
        text: String,
        store: Store,
        sensitive: bool,
        knowledge: bool,
    ) -> Self {
        Self {
            agent: agent.to_owned(),
            project: project.to_owned(),
            id,
            text,
            feed: None,
            store,
            sensitive,
            knowledge,
        }
    }
}

/// Puts the line of each rule removed from `agent`'s chat on the feed it is heard on now.
pub(super) fn show(core: &Core, agent: &str) {
    if let Some(feed) = core.chats().heard(agent) {
        show_on(core, agent, &feed);
    }
}

/// `agent`'s chat is ready and its saved history shown: a line it has not had on this feed goes
/// at its end.
pub(crate) fn chat_ready(core: &Core, chat: &Chat) {
    if *chat.saved_reading.borrow() {
        return;
    }
    show_on(core, chat.agent_id(), &chat.feed);
}

/// The lines of rules removed from `agent`'s chat put on feed `from` count as on `to`.
pub(crate) fn feed_moved(core: &Core, agent: &str, from: &str, to: &str) {
    let mut state = core.memory().state.locked();
    let mut changed = Vec::new();
    for (key, held) in state.held.iter_mut() {
        for removed in (held.removed.iter_mut())
            .filter(|removed| removed.agent == agent && removed.feed.as_deref() == Some(from))
        {
            removed.feed = Some(to.to_owned());
            changed.push(key.clone());
        }
    }
    changed.dedup();
    for key in changed {
        core.memory().save(&mut state, &key);
    }
}

/// The line of each rule removed from `agent`'s chat that `feed` has not had goes at its end.
pub(crate) fn show_on(core: &Core, agent: &str, feed: &Arc<Feed>) {
    let id = feed.id().to_owned();
    let lines: Vec<KeptRule> = {
        let mut state = core.memory().state.locked();
        let mut lines = Vec::new();
        let mut changed = Vec::new();
        for (key, held) in state.held.iter_mut() {
            for removed in (held.removed.iter_mut())
                .filter(|removed| removed.agent == agent && removed.feed.as_ref() != Some(&id))
            {
                removed.feed = Some(id.clone());
                lines.push(KeptRule {
                    id: removed.id,
                    project: removed.project.clone(),
                    words: if removed.sensitive {
                        String::new()
                    } else {
                        crate::text::one_line(&removed.text)
                    },
                    undone: true,
                    org: None,
                    waiting: false,
                    store: removed.store,
                    sensitive: removed.sensitive,
                    knowledge: removed.knowledge,
                });
                changed.push(key.clone());
            }
        }
        changed.dedup();
        for key in changed {
            core.memory().save(&mut state, &key);
        }
        lines
    };
    let session = (feed.start()).map_or_else(|| agent.to_owned(), |start| start.session_id);
    for rule in lines {
        feed.emit(
            sikemux_fold::ChatEventKind::SessionUpdate,
            json!({ "sessionId": session, "update": sikemux_fold::update::rule_notice(rule) }),
        );
    }
}

/// What `agent` hears with its next turn of the rules the person removed from its chat, which
/// are then done with.
pub(crate) fn take_note(core: &Core, agent: &str) -> Option<ChatContext> {
    let gone: Vec<Removed> = {
        let mut state = core.memory().state.locked();
        let mut gone = Vec::new();
        let mut changed = Vec::new();
        for (key, held) in state.held.iter_mut() {
            let before = gone.len();
            held.removed.retain(|removed| match removed.agent == agent {
                true => {
                    gone.push(removed.clone());
                    false
                }
                false => true,
            });
            if gone.len() > before {
                changed.push(key.clone());
            }
        }
        for key in changed {
            core.memory().save(&mut state, &key);
        }
        gone
    };
    if gone.is_empty() {
        return None;
    }
    let text = (gone.iter())
        .map(|removed| {
            let kind = if removed.knowledge { "note" } else { "rule" };
            format!(
                "The person removed {kind} #{}, which you kept from their words: \"{}\". Don't follow it.",
                removed.id, removed.text
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    Some(ChatContext {
        uri: format!("{FOR_AGENT_URI}rules-removed"),
        title: "Rules the person removed".into(),
        text,
    })
}
