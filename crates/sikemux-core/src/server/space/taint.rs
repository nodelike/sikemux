use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
pub(crate) use sikemux_agents::sessions::asked::detect_secret_category;
use sikemux_agents::sessions::asked::{
    is_high_entropy_key, is_known_secret_key, is_secret_token_char, SecretCategory,
};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

const MAX_SOURCES: usize = 16;

pub(crate) fn canonical_org_key(raw: &str) -> String {
    let trimmed = raw.trim();
    sikemux_accounts::OrgRef::parse(trimmed)
        .map(|parsed| parsed.to_canonical())
        .unwrap_or_else(|| trimmed.to_owned())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ExternalTaintScope {
    SameOrg,
}

/// Mechanical Internal-only sandbox state attached to any agent receiving an external same-org
/// peer agent-to-agent message. When `permanent` is true (all isolated per-thread A2A sessions),
/// taint is locked from birth and can never be cleared by local prompts, answers, or turn resets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExternalChatTaint {
    pub(crate) scope: ExternalTaintScope,
    pub(crate) org_id: String,
    pub(crate) project_scope: String,
    pub(crate) bound_folder: String,
    pub(crate) thread_id: String,
    pub(crate) peer_member: String,
    pub(crate) marked_at: u64,
    #[serde(default)]
    pub(crate) permanent: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) trust_level: Option<sikemux_view::peer_a2a::A2ATrustLevel>,
}

/// Live authorization context computed by core before checking an `ExternalChatTaint` tool call.
/// Defaults to fail-closed (`false` / `false`) when omitted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ExternalChatToolAccess {
    pub(crate) verified_same_org_consult: bool,
    pub(crate) read_only_plugin: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TaintState {
    pub(crate) read_private: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) private_sources: Vec<String>,
    pub(crate) read_untrusted: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) untrusted_sources: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) allowed_origins: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) read_spaces: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) read_orgs: Vec<String>,
    #[serde(default)]
    pub(crate) read_personal_vault: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) external_chat: Option<ExternalChatTaint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) read_summary_only_scopes: Vec<String>,
    /// Bounded recent confidential source excerpts read from `summary_only` scopes so
    /// `SummaryOnlyEgressGate` can detect verbatim copy-paste across egress boundaries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) summary_only_excerpts: Vec<String>,
    #[serde(default)]
    pub(crate) updated_at: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WriteTarget<'a> {
    Personal,
    Space {
        space_id: &'a str,
        org_id: Option<&'a str>,
    },
    Project {
        org_id: Option<&'a str>,
    },
    Org {
        org_id: &'a str,
    },
}

impl TaintState {
    pub(crate) fn is_lethal_trifecta(&self) -> bool {
        self.read_private && self.read_untrusted
    }
}

#[derive(Default)]
pub(crate) struct TaintRegistry {
    sessions: Mutex<HashMap<String, TaintState>>,
    epoch: AtomicU64,
}

