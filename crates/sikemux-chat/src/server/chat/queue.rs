//! Messages the person sent while the agent was at work. They wait in the
//! chat's feed, where every app sees them, and go out together once the turn
//! ends, unless the person steers them in sooner or takes one back.

use crate::server::chat_state::ChatParts;
use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::chat::QueuedMessageParams;
use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use sikemux_wire::protocol::ChatContext;

use super::super::{Core, CoreResult};
use super::{Chat, ChatCommand, Whose};

pub const MAX_QUEUED: usize = 20;

/// How long the messages wait after a turn ends, for word that the network
/// cut it short, which holds them until it goes again.
const SETTLE: Duration = Duration::from_millis(150);

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Queued {
    pub id: String,
    pub text: String,
    pub paths: Vec<String>,
    pub context: Vec<ChatContext>,
    #[serde(default)]
    pub whose: Whose,
}

impl Queued {
    /// Kept under the id the client sent it with, which its prompt then goes
    /// out with, so the client knows its message again.
    pub fn new(
        message_id: Option<String>,
        text: String,
        paths: Vec<String>,
        context: Vec<ChatContext>,
        whose: Whose,
    ) -> Self {
        Self {
            id: message_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            text,
            paths,
            context,
            whose,
        }
    }

    fn is_command(&self) -> bool {
        super::prompt::is_command(&self.text)
    }
}

/// How many of the first messages go out together. A slash command only
/// works as the whole prompt, so it goes on its own, and the person's words
/// never go out as one with words that are not theirs.
pub fn batch_len(queued: &[Queued]) -> usize {
    match queued.first() {
        None => 0,
        Some(first) if first.is_command() => 1,
        Some(first) => queued
            .iter()
            .position(|message| message.is_command() || message.whose.person != first.whose.person)
            .unwrap_or(queued.len()),
    }
}

/// Messages sent as one: their texts in order, each attachment once, and whose they are.
fn combine(messages: Vec<Queued>) -> (String, Vec<String>, Vec<ChatContext>, Whose) {
    let whose = Whose::of(messages.first().is_some_and(|message| message.whose.person));
    let text = messages
        .iter()
        .map(|message| message.text.as_str())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    let mut seen = HashSet::new();
    let mut paths = Vec::new();
    let mut context = Vec::new();
    for message in messages {
        paths.extend(
            message
                .paths
                .into_iter()
                .filter(|path| seen.insert(format!("path:{path}"))),
        );
        context.extend(
            message
                .context
                .into_iter()
                .filter(|item| seen.insert(format!("uri:{}", item.uri))),
        );
    }
    (text, paths, context, whose)
}

impl Chat {
    /// Sends what waits once the turn has settled, unless another began or
    /// the network cut this one short.
    pub fn send_queued_later(&self) {
        let core = self.core.clone();
        let agent_id = self.agent_id().to_owned();
        let generation = self.generation;
        sikemux_base::runtime::spawn_task(async move {
            tokio::time::sleep(SETTLE).await;
            let Some(core) = core.upgrade() else {
                return;
            };
            let Some(chat) = core.chats().get(&agent_id) else {
                return;
            };
            if chat.generation != generation
                || chat.turn_running()
                || chat.offline_failed.load(Ordering::Acquire)
            {
                return;
            }
            let batch = chat.feed.take_queued(None);
            if !batch.is_empty() {
                if batch.first().is_some_and(|message| message.whose.person) {
                    (core.chat_above().messages_person_wrote)(&core, &agent_id);
                }
                if send(&chat, batch.clone(), false).is_err() {
                    chat.feed.restore_queued(batch);
                }
            }
        });
    }
}

fn send(chat: &Chat, batch: Vec<Queued>, shown: bool) -> CoreResult<()> {
    let message_id = batch.first().map(|message| message.id.clone());
    let (text, paths, context, whose) = combine(batch);
    chat.send(ChatCommand::Prompt {
        message_id,
        text,
        paths,
        context,
        shown,
        whose,
    })
}

