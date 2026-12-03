//! Foreground desktop automation confirmation: holds focus-stealing desktop actions
//! for the person's one-time go-ahead before an agent drives a visible window.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use sikemux_calls::desktop::DesktopActionParams;
use sikemux_process::sync::Locked;
use sikemux_view::calls::{CallAsker, CallKind, CallOption, CallResult, PersonCall};

use super::person_calls::{self, Raise, HOLD_ALLOW, HOLD_REFUSE};
use super::repo_state::RepoParts;
use super::workspace_state::WorkspaceParts;
use super::{Core, CoreResult};

pub const KEY: &str = "desktop:";

#[derive(Clone)]
struct Pending {
    agent_id: String,
    origin: String,
    what: String,
}

#[derive(Default)]
struct State {
    pending: HashMap<String, Pending>,
    allowed: Vec<Pending>,
}

#[derive(Default)]
pub struct DesktopHolds {
    state: Mutex<State>,
}

impl DesktopHolds {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_key(key: &str) -> bool {
        key.starts_with(KEY)
    }

    fn take_allowed(&self, agent_id: &str, origin: &str, what: &str) -> bool {
        let mut state = self.state.locked();
        let Some(at) = state.allowed.iter().position(|entry| {
            entry.agent_id == agent_id && entry.origin == origin && entry.what == what
        }) else {
            return false;
        };
        state.allowed.remove(at);
        true
    }

    fn remember_pending(&self, key: String, pending: Pending) {
        self.state.locked().pending.insert(key, pending);
    }

    fn take_pending(&self, key: &str) -> Option<Pending> {
        self.state.locked().pending.remove(key)
    }

    fn allow_once(&self, pending: Pending) {
        self.state.locked().allowed.push(pending);
    }
}

pub async fn check(core: &Arc<Core>, params: DesktopActionParams) -> CoreResult<Option<String>> {
    if core
        .desktop_holds()
        .take_allowed(&params.agent, &params.origin, &params.what)
    {
        return Ok(None);
    }
    let cwd = Path::new(&params.project);
    let named = core.names().get(&params.agent);
    let project = named
        .as_ref()
        .map(|named| named.project.clone())
        .filter(|project| !project.is_empty())
        .unwrap_or_else(|| core.workspaces().project_of(cwd));
    let asker = CallAsker {
        agent_id: params.agent.clone(),
        name: named
            .map(|named| named.name)
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| params.agent.clone()),
        cli: (core.repo_above().questions_cli_of)(core, &params.agent),
        chief: false,
    };
    let target = if params.title.trim().is_empty() {
        params.origin.as_str()
    } else {
        params.title.as_str()
    };
    let key = format!("{KEY}{}\0{}\0{}", params.agent, params.origin, params.what);
    core.desktop_holds().remember_pending(
        key.clone(),
        Pending {
            agent_id: params.agent.clone(),
            origin: params.origin.clone(),
            what: params.what.clone(),
        },
    );
    let _ = person_calls::raise(
        core,
        Raise {
            project,
            kind: CallKind::Access,
            asker,
            question: format!("Allow `{}` in {}?", params.what, target),
            context: Some(format!("Window: {}", params.origin)),
            options: vec![
                CallOption {
                    id: HOLD_ALLOW.to_owned(),
                    label: "Allow once".to_owned(),
                    detail: None,
                    picture: None,
                },
                CallOption {
                    id: HOLD_REFUSE.to_owned(),
                    label: "Refuse".to_owned(),
                    detail: None,
                    picture: None,
                },
            ],
            pick: None,
            against: None,
            evidence: Vec::new(),
            action: Some(params.what.clone()),
            brief: None,
            place: None,
            key: Some(key),
            yes: Some(HOLD_ALLOW.to_owned()),
        },
    );
    Ok(Some(format!(
        "Held for the person: `{}` uses the foreground desktop, so Sikemux asked them first: they answer it on its card in your chat in Sikemux, on the notch, or in your chat on their phone. Go on with other work meanwhile.",
        params.what
    )))
}

pub async fn answered(core: &Arc<Core>, call: &PersonCall, key: &str, typed: Option<String>) {
    let allowed = call
        .answer
        .as_ref()
        .and_then(|answer| answer.option.as_deref())
        == Some(HOLD_ALLOW);
    let pending = core.desktop_holds().take_pending(key);
    let what = pending
        .as_ref()
        .map(|p| p.what.as_str())
        .or(call.action.as_deref())
        .unwrap_or(&call.question);
    let mut text = if allowed {
        if let Some(pending) = pending.clone() {
            core.desktop_holds().allow_once(pending);
        }
        format!("The person allowed `{what}` once. Run it again now.")
    } else {
        format!("The person did not allow `{what}`.")
    };
    if let Some(typed) = typed {
        text.push_str(&format!("\n\nThe person added: {typed}"));
    }
    let to = call.asker.agent_id.clone();
    let _ = (core.repo_above().messages_for_person_waiting)(core, to, text).await;
    core.person_calls().settle(&call.id, CallResult::Heard);
}