impl TaintRegistry {
    pub(crate) fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    fn bump_epoch(&self) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
    }

    pub(crate) fn mark_private(&self, agent_id: &str, source: &str) {
        if agent_id.is_empty() {
            return;
        }
        let mut sessions = self.sessions.locked();
        let entry = sessions.entry(agent_id.to_owned()).or_default();
        entry.read_private = true;
        if (source.starts_with("vault:") || source.starts_with("vault_"))
            && !source.starts_with("vault:org:")
            && !source.starts_with("vault_org:")
        {
            entry.read_personal_vault = true;
        }
        push_unique(&mut entry.private_sources, source);
        entry.updated_at = epoch_ms();
        self.bump_epoch();
    }

    pub(crate) fn mark_space(&self, agent_id: &str, space_id: &str, org_id: Option<&str>) {
        if agent_id.is_empty() || space_id.trim().is_empty() {
            return;
        }
        let mut sessions = self.sessions.locked();
        let entry = sessions.entry(agent_id.to_owned()).or_default();
        push_unique(&mut entry.read_spaces, space_id);
        if let Some(org) = org_id.map(canonical_org_key).filter(|org| !org.is_empty()) {
            push_unique(&mut entry.read_orgs, &org);
        }
        entry.updated_at = epoch_ms();
        self.bump_epoch();
    }

    pub(crate) fn mark_org(&self, agent_id: &str, org_id: &str) {
        if agent_id.is_empty() || org_id.trim().is_empty() {
            return;
        }
        let canonical = canonical_org_key(org_id);
        let mut sessions = self.sessions.locked();
        let entry = sessions.entry(agent_id.to_owned()).or_default();
        push_unique(&mut entry.read_orgs, &canonical);
        entry.updated_at = epoch_ms();
        self.bump_epoch();
    }

    pub(crate) fn mark_summary_only(&self, agent_id: &str, scope_key: &str) {
        self.mark_summary_only_with_excerpt(agent_id, scope_key, None);
    }

    pub(crate) fn mark_summary_only_with_excerpt(
        &self,
        agent_id: &str,
        scope_key: &str,
        excerpt: Option<&str>,
    ) {
        let trimmed = scope_key.trim();
        if agent_id.is_empty() || trimmed.is_empty() {
            return;
        }
        let mut sessions = self.sessions.locked();
        let entry = sessions.entry(agent_id.to_owned()).or_default();
        push_unique(&mut entry.read_summary_only_scopes, trimmed);
        if let Some(raw) = excerpt.map(str::trim).filter(|s| s.len() >= 32) {
            let clipped: String = raw.chars().take(2_048).collect();
            if !entry.summary_only_excerpts.iter().any(|e| e == &clipped) {
                entry.summary_only_excerpts.push(clipped);
                if entry.summary_only_excerpts.len() > 8 {
                    let overflow = entry.summary_only_excerpts.len() - 8;
                    entry.summary_only_excerpts.drain(..overflow);
                }
            }
        }
        entry.updated_at = epoch_ms();
        self.bump_epoch();
    }

    pub(crate) fn inherit_summary_only(&self, from_agent: &str, to_agent: &str) {
        if from_agent.is_empty() || to_agent.is_empty() || from_agent == to_agent {
            return;
        }
        let (scopes, excerpts) = {
            let sessions = self.sessions.locked();
            match sessions.get(from_agent) {
                Some(state)
                    if !state.read_summary_only_scopes.is_empty()
                        || !state.summary_only_excerpts.is_empty() =>
                {
                    (
                        state.read_summary_only_scopes.clone(),
                        state.summary_only_excerpts.clone(),
                    )
                }
                _ => return,
            }
        };
        let mut sessions = self.sessions.locked();
        let entry = sessions.entry(to_agent.to_owned()).or_default();
        for scope in &scopes {
            push_unique(&mut entry.read_summary_only_scopes, scope);
        }
        for ex in excerpts {
            if !entry.summary_only_excerpts.iter().any(|e| e == &ex) {
                entry.summary_only_excerpts.push(ex);
            }
        }
        if entry.summary_only_excerpts.len() > 8 {
            let overflow = entry.summary_only_excerpts.len() - 8;
            entry.summary_only_excerpts.drain(..overflow);
        }
        entry.updated_at = epoch_ms();
        self.bump_epoch();
    }

    /// Enforces airtight Home/Work, cross-org, and cross-server isolation on writes to Memory or
    /// Shared Space. Cloud orgs (`<org_id>`) and self-hosted orgs (`<server_id>/<org_id>`) are
    /// compared in canonical `OrgRef` form so identical raw org IDs on different servers never
    /// bleed across server boundaries.
    pub(crate) fn check_space_boundary_write(
        &self,
        agent_id: Option<&str>,
        caller_space_id: Option<&str>,
        caller_org_id: Option<&str>,
        target: WriteTarget<'_>,
    ) -> Result<(), String> {
        let state = agent_id.map(|id| self.state(id)).unwrap_or_default();
        let mut orgs: Vec<String> = state
            .read_orgs
            .iter()
            .map(|org| canonical_org_key(org))
            .filter(|org| !org.is_empty())
            .collect();
        if let Some(org) = caller_org_id
            .map(canonical_org_key)
            .filter(|org| !org.is_empty())
        {
            if !orgs.contains(&org) {
                orgs.push(org);
            }
        }
        let has_personal_private = state.read_private || state.read_personal_vault;
        match target {
            WriteTarget::Personal => {
                if !orgs.is_empty() {
                    return Err(format!(
                        "Home/Work boundary guard refused write to personal scope: session holds work org context ({}).",
                        orgs.join(", ")
                    ));
                }
            }
            WriteTarget::Space { space_id, org_id } => {
                if caller_space_id.is_some_and(|caller| caller != space_id) {
                    return Err(
                        "Cross-space write refused: read-only space overlap never permits writing into another space."
                            .into(),
                    );
                }
                match org_id.map(canonical_org_key).filter(|org| !org.is_empty()) {
                    None => {
                        if !orgs.is_empty() {
                            return Err(format!(
                                "Home/Work boundary guard refused write to personal space '{space_id}': session holds work org context ({}).",
                                orgs.join(", ")
                            ));
                        }
                    }
                    Some(target_org) => {
                        if has_personal_private {
                            return Err(format!(
                                "Home/Work boundary guard refused write to org-bound space '{space_id}': session read private personal or vault data ({}). Ask the person to approve promoting it.",
                                state.private_sources.join(", ")
                            ));
                        }
                        if let Some(other_org) = orgs.iter().find(|org| *org != &target_org) {
                            return Err(format!(
                                "Org boundary guard refused write to space '{space_id}' (org {target_org}) from session holding org {other_org} context."
                            ));
                        }
                    }
                }
                if let Some(other_space) = state
                    .read_spaces
                    .iter()
                    .find(|read_space| read_space.as_str() != space_id)
                {
                    return Err(format!(
                        "Space boundary guard paused write to space '{space_id}': session read context from another space ('{other_space}'). Ask the person to approve promoting it."
                    ));
                }
            }
            WriteTarget::Project { org_id } => {
                match org_id.map(canonical_org_key).filter(|org| !org.is_empty()) {
                    None => {
                        if !state.read_orgs.is_empty() {
                            return Err(format!(
                            "Home/Work boundary guard refused write to non-org project: session read work org data ({}).",
                            state.read_orgs.join(", ")
                        ));
                        }
                    }
                    Some(target_org) => {
                        if has_personal_private {
                            return Err(format!(
                            "Home/Work boundary guard refused write to org-shared project: session read private personal or vault data ({}). Ask the person to approve promoting it.",
                            state.private_sources.join(", ")
                        ));
                        }
                        if let Some(other_org) = orgs.iter().find(|org| *org != &target_org) {
                            return Err(format!(
                            "Org boundary guard refused cross-org write into {target_org} from session holding {other_org} context."
                        ));
                        }
                    }
                }
            }
            WriteTarget::Org { org_id } => {
                let target_org = canonical_org_key(org_id);
                if has_personal_private {
                    return Err(format!(
                        "Home/Work boundary guard refused write to org '{target_org}': session read private personal or vault data ({}). Ask the person to approve promoting it.",
                        state.private_sources.join(", ")
                    ));
                }
                if let Some(other_org) = orgs.iter().find(|org| *org != &target_org) {
                    return Err(format!(
                        "Org boundary guard refused cross-org write into {target_org} from session holding {other_org} context."
                    ));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn mark_untrusted(&self, agent_id: &str, source: &str) {
        if agent_id.is_empty() {
            return;
        }
        let mut sessions = self.sessions.locked();
        let entry = sessions.entry(agent_id.to_owned()).or_default();
        entry.read_untrusted = true;
        push_unique(&mut entry.untrusted_sources, source);
        entry.updated_at = epoch_ms();
        self.bump_epoch();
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

    pub(crate) fn clear(&self, agent_id: &str) {
        if agent_id.is_empty() {
            return;
        }
        if self.sessions.locked().remove(agent_id).is_some() {
            self.bump_epoch();
        }
    }

    pub(crate) fn clear_turn_taint(&self, agent_id: &str) {
        if agent_id.is_empty() {
            return;
        }
        let mut sessions = self.sessions.locked();
        if let Some(entry) = sessions.get_mut(agent_id) {
            if entry.external_chat.as_ref().is_some_and(|t| t.permanent) {
                return;
            }
            entry.read_untrusted = false;
            entry.untrusted_sources.clear();
            entry.updated_at = epoch_ms();
            self.bump_epoch();
        }
    }

    pub(crate) fn clear_for_person_answer(&self, agent_id: &str) {
        if agent_id.is_empty() {
            return;
        }
        let mut sessions = self.sessions.locked();
        if let Some(entry) = sessions.get_mut(agent_id) {
            let permanent_external = entry.external_chat.as_ref().is_some_and(|t| t.permanent);
            entry.read_private = false;
            entry.private_sources.clear();
            entry.read_personal_vault = false;
            if !permanent_external {
                entry.read_untrusted = false;
                entry.untrusted_sources.clear();
                entry.external_chat = None;
            }
            entry.updated_at = epoch_ms();
            self.bump_epoch();
        }
    }

    pub(crate) fn mark_external_chat(&self, agent_id: &str, taint: ExternalChatTaint) {
        if agent_id.is_empty() {
            return;
        }
        let source = format!("external-agent-message:{}", taint.thread_id);
        let mut sessions = self.sessions.locked();
        let entry = sessions.entry(agent_id.to_owned()).or_default();
        entry.read_untrusted = true;
        push_unique(&mut entry.untrusted_sources, &source);
        entry.external_chat = Some(taint);
        entry.updated_at = epoch_ms();
        self.bump_epoch();
    }

    pub(crate) fn inherit_untrusted(&self, from_agent: &str, to_agent: &str) {
        if from_agent.is_empty() || to_agent.is_empty() || from_agent == to_agent {
            return;
        }
        let sources = {
            let sessions = self.sessions.locked();
            match sessions.get(from_agent) {
                Some(state) if state.read_untrusted => state.untrusted_sources.clone(),
                _ => return,
            }
        };
        let mut sessions = self.sessions.locked();
        let entry = sessions.entry(to_agent.to_owned()).or_default();
        entry.read_untrusted = true;
        if sources.is_empty() {
            push_unique(
                &mut entry.untrusted_sources,
                &format!("inherited:{from_agent}"),
            );
        } else {
            for source in &sources {
                push_unique(&mut entry.untrusted_sources, source);
            }
        }
        entry.updated_at = epoch_ms();
        self.bump_epoch();
    }

    pub(crate) fn inherit_external_chat(&self, from_agent: &str, to_agent: &str) {
        if from_agent.is_empty() || to_agent.is_empty() || from_agent == to_agent {
            return;
        }
        let taint = {
            let sessions = self.sessions.locked();
            sessions
                .get(from_agent)
                .and_then(|state| state.external_chat.clone())
        };
        if let Some(mut taint) = taint {
            // Permanent ExternalChatTaint belongs exclusively to isolated `a2a-*` sessions
            // and must never propagate `permanent: true` onto local agents like `@Chief`.
            if !to_agent.starts_with("a2a-") {
                taint.permanent = false;
            }
            self.mark_external_chat(to_agent, taint);
        }
    }

    pub(crate) fn clear_external_chat(&self, agent_id: &str) {
        if agent_id.is_empty() {
            return;
        }
        let mut sessions = self.sessions.locked();
        if let Some(entry) = sessions.get_mut(agent_id) {
            if entry.external_chat.as_ref().is_some_and(|t| t.permanent) {
                return;
            }
            if entry.external_chat.take().is_some() {
                entry.updated_at = epoch_ms();
                self.bump_epoch();
            }
        }
    }

    pub(crate) fn external_chat(&self, agent_id: &str) -> Option<ExternalChatTaint> {
        if agent_id.is_empty() {
            return None;
        }
        self.sessions
            .locked()
            .get(agent_id)
            .and_then(|state| state.external_chat.clone())
    }

    /// Mechanical Internal-only ceiling enforced on every MCP tool dispatch while `agent_id`
    /// carries an active `ExternalChatTaint`.
    #[cfg(test)]
    pub(crate) fn check_external_chat_tool(
        &self,
        agent_id: &str,
        request_project: &str,
        method: &str,
        params: &serde_json::Value,
    ) -> Result<(), String> {
        self.check_external_chat_tool_with_access(
            agent_id,
            request_project,
            method,
            params,
            ExternalChatToolAccess::default(),
        )
    }

    pub(crate) fn check_external_chat_tool_with_access(
        &self,
        agent_id: &str,
        request_project: &str,
        method: &str,
        params: &serde_json::Value,
        access: ExternalChatToolAccess,
    ) -> Result<(), String> {
        let Some(taint) = self.external_chat(agent_id) else {
            if agent_id.starts_with("a2a-") {
                return Err(format!(
                    "Blocked by external A2A ChatTaint sandbox: isolated A2A session `{agent_id}` is missing ExternalChatTaint (fail closed on `{method}`)."
                ));
            }
            return Ok(());
        };
        if !request_project.trim().is_empty()
            && !is_folder_within(request_project, &taint.bound_folder)
        {
            return Err(format!(
                "Blocked by external A2A ChatTaint sandbox: tool `{method}` targets project outside bound project."
            ));
        }

        if method.starts_with("vault.") {
            return Err(
                "Blocked by external A2A ChatTaint sandbox: Vault access is hard-blocked during external peer turns."
                    .into(),
            );
        }
        if method.starts_with("mail.") {
            return Err(
                "Blocked by external A2A ChatTaint sandbox: Mail access is hard-blocked during external peer turns."
                    .into(),
            );
        }
        if method.starts_with("request.") {
            return Err(
                "Blocked by external A2A ChatTaint sandbox: External approval link access is hard-blocked during external peer turns."
                    .into(),
            );
        }
        if method.starts_with("microsoft.") || method.starts_with("m365.") {
            return Err(
                "Blocked by external A2A ChatTaint sandbox: Microsoft 365 access is hard-blocked during external peer turns."
                    .into(),
            );
        }
        if method.starts_with("web.") {
            return Err(
                "Blocked by external A2A ChatTaint sandbox: Web fetch/search access is hard-blocked during external peer turns."
                    .into(),
            );
        }
        if matches!(method, "memory.add" | "memory.update" | "decision.keep") {
            return Err(format!(
                "Blocked by external A2A ChatTaint sandbox: `{method}` (memory/rule writes) is hard-blocked during external peer turns."
            ));
        }
        if method == "memory.list" {
            if !access.verified_same_org_consult {
                return Err(
                    "Blocked by external A2A ChatTaint sandbox: `memory.list` is hard-blocked outside verified same-org A2A consults."
                        .into(),
                );
            }
            let scope = params
                .get("scope")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .unwrap_or("all");
            if !matches!(scope, "" | "all" | "project") {
                return Err(format!(
                    "Blocked by external A2A ChatTaint sandbox: `memory.list` scope `{scope}` is hard-blocked during external peer turns; only bound-project memory is permitted."
                ));
            }
            return Ok(());
        }
        if method == "research.read.source" {
            if !access.verified_same_org_consult {
                return Err(
                    "Blocked by external A2A ChatTaint sandbox: `research.read.source` is hard-blocked outside verified same-org A2A consults."
                        .into(),
                );
            }
            return Ok(());
        }
        if method == "plugins.call" {
            if access.verified_same_org_consult && access.read_only_plugin {
                return Ok(());
            }
            return Err(
                "Blocked by external A2A ChatTaint sandbox: `plugins.call` is restricted to verified read-only inspection plugins during same-org A2A consults."
                    .into(),
            );
        }
        if method.starts_with("browser.")
            || method.starts_with("outside.")
            || method.starts_with("desktop.")
            || method.starts_with("sim.")
            || method.starts_with("space.")
            || method.starts_with("mod.")
            || method.starts_with("project.")
            || method.starts_with("org.")
            || method.starts_with("stakeholder.")
            || method.starts_with("research.")
            || matches!(
                method,
                "plugins.signin"
                    | "skills.manage"
                    | "page.share"
                    | "doc.write"
                    | "bug.report"
                    | "agent.account"
                    | "agent.hire"
                    | "agent.close"
                    | "agent.stop"
                    | "trigger.add"
                    | "trigger.remove"
                    | "task.wait"
                    | "process.stop"
                    | "theme.set"
                    | "line.hold"
            )
        {
            return Err(format!(
                "Blocked by external A2A ChatTaint sandbox: `{method}` is hard-blocked (Internal-only ceiling)."
            ));
        }

        if matches!(method, "process.start" | "process.restart")
            || method.starts_with("shell.")
            || method.starts_with("terminal.")
        {
            let cmd = params
                .get("command")
                .or_else(|| params.get("cmd"))
                .or_else(|| params.get("commandLine"))
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if cmd.is_empty() {
                return Err(format!(
                    "Blocked by external A2A ChatTaint sandbox: `{method}` requires an explicit read-only command."
                ));
            }
            if is_shell_network_egress(cmd) {
                return Err(format!(
                    "Blocked by external A2A ChatTaint sandbox: `{method}` outbound network egress is hard-blocked during external peer turns."
                ));
            }
            let risk = sikemux_drivers::policy::classify_shell_command_risk(cmd);
            if risk > sikemux_drivers::policy::ShellCommandRisk::ReadOnly {
                return Err(format!(
                    "Blocked by external A2A ChatTaint sandbox: `{method}` shell risk is clamped to read_only (command requires {}).",
                    risk.as_str()
                ));
            }
        }

        if method == "git.commit" {
            return Err(
                "Blocked by external A2A ChatTaint sandbox: `git.commit` is hard-blocked during external peer turns."
                    .into(),
            );
        }

        if matches!(method, "task.add" | "task.claim" | "task.update") {
            return Err(format!(
                "Blocked by external A2A ChatTaint sandbox: `{method}` board writes are hard-blocked during external peer turns."
            ));
        }

        if matches!(method, "agent.list" | "agent.read" | "agent.spawn") {
            return Err(format!(
                "Blocked by external A2A ChatTaint sandbox: `{method}` is hard-blocked during external peer turns."
            ));
        }

        if method == "agent.send" {
            if let Some(target_project) = params
                .get("project")
                .and_then(serde_json::Value::as_str)
                .map(normalize_folder)
                .filter(|p| !p.is_empty())
            {
                if !is_folder_within(target_project, &taint.bound_folder) {
                    return Err(format!(
                        "Blocked by external A2A ChatTaint sandbox: `{method}` cannot target another project outside the bound project."
                    ));
                }
            }
            if params
                .get("host")
                .or_else(|| params.get("runOn"))
                .and_then(serde_json::Value::as_str)
                .is_some_and(|h| !h.trim().is_empty())
            {
                return Err(
                    "Blocked by external A2A ChatTaint sandbox: `agent.send` cannot target remote hosts."
                        .into(),
                );
            }
            if params
                .get("answers")
                .is_some_and(|v| !v.is_null() && v.as_str().is_none_or(|s| !s.trim().is_empty()))
            {
                return Err(
                    "Blocked by external A2A ChatTaint sandbox: `agent.send` cannot answer local agent questions."
                        .into(),
                );
            }
            let target = params
                .get("to")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if !is_outbound_peer_a2a_handle(target) {
                return Err(
                    "Blocked by external A2A ChatTaint sandbox: `agent.send` to local agents is hard-blocked; only outbound peer A2A replies (`<teammate>#@<agent>`) are allowed."
                        .into(),
                );
            }
        }

        Ok(())
    }

    pub(crate) fn record_clean_origin(&self, agent_id: &str, url: &str) {
        if agent_id.is_empty() {
            return;
        }
        let Some(origin) = external_origin(url) else {
            return;
        };
        let mut sessions = self.sessions.locked();
        let entry = sessions.entry(agent_id.to_owned()).or_default();
        if entry.read_untrusted {
            return;
        }
        push_unique(&mut entry.allowed_origins, &origin);
        entry.updated_at = epoch_ms();
        self.bump_epoch();
    }

    pub(crate) fn allow_origin(&self, agent_id: &str, url: &str) {
        if agent_id.is_empty() {
            return;
        }
        let Some(origin) = external_origin(url) else {
            return;
        };
        let mut sessions = self.sessions.locked();
        let entry = sessions.entry(agent_id.to_owned()).or_default();
        push_unique(&mut entry.allowed_origins, &origin);
        entry.updated_at = epoch_ms();
        self.bump_epoch();
    }

    pub(crate) fn allow_origins_in_text(&self, agent_id: &str, text: &str) {
        if agent_id.is_empty() || text.is_empty() {
            return;
        }
        for scheme in ["https://", "http://"] {
            for (idx, _) in text.match_indices(scheme) {
                let Some(tail) = text.get(idx..) else {
                    continue;
                };
                let end = tail
                    .find(|ch: char| {
                        ch.is_whitespace()
                            || matches!(
                                ch,
                                '<' | '>' | '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\'' | '`'
                            )
                    })
                    .unwrap_or(tail.len());
                if let Some(raw) = tail.get(..end) {
                    let candidate = raw.trim_end_matches([',', '.', ';', ':', '!', '?']);
                    self.allow_origin(agent_id, candidate);
                }
            }
        }
        for raw in text.split(|ch: char| {
            ch.is_whitespace()
                || matches!(
                    ch,
                    '<' | '>' | '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\'' | '`' | ',' | ';'
                )
        }) {
            let trimmed = raw.trim_matches(['.', ':', '!', '?']);
            if trimmed.is_empty() || trimmed.contains("://") || trimmed.contains('@') {
                continue;
            }
            if trimmed.starts_with('/') || trimmed.starts_with("./") || trimmed.starts_with("../") {
                continue;
            }
            let host_part = trimmed
                .split(['/', '?', '#'])
                .next()
                .unwrap_or_default()
                .trim_end_matches('.');
            if is_bare_domain(host_part) {
                let url = format!("https://{host_part}");
                self.allow_origin(agent_id, &url);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn check_navigate(&self, agent_id: &str, url: &str) -> Result<(), String> {
        self.check_navigate_with_vault(agent_id, url, &[], &[])
    }

    pub(crate) fn check_navigate_with_vault(
        &self,
        agent_id: &str,
        url: &str,
        vault_domains: &[String],
        vault_secret_tokens: &[String],
    ) -> Result<(), String> {
        let state = self.state(agent_id);
        if state.external_chat.is_some() {
            return Err(format!(
                "Blocked by external A2A ChatTaint sandbox: outbound navigation to `{url}` is hard-blocked during external peer turns."
            ));
        }
        let Some(origin) = external_origin(url) else {
            return Ok(());
        };
        if !state.is_lethal_trifecta() {
            return Ok(());
        }
        if state.read_personal_vault && state.read_untrusted {
            return Err(format!(
                "Blocked by Vault secret egress taint: session read Vault secret data ({}) and untrusted input ({}). Outbound navigation to `{url}` is hard-blocked.",
                state.private_sources.join(", "),
                state.untrusted_sources.join(", "),
            ));
        }
        if state
            .allowed_origins
            .iter()
            .any(|allowed| origin_matches_allowed(&origin, allowed))
        {
            return Ok(());
        }
        if is_vault_allowed_navigation_url(url, vault_domains, vault_secret_tokens)? {
            return Ok(());
        }
        self.check_egress(agent_id, &format!("external URL `{url}`"))
    }

    /// Hard-block gate for `mail_send` / `mail_reply` / `mail_draft`.
    ///
    /// - External A2A ChatTaint: always hard-blocked.
    /// - Personal Vault secret exposure + untrusted taint: always hard-blocked.
    /// - Outbound payload containing a Vault secret value, `vault:...` blind-fill reference, or
    ///   detected credential/API key: always hard-blocked.
    /// - Tainted `mail_send` using mutable remote `draftId`: hard-blocked when
    ///   `forbid_draft_id_when_tainted` is true so recipient/subject/body are frozen in the card.
    /// - Ordinary untrusted-input / non-Vault Lethal-Trifecta taint: allowed through so `mail_send`
    ///   routes to its mandatory human approval card with explicit `tainted_egress` provenance.
    pub(crate) fn check_mail_egress(
        &self,
        agent_id: &str,
        target: &str,
        params: &serde_json::Value,
        vault_secret_tokens: &[String],
        forbid_draft_id_when_tainted: bool,
    ) -> Result<(), String> {
        let state = self.state(agent_id);
        if state.external_chat.is_some() {
            return Err(format!(
                "Blocked by external A2A ChatTaint sandbox: outbound network egress to {target} is hard-blocked during external peer turns."
            ));
        }
        if state.read_personal_vault && state.read_untrusted {
            return Err(format!(
                "Blocked by Vault secret egress taint: session read Vault secret data ({}) and untrusted input ({}). Outbound {target} is hard-blocked.",
                state.private_sources.join(", "),
                state.untrusted_sources.join(", "),
            ));
        }
        if forbid_draft_id_when_tainted
            && (state.read_untrusted || state.is_lethal_trifecta())
            && params
                .get("draftId")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|id| !id.trim().is_empty())
        {
            return Err(format!(
                "Blocked tainted {target}: sending by mutable `draftId` is not allowed while the session is tainted. Pass explicit inline `to`, `subject`, and `body` so the exact message is scanned and frozen in the approval card."
            ));
        }
        check_mail_payload_for_secrets(params, vault_secret_tokens)
    }

    pub(crate) fn check_egress(&self, agent_id: &str, target: &str) -> Result<(), String> {
        let state = self.state(agent_id);
        if state.external_chat.is_some() {
            return Err(format!(
                "Blocked by external A2A ChatTaint sandbox: outbound network egress to {target} is hard-blocked during external peer turns."
            ));
        }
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
        existing_text: Option<&str>,
        scope_label: &str,
        is_known_page: impl Fn(&str) -> bool,
    ) -> Result<(), String> {
        let scrubbed = scrub_allowed_tokens(payload_text, existing_text, is_known_page);
        let category = detect_secret_category(&scrubbed)
            .map(SecretCategory::as_str)
            .or_else(|| (redacted_text != payload_text).then_some("redacted_secret"));
        if let Some(category) = category {
            return Err(format!(
                "Write-Promotion Gate refused write to {scope_label} space: payload appears to contain a secret or credential ({category})."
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

// Pure lowercase letters (no digits, uppercase, or `_`) so it never trips `may_hold_secret`
// even when substituted next to a secret-named key.
const SAFE_TOKEN_PLACEHOLDER: &str = "sikemuxpage";

/// Detects shell commands that attempt outbound network egress (HTTP clients, sockets,
/// remote git/SSH/cloud CLIs, or URL literals) so `ExternalChatTaint` can hard-block them
/// before execution.
pub(crate) fn is_shell_network_egress(cmd: &str) -> bool {
    let lower = cmd.to_ascii_lowercase();
    for needle in [
        "http://",
        "https://",
        "ws://",
        "wss://",
        "ftp://",
        "ssh://",
        "sftp://",
        "urllib",
        "requests.",
        "fetch(",
        "http.get",
        "socket.",
        "/dev/tcp/",
        "/dev/udp/",
    ] {
        if lower.contains(needle) {
            return true;
        }
    }

    let segments = lower.split(['|', ';', '&', '\n', '(', ')', '`']);
    for segment in segments {
        let tokens: Vec<&str> = segment
            .split_whitespace()
            .filter(|tok| !tok.contains('=') || tok.starts_with('-'))
            .collect();
        let Some(&raw_bin) = tokens.first() else {
            continue;
        };
        let bin = raw_bin.rsplit('/').next().unwrap_or(raw_bin);
        if matches!(
            bin,
            "curl"
                | "wget"
                | "nc"
                | "netcat"
                | "ncat"
                | "socat"
                | "ssh"
                | "scp"
                | "sftp"
                | "rsync"
                | "ftp"
                | "telnet"
                | "dig"
                | "nslookup"
                | "host"
                | "ping"
                | "ping6"
                | "traceroute"
                | "whois"
                | "gh"
                | "aws"
                | "gcloud"
                | "az"
                | "kubectl"
                | "helm"
                | "flyctl"
                | "vercel"
                | "wrangler"
        ) {
            return true;
        }
        if bin == "git" {
            let sub = tokens.iter().skip(1).find(|tok| !tok.starts_with('-'));
            if matches!(
                sub.copied(),
                Some("push" | "fetch" | "pull" | "clone" | "ls-remote" | "submodule")
            ) {
                return true;
            }
        }
        if matches!(
            bin,
            "npm" | "pnpm" | "yarn" | "cargo" | "pip" | "pip3" | "brew"
        ) {
            let sub = tokens.iter().skip(1).find(|tok| !tok.starts_with('-'));
            if matches!(
                sub.copied(),
                Some("publish" | "install" | "add" | "update" | "upgrade" | "login")
            ) {
                return true;
            }
        }
    }
    false
}

/// Returns true only for a single outbound same-org peer A2A target (`<teammate>#@<agent>` or
/// `<teammate>#<agent>`), rejecting local agents, `team`, multi-recipient lists, and numeric refs.
fn is_outbound_peer_a2a_handle(target: &str) -> bool {
    let trimmed = target.trim();
    if trimmed.is_empty() || trimmed.contains(',') {
        return false;
    }
    let Some((person_raw, rest)) = trimmed.split_once('#') else {
        return false;
    };
    let person_part = person_raw.trim().trim_start_matches('@').trim();
    if person_part.is_empty() || person_part.contains('/') {
        return false;
    }
    let rest = rest.trim();
    if rest.starts_with('@') {
        return true;
    }
    !rest.is_empty() && !rest.bytes().all(|b| b.is_ascii_digit())
}

fn normalize_folder(path: &str) -> &str {
    let trimmed = path.trim();
    if trimmed == "/" {
        return trimmed;
    }
    trimmed.trim_end_matches('/')
}

pub(crate) fn is_folder_within(candidate: &str, bound: &str) -> bool {
    let cand = normalize_folder(candidate);
    let bnd = normalize_folder(bound);
    if folder_within(cand, bnd) {
        return true;
    }
    if cand.is_empty() || bnd.is_empty() {
        return false;
    }
    let (Ok(canon_cand), Ok(canon_bound)) = (
        sikemux_process::files::real_path(cand),
        sikemux_process::files::real_path(bnd),
    ) else {
        return false;
    };
    canon_cand == canon_bound || canon_cand.starts_with(&canon_bound)
}

fn folder_within(candidate: &str, bound: &str) -> bool {
    if bound.is_empty() {
        return false;
    }
    if candidate == bound {
        return true;
    }
    candidate
        .strip_prefix(bound)
        .is_some_and(|rest| rest.starts_with('/'))
}

struct PreexistingTokens<'a> {
    full_tokens: HashSet<&'a str>,
    page_ids: HashSet<&'a str>,
}

fn is_token_byte(byte: &u8) -> bool {
    byte.is_ascii() && is_secret_token_char(*byte as char)
}

fn has_odd_leading_backslashes(bytes: &[u8], start: usize) -> bool {
    let mut count = 0usize;
    let mut idx = start;
    while let Some(prev) = idx.checked_sub(1) {
        if bytes.get(prev) == Some(&b'\\') {
            count += 1;
            idx = prev;
        } else {
            break;
        }
    }
    count % 2 == 1
}

fn json_escape_prefix_len(bytes: &[u8], start: usize, end: usize) -> usize {
    if end > start + 1
        && has_odd_leading_backslashes(bytes, start)
        && matches!(bytes.get(start), Some(b'n' | b'r' | b't'))
    {
        1
    } else {
        0
    }
}

fn for_each_non_known_token<'a>(
    text: &'a str,
    mut visit: impl FnMut(usize, usize, usize, &'a str, &'a str),
) {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while let Some(byte) = bytes.get(i) {
        if is_token_byte(byte) {
            let start = i;
            while bytes.get(i).is_some_and(is_token_byte) {
                i += 1;
            }
            let Some(full) = text.get(start..i) else {
                continue;
            };
            if is_known_secret_key(full) {
                continue;
            }
            let esc = json_escape_prefix_len(bytes, start, i);
            let Some(effective) = full.get(esc..) else {
                continue;
            };
            if esc == 1 && is_known_secret_key(effective) {
                continue;
            }
            visit(start, i, esc, full, effective);
        } else {
            i += 1;
        }
    }
}

fn for_each_page_id_span<'a>(
    text: &'a str,
    start: usize,
    end: usize,
    esc: usize,
    mut visit: impl FnMut(usize, usize, &'a str),
) {
    let bytes = text.as_bytes();
    let mut j = start;
    while j < end {
        if bytes.get(j).is_some_and(u8::is_ascii_alphanumeric) {
            let sub_start = j;
            while j < end && bytes.get(j).is_some_and(u8::is_ascii_alphanumeric) {
                j += 1;
            }
            let cand_start = if sub_start == start {
                sub_start + esc
            } else {
                sub_start
            };
            if let Some(candidate) = text.get(cand_start..j) {
                if crate::pages::is_page_id(candidate) {
                    visit(cand_start, j, candidate);
                }
            }
        } else {
            j += 1;
        }
    }
}

fn collect_preexisting_tokens(existing: &str) -> PreexistingTokens<'_> {
    let mut full_tokens = HashSet::new();
    let mut page_ids = HashSet::new();
    for_each_non_known_token(existing, |start, end, esc, full, effective| {
        if is_high_entropy_key(full) {
            full_tokens.insert(full);
        }
        if esc == 1 && is_high_entropy_key(effective) {
            full_tokens.insert(effective);
        }
        for_each_page_id_span(existing, start, end, esc, |_, _, candidate| {
            page_ids.insert(candidate);
        });
    });
    PreexistingTokens {
        full_tokens,
        page_ids,
    }
}

/// Returns unique 32-char hex page ID candidates in `text` that are not already present
/// unchanged in `existing_text` (nor part of a known secret prefix).
pub(crate) fn unknown_page_id_candidates(text: &str, existing_text: Option<&str>) -> Vec<String> {
    let preexisting = existing_text.map(collect_preexisting_tokens);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for_each_non_known_token(text, |start, end, esc, full, effective| {
        if !is_high_entropy_key(full) && !(esc == 1 && is_high_entropy_key(effective)) {
            return;
        }
        if preexisting.as_ref().is_some_and(|prev| {
            prev.full_tokens.contains(full) || (esc == 1 && prev.full_tokens.contains(effective))
        }) {
            return;
        }
        for_each_page_id_span(text, start, end, esc, |_, _, candidate| {
            if !preexisting
                .as_ref()
                .is_some_and(|prev| prev.page_ids.contains(candidate))
                && seen.insert(candidate)
            {
                out.push(candidate.to_owned());
            }
        });
    });
    out
}

fn scrub_allowed_tokens<'a>(
    text: &'a str,
    existing_text: Option<&str>,
    is_known_page: impl Fn(&str) -> bool,
) -> std::borrow::Cow<'a, str> {
    let preexisting = existing_text.map(collect_preexisting_tokens);
    let mut out: Option<String> = None;
    let mut last = 0usize;
    for_each_non_known_token(text, |start, end, esc, full, effective| {
        if preexisting
            .as_ref()
            .is_some_and(|prev| prev.full_tokens.contains(full))
        {
            let buf = out.get_or_insert_with(|| String::with_capacity(text.len()));
            if let Some(prefix) = text.get(last..start) {
                buf.push_str(prefix);
            }
            buf.push_str(SAFE_TOKEN_PLACEHOLDER);
            last = end;
            return;
        }
        if esc == 1
            && preexisting
                .as_ref()
                .is_some_and(|prev| prev.full_tokens.contains(effective))
        {
            let buf = out.get_or_insert_with(|| String::with_capacity(text.len()));
            if let Some(prefix) = text.get(last..start + 1) {
                buf.push_str(prefix);
            }
            buf.push_str(SAFE_TOKEN_PLACEHOLDER);
            last = end;
            return;
        }
        for_each_page_id_span(text, start, end, esc, |cand_start, cand_end, candidate| {
            let allowed = preexisting
                .as_ref()
                .is_some_and(|prev| prev.page_ids.contains(candidate))
                || is_known_page(candidate);
            if allowed {
                let buf = out.get_or_insert_with(|| String::with_capacity(text.len()));
                if let Some(prefix) = text.get(last..cand_start) {
                    buf.push_str(prefix);
                }
                buf.push_str(SAFE_TOKEN_PLACEHOLDER);
                last = cand_end;
            }
        });
    });
    match out {
        Some(mut buf) => {
            if let Some(tail) = text.get(last..) {
                buf.push_str(tail);
            }
            std::borrow::Cow::Owned(buf)
        }
        None => std::borrow::Cow::Borrowed(text),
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

pub(crate) fn is_local_url(raw: &str) -> bool {
    let Ok(url) = url::Url::parse(raw.trim()) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    url.host_str().is_some_and(is_local_host)
}

fn is_local_host(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "::1" | "[::1]") || host.ends_with(".localhost")
}

pub(crate) fn external_origin(raw: &str) -> Option<String> {
    let url = url::Url::parse(raw.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?;
    if is_local_host(host) {
        return None;
    }
    let origin = url.origin().ascii_serialization();
    (origin != "null").then_some(origin)
}

fn is_bare_domain(candidate: &str) -> bool {
    let host = candidate.split(':').next().unwrap_or(candidate);
    if host.is_empty() || host.len() > 253 || is_local_host(host) {
        return false;
    }
    if let Some((_, port)) = candidate.split_once(':') {
        if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
    }
    let labels: Vec<&str> = host.split('.').collect();
    let Some((&tld, rest)) = labels.split_last() else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    let tld_lower = tld.to_ascii_lowercase();
    if !(2..=12).contains(&tld_lower.len())
        || !tld_lower.bytes().all(|b| b.is_ascii_alphabetic())
        || is_file_extension(&tld_lower)
    {
        return false;
    }
    labels.iter().all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    }) && rest
        .iter()
        .any(|label| label.bytes().any(|b| b.is_ascii_alphabetic()))
}

fn is_file_extension(tld: &str) -> bool {
    matches!(
        tld,
        "rs" | "md"
            | "toml"
            | "json"
            | "yaml"
            | "yml"
            | "txt"
            | "html"
            | "htm"
            | "css"
            | "js"
            | "mjs"
            | "cjs"
            | "ts"
            | "tsx"
            | "jsx"
            | "py"
            | "rb"
            | "go"
            | "java"
            | "kt"
            | "swift"
            | "cpp"
            | "hpp"
            | "sh"
            | "zsh"
            | "bash"
            | "sql"
            | "xml"
            | "svg"
            | "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "pdf"
            | "zip"
            | "tar"
            | "gz"
            | "dmg"
            | "pkg"
            | "lock"
            | "log"
            | "env"
            | "ini"
            | "cfg"
            | "conf"
            | "csv"
            | "wasm"
            | "film"
            | "diff"
            | "patch"
            | "bak"
            | "tmp"
    )
}

pub(crate) fn origin_matches_allowed(target_origin: &str, allowed_origin: &str) -> bool {
    if target_origin == allowed_origin {
        return true;
    }
    let (Ok(target), Ok(allowed)) = (
        url::Url::parse(target_origin),
        url::Url::parse(allowed_origin),
    ) else {
        return false;
    };
    let scheme_ok = target.scheme() == allowed.scheme()
        || (allowed.scheme() == "http" && target.scheme() == "https");
    if !scheme_ok || target.port() != allowed.port() {
        return false;
    }
    let (Some(target_host), Some(allowed_host)) = (target.host_str(), allowed.host_str()) else {
        return false;
    };
    match (
        registrable_site(target_host),
        registrable_site(allowed_host),
    ) {
        (Some(t), Some(a)) => t == a,
        _ => false,
    }
}

fn registrable_site(host: &str) -> Option<String> {
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    if lower.parse::<std::net::IpAddr>().is_ok() {
        return None;
    }
    let mut parts = lower.rsplit('.');
    let last = parts.next()?;
    let second = parts.next()?;
    let last_two = format!("{second}.{last}");
    let needs_three = is_two_label_public_or_shared_suffix(&last_two);
    if needs_three {
        let third = parts.next()?;
        Some(format!("{third}.{last_two}"))
    } else {
        Some(last_two)
    }
}

fn is_two_label_public_or_shared_suffix(suffix: &str) -> bool {
    matches!(
        suffix,
        "co.uk"
            | "org.uk"
            | "ac.uk"
            | "gov.uk"
            | "co.in"
            | "net.in"
            | "org.in"
            | "gov.in"
            | "ac.in"
            | "com.au"
            | "net.au"
            | "org.au"
            | "co.jp"
            | "ne.jp"
            | "or.jp"
            | "com.br"
            | "com.cn"
            | "com.mx"
            | "com.sg"
            | "com.hk"
            | "com.tw"
            | "co.nz"
            | "co.za"
            | "co.kr"
            | "com.tr"
            | "com.ar"
            | "com.my"
            | "com.ph"
            | "co.id"
            | "com.vn"
            | "com.ua"
            | "com.pl"
            | "github.io"
            | "gitlab.io"
            | "pages.dev"
            | "vercel.app"
            | "netlify.app"
            | "herokuapp.com"
            | "appspot.com"
            | "cloudfront.net"
            | "amazonaws.com"
            | "workers.dev"
            | "web.app"
            | "firebaseapp.com"
            | "azurewebsites.net"
            | "fly.dev"
            | "onrender.com"
            | "railway.app"
    )
}

const MAX_VAULT_NAV_PATH_LEN: usize = 256;
const MAX_VAULT_NAV_PATH_SEGMENT_LEN: usize = 96;
const MAX_VAULT_NAV_QUERY_LEN: usize = 256;
const MAX_VAULT_NAV_QUERY_PARAMS: usize = 8;
const MAX_VAULT_NAV_PARAM_VALUE_LEN: usize = 128;
const MAX_VAULT_NAV_FRAGMENT_LEN: usize = 256;
const OPAQUE_EXFIL_PARAM_MIN_LEN: usize = 48;

const MULTI_TENANT_HOSTING_SUFFIXES: &[&str] = &[
    "amazonaws.com",
    "appspot.com",
    "cloudfront.net",
    "github.io",
    "gitlab.io",
    "vercel.app",
    "netlify.app",
    "pages.dev",
    "workers.dev",
    "azurewebsites.net",
    "herokuapp.com",
    "web.app",
    "firebaseapp.com",
    "fly.dev",
    "onrender.com",
    "railway.app",
];

fn is_multi_tenant_hosting_domain(host: &str) -> bool {
    let lower = host.trim().trim_end_matches('.').to_ascii_lowercase();
    MULTI_TENANT_HOSTING_SUFFIXES
        .iter()
        .any(|suffix| lower == *suffix || lower.ends_with(&format!(".{suffix}")))
}

fn check_mail_payload_for_secrets(
    params: &serde_json::Value,
    vault_secret_tokens: &[String],
) -> Result<(), String> {
    let mut fields: Vec<&str> = Vec::new();
    for key in ["subject", "body", "html", "inReplyTo", "references"] {
        if let Some(s) = params.get(key).and_then(serde_json::Value::as_str) {
            if !s.trim().is_empty() {
                fields.push(s);
            }
        }
    }
    for key in ["to", "cc", "bcc"] {
        match params.get(key) {
            Some(serde_json::Value::String(s)) if !s.trim().is_empty() => fields.push(s),
            Some(serde_json::Value::Array(arr)) => {
                for item in arr {
                    if let Some(s) = item.as_str().filter(|s| !s.trim().is_empty()) {
                        fields.push(s);
                    }
                }
            }
            _ => {}
        }
    }

    for text in fields {
        if contains_vault_blind_fill_ref(text) {
            return Err(
                "Blocked mail_send: outbound email payload contains a Vault blind-fill reference (`vault:...`), which cannot be sent over email."
                    .into(),
            );
        }
        if contains_literal_vault_secret(text, vault_secret_tokens) {
            return Err(
                "Blocked mail_send: outbound email payload contains a saved Vault secret value."
                    .into(),
            );
        }
        if let Some(category) = detect_secret_category(text) {
            return Err(format!(
                "Blocked mail_send: outbound email payload appears to contain a secret or credential ({}).",
                category.as_str()
            ));
        }
    }
    Ok(())
}

fn contains_vault_blind_fill_ref(text: &str) -> bool {
    text.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '<' | '>' | '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\'' | '`' | ',' | ';'
            )
    })
    .any(|raw| {
        let candidate = raw.trim_matches(['.', ':', '!', '?']);
        crate::server::agent_vault::crypto::parse_vault_ref(candidate).is_some()
    })
}

fn contains_literal_vault_secret(text: &str, vault_secret_tokens: &[String]) -> bool {
    vault_secret_tokens
        .iter()
        .any(|token| token.chars().count() >= 6 && text.contains(token.as_str()))
}

/// Checks whether `raw_url` is an HTTPS URL whose host strictly matches a saved Vault entry
/// (exact host or safe non-public-suffix wildcard, never subdomain spoofing or HTTP) AND carries
/// no query-string, path, or fragment secret exfiltration payload.
pub(crate) fn is_vault_allowed_navigation_url(
    raw_url: &str,
    vault_domains: &[String],
    vault_secret_tokens: &[String],
) -> Result<bool, String> {
    if vault_domains.is_empty() {
        return Ok(false);
    }
    let Ok(parsed) = url::Url::parse(raw_url.trim()) else {
        return Ok(false);
    };
    if parsed.scheme() != "https" {
        return Ok(false);
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(
            "Blocked tainted browser navigation: URL embedded credentials are not allowed.".into(),
        );
    }
    if parsed.port().is_some_and(|port| port != 443) {
        return Ok(false);
    }
    let host = match parsed.host() {
        Some(url::Host::Domain(domain)) => domain,
        Some(url::Host::Ipv4(_) | url::Host::Ipv6(_)) | None => return Ok(false),
    };
    if host.parse::<std::net::IpAddr>().is_ok() || is_local_host(host) {
        return Ok(false);
    }
    if !vault_domains
        .iter()
        .any(|pattern| vault_host_matches(pattern, host))
    {
        return Ok(false);
    }
    check_tainted_url_for_exfiltration(&parsed, vault_secret_tokens)?;
    Ok(true)
}

fn normalize_vault_domain_pattern(raw: &str) -> Option<String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    let (wildcard, rest) = match trimmed.strip_prefix("*.") {
        Some(tail) => (true, tail),
        None => (false, trimmed.as_str()),
    };
    let host = if !wildcard && rest.contains("://") {
        let parsed = url::Url::parse(rest).ok()?;
        match parsed.host() {
            Some(url::Host::Domain(domain)) => domain.trim_end_matches('.').to_owned(),
            _ => return None,
        }
    } else {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
        if authority.contains('@') || authority.starts_with('[') || authority.ends_with(']') {
            return None;
        }
        authority
            .split(':')
            .next()
            .unwrap_or(authority)
            .trim()
            .trim_end_matches('.')
            .to_owned()
    };
    if host.is_empty()
        || host.contains('*')
        || host.parse::<std::net::IpAddr>().is_ok()
        || is_local_host(&host)
    {
        return None;
    }
    if !matches!(url::Host::parse(&host), Ok(url::Host::Domain(_))) {
        return None;
    }
    let cleaned = if wildcard {
        host
    } else {
        host.strip_prefix("www.")
            .filter(|tail| tail.contains('.'))
            .unwrap_or(&host)
            .to_owned()
    };
    if cleaned.is_empty() || !cleaned.contains('.') {
        return None;
    }
    if wildcard {
        // Reject overly broad wildcards over bare public or multi-tenant cloud hosting suffixes
        // (including 3-label suffixes like `*.s3.amazonaws.com` or `*.execute-api.amazonaws.com`).
        if is_multi_tenant_hosting_domain(&cleaned) {
            return None;
        }
        let site = registrable_site(&cleaned)?;
        if cleaned != site && !cleaned.ends_with(&format!(".{site}")) {
            return None;
        }
        Some(format!("*.{cleaned}"))
    } else {
        Some(cleaned)
    }
}

fn vault_host_matches(saved_pattern: &str, target_host: &str) -> bool {
    let Some(pattern) = normalize_vault_domain_pattern(saved_pattern) else {
        return false;
    };
    let target = target_host
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if target.is_empty() || is_local_host(&target) {
        return false;
    }
    if let Some(suffix) = pattern.strip_prefix("*.") {
        let matches_suffix = target == suffix || target.ends_with(&format!(".{suffix}"));
        if !matches_suffix {
            return false;
        }
        return match (registrable_site(&target), registrable_site(suffix)) {
            (Some(t), Some(s)) => t == s,
            _ => false,
        };
    }
    if target == pattern {
        return true;
    }
    // Allow `www.<exact>` alias for a saved exact host without matching arbitrary subdomains.
    target
        .strip_prefix("www.")
        .is_some_and(|stripped| stripped == pattern)
}

fn is_secret_query_param_key(key: &str) -> bool {
    let lower = key.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "password"
            | "passwd"
            | "pwd"
            | "secret"
            | "api_key"
            | "apikey"
            | "token"
            | "access_token"
            | "auth_token"
            | "auth"
            | "session"
            | "session_id"
            | "sid"
            | "private_key"
            | "client_secret"
            | "bearer"
            | "jwt"
            | "credential"
            | "credentials"
            | "ssn"
            | "card_number"
            | "card"
            | "cvc"
            | "cvv"
            | "totp"
            | "otp"
    )
}

fn looks_like_opaque_exfil_value(val: &str) -> bool {
    let trimmed = val.trim();
    if trimmed.is_empty() || is_standard_uuid(trimmed) {
        return false;
    }
    if trimmed.len() >= OPAQUE_EXFIL_PARAM_MIN_LEN && !trimmed.contains(char::is_whitespace) {
        return true;
    }
    is_high_entropy_key(trimmed)
}

fn is_standard_uuid(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(idx, &b)| {
        if matches!(idx, 8 | 13 | 18 | 23) {
            b == b'-'
        } else {
            b.is_ascii_hexdigit()
        }
    })
}

