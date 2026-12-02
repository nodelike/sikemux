use std::collections::HashMap;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sikemux_agents::sessions::asked::may_hold_secret;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

const MAX_SOURCES: usize = 16;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TaintState {
    pub(crate) read_private: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) private_sources: Vec<String>,
    pub(crate) read_untrusted: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) untrusted_sources: Vec<String>,
    #[serde(default)]
    pub(crate) updated_at: u64,
}

impl TaintState {
    #[allow(dead_code)]
    pub(crate) fn is_lethal_trifecta(&self) -> bool {
        self.read_private && self.read_untrusted
    }
}

#[derive(Default)]
pub(crate) struct TaintRegistry {
    sessions: Mutex<HashMap<String, TaintState>>,
}

impl TaintRegistry {
    pub(crate) fn mark_private(&self, agent_id: &str, source: &str) {
        if agent_id.is_empty() {
            return;
        }
        let mut sessions = self.sessions.locked();
        let entry = sessions.entry(agent_id.to_owned()).or_default();
        entry.read_private = true;
        push_unique(&mut entry.private_sources, source);
        entry.updated_at = epoch_ms();
    }

    #[allow(dead_code)]
    pub(crate) fn mark_untrusted(&self, agent_id: &str, source: &str) {
        if agent_id.is_empty() {
            return;
        }
        let mut sessions = self.sessions.locked();
        let entry = sessions.entry(agent_id.to_owned()).or_default();
        entry.read_untrusted = true;
        push_unique(&mut entry.untrusted_sources, source);
        entry.updated_at = epoch_ms();
    }

    pub(crate) fn state(&self, agent_id: &str) -> TaintState {
        if agent_id.is_empty() {
            return TaintState::default();
        }
        self.sessions
            .locked()
            .get(agent_id)
            .cloned()
            .unwrap_or_default()
    }

    #[allow(dead_code)]
    pub(crate) fn clear(&self, agent_id: &str) {
        if agent_id.is_empty() {
            return;
        }
        self.sessions.locked().remove(agent_id);
    }

    #[allow(dead_code)]
    pub(crate) fn check_egress(&self, agent_id: &str, target: &str) -> Result<(), String> {
        let state = self.state(agent_id);
        if state.is_lethal_trifecta() {
            return Err(format!(
                "Blocked by Lethal-Trifecta egress taint: session read private data ({}) and untrusted input ({}). Unapproved egress to {target} requires explicit LocalPerson approval via ask.",
                state.private_sources.join(", "),
                state.untrusted_sources.join(", "),
            ));
        }
        Ok(())
    }

    pub(crate) fn check_shared_promotion(
        &self,
        agent_id: Option<&str>,
        payload_text: &str,
        redacted_text: &str,
        scope_label: &str,
    ) -> Result<(), String> {
        if may_hold_secret(payload_text) || redacted_text != payload_text {
            return Err(format!(
                "Write-Promotion Gate refused write to {scope_label} space: payload appears to contain a secret or credential."
            ));
        }
        if let Some(agent_id) = agent_id {
            let state = self.state(agent_id);
            if state.read_private {
                return Err(format!(
                    "Write-Promotion Gate paused write to {scope_label} space: this session read private data ({}). Ask the person to approve promoting it.",
                    state.private_sources.join(", ")
                ));
            }
        }
        Ok(())
    }
}

fn push_unique(list: &mut Vec<String>, source: &str) {
    let trimmed = source.trim();
    if trimmed.is_empty() || list.iter().any(|existing| existing == trimmed) {
        return;
    }
    if list.len() >= MAX_SOURCES {
        list.remove(0);
    }
    list.push(trimmed.to_owned());
}
