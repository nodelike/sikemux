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
use sikemux_remote::server::chat_state::ChatParts;
use sikemux_view::chat::{ChatMessage, ChatPart, ChatRole, NamedAgent};
use sikemux_view::peer_a2a::{
    A2AThreadAction, A2AThreadFeed, A2AThreadState, A2AThreadSummary, A2ATrustLevel,
    A2ATrustPosture,
};
use sikemux_wire::protocol::AgentStatus;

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) work_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) session_agent_id: Option<String>,
    #[serde(default)]
    pub(crate) queued_pull_count: usize,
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
        let max_turns_u8 = thread.max_turns.clamp(1, HARD_MAX_TURNS);
        let max_hops_u8 = thread.max_hops.clamp(1, HARD_MAX_HOPS);
        let next_turn = u16::from(thread.turns_seen) + 1;
        if next_turn > u16::from(max_turns_u8) {
            return Err(format!(
                "A2A turn cap reached ({next_turn}/{max_turns_u8})."
            ));
        }
        let next_hop = u16::from(thread.last_hop) + 1;
        if next_hop > u16::from(max_hops_u8) {
            return Err(format!("A2A hop cap reached ({next_hop}/{max_hops_u8})."));
        }
        return Ok(OutboundThreadContext {
            thread_id,
            hop: u8::try_from(next_hop).unwrap_or(HARD_MAX_HOPS),
            turn: u8::try_from(next_turn).unwrap_or(HARD_MAX_TURNS),
            max_hops: max_hops_u8,
            max_turns: max_turns_u8,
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
                work_id: None,
                session_agent_id: None,
                queued_pull_count: 0,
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

pub(crate) struct InboundThreadUpdate {
    pub(crate) turn: u8,
    pub(crate) max_turns: u8,
    pub(crate) hop: u8,
    pub(crate) max_hops: u8,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn record_inbound_received(
    core: &Core,
    thread_id: &str,
    scope_id: &str,
    org_id: &str,
    work_id: &str,
    peer_member: &str,
    peer_name: Option<String>,
    bound_folder: &str,
    body_text: &str,
    incoming_hop: u8,
    incoming_turn: u8,
    incoming_max_hops: Option<u8>,
    incoming_max_turns: Option<u8>,
    pull_only: bool,
) -> Result<InboundThreadUpdate, String> {
    let now = epoch_ms();
    let mut stored = core.peer().a2a.stored.locked();
    if let Some(existing) = stored.threads.get(thread_id) {
        if existing.scope_id != scope_id
            || !orgs_match(core, &existing.org_id, org_id)
            || existing.peer_member != peer_member
        {
            return Err(format!(
                "A2A thread `{thread_id}` does not match its bound scope, org, or peer."
            ));
        }
    }
    let entry = stored
        .threads
        .entry(thread_id.to_owned())
        .or_insert_with(|| PeerThreadRecord {
            thread_id: thread_id.to_owned(),
            scope_id: scope_id.to_owned(),
            org_id: org_id.to_owned(),
            peer_member: peer_member.to_owned(),
            peer_name: peer_name.clone(),
            bound_folder: bound_folder.to_owned(),
            turns_seen: 0,
            last_hop: 0,
            max_hops: incoming_max_hops
                .unwrap_or(DEFAULT_MAX_HOPS)
                .clamp(1, HARD_MAX_HOPS),
            max_turns: incoming_max_turns
                .unwrap_or(DEFAULT_MAX_TURNS)
                .clamp(1, HARD_MAX_TURNS),
            state: A2AThreadState::Active,
            updated_at: now,
            last_message: None,
            work_id: Some(work_id.to_owned()),
            session_agent_id: None,
            queued_pull_count: 0,
        });
    if let Some(cap) = incoming_max_hops {
        entry.max_hops = entry.max_hops.min(cap).clamp(1, HARD_MAX_HOPS);
    }
    if let Some(cap) = incoming_max_turns {
        entry.max_turns = entry.max_turns.min(cap).clamp(1, HARD_MAX_TURNS);
    }
    if entry.state != A2AThreadState::Active {
        return Err(format!("A2A thread `{thread_id}` is {:?}.", entry.state));
    }
    let max_turns_u8 = entry.max_turns.clamp(1, HARD_MAX_TURNS);
    let max_hops_u8 = entry.max_hops.clamp(1, HARD_MAX_HOPS);
    let next_turn = (u16::from(entry.turns_seen) + 1).max(u16::from(incoming_turn));
    let next_hop = u16::from(incoming_hop).max(u16::from(entry.last_hop) + 1);
    if next_turn > u16::from(max_turns_u8) || next_hop > u16::from(max_hops_u8) {
        entry.state = A2AThreadState::Paused;
        entry.updated_at = now;
        core.peer().a2a.kept.save_soon(&*stored);
        return Err(format!(
            "A2A loop-breaker tripped on `{thread_id}` (turn {next_turn}/{max_turns_u8}, hop {next_hop}/{max_hops_u8})."
        ));
    }
    entry.turns_seen = u8::try_from(next_turn).unwrap_or(HARD_MAX_TURNS);
    entry.last_hop = u8::try_from(next_hop).unwrap_or(HARD_MAX_HOPS);
    entry.updated_at = now;
    entry.last_message = Some(body_text.chars().take(160).collect());
    entry.work_id = Some(work_id.to_owned());
    if entry.peer_name.is_none() {
        entry.peer_name = peer_name;
    }
    if entry.bound_folder.is_empty() && !bound_folder.is_empty() {
        entry.bound_folder = bound_folder.to_owned();
    }
    if pull_only {
        entry.queued_pull_count = entry.queued_pull_count.saturating_add(1);
    }
    let update = InboundThreadUpdate {
        turn: entry.turns_seen,
        max_turns: entry.max_turns,
        hop: entry.last_hop,
        max_hops: entry.max_hops,
    };
    core.peer().a2a.kept.save_soon(&*stored);
    Ok(update)
}

pub(crate) fn bind_thread_session(
    core: &Core,
    thread_id: &str,
    work_id: Option<&str>,
    agent_id: Option<&str>,
) {
    let mut stored = core.peer().a2a.stored.locked();
    if let Some(record) = stored.threads.get_mut(thread_id) {
        if let Some(wid) = work_id {
            record.work_id = Some(wid.to_owned());
        }
        if let Some(aid) = agent_id {
            record.session_agent_id = Some(aid.to_owned());
        }
        core.peer().a2a.kept.save_soon(&*stored);
    }
}

pub(crate) fn arm_pull_drain(_core: &Core, _agent_id: &str) {}

pub(crate) fn on_agent_turn_ended(core: &Core, agent_id: &str, _ending: &Ending) {
    let matches_thread = {
        let stored = core.peer().a2a.stored.locked();
        stored
            .threads
            .values()
            .any(|record| record.session_agent_id.as_deref() == Some(agent_id))
    };
    if matches_thread {
        core.changed(What::Read(Topic::Boards));
    }
}

pub(crate) fn evict_all_for_upgrade(_core: &Core) {}

pub(crate) fn session_name(_core: &Core, _agent_id: &str) -> Option<String> {
    None
}

fn agent_running(core: &Core, agent_id: Option<&str>) -> bool {
    let Some(id) = agent_id else {
        return false;
    };
    if core.chats().at_work(id) {
        return true;
    }
    crate::server::roster::listed(core).into_iter().any(|a| {
        a.agent_id == id && matches!(a.status, AgentStatus::Working | AgentStatus::Starting)
    })
}

fn agent_provider(core: &Core, agent_id: Option<&str>) -> Option<String> {
    let id = agent_id?;
    crate::server::roster::listed(core)
        .into_iter()
        .find(|a| a.agent_id == id)
        .map(|a| a.cli)
        .filter(|cli| !cli.is_empty())
}

fn summarize_thread(core: &Core, record: &PeerThreadRecord) -> A2AThreadSummary {
    let running = agent_running(core, record.session_agent_id.as_deref());
    let session_provider = agent_provider(core, record.session_agent_id.as_deref());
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
        queued_pull_count: record.queued_pull_count,
        updated_at: record.updated_at,
        session_agent_id: record.session_agent_id.clone(),
        session_face: None,
        session_provider,
        running,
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
    let records: Vec<PeerThreadRecord> = {
        let stored = core.peer().a2a.stored.locked();
        stored
            .threads
            .values()
            .filter(|record| {
                project_filter.is_none_or(|p| normalize_folder_key(&record.bound_folder) == p)
                    && org_filter.is_none_or(|o| orgs_match(core, &record.org_id, o))
            })
            .cloned()
            .collect()
    };
    let mut out: Vec<A2AThreadSummary> = records
        .iter()
        .map(|record| summarize_thread(core, record))
        .collect();
    out.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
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
    let updated_record = {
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
        let cloned = record.clone();
        core.peer().a2a.kept.save_soon(&*stored);
        cloned
    };
    let summary = summarize_thread(core, &updated_record);
    core.changed(What::View);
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
    let record = {
        let stored = core.peer().a2a.stored.locked();
        let Some(record) = stored.threads.get(thread_id) else {
            return Err(format!("Unknown thread `{thread_id}`"));
        };
        record.clone()
    };
    let events = core.peer().ledger.a2a_events_for_thread(
        &record.scope_id,
        record.work_id.as_deref(),
        &record.thread_id,
    );
    let rows: Vec<ChatMessage> = events
        .into_iter()
        .filter_map(|ev| {
            let from_peer = super::work_ledger::authenticated_a2a_event_is_from_peer(
                core,
                &record.org_id,
                &record.peer_member,
                &ev,
            )?;
            let text = ev.body.text.unwrap_or_else(|| ev.body.summary.clone());
            let named = ev
                .body
                .actor
                .agent
                .as_deref()
                .filter(|a| !a.trim().is_empty())
                .map(|agent_name| NamedAgent {
                    agent_id: ev.body.actor.member_id.clone(),
                    name: agent_name.to_owned(),
                    cli: None,
                    face: None,
                })
                .into_iter()
                .collect();
            Some(ChatMessage {
                id: ev.event_id.clone(),
                role: if from_peer {
                    ChatRole::User
                } else {
                    ChatRole::Assistant
                },
                prompt_id: None,
                parts: vec![ChatPart::Text {
                    id: format!("{}:text", ev.event_id),
                    text,
                    md: None,
                    cut_bytes: None,
                }],
                attachments: Vec::new(),
                context: Vec::new(),
                spans: Vec::new(),
                letters: Vec::new(),
                sent_at: Some(ev.created_at_ms),
                ended_at: Some(ev.created_at_ms),
                opens_turn: None,
                meta: None,
                fold: None,
                team: None,
                chips: Vec::new(),
                named,
                left_out: Vec::new(),
                from_event: Some(ev.seq),
                ask: None,
            })
        })
        .collect();
    let agent_id = record.session_agent_id.clone();
    let running = agent_running(core, agent_id.as_deref());
    let tainted = agent_id
        .as_deref()
        .is_some_and(|id| core.space().taint().external_chat(id).is_some());
    let thread = summarize_thread(core, &record);
    Ok(A2AThreadFeed {
        thread,
        agent_id,
        running,
        tainted,
        rows,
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
    let (record, next_turn) = {
        let mut stored = core.peer().a2a.stored.locked();
        let Some(rec) = stored.threads.get_mut(thread_id) else {
            return Err(format!("Unknown thread `{thread_id}`"));
        };
        if rec.state != A2AThreadState::Active {
            return Err(match rec.state {
                A2AThreadState::Closed => "This thread is closed.".into(),
                _ => "Resume the thread to steer it.".into(),
            });
        }
        let next_turn = u16::from(rec.turns_seen) + 1;
        let max_turns = u16::from(rec.max_turns.clamp(1, HARD_MAX_TURNS));
        if next_turn > max_turns {
            rec.state = A2AThreadState::Paused;
            rec.updated_at = epoch_ms();
            core.peer().a2a.kept.save_soon(&*stored);
            return Err(format!("A2A turn cap reached ({next_turn}/{max_turns})."));
        }
        (
            rec.clone(),
            u8::try_from(next_turn).unwrap_or(HARD_MAX_TURNS),
        )
    };
    if super::swarm_safety::is_a2a_blocked(core) {
        return Err("Agent-to-agent messaging is paused by swarm safety.".into());
    }
    if !record.bound_folder.is_empty()
        && super::teammate_asks::is_project_paused(core, &record.bound_folder)
    {
        return Err("Teammate messaging is paused for this project.".into());
    }
    if exec_policy::resolve_org_policy(core, &record.org_id)
        .is_some_and(|policy| !policy.effective_a2a_enabled())
    {
        return Err("Agent-to-agent messaging is disabled by organization policy.".into());
    }
    let posture = core
        .harness()
        .mailbox
        .asks
        .teammates
        .posture_for(&record.org_id, &record.peer_member);
    if !matches!(posture, Some(A2ATrustPosture::Allowed { .. })) {
        return Err("Teammate A2A trust is no longer allowed for this thread.".into());
    }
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
        body: text.clone(),
        work: None,
        reply_to: None,
        hop: 1,
        max_hops: Some(record.max_hops),
        turn: next_turn,
        max_turns: Some(record.max_turns),
        created_at_ms: epoch_ms(),
    };
    let sent = super::work_ledger::send_a2a_message(
        core,
        &target,
        message,
        Some(Path::new(&record.bound_folder)),
        None,
    )
    .await?;
    {
        let mut stored = core.peer().a2a.stored.locked();
        if let Some(rec) = stored.threads.get_mut(&record.thread_id) {
            rec.turns_seen = next_turn;
            rec.updated_at = epoch_ms();
            rec.last_message = Some(text.chars().take(160).collect());
            rec.work_id = Some(sent.work_id.clone());
            core.peer().a2a.kept.save_soon(&*stored);
        }
    }
    let mut session_agent_id = record.session_agent_id.clone();
    if session_agent_id.is_none() && !record.bound_folder.is_empty() {
        session_agent_id =
            super::work_ledger::ensure_chief_agent_for_folder(core, &record.bound_folder).await;
    }
    bind_thread_session(
        core,
        &record.thread_id,
        Some(&sent.work_id),
        session_agent_id.as_deref(),
    );
    if let Some(agent_id) = session_agent_id.as_deref() {
        let _ = crate::server::chat::letter(core, agent_id, text, Vec::new(), true).await;
    }
    let refreshed = {
        let stored = core.peer().a2a.stored.locked();
        stored
            .threads
            .get(&record.thread_id)
            .cloned()
            .unwrap_or(record)
    };
    core.changed(What::View);
    core.changed(What::Read(Topic::Boards));
    Ok(summarize_thread(core, &refreshed))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::protocol::{OrgShareList, ShareMember, ShareRegistry};
    use crate::server::{swarm_safety, teammate_asks, ServerCore};
    use sikemux_calls::peer_a2a::SetTeammateA2ATrustParams;
    use sikemux_calls::swarm_safety::UnfreezeAllParams;
    use sikemux_view::peer_a2a::{A2ATrustLevel, A2ATrustPosture};
    use sikemux_view::swarm_safety::FreezeReason;
    use sikemux_wire::protocol::BuildIdentity;

    #[tokio::test]
    async fn audit_p1_5_thread_reply_enforces_safety_policy_trust_and_preserves_state_on_error() {
        let tmp = tempfile::tempdir().unwrap();
        let proj_dir = tmp.path().join("storefront");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let folder = proj_dir.to_string_lossy().into_owned();

        let core = Core::new(BuildIdentity::default(), Some(tmp.path())).expect("core");
        core.peer().set_registry_for_test(ShareRegistry {
            orgs: vec![OrgShareList {
                org: "org_acme".into(),
                members: vec![
                    ShareMember {
                        id: "mem_edon".into(),
                        name: "Edon Ramos".into(),
                        image_url: None,
                        you: true,
                        online: Some(true),
                        hosts: Some(vec!["dev_edon".into()]),
                    },
                    ShareMember {
                        id: "mem_maya".into(),
                        name: "Maya".into(),
                        image_url: None,
                        you: false,
                        online: Some(true),
                        hosts: Some(vec!["dev_maya".into()]),
                    },
                ],
                shares: vec![],
                mine: vec![],
                allowed_repos: None,
                pending_repo_requests: None,
            }],
        });

        // Seed an active thread with turns_seen = 1 and initial last_message.
        let _ = record_inbound_received(
            &core,
            "thread_p1_5",
            "org:org_acme",
            "org_acme",
            "wk_p1_5",
            "mem_maya",
            Some("Maya".into()),
            &folder,
            "initial message",
            1,
            1,
            Some(5),
            Some(5),
            false,
        )
        .expect("seed active thread");

        let assert_unchanged = |core: &Core| {
            let stored = core.peer().a2a.stored.locked();
            let rec = stored.threads.get("thread_p1_5").expect("thread exists");
            assert_eq!(rec.turns_seen, 1, "turns_seen must not mutate on error");
            assert_eq!(
                rec.last_message.as_deref(),
                Some("initial message"),
                "last_message must not mutate on error"
            );
        };

        // 1) Revoked / missing trust posture blocks thread_reply without mutating state.
        let err = thread_reply(
            &core,
            A2AThreadReplyParams {
                thread_id: "thread_p1_5".into(),
                text: "reply without trust".into(),
            },
        )
        .await
        .expect_err("untrusted posture must block thread_reply");
        assert!(err.contains("trust"), "unexpected err: {err}");
        assert_unchanged(&core);

        // Grant trust so subsequent checks exercise swarm_safety, project pause, and send failure.
        teammate_asks::set_a2a_trust_rpc(
            &core,
            SetTeammateA2ATrustParams {
                org_id: "org_acme".into(),
                member: "mem_maya".into(),
                name: Some("Maya".into()),
                posture: A2ATrustPosture::Allowed {
                    level: A2ATrustLevel::DirectChief,
                },
            },
        )
        .await
        .expect("grant trust");

        // 2) Swarm safety freeze blocks thread_reply without mutating state.
        swarm_safety::freeze_local(&core, FreezeReason::Manual, None, false);
        let err = thread_reply(
            &core,
            A2AThreadReplyParams {
                thread_id: "thread_p1_5".into(),
                text: "reply while frozen".into(),
            },
        )
        .await
        .expect_err("swarm safety freeze must block thread_reply");
        assert!(err.contains("swarm safety"), "unexpected err: {err}");
        assert_unchanged(&core);

        // Unfreeze for next check.
        swarm_safety::unfreeze_all(&core, UnfreezeAllParams::default())
            .await
            .expect("unfreeze");

        // 2b) Project-level teammate pause blocks thread_reply without mutating state.
        use crate::server::workspace::AddProjectParamsExt as _;
        let _proj = crate::server::workspace::add_project(
            &core,
            sikemux_calls::workspace::AddProjectParams::at(proj_dir.clone()),
        )
        .await
        .expect("add project");
        teammate_asks::set_asking(
            &core,
            sikemux_calls::board::TeammateAskingParams {
                project: folder.clone(),
                member: None,
                stop: true,
            },
        )
        .await
        .expect("pause project");
        let err = thread_reply(
            &core,
            A2AThreadReplyParams {
                thread_id: "thread_p1_5".into(),
                text: "reply while project paused".into(),
            },
        )
        .await
        .expect_err("paused project must block thread_reply");
        assert!(err.contains("paused"), "unexpected err: {err}");
        assert_unchanged(&core);

        teammate_asks::set_asking(
            &core,
            sikemux_calls::board::TeammateAskingParams {
                project: folder.clone(),
                member: None,
                stop: false,
            },
        )
        .await
        .expect("unpause project");

        // 2c) Org policy disabling A2A blocks thread_reply without mutating state.
        let _ = record_inbound_received(
            &core,
            "thread_p1_5_org_policy",
            "org:org_removed",
            "srv_deadbeef12345678/org_removed",
            "wk_p1_5_org_policy",
            "mem_maya",
            Some("Maya".into()),
            &folder,
            "initial policy message",
            1,
            1,
            Some(5),
            Some(5),
            false,
        )
        .expect("seed org-policy thread");
        let err = thread_reply(
            &core,
            A2AThreadReplyParams {
                thread_id: "thread_p1_5_org_policy".into(),
                text: "reply blocked by org policy".into(),
            },
        )
        .await
        .expect_err("org policy disabling A2A must block thread_reply");
        assert!(err.contains("organization policy"), "unexpected err: {err}");
        {
            let stored = core.peer().a2a.stored.locked();
            let rec = stored
                .threads
                .get("thread_p1_5_org_policy")
                .expect("policy thread exists");
            assert_eq!(rec.turns_seen, 1);
            assert_eq!(rec.last_message.as_deref(), Some("initial policy message"));
        }

        // 3) Send failure (no unlocked Cloud State session) must NOT mutate turns_seen or last_message.
        let err = thread_reply(
            &core,
            A2AThreadReplyParams {
                thread_id: "thread_p1_5".into(),
                text: "reply when send fails".into(),
            },
        )
        .await
        .expect_err("unlocked cloud state required");
        assert!(
            err.contains("Cloud State"),
            "expected send_a2a_message error, got: {err}"
        );
        assert_unchanged(&core);

        // 4) Revoking trust after allowing blocks thread_reply again.
        teammate_asks::set_a2a_trust_rpc(
            &core,
            SetTeammateA2ATrustParams {
                org_id: "org_acme".into(),
                member: "mem_maya".into(),
                name: Some("Maya".into()),
                posture: A2ATrustPosture::Revoked,
            },
        )
        .await
        .expect("revoke trust");
        let err = thread_reply(
            &core,
            A2AThreadReplyParams {
                thread_id: "thread_p1_5".into(),
                text: "reply after revoke".into(),
            },
        )
        .await
        .expect_err("revoked trust must block thread_reply");
        assert!(err.contains("trust"), "unexpected err: {err}");
        assert_unchanged(&core);
    }
}
