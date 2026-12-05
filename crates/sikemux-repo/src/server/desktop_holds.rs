//! Foreground desktop automation confirmation: holds focus-stealing desktop actions
//! for the person's one-time go-ahead before an agent drives a visible window.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use sikemux_calls::desktop::DesktopActionParams;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::calls::{CallAsker, CallKind, CallOption, CallResult, PersonCall};

use super::person_calls::{self, Raise, HOLD_ALLOW, HOLD_REFUSE};
use super::repo_state::RepoParts;
use super::workspace_state::WorkspaceParts;
use super::{Core, CoreResult};

pub const KEY: &str = "desktop:";
const GRANT_TTL_MS: u64 = 60_000;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Pending {
    agent_id: String,
    origin: String,
    what: String,
}

#[derive(Default)]
struct State {
    pending: HashMap<String, Pending>,
    grants: HashMap<(String, String), u64>,
}

#[derive(Default)]
pub struct DesktopHolds {
    state: Mutex<State>,
}

fn parse_key(key: &str) -> Option<Pending> {
    let rest = key.strip_prefix(KEY)?;
    let mut parts = rest.splitn(3, '\0');
    let agent_id = parts.next()?.to_owned();
    let origin = parts.next()?.to_owned();
    let what = parts.next()?.to_owned();
    if agent_id.is_empty() || origin.is_empty() {
        return None;
    }
    Some(Pending {
        agent_id,
        origin,
        what,
    })
}

impl DesktopHolds {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_key(key: &str) -> bool {
        key.starts_with(KEY)
    }

    fn is_granted(&self, agent_id: &str, origin: &str, now_ms: u64) -> bool {
        let mut state = self.state.locked();
        state
            .grants
            .retain(|_, &mut expires_at| expires_at > now_ms);
        state
            .grants
            .get(&(agent_id.to_owned(), origin.to_owned()))
            .is_some_and(|&expires_at| expires_at > now_ms)
    }

    fn remember_pending(&self, key: String, pending: Pending) {
        self.state.locked().pending.insert(key, pending);
    }

    fn take_pending(&self, key: &str) -> Option<Pending> {
        self.state.locked().pending.remove(key)
    }

    fn grant(&self, agent_id: String, origin: String, now_ms: u64) {
        let mut state = self.state.locked();
        state
            .grants
            .retain(|_, &mut expires_at| expires_at > now_ms);
        state
            .grants
            .insert((agent_id, origin), now_ms.saturating_add(GRANT_TTL_MS));
    }
}

pub async fn check(core: &Arc<Core>, params: DesktopActionParams) -> CoreResult<Option<String>> {
    if core
        .desktop_holds()
        .is_granted(&params.agent, &params.origin, epoch_ms())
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
    let pending = core
        .desktop_holds()
        .take_pending(key)
        .or_else(|| parse_key(key));
    let what = pending
        .as_ref()
        .map(|p| p.what.as_str())
        .or(call.action.as_deref())
        .unwrap_or(&call.question);
    let mut text = if allowed {
        if let Some(pending) = pending.clone() {
            core.desktop_holds()
                .grant(pending.agent_id, pending.origin, epoch_ms());
        }
        format!("The person allowed `{what}` (granted for 60s on this window). Continue now.")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_key_reconstructs_pending_after_restart() {
        let key = format!("{KEY}agent-1\0com.apple.Safari\0click Save");
        assert_eq!(
            parse_key(&key),
            Some(Pending {
                agent_id: "agent-1".into(),
                origin: "com.apple.Safari".into(),
                what: "click Save".into(),
            })
        );
        assert_eq!(parse_key("other:agent-1\0origin\0what"), None);
        assert_eq!(parse_key("desktop:\0origin\0what"), None);
    }

    #[test]
    fn grant_allows_multiple_actions_within_ttl_scoped_to_agent_and_origin() {
        let holds = DesktopHolds::new();
        holds.grant("agent-1".into(), "com.apple.Safari".into(), 10_000);
        assert!(holds.is_granted("agent-1", "com.apple.Safari", 10_000));
        assert!(holds.is_granted("agent-1", "com.apple.Safari", 69_999));
        assert!(!holds.is_granted("agent-2", "com.apple.Safari", 10_500));
        assert!(!holds.is_granted("agent-1", "com.apple.Notes", 10_500));
        assert!(!holds.is_granted("agent-1", "com.apple.Safari", 70_000));
    }
}