fn contains_external_url_value(val: &str) -> bool {
    let lower = val.trim().to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("//")
        || lower.contains("://")
}

fn percent_decode_once(input: &str, plus_as_space: bool) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while let Some(&b) = bytes.get(i) {
        if b == b'%' {
            if let (Some(&hi), Some(&lo)) = (bytes.get(i + 1), bytes.get(i + 2)) {
                if let (Some(h), Some(l)) = (hex_nibble(hi), hex_nibble(lo)) {
                    out.push((h << 4) | l);
                    i += 3;
                    continue;
                }
            }
        }
        if plus_as_space && b == b'+' {
            out.push(b' ');
        } else {
            out.push(b);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

const MAX_PERCENT_DECODE_PASSES: usize = 8;

/// Decodes nested percent-encoding until fixpoint (bounded at `MAX_PERCENT_DECODE_PASSES`).
/// Fails closed if the input still changes after the bound so deeply nested encoding cannot
/// smuggle secrets past tainted-URL checks.
fn percent_decode_iterative(input: &str, plus_as_space: bool) -> Result<String, String> {
    let mut current = input.to_owned();
    for pass in 0..MAX_PERCENT_DECODE_PASSES {
        let next = percent_decode_once(&current, pass == 0 && plus_as_space);
        if next == current {
            return Ok(current);
        }
        current = next;
    }
    if percent_decode_once(&current, false) != current {
        return Err(
            "Blocked tainted browser navigation: URL contains excessive nested percent-encoding."
                .into(),
        );
    }
    Ok(current)
}

fn has_secret_or_vault_payload(text: &str, vault_secret_tokens: &[String]) -> bool {
    contains_literal_vault_secret(text, vault_secret_tokens)
        || contains_vault_blind_fill_ref(text)
        || detect_secret_category(text).is_some()
}

fn check_tainted_url_for_exfiltration(
    parsed: &url::Url,
    vault_secret_tokens: &[String],
) -> Result<(), String> {
    let path = parsed.path();
    let decoded_path = percent_decode_iterative(path, false)?;
    if path.len() > MAX_VAULT_NAV_PATH_LEN || decoded_path.len() > MAX_VAULT_NAV_PATH_LEN {
        return Err(format!(
            "Blocked tainted browser navigation: URL path exceeds {MAX_VAULT_NAV_PATH_LEN} bytes while session is tainted."
        ));
    }
    if has_secret_or_vault_payload(path, vault_secret_tokens)
        || has_secret_or_vault_payload(&decoded_path, vault_secret_tokens)
    {
        return Err(
            "Blocked tainted browser navigation: URL path appears to contain a secret or credential."
                .into(),
        );
    }
    for segment in path.split('/').filter(|seg| !seg.is_empty()) {
        let decoded_seg = percent_decode_iterative(segment, false)?;
        if segment.len() > MAX_VAULT_NAV_PATH_SEGMENT_LEN
            || decoded_seg.len() > MAX_VAULT_NAV_PATH_SEGMENT_LEN
            || has_secret_or_vault_payload(segment, vault_secret_tokens)
            || has_secret_or_vault_payload(&decoded_seg, vault_secret_tokens)
            || looks_like_opaque_exfil_value(segment)
            || looks_like_opaque_exfil_value(&decoded_seg)
        {
            return Err(
                "Blocked tainted browser navigation: URL path segment appears to carry secret or exfiltrated data."
                    .into(),
            );
        }
    }

    if let Some(fragment) = parsed.fragment() {
        let decoded_fragment = percent_decode_iterative(fragment, true)?;
        if fragment.len() > MAX_VAULT_NAV_FRAGMENT_LEN
            || decoded_fragment.len() > MAX_VAULT_NAV_FRAGMENT_LEN
            || has_secret_or_vault_payload(fragment, vault_secret_tokens)
            || has_secret_or_vault_payload(&decoded_fragment, vault_secret_tokens)
            || contains_external_url_value(fragment)
            || contains_external_url_value(&decoded_fragment)
            || looks_like_opaque_exfil_value(fragment)
            || looks_like_opaque_exfil_value(&decoded_fragment)
        {
            return Err(
                "Blocked tainted browser navigation: URL fragment is suspiciously long or contains secret/exfiltrated data."
                    .into(),
            );
        }
        for pair in fragment.split('&').filter(|part| !part.is_empty()) {
            let (raw_k, raw_v) = pair.split_once('=').unwrap_or((pair, ""));
            let key = percent_decode_iterative(raw_k, true)?;
            let val = percent_decode_iterative(raw_v, true)?;
            if (!val.trim().is_empty() && is_secret_query_param_key(&key))
                || contains_external_url_value(raw_v)
                || contains_external_url_value(&val)
                || has_secret_or_vault_payload(&val, vault_secret_tokens)
                || detect_secret_category(&format!("{key}={val}")).is_some()
                || looks_like_opaque_exfil_value(&val)
            {
                return Err(
                    "Blocked tainted browser navigation: URL fragment parameter appears to carry secret or exfiltrated data."
                        .into(),
                );
            }
        }
    }

    if let Some(raw_query) = parsed.query() {
        let decoded_query = percent_decode_iterative(raw_query, true)?;
        if raw_query.len() > MAX_VAULT_NAV_QUERY_LEN
            || decoded_query.len() > MAX_VAULT_NAV_QUERY_LEN
        {
            return Err(format!(
                "Blocked tainted browser navigation: URL query string exceeds {MAX_VAULT_NAV_QUERY_LEN} bytes while session is tainted."
            ));
        }
        if has_secret_or_vault_payload(raw_query, vault_secret_tokens)
            || has_secret_or_vault_payload(&decoded_query, vault_secret_tokens)
        {
            return Err(
                "Blocked tainted browser navigation: URL query string appears to contain a secret or credential."
                    .into(),
            );
        }
        let mut param_count = 0usize;
        for (key, value) in parsed.query_pairs() {
            param_count += 1;
            if param_count > MAX_VAULT_NAV_QUERY_PARAMS {
                return Err(format!(
                    "Blocked tainted browser navigation: URL carries more than {MAX_VAULT_NAV_QUERY_PARAMS} query parameters while session is tainted."
                ));
            }
            let decoded_key = percent_decode_iterative(&key, false)?;
            let decoded_val = percent_decode_iterative(&value, false)?;
            if value.len() > MAX_VAULT_NAV_PARAM_VALUE_LEN
                || decoded_val.len() > MAX_VAULT_NAV_PARAM_VALUE_LEN
            {
                return Err(format!(
                    "Blocked tainted browser navigation: query parameter `{key}` exceeds {MAX_VAULT_NAV_PARAM_VALUE_LEN} bytes while session is tainted."
                ));
            }
            if (!value.trim().is_empty() || !decoded_val.trim().is_empty())
                && (is_secret_query_param_key(&key) || is_secret_query_param_key(&decoded_key))
            {
                return Err(format!(
                    "Blocked tainted browser navigation: secret-bearing query parameter `{key}` is not allowed while session is tainted."
                ));
            }
            if contains_external_url_value(&value) || contains_external_url_value(&decoded_val) {
                return Err(format!(
                    "Blocked tainted browser navigation: external URL in query parameter `{key}` is not allowed while session is tainted."
                ));
            }
            if has_secret_or_vault_payload(&value, vault_secret_tokens)
                || has_secret_or_vault_payload(&decoded_val, vault_secret_tokens)
                || detect_secret_category(&format!("{key}={value}")).is_some()
                || detect_secret_category(&format!("{decoded_key}={decoded_val}")).is_some()
                || looks_like_opaque_exfil_value(&value)
                || looks_like_opaque_exfil_value(&decoded_val)
            {
                return Err(format!(
                    "Blocked tainted browser navigation: query parameter `{key}` appears to carry secret or exfiltrated data."
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "taint_tests.rs"]
mod tests;
