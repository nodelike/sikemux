//! What the chat's own methods take, and what they do with more than one part of a chat.

use crate::server::chat_state::ChatParts;
use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::chat::{
    ChatLeftOutParams, ChatPageParams, EditParams, PromptChatParams, QueuedParams, ToolDetailParams,
};
use std::sync::Arc;

use crate::server::{Core, CoreResult};
use sikemux_wire::protocol::ChatContext;

/// Takes the chat back to before the message and sends the new text in its place, as the
/// window's own edit does, starting the chat first when it was stopped.
pub async fn edit_message(core: &Arc<Core>, params: EditParams) -> CoreResult<()> {
    let EditParams {
        agent_id,
        message_id,
        text,
        paths,
    } = params;
    edit_with(core, agent_id, message_id, text, paths, Vec::new()).await
}

pub async fn edit_with(
    core: &Arc<Core>,
    agent_id: String,
    message_id: String,
    text: String,
    paths: Vec<String>,
    mut context: Vec<ChatContext>,
) -> CoreResult<()> {
    core.workspaces().person_said(&agent_id);
    (core.chat_above().chief_person_wrote)(core, &agent_id);
    super::wake_for_message(core, &agent_id, &mut context).await?;
    super::edit(core, &agent_id, message_id, text, paths, context).await
}

/// What the person says to an agent running in a terminal goes in as a message.
pub fn steer_terminal(core: &Arc<Core>, agent_id: &str, text: String) -> CoreResult<String> {
    core.workspaces().person_said(agent_id);
    (core.chat_above().chief_person_wrote)(core, agent_id);
    (core.chat_above().messages_from_person)(core, agent_id, text)?;
    Ok("queued".to_owned())
}

pub async fn steer_chat(
    core: &Arc<Core>,
    agent_id: &str,
    text: String,
    paths: Vec<String>,
    mut context: Vec<ChatContext>,
) -> CoreResult<String> {
    core.workspaces().person_said(agent_id);
    (core.chat_above().chief_person_wrote)(core, agent_id);
    super::wake_for_message(core, agent_id, &mut context).await?;
    let steered = super::steer(
        core,
        agent_id,
        text,
        paths,
        context,
        super::Whose::PERSON,
        false,
    )
    .await?;
    Ok(steered.word().to_owned())
}

/// Whether the message must wait for its chat, or a chat it names, to wake, rather than going
/// at once, in the order it came.
pub fn must_wake(core: &Core, params: &PromptChatParams) -> bool {
    !core.workspaces().in_terminal(&params.agent_id)
        && (super::stopped(core, &params.agent_id)
            || super::mentions::wakes(core, &params.agent_id, &params.context))
}

/// Sends the person's message to an agent nothing need wake: a chat, or one in a terminal, where
/// it goes in as a message, with what it carries written under its words.
pub fn prompt_awake(core: &Arc<Core>, params: PromptChatParams) -> CoreResult<()> {
    let PromptChatParams {
        agent_id,
        message_id,
        text,
        paths,
        mut context,
        steer: _,
    } = params;
    core.workspaces().person_said(&agent_id);
    core.activity_log()
        .person_wrote(core.workspaces().is_chief(&agent_id));
    (core.chat_above().chief_person_wrote)(core, &agent_id);
    if core.workspaces().in_terminal(&agent_id) {
        (core.chat_above().person_calls_replied)(core, &agent_id, &context);
        super::mentions::fill(core, &agent_id, &mut context);
        let told = context.into_iter().map(|item| item.text);
        let said: Vec<String> = std::iter::once(text)
            .chain(told.filter(|text| !text.is_empty()))
            .chain(paths)
            .collect();
        (core.chat_above().messages_from_person)(core, &agent_id, said.join("\n\n"))
    } else {
        super::prompt(
            core,
            &agent_id,
            message_id,
            text,
            paths,
            context,
            super::Whose::PERSON,
        )
    }
}

/// Sends a mod's words to an agent, waking it first: never marked as the person's, since a
/// page wrote them.
pub async fn prompt_from_mod(core: &Arc<Core>, agent_id: &str, text: String) -> CoreResult<()> {
    if core.workspaces().in_terminal(agent_id) {
        return (core.chat_above().messages_from_person)(core, agent_id, text);
    }
    let mut context = Vec::new();
    super::wake_for_prompt(core, agent_id, &mut context).await?;
    super::prompt(
        core,
        agent_id,
        None,
        text,
        Vec::new(),
        context,
        super::Whose::NOT_PERSON,
    )
}

/// Sends the person's message, waking first what it needs: the agents, earlier chats and issues
/// it names.
pub async fn prompt_chat(core: &Arc<Core>, mut params: PromptChatParams) -> CoreResult<()> {
    if !core.workspaces().in_terminal(&params.agent_id) {
        if params.steer {
            if let Some(chat) = core.chats().get(&params.agent_id) {
                if chat.prompted() && chat.can_steer() {
                    let ids = chat.feed.queued_ids();
                    let message = sikemux_calls::chat::QueuedMessageParams {
                        text: params.text,
                        paths: params.paths,
                        context: params.context,
                    };
                    return super::queue::steer(core, &params.agent_id, ids, Some(message)).await;
                }
            }
        }
        super::wake_for_prompt(core, &params.agent_id, &mut params.context).await?;
    }
    prompt_awake(core, params)
}
