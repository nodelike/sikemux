//! Lean same-org A2A thread state and loop-breaker over the Canonical E2EE Work Ledger.
//!
//! Legacy `PeerTicketV2`, 72h dead-drop polling, pull-only queues, and isolated `a2a-*` session
//! churn have been removed in Phase 2 in favor of canonical Work Ledger events.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use sikemux_accounts::peer::PeerAgentMessage;
use sikemux_calls::messages::{MessageKind, MessageOutcome};
use sikemux_calls::peer_a2a::{
    A2AThreadControlParams, A2AThreadFeedParams, A2AThreadReplyParams, A2AThreadStopParams,
    A2AThreadsParams,
};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::peer_a2a::{
    A2AThreadAction, A2AThreadFeed, A2AThreadState, A2AThreadSummary, A2ATrustLevel,
    A2ATrustPosture,
};

use crate::server::changed::{ChangedCore, Topic, What};
use crate::server::exec_policy;
use crate::server::kept::Kept;
use crate::server::messages::log::MessageEntry;
use crate::server::parts::Parts;
use crate::server::shares;
use crate::server::space::taint::{ExternalChatTaint, ExternalTaintScope};
use crate::server::spawn::Ending;
use crate::server::Core;

const FILE: &str = "peer-threads.json";
pub(crate) const DEFAULT_MAX_HOPS: u8 = 64;
pub(crate) const HARD_MAX_HOPS: u8 = 128;
pub(crate) const DEFAULT_MAX_TURNS: u8 = 255;
pub(crate) const HARD_MAX_TURNS: u8 = 255;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PeerThreadRecord {
    pub(crate) thread_id: String,
    pub(crate) scope_id: String,
    pub(crate) org_id: String,
    pub(crate) peer_member: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) peer_name: Option<String>,
    pub(crate) bound_folder: String,
    #[serde(default)]
    pub(crate) turns_seen: u8,
    #[serde(default)]
    pub(crate) last_hop: u8,
    #[serde(default = "default_max_hops")]
    pub(crate) max_hops: u8,
    #[serde(default = "default_max_turns")]
    pub(crate) max_turns: u8,
    #[serde(default)]
    pub(crate) state: A2AThreadState,
    #[serde(default)]
    pub(crate) updated_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) last_message: Option<String>,
}

fn default_max_hops() -> u8 {
    DEFAULT_MAX_HOPS
}

fn default_max_turns() -> u8 {
    DEFAULT_MAX_TURNS
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredThreads {
    #[serde(default)]
    threads: BTreeMap<String, PeerThreadRecord>,
}

pub(crate) struct PeerA2A {
    kept: Kept,
    stored: Mutex<StoredThreads>,
}

impl PeerA2A {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        let kept = Kept::new(data_dir, FILE);
        let stored = Mutex::new(kept.load());
        Self { kept, stored }
    }

    pub(crate) fn flush_file(&self) {
        self.kept.flush();
    }

    pub(crate) fn set_min_revocation_epoch(&self, _org_id: &str, _epoch: u64) {}

    pub(crate) fn purge_org_project(
        &self,
        core: &Core,
        org_id: &str,
        _org_project_id: &str,
        _keys: &[String],
        project_folder: &str,
    ) -> bool {
        let norm = normalize_folder_key(project_folder);
        let mut stored = self.stored.locked();
        let before = stored.threads.len();
        stored.threads.retain(|_, record| {
            let same_org = orgs_match(core, &record.org_id, org_id);
            let same_folder =
                !norm.is_empty() && normalize_folder_key(&record.bound_folder) == norm;
            !(same_org && same_folder)
        });
        let removed = stored.threads.len() != before;
        if removed {
            self.kept.save_soon(&*stored);
        }
        removed
    }
}

pub(crate) fn orgs_match(core: &Core, a: &str, b: &str) -> bool {
    shares::orgs_equal(core, a, b)
}

pub(crate) fn org_slug(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut prev_dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_matches('-').to_owned()
}