/// Puts the waiting messages `ids`, and then `message`, into the running turn
/// now, as one, or starts a turn with them when the last one has just ended.
pub async fn steer(
    core: &Arc<Core>,
    agent_id: &str,
    ids: Vec<String>,
    message: Option<QueuedMessageParams>,
) -> CoreResult<()> {
    if core.chats().get(agent_id).is_none() && super::stopped(core, agent_id) {
        if let Some(message) = message {
            return Box::pin(super::calls::prompt_chat(
                core,
                super::calls::PromptChatParams {
                    agent_id: agent_id.to_owned(),
                    message_id: None,
                    text: message.text,
                    paths: message.paths,
                    context: message.context,
                    steer: false,
                },
            ))
            .await;
        }
    }
    let chat = core.chats().running(agent_id)?;
    core.workspaces().person_said(agent_id);
    (core.chat_above().chief_person_wrote)(core, agent_id);
    let message = match message {
        Some(mut message) => {
            super::mentions::wake(core, agent_id, &mut message.context).await?;
            Some(message)
        }
        None => None,
    };
    let queued_taken = chat.feed.take_queued(Some(&ids));
    let mut taken = queued_taken.clone();
    taken.extend(message.map(|mut message| {
        super::mentions::fill(core, agent_id, &mut message.context);
        Queued::new(
            None,
            message.text,
            message.paths,
            message.context,
            Whose::PERSON,
        )
    }));
    if taken.is_empty() {
        return Ok(());
    }
    if !chat.prompted() {
        if taken.first().is_some_and(|message| message.whose.person) {
            (core.chat_above().messages_person_wrote)(core, agent_id);
        }
        if !chat.is_ready() {
            chat.note_message_waiting();
        }
        if let Err(error) = send(&chat, taken, false) {
            chat.feed.restore_queued(queued_taken);
            return Err(error);
        }
        return Ok(());
    }
    let (text, paths, context, whose) = combine(taken.clone());
    let steered = match super::steer(core, agent_id, text, paths, context, whose, false).await {
        Ok(steered) => steered,
        Err(error) => {
            chat.feed.restore_queued(queued_taken);
            return Err(error);
        }
    };
    if steered == super::Steered::PromptRequired {
        if whose.person {
            (core.chat_above().messages_person_wrote)(core, agent_id);
        }
        if let Err(error) = send(&chat, taken, false) {
            chat.feed.restore_queued(queued_taken);
            return Err(error);
        }
    }
    Ok(())
}

pub fn remove(core: &Core, agent_id: &str, ids: &[String]) -> CoreResult<()> {
    core.chats().running(agent_id)?.feed.take_queued(Some(ids));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queued(text: &str, paths: &[&str], uris: &[&str]) -> Queued {
        Queued::new(
            None,
            text.into(),
            paths.iter().map(|path| (*path).to_owned()).collect(),
            uris.iter()
                .map(|uri| ChatContext {
                    uri: (*uri).to_owned(),
                    title: (*uri).to_owned(),
                    text: "body".into(),
                })
                .collect(),
            Whose::PERSON,
        )
    }

    #[test]
    fn plain_messages_go_together_and_a_command_on_its_own() {
        let plain = |text| queued(text, &[], &[]);
        assert_eq!(batch_len(&[plain("a"), plain("b")]), 2);
        assert_eq!(batch_len(&[plain("/compact"), plain("b")]), 1);
        assert_eq!(
            batch_len(&[plain("a"), plain("b"), plain("/review"), plain("c")]),
            2
        );
    }

    #[test]
    fn combined_messages_join_their_texts_and_name_each_attachment_once() {
        let (text, paths, context, _) = combine(vec![
            queued("a", &["/x", "/y"], &["u1"]),
            queued("", &[], &[]),
            queued("c", &["/y", "/z"], &["u1", "u2"]),
        ]);
        assert_eq!(text, "a\n\nc");
        assert_eq!(paths, ["/x", "/y", "/z"]);
        let uris: Vec<_> = context.iter().map(|item| item.uri.as_str()).collect();
        assert_eq!(uris, ["u1", "u2"]);
    }

    #[test]
    fn queued_serde_round_trip_preserves_whose_and_defaults_missing_whose() {
        let original = queued("hello worker", &["/a"], &[]);
        let json = serde_json::to_value(&original).expect("serialize queued");
        let restored: Queued = serde_json::from_value(json).expect("deserialize queued");
        assert_eq!(restored.id, original.id);
        assert_eq!(restored.text, "hello worker");
        assert!(restored.whose.person);

        let legacy: Queued = serde_json::from_value(serde_json::json!({
            "id": "q-legacy",
            "text": "from older state",
            "paths": [],
            "context": [],
        }))
        .expect("deserialize legacy queued");
        assert_eq!(legacy.id, "q-legacy");
        assert!(!legacy.whose.person);
    }
}
