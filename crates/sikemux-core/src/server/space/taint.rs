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
use sikemux_remote::server::remote_state::RemoteParts;

const MAX_SOURCES: usize = 16;

pub(crate) fn canonical_org_key(raw: &str) -> String {
    let trimmed = raw.trim();
    sikemux_accounts::OrgRef::parse(trimmed)
        .map(|parsed| parsed.to_canonical())
        .unwrap_or_else(|| trimmed.to_owned())
}

/// Returns true when the signed-in user belongs to 2 or more distinct organizations across all
/// configured servers, so Org -> Personal writes are blocked to prevent 2-hop cross-org laundering.
pub(crate) fn is_multi_org(core: &crate::server::Core) -> bool {
    let mut ids = HashSet::new();
    for org in core
        .servers()
        .all_orgs()
        .into_iter()
        .chain(core.servers().shown_orgs())
    {
        let key = canonical_org_key(&org.id);
        if !key.is_empty() {
            ids.insert(key);
            if ids.len() > 1 {
                return true;
            }
        }
    }
    false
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

#[derive(Default)]
pub(crate) struct TaintRegistry {
    sessions: Mutex<HashMap<String, TaintState>>,
    epoch: AtomicU64,
}

impl TaintRegistry {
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

    /// Enforces Cross-Org, cross-server, and Personal Vault secret isolation on writes to Memory
    /// or Shared Space. Cloud orgs (`<org_id>`) and self-hosted orgs (`<server_id>/<org_id>`) are
    /// compared in canonical `OrgRef` form so identical raw org IDs on different servers never
    /// bleed across server boundaries.
    ///
    /// Single-org users (`multi_org == false`) get zero Personal <-> Own-Org friction (unless
    /// Personal Vault secrets were read). Multi-org users (`multi_org == true`, or sessions that
    /// already touched >1 org) block Org -> Personal / non-org Space / non-org Project writes to
    /// prevent 2-hop context laundering between organizations.
    pub(crate) fn check_space_boundary_write(
        &self,
        agent_id: Option<&str>,
        _caller_space_id: Option<&str>,
        caller_org_id: Option<&str>,
        target: WriteTarget<'_>,
        multi_org: bool,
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
        let enforce_non_org_isolation = multi_org || orgs.len() > 1;
        match target {
            WriteTarget::Personal => {
                if enforce_non_org_isolation {
                    if let Some(org) = orgs.first() {
                        return Err(format!(
                            "Org boundary guard refused write to personal scope from session holding org {org} context (multi-org isolation)."
                        ));
                    }
                }
            }
            WriteTarget::Space { space_id, org_id } => {
                if let Some(target_org) =
                    org_id.map(canonical_org_key).filter(|org| !org.is_empty())
                {
                    if state.read_personal_vault {
                        return Err(format!(
                            "Vault boundary guard refused write to org-bound space '{space_id}': session read personal vault secret data ({}).",
                            state.private_sources.join(", ")
                        ));
                    }
                    if let Some(other_org) = orgs.iter().find(|org| *org != &target_org) {
                        return Err(format!(
                            "Org boundary guard refused write to space '{space_id}' (org {target_org}) from session holding org {other_org} context."
                        ));
                    }
                } else if enforce_non_org_isolation {
                    if let Some(org) = orgs.first() {
                        return Err(format!(
                            "Org boundary guard refused write to non-org space '{space_id}' from session holding org {org} context (multi-org isolation)."
                        ));
                    }
                }
            }
            WriteTarget::Project { org_id } => {
                if let Some(target_org) =
                    org_id.map(canonical_org_key).filter(|org| !org.is_empty())
                {
                    if state.read_personal_vault {
                        return Err(format!(
                            "Vault boundary guard refused write to org-shared project: session read personal vault secret data ({}).",
                            state.private_sources.join(", ")
                        ));
                    }
                    if let Some(other_org) = orgs.iter().find(|org| *org != &target_org) {
                        return Err(format!(
                            "Org boundary guard refused cross-org write into {target_org} from session holding {other_org} context."
                        ));
                    }
                } else if enforce_non_org_isolation {
                    if let Some(org) = orgs.first() {
                        return Err(format!(
                            "Org boundary guard refused write to non-org project from session holding org {org} context (multi-org isolation)."
                        ));
                    }
                }
            }
            WriteTarget::Org { org_id } => {
                let target_org = canonical_org_key(org_id);
                if state.read_personal_vault {
                    return Err(format!(
                        "Vault boundary guard refused write to org '{target_org}': session read personal vault secret data ({}).",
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

    /// Viral `read_untrusted` taint propagation is retired in the 2-Zone Trust model.
    pub(crate) fn mark_untrusted(&self, _agent_id: &str, _source: &str) {}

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

        if matches!(
            method,
            "task.add"
                | "task.claim"
                | "task.update"
                | "work.create"
                | "work.claim"
                | "work.update"
                | "work.close"
        ) {
            return Err(format!(
                "Blocked by external A2A ChatTaint sandbox: `{method}` board writes are hard-blocked during external peer turns."
            ));
        }

        if matches!(method, "agent.list" | "agent.read" | "agent.spawn") {
            return Err(format!(
                "Blocked by external A2A ChatTaint sandbox: `{method}` is hard-blocked during external peer turns."
            ));
        }

        if matches!(method, "agent.send" | "agent.steer") {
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
                return Err(format!(
                    "Blocked by external A2A ChatTaint sandbox: `{method}` cannot target remote hosts."
                ));
            }
            if params
                .get("answers")
                .is_some_and(|v| !v.is_null() && v.as_str().is_none_or(|s| !s.trim().is_empty()))
            {
                return Err(format!(
                    "Blocked by external A2A ChatTaint sandbox: `{method}` cannot answer local agent questions."
                ));
            }
            let target = params
                .get("to")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if !is_outbound_peer_a2a_handle(target) {
                return Err(format!(
                    "Blocked by external A2A ChatTaint sandbox: `{method}` to local agents is hard-blocked; only outbound peer A2A replies (`<teammate>#@<agent>`) are allowed."
                ));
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

    pub(crate) fn check_navigate_with_vault(
        &self,
        agent_id: &str,
        url: &str,
        _vault_domains: &[String],
        vault_secret_tokens: &[String],
    ) -> Result<(), String> {
        let state = self.state(agent_id);
        if state.external_chat.is_some() {
            return Err(format!(
                "Blocked by external A2A ChatTaint sandbox: outbound navigation to `{url}` is hard-blocked during external peer turns."
            ));
        }
        let decoded_raw = percent_decode_iterative(url, false)?;
        let decoded_plus = percent_decode_iterative(url, true)?;
        let js_decoded = decode_js_escapes(&decoded_raw);
        for candidate in [
            url,
            decoded_raw.as_str(),
            decoded_plus.as_str(),
            js_decoded.as_str(),
        ] {
            if contains_literal_vault_secret(candidate, vault_secret_tokens)
                || contains_vault_blind_fill_ref(candidate)
            {
                return Err(format!(
                    "Blocked by Vault secret exfiltration guard: URL `{url}` contains a saved Vault secret or blind-fill reference."
                ));
            }
        }
        Ok(())
    }

    /// Hard-block gate for `mail_send` / `mail_reply` / `mail_draft`.
    ///
    /// - External A2A ChatTaint: always hard-blocked.
    /// - Outbound payload containing a Vault secret value, `vault:...` blind-fill reference, or
    ///   detected credential/API key: always hard-blocked.
    pub(crate) fn check_mail_egress(
        &self,
        agent_id: &str,
        target: &str,
        params: &serde_json::Value,
        vault_secret_tokens: &[String],
        _forbid_draft_id_when_tainted: bool,
    ) -> Result<(), String> {
        let state = self.state(agent_id);
        if state.external_chat.is_some() {
            return Err(format!(
                "Blocked by external A2A ChatTaint sandbox: outbound network egress to {target} is hard-blocked during external peer turns."
            ));
        }
        if state.read_personal_vault {
            return Err(format!(
                "Blocked by Vault boundary guard: outbound mail egress to {target} is blocked after reading personal Vault secrets ({}).",
                state.private_sources.join(", ")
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
            if state.read_personal_vault {
                return Err(format!(
                    "Write-Promotion Gate paused write to {scope_label} space: this session read personal vault secrets ({}). Ask the person to approve promoting it.",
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

    for segment in crate::server::auto_classifier::split_shell_segments(cmd) {
        let tokens = crate::server::auto_classifier::tokenize_shell_segment(&segment);
        let Some((raw_bin, args)) =
            crate::server::auto_classifier::command_binary_and_args(&tokens)
        else {
            continue;
        };
        let bin = raw_bin.trim_start_matches('\\').to_ascii_lowercase();
        if matches!(
            bin.as_str(),
            "curl"
                | "wget"
                | "http"
                | "xh"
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
            if let Some(sub) = crate::server::auto_classifier::git_subcommand(args) {
                if matches!(
                    sub.to_ascii_lowercase().as_str(),
                    "push" | "fetch" | "pull" | "clone" | "ls-remote" | "submodule"
                ) {
                    return true;
                }
            }
        }
        if matches!(
            bin.as_str(),
            "npm" | "pnpm" | "yarn" | "cargo" | "pip" | "pip3" | "brew"
        ) {
            let mut idx = 0usize;
            while let Some(tok) = args.get(idx) {
                if tok == "--" {
                    break;
                }
                if tok.starts_with('-') {
                    idx += 1;
                    if matches!(
                        tok.as_str(),
                        "-C" | "--prefix"
                            | "--dir"
                            | "--manifest-path"
                            | "--config"
                            | "--target-dir"
                            | "--cwd"
                    ) {
                        idx += 1;
                    }
                    continue;
                }
                if matches!(
                    tok.to_ascii_lowercase().as_str(),
                    "publish" | "install" | "add" | "update" | "upgrade" | "login"
                ) {
                    return true;
                }
                break;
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

pub(crate) fn check_mail_payload_for_secrets(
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
    match params.get("attachments") {
        Some(serde_json::Value::String(s)) if !s.trim().is_empty() => fields.push(s),
        Some(serde_json::Value::Array(arr)) => {
            for item in arr {
                match item {
                    serde_json::Value::String(s) if !s.trim().is_empty() => fields.push(s),
                    serde_json::Value::Object(map) => {
                        for k in ["filename", "name", "path"] {
                            if let Some(s) = map
                                .get(k)
                                .and_then(serde_json::Value::as_str)
                                .filter(|s| !s.trim().is_empty())
                            {
                                fields.push(s);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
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

pub(crate) fn contains_vault_blind_fill_ref(text: &str) -> bool {
    text.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '<' | '>'
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | '"'
                    | '\''
                    | '`'
                    | ','
                    | ';'
                    | '?'
                    | '&'
                    | '='
                    | '#'
                    | '/'
            )
    })
    .any(|raw| {
        let candidate = raw.trim_matches(['.', ':', '!', '?']);
        crate::server::agent_vault::crypto::parse_vault_ref(candidate).is_some()
    })
}

pub(crate) fn contains_literal_vault_secret(text: &str, vault_secret_tokens: &[String]) -> bool {
    let eligible: Vec<String> = vault_secret_tokens
        .iter()
        .filter(|token| token.chars().count() >= 6)
        .cloned()
        .collect();
    if eligible.is_empty() {
        return false;
    }
    let expanded = sikemux_base::redact::expand_secret_list(&eligible);
    if expanded
        .iter()
        .any(|token| token.chars().count() >= 6 && text.contains(token.as_str()))
    {
        return true;
    }
    if text.contains('\\') {
        let js_decoded = decode_js_escapes(text);
        if js_decoded != text
            && expanded
                .iter()
                .any(|token| token.chars().count() >= 6 && js_decoded.contains(token.as_str()))
        {
            return true;
        }
    }
    false
}

/// Decodes JavaScript unicode (`\uXXXX`, `\u{XXXXXX}`) and hex (`\xXX`) escape sequences
/// so escaped Vault secrets or `vault:vlt_...` references cannot slip past string scans.
pub(crate) fn decode_js_escapes(input: &str) -> String {
    if !input.contains('\\') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0usize;
    while let Some(&ch) = chars.get(i) {
        if ch == '\\' {
            match chars.get(i + 1).copied() {
                Some('u') => {
                    if chars.get(i + 2).copied() == Some('{') {
                        let mut end = i + 3;
                        while let Some(&c) = chars.get(end) {
                            if c == '}' || end - (i + 3) > 8 {
                                break;
                            }
                            end += 1;
                        }
                        if chars.get(end).copied() == Some('}') && end > i + 3 {
                            if let Some(hex_slice) = chars.get(i + 3..end) {
                                let hex: String = hex_slice.iter().collect();
                                if let Ok(code) = u32::from_str_radix(&hex, 16) {
                                    if let Some(decoded) = char::from_u32(code) {
                                        out.push(decoded);
                                        i = end + 1;
                                        continue;
                                    }
                                }
                            }
                        }
                    } else if let Some(slice) = chars.get(i + 2..i + 6) {
                        let hex: String = slice.iter().collect();
                        if let Ok(code) = u32::from_str_radix(&hex, 16) {
                            if let Some(decoded) = char::from_u32(code) {
                                out.push(decoded);
                                i += 6;
                                continue;
                            }
                        }
                    }
                }
                Some('x') => {
                    if let Some(slice) = chars.get(i + 2..i + 4) {
                        let hex: String = slice.iter().collect();
                        if let Ok(code) = u32::from_str_radix(&hex, 16) {
                            if let Some(decoded) = char::from_u32(code) {
                                out.push(decoded);
                                i += 4;
                                continue;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        out.push(ch);
        i += 1;
    }
    out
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
pub(crate) fn percent_decode_iterative(input: &str, plus_as_space: bool) -> Result<String, String> {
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

#[cfg(test)]
#[path = "taint_tests.rs"]
mod tests;