pub(crate) fn is_verified_same_org_a2a_consult(core: &Core, taint: &ExternalChatTaint) -> bool {
    if taint.scope != ExternalTaintScope::SameOrg
        || taint.org_id.trim().is_empty()
        || taint.bound_folder.trim().is_empty()
        || taint.peer_member.trim().is_empty()
    {
        return false;
    }
    if matches!(taint.trust_level, Some(A2ATrustLevel::PullOnly)) {
        return false;
    }
    if !shares::active(core, &taint.org_id) || super::swarm_safety::is_a2a_blocked(core) {
        return false;
    }
    if exec_policy::resolve_org_policy(core, &taint.org_id)
        .as_ref()
        .is_some_and(|policy| !policy.effective_a2a_enabled())
    {
        return false;
    }
    let live_posture = core
        .harness()
        .mailbox
        .asks
        .teammates
        .posture_for(&taint.org_id, &taint.peer_member);
    matches!(
        live_posture,
        Some(A2ATrustPosture::Allowed {
            level: A2ATrustLevel::DirectChief | A2ATrustLevel::DirectWorker
        })
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OutboundThreadContext {
    pub(crate) thread_id: String,
    pub(crate) hop: u8,
    pub(crate) turn: u8,
    pub(crate) max_hops: u8,
    pub(crate) max_turns: u8,
}

pub(crate) fn prepare_outbound_thread(
    core: &Core,
    caller_agent_id: &str,
    scope_id: &str,
    peer_member: &str,
    requested_thread_id: Option<&str>,
) -> Result<OutboundThreadContext, String> {
    if let Some(taint) = core.space().taint().external_chat(caller_agent_id) {
        if !orgs_match(core, &taint.org_id, scope_id) || taint.peer_member != peer_member {
            return Err(
                "ExternalChatTaint blocks forwarding to another peer or organization.".into(),
            );
        }
        if let Some(req) = requested_thread_id.filter(|s| !s.trim().is_empty()) {
            if req != taint.thread_id {
                return Err(format!(
                    "ExternalChatTaint restricts replies to the active thread `{}`.",
                    taint.thread_id
                ));
            }
        }
    }
    let thread_id = requested_thread_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("a2a-{}", uuid::Uuid::now_v7()));
    let stored = core.peer().a2a.stored.locked();
    if let Some(thread) = stored.threads.get(&thread_id) {
        if thread.state != A2AThreadState::Active {
            return Err(format!("A2A thread `{thread_id}` is {:?}.", thread.state));
        }
        let next_turn = thread.turns_seen.saturating_add(1);
        if next_turn > thread.max_turns {
            return Err(format!("A2A turn cap reached ({next_turn})."));
        }
        return Ok(OutboundThreadContext {
            thread_id,
            hop: thread.last_hop.saturating_add(1).min(HARD_MAX_HOPS),
            turn: next_turn,
            max_hops: thread.max_hops.clamp(1, HARD_MAX_HOPS),
            max_turns: thread.max_turns.clamp(1, HARD_MAX_TURNS),
        });
    }
    Ok(OutboundThreadContext {
        thread_id,
        hop: 1,
        turn: 1,
        max_hops: HARD_MAX_HOPS,
        max_turns: DEFAULT_MAX_TURNS,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn record_outbound_sent(
    core: &Core,
    bound_folder: &str,
    scope_id: &str,
    org_id: &str,
    peer_member: &str,
    peer_label: &str,
    message: &PeerAgentMessage,
    from_agent_id: &str,
    from_agent_name: Option<String>,
    outcome: MessageOutcome,
) {
    let now = epoch_ms();
    {
        let mut stored = core.peer().a2a.stored.locked();
        let entry = stored
            .threads
            .entry(message.thread_id.clone())
            .or_insert_with(|| PeerThreadRecord {
                thread_id: message.thread_id.clone(),
                scope_id: scope_id.to_owned(),
                org_id: org_id.to_owned(),
                peer_member: peer_member.to_owned(),
                peer_name: Some(peer_label.to_owned()),
                bound_folder: bound_folder.to_owned(),
                turns_seen: 0,
                last_hop: 0,
                max_hops: message.max_hops.unwrap_or(DEFAULT_MAX_HOPS),
                max_turns: message.max_turns.unwrap_or(DEFAULT_MAX_TURNS),
                state: A2AThreadState::Active,
                updated_at: now,
                last_message: None,
            });
        entry.turns_seen = entry.turns_seen.max(message.turn);
        entry.last_hop = message.hop;
        entry.updated_at = now;
        entry.last_message = Some(message.body.chars().take(160).collect());
        core.peer().a2a.kept.save_soon(&*stored);
    }
    core.harness().mailbox.log.append(
        bound_folder,
        now,
        &MessageEntry {
            at: now,
            from: Some(from_agent_id.to_owned()),
            from_name: from_agent_name,
            kind: Some(MessageKind::Message),
            to: format!("a2a:{scope_id}:{peer_member}"),
            to_name: Some(peer_label.to_owned()),
            outcome,
        },
    );
    core.changed(What::View);
}

pub(crate) fn arm_pull_drain(_core: &Core, _agent_id: &str) {}

pub(crate) fn on_agent_turn_ended(_core: &Core, _agent_id: &str, _ending: &Ending) {}

pub(crate) fn evict_all_for_upgrade(_core: &Core) {}

pub(crate) fn session_name(_core: &Core, _agent_id: &str) -> Option<String> {
    None
}

fn summarize_thread(record: &PeerThreadRecord) -> A2AThreadSummary {
    A2AThreadSummary {
        thread_id: record.thread_id.clone(),
        org_id: record.org_id.clone(),
        peer_member: record.peer_member.clone(),
        peer_name: record.peer_name.clone(),
        project_scope: record.scope_id.clone(),
        project_name: Path::new(&record.bound_folder)
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_owned),
        bound_folder: record.bound_folder.clone(),
        turns_seen: record.turns_seen,
        last_hop: record.last_hop,
        max_turns: record.max_turns,
        max_hops: record.max_hops,
        state: record.state,
        queued_pull_count: 0,
        updated_at: record.updated_at,
        session_agent_id: None,
        session_face: None,
        session_provider: None,
        running: false,
        session_evicted: false,
        spend_usd_cents: 0,
        blocked: None,
    }
}

pub(crate) fn list_threads(core: &Core, params: A2AThreadsParams) -> Vec<A2AThreadSummary> {
    let project_filter = params
        .project
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(normalize_folder_key);
    let org_filter = params
        .org_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let stored = core.peer().a2a.stored.locked();
    let mut out: Vec<A2AThreadSummary> = stored
        .threads
        .values()
        .filter(|record| {
            project_filter.is_none_or(|p| normalize_folder_key(&record.bound_folder) == p)
                && org_filter.is_none_or(|o| orgs_match(core, &record.org_id, o))
        })
        .map(summarize_thread)
        .collect();
    out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    out
}

pub(crate) fn control_thread(
    core: &Core,
    params: A2AThreadControlParams,
) -> Result<A2AThreadSummary, String> {
    let thread_id = params.thread_id.trim();
    if thread_id.is_empty() {
        return Err("threadId is required".into());
    }
    let summary = {
        let mut stored = core.peer().a2a.stored.locked();
        let Some(record) = stored.threads.get_mut(thread_id) else {
            return Err(format!("Unknown thread `{thread_id}`"));
        };
        record.state = match params.action {
            A2AThreadAction::Pause => A2AThreadState::Paused,
            A2AThreadAction::Resume => A2AThreadState::Active,
            A2AThreadAction::Close => A2AThreadState::Closed,
            A2AThreadAction::Escalate => A2AThreadState::Escalated,
        };
        record.updated_at = epoch_ms();
        let summary = summarize_thread(record);
        core.peer().a2a.kept.save_soon(&*stored);
        summary
    };
    core.changed(What::Read(Topic::Boards));
    Ok(summary)
}

pub(crate) fn thread_feed(
    core: &Core,
    params: A2AThreadFeedParams,
) -> Result<A2AThreadFeed, String> {
    let thread_id = params.thread_id.trim();
    if thread_id.is_empty() {
        return Err("threadId is required".into());
    }
    let stored = core.peer().a2a.stored.locked();
    let Some(record) = stored.threads.get(thread_id) else {
        return Err(format!("Unknown thread `{thread_id}`"));
    };
    Ok(A2AThreadFeed {
        thread: summarize_thread(record),
        agent_id: None,
        running: false,
        tainted: false,
        rows: Vec::new(),
        subagents: BTreeMap::new(),
        older_before: None,
        spend_usd: 0.0,
    })
}

pub(crate) async fn thread_reply(
    core: &Arc<Core>,
    params: A2AThreadReplyParams,
) -> Result<A2AThreadSummary, String> {
    let thread_id = params.thread_id.trim();
    if thread_id.is_empty() {
        return Err("threadId is required".into());
    }
    let text = params.text.trim().to_owned();
    if text.is_empty() {
        return Err("reply text cannot be empty".into());
    }
    let record = {
        let mut stored = core.peer().a2a.stored.locked();
        let Some(rec) = stored.threads.get_mut(thread_id) else {
            return Err(format!("Unknown thread `{thread_id}`"));
        };
        rec.turns_seen = rec.turns_seen.saturating_add(1);
        rec.updated_at = epoch_ms();
        rec.last_message = Some(text.chars().take(160).collect());
        let cloned = rec.clone();
        core.peer().a2a.kept.save_soon(&*stored);
        cloned
    };
    let target = super::work_ledger::A2ATarget {
        org: record.org_id.clone(),
        local_project_id: None,
        member: record.peer_member.clone(),
        hosts: Vec::new(),
        server_id: None,
    };
    let message = PeerAgentMessage {
        message_id: format!("a2a-msg-{}", uuid::Uuid::now_v7()),
        thread_id: record.thread_id.clone(),
        kind: sikemux_accounts::peer::PeerAgentMessageKind::Chat,
        from_org: record.org_id.clone(),
        from_org_slug: None,
        from_member: String::new(),
        from_member_name: String::new(),
        from_agent: "You".to_owned(),
        from_agent_cli: None,
        to_agent: None,
        project: sikemux_accounts::peer::ProjectBinding::ProjectUid(record.scope_id.clone()),
        project_name: None,
        body: text,
        work: None,
        reply_to: None,
        hop: 1,
        max_hops: Some(record.max_hops),
        turn: record.turns_seen,
        max_turns: Some(record.max_turns),
        created_at_ms: epoch_ms(),
    };
    let _ = super::work_ledger::send_a2a_message(
        core,
        &target,
        message,
        Some(Path::new(&record.bound_folder)),
        None,
    )
    .await?;
    core.changed(What::Read(Topic::Boards));
    Ok(summarize_thread(&record))
}

pub(crate) fn thread_stop(
    core: &Core,
    params: A2AThreadStopParams,
) -> Result<A2AThreadSummary, String> {
    control_thread(
        core,
        A2AThreadControlParams {
            thread_id: params.thread_id,
            action: A2AThreadAction::Pause,
        },
    )
}

fn normalize_folder_key(raw: &str) -> &str {
    raw.trim().trim_end_matches('/')
}
