//! Side chats: a chat opened beside another to ask aside, with the same agent, model and
//! project. Its first message tells it what the other chat has been saying, and the other
//! chat is never told.

use crate::server::changed::ChangedCore;
use crate::server::chat_state::ChatParts;
use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::chat::{SideChat, SideChatParams};
use std::sync::Arc;

use sikemux_view::chat::SIDE_URI;
use sikemux_wire::protocol::ChatContext;

use crate::agent_accounts::by_hand;
use crate::server::workspace::ChatChoice;
use crate::server::{Core, CoreError, CoreResult};

/// The newest exchanges of the main chat its first message carries, and how long each side
/// of one may be.
const EXCHANGES: usize = 8;
const LONGEST_SAID: usize = 1_500;
const DIGEST_CHARS: usize = 12_000;

/// Starts a side chat of `params.agent_id`, waiting for the person's first message.
pub async fn start(core: &Arc<Core>, params: SideChatParams) -> CoreResult<SideChat> {
    let main = (core.workspaces().agent(&params.agent_id))
        .ok_or_else(|| CoreError::from("That chat is no longer open"))?;
    if main.terminal {
        return Err("A side chat opens beside a chat, not an agent in a terminal".into());
    }
    let own = (main.profile_id.as_ref()).map(|profile| format!("{}:{profile}", main.provider));
    let launcher = own
        .filter(|own| by_hand(&main.provider) || core.workspaces().launcher(own).is_ok())
        .unwrap_or_else(|| main.provider.clone());
    let choice = ChatChoice {
        launcher,
        project: main.project.clone(),
        permission_mode: Some(main.permission_mode),
        model: main.model.clone(),
        effort: main.effort.clone(),
        resume_id: None,
        cwd: Some(main.cwd.clone()),
        title: None,
        terminal: false,
    };
    let agent_id = (core.chat_above().start_new)(core, choice).await?;
    core.workspaces()
        .edit_agent(&agent_id, |agent| agent.side_of = Some(main.id.clone()))?;
    core.changed(crate::server::changed::What::View);
    if let Some(text) = params.text.filter(|text| !text.trim().is_empty()) {
        let prompt = super::calls::PromptChatParams::new(agent_id.clone(), text);
        super::calls::prompt_chat(core, prompt).await?;
    }
    Ok(SideChat { agent_id })
}

/// Adds to the first message of a side chat what its main chat has been saying.
pub fn tell(core: &Core, agent_id: &str, context: &mut Vec<ChatContext>) {
    let Some(main) = (core.workspaces().agent(agent_id)).and_then(|agent| agent.side_of) else {
        return;
    };
    let first =
        (core.chats().running(agent_id)).is_ok_and(|chat| !chat.feed.has_context_prefix(SIDE_URI));
    if !first || context.iter().any(|item| item.uri.starts_with(SIDE_URI)) {
        return;
    }
    let name = core.names().name(&main).unwrap_or_else(|| main.clone());
    let title = (core.workspaces().agent(&main)).map(|agent| agent.title);
    let main_is_chief = core.workspaces().is_chief(&main);
    let exchanges = (core.chats().running(&main))
        .map(|chat| {
            if main_is_chief {
                let person = chat.feed.exchanges(EXCHANGES, LONGEST_SAID);
                if !person.is_empty() {
                    return person
                        .into_iter()
                        .map(|(asked, answered)| super::feed::Exchange {
                            asked,
                            answered,
                            person: true,
                        })
                        .collect();
                }
            }
            chat.feed.all_exchanges(EXCHANGES, LONGEST_SAID)
        })
        .unwrap_or_default();
    context.push(ChatContext {
        uri: format!("{SIDE_URI}{main}"),
        title: format!("@{name}"),
        text: digest(&name, &main, title.as_deref(), &exchanges),
    });
}

fn digest(
    name: &str,
    id: &str,
    title: Option<&str>,
    exchanges: &[super::feed::Exchange],
) -> String {
    let mut lines = vec![
        format!(
            "This is a side chat the person opened beside @{name}'s chat to ask something aside. \
             @{name} may still be working in the same folder. Answer the person here; do not carry \
             on or redo @{name}'s task, and do not message @{name} unless the person asks."
        ),
        format!("Agent id: {id}"),
    ];
    lines.extend(title.map(|title| format!("Working on: {title}")));
    lines.push(format!(
        "To read more of what it said, call `{}`.",
        sikemux_base::cli::tool_hints::worker_read_target(id)
    ));
    let mut kept = Vec::new();
    let mut room = DIGEST_CHARS;
    for exchange in exchanges.iter().rev() {
        let speaker = if exchange.person {
            "The person"
        } else {
            "Prompt"
        };
        let block = format!(
            "{speaker}: {}\n\n@{name}: {}",
            exchange.asked, exchange.answered
        );
        let Some(left) = room.checked_sub(block.chars().count()) else {
            break;
        };
        room = left;
        kept.push(block);
    }
    if !kept.is_empty() {
        kept.reverse();
        lines.push(String::new());
        let heading = if exchanges.iter().any(|exchange| exchange.person) {
            "Its newest exchanges with the person, oldest first:"
        } else {
            "Its newest exchanges, oldest first:"
        };
        lines.push(heading.to_owned());
        lines.push(String::new());
        lines.push(kept.join("\n\n---\n\n"));
    }
    lines.join("\n").replace("</context", "&lt;/context")
}
