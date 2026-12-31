//! Unified "Send to Teammate" (Decision #523): direct E2EE peer delivery over `PEER_ALPN` for
//! forwarded asks, standalone artifacts, secret-scrubbed chat snapshots, screenshots, and typed
//! `PeerAgentMessage` payloads (with E2EE 72h dead-drop + in-memory outbox fallback).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sikemux_accounts::peer::{
    AgentDeliveryStatus, ForwardedAskAction, ForwardedAskPayload, ForwardedAskReplyPayload,
    ForwardedPageBlob, ForwardedPictureBlob, GiveItemKind, GiveItemPayload, PeerAgentMessage,
    PeerHear, PeerSay, PeerTicketV2, CAP_A2A, MAX_DEAD_DROP_TTL_SECS, PEER_ALPN,
};
use sikemux_calls::harness::{PageSender, ReceivedKind};
use sikemux_calls::send_teammate::{
    CancelSendParams, ForwardAskParams, ReclaimAskParams, SendArtifactParams, SendBackAskParams,
    SendChatParams, SendDeliveryResult, SendHtmlParams, SendScreenshotParams, SendTargetsParams,
    SendTeammateTarget,
};
use sikemux_chat::server::chat::handoff;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::calls::{CallForwarded, CallResult, PersonCall};
use sikemux_view::teammates::Teammate;

use crate::accounts::protocol::{PeerTicket, PeerTicketRequest};
use crate::accounts::ServerId;
use crate::server::access::Peer as AccessPeer;
use crate::server::account::a2a::{
    self, A2AHttpError, DeadDropPostOutcome, DeadDropPostRequest, PeerTicketV2Request,
};
use crate::server::account::shares as registry;
use crate::server::changed::{ChangedCore, Topic, What};
use crate::server::connection::blocking;
use crate::server::harness::page_index;
use crate::server::kept::Kept;
use crate::server::parts::Parts;
use crate::server::peer::{self, TeammateStatus};
use crate::server::person_calls;
use crate::server::remote_state::RemoteParts;
use crate::server::shares;
use crate::server::teammate_asks::{self, Asker};
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{Core, CoreError, CoreResult};
use crate::sessions::asked::may_hold_secret;

const LEGACY_OUTBOX_FILE: &str = "teammate-outbox.json";
const OUTBOX_FILE: &str = "peer-outbox.json";
const RECEIVED_IMAGES_DIR: &str = "received-images";
const FORWARDED_PICTURES_DIR: &str = "forwarded-pictures";
const SEND_TIMEOUT: Duration = Duration::from_secs(8);
const UNKNOWN_KEY_RETRY_BACKOFF: Duration = Duration::from_millis(600);
const MAX_OUTBOX_ITEMS: usize = 128;
pub(crate) const OUTBOX_TTL_MS: u64 = 72 * 60 * 60 * 1000;
const OUTBOX_BACKOFF_BASE_MS: u64 = 30 * 1000;
const OUTBOX_BACKOFF_MAX_MS: u64 = 15 * 60 * 1000;

pub(crate) fn outbox_backoff_ms(attempts: u32) -> u64 {
    let shift = attempts.saturating_sub(1).min(8);
    OUTBOX_BACKOFF_BASE_MS
        .saturating_mul(1u64 << shift)
        .min(OUTBOX_BACKOFF_MAX_MS)
}
const MAX_NOTE_CHARS: usize = 300;
const MAX_ARTIFACT_BYTES: usize = 12 * 1024 * 1024;
const MAX_SCREENSHOT_BYTES: usize = 10 * 1024 * 1024;
const MAX_ASK_PICTURE_BYTES: usize = 2 * 1024 * 1024;
const MAX_ASK_PAGES: usize = 4;
const MAX_PENDING_WORK: usize = 128;
const MAX_TRACKED_WORK: usize = 256;
const MAX_OUTBOUND_WORK: usize = 128;
const AGENT_PEER_WINDOW_MS: u64 = 10 * 60 * 1000;
const MAX_AGENT_PEER_PER_AGENT: usize = 8;
const MAX_AGENT_PEER_GLOBAL: usize = 20;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub(crate) enum QueuedKind {
    ForwardAsk { ask: Box<ForwardedAskPayload> },
    CancelForwardedAsk { forward_id: String },
    GiveItem { item: Box<GiveItemPayload> },
    CancelGivenItem { item_id: String },
    AgentMessage { message: Box<PeerAgentMessage> },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OutboxEntry {
    pub(crate) id: String,
    pub(crate) org: String,
    pub(crate) member: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) hosts: Vec<String>,
    pub(crate) created_at: u64,
    #[serde(default)]
    pub(crate) attempts: u32,
    #[serde(default)]
    pub(crate) next_attempt_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) last_error: Option<String>,
    pub(crate) payload: QueuedKind,
}

impl OutboxEntry {
    pub(crate) fn new(
        id: String,
        org: String,
        member: String,
        hosts: Vec<String>,
        created_at: u64,
        payload: QueuedKind,
    ) -> Self {
        Self {
            id,
            org,
            member,
            hosts,
            created_at,
            attempts: 0,
            next_attempt_at: 0,
            last_error: None,
            payload,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PendingWorkRequest {
    pub(crate) request_id: String,
    pub(crate) org: String,
    pub(crate) member: String,
    pub(crate) member_name: String,
    pub(crate) sender_host: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) details: String,
    pub(crate) target_project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) from_agent: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) page_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) org_project_id: Option<String>,
    pub(crate) created_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ActiveWorkRequest {
    pub(crate) request_id: String,
    pub(crate) org: String,
    pub(crate) member: String,
    pub(crate) member_name: String,
    pub(crate) sender_host: String,
    pub(crate) title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) org_project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) bound_project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) bound_task_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) last_status_sent: Option<String>,
    pub(crate) created_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OutboundWorkRequest {
    pub(crate) request_id: String,
    pub(crate) org: String,
    pub(crate) member: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) org_project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) from_agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) content_fingerprint: Option<u64>,
    #[serde(default)]
    pub(crate) pending_delivery: bool,
    pub(crate) created_at: u64,
}

pub(crate) fn work_request_fingerprint(
    title: &str,
    details: &str,
    project_key: &str,
    files: &[String],
    page_ids: &[String],
) -> u64 {
    let mut hasher = Sha256::new();
    hasher.update(title.trim().as_bytes());
    hasher.update([0u8]);
    hasher.update(details.trim().as_bytes());
    hasher.update([0u8]);
    hasher.update(project_key.trim().as_bytes());
    hasher.update([0u8]);
    for file in files {
        hasher.update(file.trim().as_bytes());
        hasher.update([1u8]);
    }
    hasher.update([0u8]);
    for page_id in page_ids {
        hasher.update(page_id.trim().as_bytes());
        hasher.update([1u8]);
    }
    let digest = hasher.finalize();
    let mut bytes = [0u8; 8];
    if let Some(prefix) = digest.get(..8) {
        bytes.copy_from_slice(prefix);
    }
    u64::from_le_bytes(bytes)
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredOutbox {
    #[serde(default)]
    entries: Vec<OutboxEntry>,
    /// Tracks recently delivered given items (`item_id -> (org, member, hosts)`) for 3s Undo.
    #[serde(default)]
    recent_given: Vec<RecentGiven>,
    /// Incoming teammate work requests awaiting Story Deck triage.
    #[serde(default)]
    pending_work: Vec<PendingWorkRequest>,
    /// Active incoming work requests keyed by `request_id` (optionally bound to a board task
    /// in any project) so status pings work with or without an eagerly created local board card.
    #[serde(default)]
    active_work: Vec<ActiveWorkRequest>,
    /// Outbound work requests sent by this host (tracks originating agent for status callbacks).
    #[serde(default)]
    outbound_work: Vec<OutboundWorkRequest>,
}

#[derive(Default)]
struct AgentPeerRateLimiter {
    per_agent: HashMap<String, Vec<u64>>,
    global: Vec<u64>,
}

impl AgentPeerRateLimiter {
    fn check_and_record(&mut self, agent_id: &str, now: u64) -> Result<(), String> {
        let cutoff = now.saturating_sub(AGENT_PEER_WINDOW_MS);
        self.global.retain(|&ts| ts >= cutoff);
        if self.global.len() >= MAX_AGENT_PEER_GLOBAL {
            return Err(format!(
                "Teammate send rate limit reached ({MAX_AGENT_PEER_GLOBAL} per 10 min across agents). Try again shortly."
            ));
        }
        let entries = self.per_agent.entry(agent_id.to_owned()).or_default();
        entries.retain(|&ts| ts >= cutoff);
        if entries.len() >= MAX_AGENT_PEER_PER_AGENT {
            return Err(format!(
                "Teammate send rate limit reached ({MAX_AGENT_PEER_PER_AGENT} per 10 min for this agent). Batch updates or try again shortly."
            ));
        }
        entries.push(now);
        self.global.push(now);
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecentGiven {
    item_id: String,
    org: String,
    member: String,
    hosts: Vec<String>,
    at: u64,
}

pub(crate) struct Outbox {
    file: Kept,
    stored: Mutex<StoredOutbox>,
    agent_rate: Mutex<AgentPeerRateLimiter>,
}

impl Outbox {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        if let Some(dir) = data_dir {
            let _ = std::fs::remove_file(dir.join(LEGACY_OUTBOX_FILE));
        }
        let file = Kept::new(data_dir, OUTBOX_FILE);
        Self {
            stored: Mutex::new(file.load()),
            file,
            agent_rate: Mutex::default(),
        }
    }

    pub(crate) fn flush_file(&self) {
        self.file.flush();
    }

    pub(crate) fn enqueue(&self, entry: OutboxEntry) {
        let mut stored = self.stored.locked();
        stored.entries.retain(|existing| existing.id != entry.id);
        stored.entries.push(entry);
        if stored.entries.len() > MAX_OUTBOX_ITEMS {
            let extra = stored.entries.len() - MAX_OUTBOX_ITEMS;
            stored.entries.drain(..extra);
        }
        self.file.save_soon(&*stored);
    }

    pub(crate) fn remove_by_id(&self, id: &str) -> bool {
        let mut stored = self.stored.locked();
        let before = stored.entries.len();
        stored.entries.retain(|entry| entry.id != id);
        let removed = stored.entries.len() != before;
        if removed {
            self.file.save_soon(&*stored);
        }
        removed
    }

    pub(crate) fn prune_expired(&self, now: u64) -> Vec<OutboxEntry> {
        let mut stored = self.stored.locked();
        let mut expired = Vec::new();
        stored.entries.retain(|entry| {
            if now.saturating_sub(entry.created_at) >= OUTBOX_TTL_MS {
                expired.push(entry.clone());
                false
            } else {
                true
            }
        });
        if !expired.is_empty() {
            self.file.save_soon(&*stored);
        }
        expired
    }

    pub(crate) fn record_retry(&self, id: &str, now: u64, error: String) -> Option<(u32, u64)> {
        let mut stored = self.stored.locked();
        let entry = stored.entries.iter_mut().find(|entry| entry.id == id)?;
        entry.attempts = entry.attempts.saturating_add(1);
        entry.next_attempt_at = now.saturating_add(outbox_backoff_ms(entry.attempts));
        entry.last_error = Some(error);
        let result = (entry.attempts, entry.next_attempt_at);
        self.file.save_soon(&*stored);
        Some(result)
    }

    pub(crate) fn drop_matching<F>(&self, mut pred: F) -> Vec<OutboxEntry>
    where
        F: FnMut(&OutboxEntry) -> bool,
    {
        let mut stored = self.stored.locked();
        let mut dropped = Vec::new();
        stored.entries.retain(|entry| {
            if pred(entry) {
                dropped.push(entry.clone());
                false
            } else {
                true
            }
        });
        if !dropped.is_empty() {
            self.file.save_soon(&*stored);
        }
        dropped
    }

    pub(crate) fn note_pending_work(&self, req: PendingWorkRequest) {
        let mut stored = self.stored.locked();
        stored
            .pending_work
            .retain(|existing| existing.request_id != req.request_id);
        stored.pending_work.push(req);
        if stored.pending_work.len() > MAX_PENDING_WORK {
            let extra = stored.pending_work.len() - MAX_PENDING_WORK;
            stored.pending_work.drain(..extra);
        }
        self.file.save_soon(&*stored);
    }

    pub(crate) fn take_pending_work(&self, request_id: &str) -> Option<PendingWorkRequest> {
        let mut stored = self.stored.locked();
        let pos = stored
            .pending_work
            .iter()
            .position(|req| req.request_id == request_id)?;
        let req = stored.pending_work.remove(pos);
        self.file.save_soon(&*stored);
        Some(req)
    }

    pub(crate) fn note_active_work(&self, req: ActiveWorkRequest) {
        let mut stored = self.stored.locked();
        stored
            .active_work
            .retain(|existing| existing.request_id != req.request_id);
        stored.active_work.push(req);
        if stored.active_work.len() > MAX_TRACKED_WORK {
            let extra = stored.active_work.len() - MAX_TRACKED_WORK;
            stored.active_work.drain(..extra);
        }
        self.file.save_soon(&*stored);
    }

    pub(crate) fn find_active_work(&self, request_id: &str) -> Option<ActiveWorkRequest> {
        self.stored
            .locked()
            .active_work
            .iter()
            .find(|req| req.request_id == request_id)
            .cloned()
    }

    pub(crate) fn bind_active_work_task(
        &self,
        request_id: &str,
        project: &str,
        task_id: u64,
    ) -> Option<ActiveWorkRequest> {
        let mut stored = self.stored.locked();
        let found = stored
            .active_work
            .iter_mut()
            .find(|req| req.request_id == request_id)?;
        found.bound_project = Some(project.to_owned());
        found.bound_task_id = Some(task_id);
        let snapshot = found.clone();
        self.file.save_soon(&*stored);
        Some(snapshot)
    }

    pub(crate) fn record_active_work_status(
        &self,
        request_id: &str,
        stage: &str,
    ) -> Option<ActiveWorkRequest> {
        let mut stored = self.stored.locked();
        let found = stored
            .active_work
            .iter_mut()
            .find(|req| req.request_id == request_id)?;
        if found.last_status_sent.as_deref() == Some(stage) {
            return None;
        }
        found.last_status_sent = Some(stage.to_owned());
        let snapshot = found.clone();
        self.file.save_soon(&*stored);
        Some(snapshot)
    }

    pub(crate) fn mark_active_work_done_for_task(
        &self,
        project: &str,
        task_id: u64,
    ) -> Option<ActiveWorkRequest> {
        let mut stored = self.stored.locked();
        let found = stored.active_work.iter_mut().find(|req| {
            req.bound_project.as_deref() == Some(project)
                && req.bound_task_id == Some(task_id)
                && req.last_status_sent.as_deref() != Some("done")
        })?;
        found.last_status_sent = Some("done".to_owned());
        let snapshot = found.clone();
        self.file.save_soon(&*stored);
        Some(snapshot)
    }

    pub(crate) fn note_outbound_work(&self, req: OutboundWorkRequest) {
        let mut stored = self.stored.locked();
        stored
            .outbound_work
            .retain(|existing| existing.request_id != req.request_id);
        stored.outbound_work.push(req);
        if stored.outbound_work.len() > MAX_OUTBOUND_WORK {
            let extra = stored.outbound_work.len() - MAX_OUTBOUND_WORK;
            stored.outbound_work.drain(..extra);
        }
        self.file.save_soon(&*stored);
    }

    pub(crate) fn find_outbound_work(&self, request_id: &str) -> Option<OutboundWorkRequest> {
        self.stored
            .locked()
            .outbound_work
            .iter()
            .find(|req| req.request_id == request_id)
            .cloned()
    }

    pub(crate) fn set_outbound_work_pending(&self, request_id: &str, pending_delivery: bool) {
        let mut stored = self.stored.locked();
        if let Some(found) = stored
            .outbound_work
            .iter_mut()
            .find(|req| req.request_id == request_id)
        {
            if found.pending_delivery != pending_delivery {
                found.pending_delivery = pending_delivery;
                self.file.save_soon(&*stored);
            }
        }
    }

    /// Reuses an existing `request_id` when the caller retries an identical work request that is
    /// still sitting in the local outbox or was recently relayed without direct delivery ack.
    pub(crate) fn find_reusable_pending_work_request(
        &self,
        core: &Core,
        org: &str,
        member: &str,
        fingerprint: u64,
        now: u64,
        window_ms: u64,
    ) -> Option<String> {
        let stored = self.stored.locked();
        for entry in stored.entries.iter().rev() {
            if entry.member != member || !shares::orgs_equal(core, &entry.org, org) {
                continue;
            }
            if let QueuedKind::AgentMessage { message } = &entry.payload {
                if message.kind == sikemux_accounts::peer::PeerAgentMessageKind::WorkRequest {
                    if let Some(work) = message.work.as_ref() {
                        let page_ids: Vec<String> =
                            work.pages.iter().map(|p| p.id.clone()).collect();
                        let queued_fp = work_request_fingerprint(
                            &work.title,
                            &work.details,
                            &work.project_key,
                            &work.files,
                            &page_ids,
                        );
                        if queued_fp == fingerprint {
                            return Some(work.request_id.clone());
                        }
                    }
                }
            }
        }
        stored
            .outbound_work
            .iter()
            .rev()
            .find(|req| {
                req.pending_delivery
                    && req.member == member
                    && shares::orgs_equal(core, &req.org, org)
                    && req.content_fingerprint == Some(fingerprint)
                    && now.saturating_sub(req.created_at) <= window_ms
            })
            .map(|req| req.request_id.clone())
    }

    pub(crate) fn check_agent_rate_limit(&self, agent_id: &str) -> Result<(), String> {
        self.agent_rate
            .locked()
            .check_and_record(agent_id, epoch_ms())
    }

    fn note_recent_given(&self, item_id: String, org: String, member: String, hosts: Vec<String>) {
        let now = epoch_ms();
        let mut stored = self.stored.locked();
        stored
            .recent_given
            .retain(|r| r.item_id != item_id && now.saturating_sub(r.at) < 5 * 60 * 1000);
        stored.recent_given.push(RecentGiven {
            item_id,
            org,
            member,
            hosts,
            at: now,
        });
        self.file.save_soon(&*stored);
    }

    fn take_recent_given(&self, item_id: &str) -> Option<RecentGiven> {
        let mut stored = self.stored.locked();
        let pos = stored
            .recent_given
            .iter()
            .position(|entry| entry.item_id == item_id)?;
        let item = stored.recent_given.remove(pos);
        self.file.save_soon(&*stored);
        Some(item)
    }

    pub(crate) fn queued_count(&self, org: &str, member: &str) -> usize {
        self.stored
            .locked()
            .entries
            .iter()
            .filter(|entry| {
                entry.org == org
                    && entry.member == member
                    && matches!(
                        entry.payload,
                        QueuedKind::ForwardAsk { .. }
                            | QueuedKind::GiveItem { .. }
                            | QueuedKind::AgentMessage { .. }
                    )
            })
            .count()
    }

    #[cfg(test)]
    pub(crate) fn snapshot_for(&self, org: Option<&str>, member: Option<&str>) -> Vec<OutboxEntry> {
        self.stored
            .locked()
            .entries
            .iter()
            .filter(|entry| {
                org.is_none_or(|o| entry.org == o) && member.is_none_or(|m| entry.member == m)
            })
            .cloned()
            .collect()
    }

    fn snapshot_due(
        &self,
        core: &Core,
        org: Option<&str>,
        member: Option<&str>,
        now: u64,
    ) -> Vec<OutboxEntry> {
        let targeted = org.is_some() || member.is_some();
        self.stored
            .locked()
            .entries
            .iter()
            .filter(|entry| {
                org.is_none_or(|o| shares::orgs_equal(core, &entry.org, o))
                    && member.is_none_or(|m| entry.member == m)
                    && (targeted || entry.next_attempt_at <= now)
            })
            .cloned()
            .collect()
    }
}

pub(crate) fn is_pending_trust(reason: &str) -> bool {
    reason.starts_with("Waiting for ")
}

pub(crate) enum SendOutcome {
    Delivered,
    Refused(String),
    Unreachable,
}

pub(crate) enum V2SendOutcome {
    Delivered,
    QueuedPullOnly,
    PendingTrust(String),
    BusyOrRateLimited,
    Refused(String),
    Unreachable,
}

#[derive(Clone, Debug)]
pub(crate) struct A2ATarget {
    pub(crate) org: String,
    pub(crate) local_project_id: Option<String>,
    pub(crate) member: String,
    pub(crate) hosts: Vec<String>,
    pub(crate) server_id: Option<ServerId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum A2ADeliveryMethod {
    Direct,
    QueuedPullOnly,
    DeadDrop,
    PendingTrust,
    Outbox,
}

impl A2ADeliveryMethod {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::QueuedPullOnly => "queued_pull_only",
            Self::DeadDrop => "dead_drop",
            Self::PendingTrust => "pending_trust",
            Self::Outbox => "outbox",
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct A2ASendResult {
    pub(crate) delivery: A2ADeliveryMethod,
    pub(crate) note: Option<String>,
    pub(crate) recipient_online: bool,
}

fn format_pending_trust_note(reason: &str) -> String {
    let trimmed = reason.trim().trim_end_matches('.');
    if trimmed.is_empty() {
        "Waiting for recipient to approve your first-contact pairing prompt (their host is online and showing the prompt; will deliver automatically once approved -- do not resend).".into()
    } else if is_pending_trust(trimmed) {
        format!(
            "{trimmed} (their host is online and showing the pairing prompt; will deliver automatically once approved -- do not resend)."
        )
    } else {
        format!(
            "Waiting for recipient approval: {trimmed} (their host is online and showing the pairing prompt; will deliver automatically once approved -- do not resend)."
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum A2ASendError {
    Retryable(String),
    Permanent(String),
}

impl A2ASendError {
    pub(crate) fn into_message(self) -> String {
        match self {
            Self::Retryable(msg) | Self::Permanent(msg) => msg,
        }
    }
}

impl std::fmt::Display for A2ASendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Retryable(msg) | Self::Permanent(msg) => f.write_str(msg),
        }
    }
}

fn is_unknown_key_refusal(reason: &str) -> bool {
    reason.to_ascii_lowercase().contains("unknown_key")
}

fn is_retryable_peer_refusal(reason: &str) -> bool {
    let lower = reason.to_ascii_lowercase();
    lower.contains("unknown_key")
        || lower.contains("stale_key")
        || lower.contains("clock_skew")
        || lower.contains("key_refresh")
        || lower.contains("device_pending_approval")
}

pub(crate) async fn send_v2_frame_to_host(
    server: &crate::server::registry::ServerContext,
    ticket: &PeerTicketV2,
    host: &str,
    frame: &PeerSay,
) -> V2SendOutcome {
    let Some(endpoint) = server.remote.endpoint() else {
        return V2SendOutcome::Unreachable;
    };
    let Ok(addr) = crate::server::hosts::addr_of_on(&server.remote, host, &[]) else {
        return V2SendOutcome::Unreachable;
    };
    let Ok(Ok(connection)) =
        tokio::time::timeout(SEND_TIMEOUT, endpoint.connect(addr, PEER_ALPN)).await
    else {
        return V2SendOutcome::Unreachable;
    };
    let Ok((mut writer, mut reader)) = connection.open_bi().await else {
        return V2SendOutcome::Unreachable;
    };
    let opening = PeerSay::TicketV2 {
        ticket: ticket.clone(),
    };
    if sikemux_client::join::send(&mut writer, &opening)
        .await
        .is_err()
        || sikemux_client::join::send(&mut writer, frame)
            .await
            .is_err()
    {
        return V2SendOutcome::Unreachable;
    }
    let _ = writer.finish();
    match sikemux_client::join::receive::<PeerHear>(&mut reader, SEND_TIMEOUT).await {
        Ok(PeerHear::AgentMessageAck {
            status: AgentDeliveryStatus::Delivered,
            ..
        })
        | Ok(PeerHear::Ack { ok: true, .. }) => V2SendOutcome::Delivered,
        Ok(PeerHear::AgentMessageAck {
            status: AgentDeliveryStatus::QueuedPullOnly,
            ..
        }) => V2SendOutcome::QueuedPullOnly,
        Ok(PeerHear::AgentMessageAck {
            status: AgentDeliveryStatus::PendingTrust,
            reason,
            ..
        }) => V2SendOutcome::PendingTrust(
            reason.unwrap_or_else(|| "waiting for host owner to approve A2A trust".into()),
        ),
        Ok(PeerHear::AgentMessageAck {
            status: AgentDeliveryStatus::HostBusy | AgentDeliveryStatus::RateLimited,
            ..
        }) => V2SendOutcome::BusyOrRateLimited,
        Ok(PeerHear::AgentMessageAck {
            status:
                AgentDeliveryStatus::CapReached
                | AgentDeliveryStatus::Revoked
                | AgentDeliveryStatus::Rejected,
            reason,
            ..
        }) => V2SendOutcome::Refused(reason.unwrap_or_else(|| "A2A message refused".into())),
        Ok(PeerHear::Ack {
            ok: false, reason, ..
        }) => V2SendOutcome::Refused(reason.unwrap_or_else(|| "refused by peer host".into())),
        Ok(PeerHear::Refused { reason }) => V2SendOutcome::Refused(reason),
        Ok(PeerHear::Gone) => {
            V2SendOutcome::Refused("peer is no longer sharing this project".into())
        }
        Ok(_) => V2SendOutcome::Refused("peer host needs an update for A2A v2 frames".into()),
        Err(_) => V2SendOutcome::Unreachable,
    }
}

/// Sends an A2A message over direct iroh `PEER_ALPN` first using `PeerTicketV2`, falling back
/// automatically to an E2EE 72h dead-drop on `sikemux-ee` when the peer host is offline/busy.
pub(crate) async fn send_a2a_message(
    core: &Arc<Core>,
    target: &A2ATarget,
    message: PeerAgentMessage,
    project_root: Option<&Path>,
    caller_agent_id: Option<&str>,
    enqueue_on_offline: bool,
) -> Result<A2ASendResult, String> {
    send_a2a_message_classified(
        core,
        target,
        message,
        project_root,
        caller_agent_id,
        enqueue_on_offline,
    )
    .await
    .map_err(A2ASendError::into_message)
}

pub(crate) async fn send_a2a_message_classified(
    core: &Arc<Core>,
    target: &A2ATarget,
    message: PeerAgentMessage,
    project_root: Option<&Path>,
    caller_agent_id: Option<&str>,
    enqueue_on_offline: bool,
) -> Result<A2ASendResult, A2ASendError> {
    send_a2a_message_with_classified(
        core,
        target,
        message,
        project_root,
        caller_agent_id,
        enqueue_on_offline,
        |server, ticket, host, frame| async move {
            send_v2_frame_to_host(&server, &ticket, &host, &frame).await
        },
    )
    .await
}

#[cfg(test)]
async fn send_a2a_message_with<F, Fut>(
    core: &Arc<Core>,
    target: &A2ATarget,
    message: PeerAgentMessage,
    project_root: Option<&Path>,
    caller_agent_id: Option<&str>,
    enqueue_on_offline: bool,
    send_direct: F,
) -> Result<A2ASendResult, String>
where
    F: FnMut(Arc<crate::server::registry::ServerContext>, PeerTicketV2, String, PeerSay) -> Fut,
    Fut: std::future::Future<Output = V2SendOutcome>,
{
    send_a2a_message_with_classified_and_backoff(
        core,
        target,
        message,
        project_root,
        caller_agent_id,
        enqueue_on_offline,
        Duration::from_millis(10),
        send_direct,
    )
    .await
    .map_err(A2ASendError::into_message)
}

async fn send_a2a_message_with_classified<F, Fut>(
    core: &Arc<Core>,
    target: &A2ATarget,
    message: PeerAgentMessage,
    project_root: Option<&Path>,
    caller_agent_id: Option<&str>,
    enqueue_on_offline: bool,
    send_direct: F,
) -> Result<A2ASendResult, A2ASendError>
where
    F: FnMut(Arc<crate::server::registry::ServerContext>, PeerTicketV2, String, PeerSay) -> Fut,
    Fut: std::future::Future<Output = V2SendOutcome>,
{
    send_a2a_message_with_classified_and_backoff(
        core,
        target,
        message,
        project_root,
        caller_agent_id,
        enqueue_on_offline,
        UNKNOWN_KEY_RETRY_BACKOFF,
        send_direct,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn send_a2a_message_with_classified_and_backoff<F, Fut>(
    core: &Arc<Core>,
    target: &A2ATarget,
    mut message: PeerAgentMessage,
    project_root: Option<&Path>,
    caller_agent_id: Option<&str>,
    enqueue_on_offline: bool,
    unknown_key_retry_backoff: Duration,
    mut send_direct: F,
) -> Result<A2ASendResult, A2ASendError>
where
    F: FnMut(Arc<crate::server::registry::ServerContext>, PeerTicketV2, String, PeerSay) -> Fut,
    Fut: std::future::Future<Output = V2SendOutcome>,
{
    message.body = crate::server::peer_a2a::scrub_outbound_a2a_body(&message.body, project_root)
        .map_err(A2ASendError::Permanent)?;
    message.body = crate::server::peer_a2a::enforce_a2a_summary_egress(
        core,
        caller_agent_id,
        project_root,
        &target.org,
        &message.body,
    )
    .map_err(A2ASendError::Permanent)?;
    if let Some(work) = message.work.as_mut() {
        if !work.title.trim().is_empty() {
            work.title =
                crate::server::peer_a2a::scrub_outbound_a2a_body(&work.title, project_root)
                    .map_err(A2ASendError::Permanent)?;
            work.title = crate::server::peer_a2a::enforce_a2a_field_summary_egress(
                core,
                caller_agent_id,
                project_root,
                &target.org,
                &work.title,
            )
            .map_err(A2ASendError::Permanent)?;
        }
        if !work.details.trim().is_empty() {
            work.details =
                crate::server::peer_a2a::scrub_outbound_a2a_body(&work.details, project_root)
                    .map_err(A2ASendError::Permanent)?;
            work.details = crate::server::peer_a2a::enforce_a2a_summary_egress(
                core,
                caller_agent_id,
                project_root,
                &target.org,
                &work.details,
            )
            .map_err(A2ASendError::Permanent)?;
        }
        if let Some(note) = work.note.as_deref().filter(|s| !s.trim().is_empty()) {
            let scrubbed = crate::server::peer_a2a::scrub_outbound_a2a_body(note, project_root)
                .map_err(A2ASendError::Permanent)?;
            work.note = Some(
                crate::server::peer_a2a::enforce_a2a_summary_egress(
                    core,
                    caller_agent_id,
                    project_root,
                    &target.org,
                    &scrubbed,
                )
                .map_err(A2ASendError::Permanent)?,
            );
        }
        if !work.pages.is_empty() {
            let project_str = project_root
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            if let Some((policy, excerpts)) =
                crate::server::space::summary_egress::resolve_active_egress_policy(
                    core,
                    caller_agent_id,
                    &project_str,
                    Some(&target.org),
                )
                .map_err(A2ASendError::Permanent)?
            {
                let excerpt_refs: Vec<&str> = excerpts.iter().map(String::as_str).collect();
                for page in &work.pages {
                    crate::server::space::summary_egress::enforce_html_unmodified_strict(
                        &page.html,
                        policy.clone(),
                        vec![format!("page:{}", page.id)],
                        excerpt_refs.clone(),
                        project_root,
                    )
                    .map_err(|reason| {
                        A2ASendError::Permanent(format!(
                            "Outbound A2A work page `{}` blocked by SummaryOnlyEgressGate: {reason}",
                            page.id
                        ))
                    })?;
                }
            }
        }
    }

    let mut hosts: Vec<String> = Vec::new();
    let registry_hosts = peer::hosts_for_member(core, &target.org, &target.member);
    for host in target.hosts.iter().chain(registry_hosts.iter()) {
        let trimmed = host.trim();
        if !trimmed.is_empty() && !hosts.iter().any(|existing| existing == trimmed) {
            hosts.push(trimmed.to_owned());
        }
    }

    let (server, raw_org) = if let Some(target_server_id) = target.server_id.as_ref() {
        let raw_org = if let Some(raw) = sikemux_accounts::RawOrgId::parse(&target.org) {
            raw
        } else if let Some(canonical) = sikemux_accounts::CanonicalOrgId::parse(&target.org) {
            if canonical.server_id() != *target_server_id {
                return Err(A2ASendError::Permanent(format!(
                    "organization '{}' belongs to server '{}', not target server '{}'",
                    target.org,
                    canonical.server_id(),
                    target_server_id
                )));
            }
            canonical.raw_org_id()
        } else {
            return Err(A2ASendError::Permanent(format!(
                "invalid organization id '{}' for A2A send",
                target.org
            )));
        };
        match core.servers().get(target_server_id) {
            Some(server) => (server, raw_org),
            None => {
                if enqueue_on_offline {
                    core.peer().outbox.enqueue(OutboxEntry::new(
                        message.message_id.clone(),
                        target.org.clone(),
                        target.member.clone(),
                        hosts,
                        epoch_ms(),
                        QueuedKind::AgentMessage {
                            message: Box::new(message),
                        },
                    ));
                    return Ok(A2ASendResult {
                        delivery: A2ADeliveryMethod::Outbox,
                        note: Some(
                            "Accounts server is currently unreachable; queued in local outbox for automatic retry."
                                .into(),
                        ),
                        recipient_online: peer::is_member_online(core, &target.org, &target.member),
                    });
                }
                return Err(A2ASendError::Retryable(
                    "no connected server owns the local organization for this A2A send".into(),
                ));
            }
        }
    } else if let Some((server, raw)) = core.servers().for_org_str(&target.org) {
        (server, raw)
    } else {
        if enqueue_on_offline {
            core.peer().outbox.enqueue(OutboxEntry::new(
                message.message_id.clone(),
                target.org.clone(),
                target.member.clone(),
                hosts,
                epoch_ms(),
                QueuedKind::AgentMessage {
                    message: Box::new(message),
                },
            ));
            return Ok(A2ASendResult {
                delivery: A2ADeliveryMethod::Outbox,
                note: Some(
                    "Accounts server is currently unreachable; queued in local outbox for automatic retry."
                        .into(),
                ),
                recipient_online: peer::is_member_online(core, &target.org, &target.member),
            });
        }
        return Err(A2ASendError::Retryable(
            "no connected server owns the local organization for this A2A send".into(),
        ));
    };

    if hosts.is_empty() {
        if enqueue_on_offline {
            core.peer().outbox.enqueue(OutboxEntry::new(
                message.message_id.clone(),
                target.org.clone(),
                target.member.clone(),
                hosts,
                epoch_ms(),
                QueuedKind::AgentMessage {
                    message: Box::new(message),
                },
            ));
            return Ok(A2ASendResult {
                delivery: A2ADeliveryMethod::Outbox,
                note: Some(
                    "Peer has no connected host yet; queued in local outbox for automatic retry."
                        .into(),
                ),
                recipient_online: false,
            });
        }
        return Err(A2ASendError::Retryable(
            "peer has no connected host registered for this project".into(),
        ));
    }

    const MAX_DEAD_DROP_FANOUT_HOSTS: usize = 8;

    let mut minted_tickets: Vec<(String, PeerTicketV2)> = Vec::new();
    let mut last_refused: Option<String> = None;
    let mut last_retryable_err: Option<String> = None;
    let mut last_permanent_ticket_err: Option<String> = None;
    let mut had_transient_host = false;
    let mut retried_unknown_key = false;

    let project_id = target
        .local_project_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned);

    for host in &hosts {
        let ticket_req = PeerTicketV2Request {
            from_org: raw_org.as_str().to_owned(),
            to_org: Some(raw_org.as_str().to_owned()),
            to: host.clone(),
            project_scope: Some(message.project.scope_key().to_owned()),
            project_id: project_id.clone(),
            caps: vec![CAP_A2A.to_owned()],
            ttl_secs: Some(300),
        };
        let ticket = match a2a::ticket_v2_on_classified(core, &server, &ticket_req).await {
            Ok(ticket) => ticket,
            Err(A2AHttpError::Retryable(err)) => {
                last_retryable_err = Some(err);
                continue;
            }
            Err(A2AHttpError::Permanent(err)) => {
                last_permanent_ticket_err = Some(err);
                continue;
            }
        };
        message.from_org = ticket.from_org.clone();
        message.from_member = ticket.member.clone();
        if message.from_member_name.is_empty() {
            message.from_member_name = ticket.member_name.clone();
        }
        if minted_tickets.len() < MAX_DEAD_DROP_FANOUT_HOSTS {
            minted_tickets.push((host.clone(), ticket.clone()));
        }
        let frame = PeerSay::AgentMessage {
            id: 1,
            message: Box::new(message.clone()),
        };
        let mut outcome =
            send_direct(server.clone(), ticket.clone(), host.clone(), frame.clone()).await;
        if let V2SendOutcome::Refused(ref reason) = outcome {
            if !retried_unknown_key && is_unknown_key_refusal(reason) {
                retried_unknown_key = true;
                if !unknown_key_retry_backoff.is_zero() {
                    tokio::time::sleep(unknown_key_retry_backoff).await;
                }
                outcome = send_direct(server.clone(), ticket, host.clone(), frame).await;
            }
        }
        match outcome {
            V2SendOutcome::Delivered => {
                let _ = core.peer().outbox.remove_by_id(&message.message_id);
                return Ok(A2ASendResult {
                    delivery: A2ADeliveryMethod::Direct,
                    note: None,
                    recipient_online: true,
                });
            }
            V2SendOutcome::QueuedPullOnly => {
                let _ = core.peer().outbox.remove_by_id(&message.message_id);
                return Ok(A2ASendResult {
                    delivery: A2ADeliveryMethod::QueuedPullOnly,
                    note: Some(
                        "Delivered to peer's online host; queued locally for their @Chief's next turn (pull-only mode)."
                            .into(),
                    ),
                    recipient_online: true,
                });
            }
            V2SendOutcome::PendingTrust(reason) => {
                if enqueue_on_offline {
                    core.peer().outbox.enqueue(OutboxEntry::new(
                        message.message_id.clone(),
                        target.org.clone(),
                        target.member.clone(),
                        hosts.clone(),
                        epoch_ms(),
                        QueuedKind::AgentMessage {
                            message: Box::new(message),
                        },
                    ));
                }
                return Ok(A2ASendResult {
                    delivery: A2ADeliveryMethod::PendingTrust,
                    note: Some(format_pending_trust_note(&reason)),
                    recipient_online: true,
                });
            }
            V2SendOutcome::Refused(reason) => {
                last_refused = Some(reason);
            }
            V2SendOutcome::BusyOrRateLimited => {
                had_transient_host = true;
                last_retryable_err = Some("peer host is busy or rate-limited".into());
            }
            V2SendOutcome::Unreachable => {
                had_transient_host = true;
            }
        }
    }

    // Never mask an explicit refusal from a reachable host behind another host being offline.
    if let Some(reason) = last_refused {
        if is_unknown_key_refusal(&reason) {
            if enqueue_on_offline {
                core.peer().outbox.enqueue(OutboxEntry::new(
                    message.message_id.clone(),
                    target.org.clone(),
                    target.member.clone(),
                    hosts,
                    epoch_ms(),
                    QueuedKind::AgentMessage {
                        message: Box::new(message),
                    },
                ));
                return Ok(A2ASendResult {
                    delivery: A2ADeliveryMethod::Outbox,
                    note: Some(
                        "Peer host has not refreshed the server signing key yet (unknown_key); queued in local outbox for automatic retry."
                            .into(),
                    ),
                    recipient_online: true,
                });
            }
            return Err(A2ASendError::Retryable(reason));
        }
        return Err(if is_retryable_peer_refusal(&reason) {
            A2ASendError::Retryable(reason)
        } else {
            A2ASendError::Permanent(reason)
        });
    }

    // All peer hosts unreachable or busy (zero refusals) -> seal E2EE 72h dead-drops for each
    // standing host (capped at MAX_DEAD_DROP_FANOUT_HOSTS); receiver deduplicates via dedup_key.
    let mut last_conflict_err: Option<String> = None;
    if !minted_tickets.is_empty() {
        if let Some(host_key) = server.remote.host_key() {
            let ttl_secs = u64::try_from(MAX_DEAD_DROP_TTL_SECS).unwrap_or(72 * 3600);
            let mut queued_any = false;
            for (fallback_host, fallback_ticket) in minted_tickets {
                match sikemux_remote::server::dead_drop::seal_dead_drop(
                    &host_key,
                    &fallback_host,
                    &fallback_ticket,
                    &message,
                    epoch_ms(),
                    ttl_secs,
                ) {
                    Ok(envelope) => {
                        let post_req = DeadDropPostRequest {
                            envelope,
                            ticket: Some(fallback_ticket),
                            from_org: Some(raw_org.as_str().to_owned()),
                            to_org: Some(raw_org.as_str().to_owned()),
                            project_scope: Some(message.project.scope_key().to_owned()),
                            project_id: project_id.clone(),
                        };
                        match a2a::post_dead_drop_on_classified(Some(core), &server, &post_req)
                            .await
                        {
                            Ok(DeadDropPostOutcome::Queued(_)) => {
                                queued_any = true;
                            }
                            Ok(DeadDropPostOutcome::Conflict(reason)) => {
                                last_conflict_err = Some(reason);
                            }
                            Ok(DeadDropPostOutcome::QuotaExceeded(reason))
                            | Ok(DeadDropPostOutcome::Unsupported(reason))
                            | Err(A2AHttpError::Retryable(reason)) => {
                                last_retryable_err = Some(reason);
                            }
                            Err(A2AHttpError::Permanent(reason)) => {
                                if had_transient_host {
                                    // Direct P2P was merely offline; retain for retry when peer returns.
                                    last_retryable_err = Some(reason);
                                } else {
                                    last_conflict_err = Some(reason);
                                }
                            }
                        }
                    }
                    Err(err) => {
                        last_retryable_err = Some(err);
                    }
                }
            }
            if queued_any {
                let _ = core.peer().outbox.remove_by_id(&message.message_id);
                let recipient_online = peer::is_member_online(core, &target.org, &target.member);
                let note = if recipient_online {
                    "Direct P2P did not complete; delivered via encrypted relay to recipient's online host (notifies their Sikemux immediately, or holds for first-contact pairing approval -- do not resend)."
                } else {
                    "Recipient has no online host right now; queued in encrypted relay (72h dead-drop) for delivery when they come online."
                };
                return Ok(A2ASendResult {
                    delivery: A2ADeliveryMethod::DeadDrop,
                    note: Some(note.into()),
                    recipient_online,
                });
            }
            if let Some(reason) = last_conflict_err {
                return Err(A2ASendError::Permanent(reason));
            }
        }
    }

    if enqueue_on_offline {
        let recipient_online = peer::is_member_online(core, &target.org, &target.member);
        core.peer().outbox.enqueue(OutboxEntry::new(
            message.message_id.clone(),
            target.org.clone(),
            target.member.clone(),
            hosts,
            epoch_ms(),
            QueuedKind::AgentMessage {
                message: Box::new(message),
            },
        ));
        let note = if recipient_online {
            "Could not reach recipient's host or relay right now; queued in local outbox for automatic retry."
        } else {
            "Recipient has no online host right now; queued in local outbox for delivery when they come online."
        };
        return Ok(A2ASendResult {
            delivery: A2ADeliveryMethod::Outbox,
            note: Some(note.into()),
            recipient_online,
        });
    }

    if had_transient_host {
        return Err(A2ASendError::Retryable(last_retryable_err.unwrap_or_else(
            || "peer host and dead-drop relay are unreachable".into(),
        )));
    }
    if let Some(reason) = last_retryable_err {
        return Err(A2ASendError::Retryable(reason));
    }
    if let Some(reason) = last_permanent_ticket_err {
        return Err(A2ASendError::Permanent(reason));
    }
    Err(A2ASendError::Retryable(
        "peer host and dead-drop relay are unreachable".into(),
    ))
}

pub(crate) async fn send_frame_to_host(
    core: &Core,
    org: &str,
    host: &str,
    frame: &PeerSay,
) -> SendOutcome {
    let Some((server, _)) = core.servers().for_org_str(org) else {
        return SendOutcome::Unreachable;
    };
    let Some(endpoint) = server.remote.endpoint() else {
        return SendOutcome::Unreachable;
    };
    let Ok(addr) = crate::server::hosts::addr_of_on(&server.remote, host, &[]) else {
        return SendOutcome::Unreachable;
    };
    let request = PeerTicketRequest {
        org: org.to_owned(),
        host: host.to_owned(),
    };
    let Ok(ticket) = registry::ticket(core, &request).await else {
        return SendOutcome::Unreachable;
    };
    let Ok(Ok(connection)) =
        tokio::time::timeout(SEND_TIMEOUT, endpoint.connect(addr, PEER_ALPN)).await
    else {
        return SendOutcome::Unreachable;
    };
    let Ok((mut writer, mut reader)) = connection.open_bi().await else {
        return SendOutcome::Unreachable;
    };
    let opening = PeerSay::Ticket { ticket };
    if sikemux_client::join::send(&mut writer, &opening)
        .await
        .is_err()
        || sikemux_client::join::send(&mut writer, frame)
            .await
            .is_err()
    {
        return SendOutcome::Unreachable;
    }
    let _ = writer.finish();
    match sikemux_client::join::receive::<PeerHear>(&mut reader, SEND_TIMEOUT).await {
        Ok(PeerHear::Ack { ok: true, .. }) => SendOutcome::Delivered,
        Ok(PeerHear::Ack {
            ok: false, reason, ..
        }) => SendOutcome::Refused(reason.unwrap_or_else(|| "refused by teammate's host".into())),
        Ok(PeerHear::AgentMessageAck {
            status: AgentDeliveryStatus::Delivered | AgentDeliveryStatus::QueuedPullOnly,
            ..
        }) => SendOutcome::Delivered,
        Ok(PeerHear::AgentMessageAck {
            status: AgentDeliveryStatus::PendingTrust,
            reason,
            ..
        }) => SendOutcome::Refused(match reason {
            Some(r) if is_pending_trust(&r) => r,
            Some(r) => format!("Waiting for {r}"),
            None => "Waiting for teammate A2A trust approval".into(),
        }),
        Ok(PeerHear::AgentMessageAck {
            status: AgentDeliveryStatus::HostBusy | AgentDeliveryStatus::RateLimited,
            ..
        }) => SendOutcome::Unreachable,
        Ok(PeerHear::AgentMessageAck {
            status:
                AgentDeliveryStatus::CapReached
                | AgentDeliveryStatus::Revoked
                | AgentDeliveryStatus::Rejected,
            reason,
            ..
        }) => SendOutcome::Refused(reason.unwrap_or_else(|| "A2A message refused".into())),
        Ok(PeerHear::Refused { reason }) => SendOutcome::Refused(reason),
        Ok(PeerHear::Gone) => SendOutcome::Refused("teammate is no longer sharing this org".into()),
        Ok(_) => {
            SendOutcome::Refused("teammate's host needs an update to receive sent items".into())
        }
        Err(_) => SendOutcome::Unreachable,
    }
}

pub(crate) async fn try_deliver_to_member(
    core: &Core,
    org: &str,
    member: &str,
    fallback_hosts: &[String],
    frame: &PeerSay,
) -> SendOutcome {
    let mut hosts = peer::hosts_for_member(core, org, member);
    for host in fallback_hosts {
        if !hosts.contains(host) {
            hosts.push(host.clone());
        }
    }
    if hosts.is_empty() {
        return SendOutcome::Unreachable;
    }
    let mut last_refused = None;
    for host in hosts {
        match send_frame_to_host(core, org, &host, frame).await {
            SendOutcome::Delivered => return SendOutcome::Delivered,
            SendOutcome::Refused(reason) => last_refused = Some(reason),
            SendOutcome::Unreachable => {}
        }
    }
    match last_refused {
        Some(reason) => SendOutcome::Refused(reason),
        None => SendOutcome::Unreachable,
    }
}

pub(crate) fn drop_outbox_for_revoked_member(core: &Core, org: Option<&str>, member: &str) {
    let dropped = core.peer().outbox.drop_matching(|entry| {
        entry.member == member
            && org.is_none_or(|wanted| shares::orgs_equal(core, &entry.org, wanted))
    });
    for entry in dropped {
        if let QueuedKind::ForwardAsk { ask } = &entry.payload {
            let _ = person_calls::reclaim_forwarded(core, &ask.forward_id);
        }
    }
}

/// Attempts to flush queued outbox items for `(org, member)` (or all due items when `None`).
pub(crate) async fn flush_outbox(core: &Arc<Core>, org: Option<&str>, member: Option<&str>) {
    let now = epoch_ms();
    for expired in core.peer().outbox.prune_expired(now) {
        eprintln!(
            "sikemux core: expired outbound outbox item {} after 72h TTL",
            expired.id
        );
        if let QueuedKind::ForwardAsk { ask } = &expired.payload {
            let _ = person_calls::reclaim_forwarded(core, &ask.forward_id);
        }
    }
    let entries = core.peer().outbox.snapshot_due(core, org, member, now);
    if entries.is_empty() {
        return;
    }
    for (seq, entry) in (2u64..).zip(entries) {
        if core
            .harness()
            .mailbox
            .asks
            .teammates
            .is_revoked(Some(&entry.org), &entry.member)
        {
            core.peer().outbox.remove_by_id(&entry.id);
            if let QueuedKind::ForwardAsk { ask } = &entry.payload {
                let _ = person_calls::reclaim_forwarded(core, &ask.forward_id);
            }
            continue;
        }
        let frame = match &entry.payload {
            QueuedKind::ForwardAsk { ask } => PeerSay::ForwardAsk {
                id: seq,
                ask: ask.clone(),
            },
            QueuedKind::CancelForwardedAsk { forward_id } => PeerSay::CancelForwardedAsk {
                id: seq,
                forward_id: forward_id.clone(),
            },
            QueuedKind::GiveItem { item } => PeerSay::GiveItem {
                id: seq,
                item: item.clone(),
            },
            QueuedKind::CancelGivenItem { item_id } => PeerSay::CancelGivenItem {
                id: seq,
                item_id: item_id.clone(),
            },
            QueuedKind::AgentMessage { message } => {
                let mut msg = (**message).clone();
                if let Some(work) = msg.work.as_mut() {
                    if work.sender_host.as_deref().is_none_or(str::is_empty) {
                        if let Some(host_id) = core
                            .servers()
                            .for_org_str(&entry.org)
                            .and_then(|(server, _)| server.remote.core_id())
                        {
                            work.sender_host = Some(host_id);
                        }
                    }
                }
                let local_project_id = match &msg.project {
                    sikemux_accounts::peer::ProjectBinding::ProjectUid(uid)
                        if uuid::Uuid::parse_str(uid.trim()).is_ok() =>
                    {
                        Some(uid.trim().to_owned())
                    }
                    _ => None,
                };
                let target = A2ATarget {
                    org: entry.org.clone(),
                    local_project_id,
                    member: entry.member.clone(),
                    hosts: entry.hosts.clone(),
                    server_id: None,
                };
                match send_a2a_message_classified(core, &target, msg, None, None, false).await {
                    Ok(res) if res.delivery != A2ADeliveryMethod::PendingTrust => {
                        core.peer().outbox.remove_by_id(&entry.id);
                    }
                    Ok(res) => {
                        let note = res
                            .note
                            .unwrap_or_else(|| "waiting for teammate trust approval".into());
                        let _ = core.peer().outbox.record_retry(&entry.id, epoch_ms(), note);
                    }
                    Err(A2ASendError::Retryable(reason)) => {
                        let _ = core
                            .peer()
                            .outbox
                            .record_retry(&entry.id, epoch_ms(), reason);
                    }
                    Err(A2ASendError::Permanent(reason)) => {
                        eprintln!(
                            "sikemux core: dropped outbound A2A outbox message {} (permanent error): {reason}",
                            message.message_id
                        );
                        core.peer().outbox.remove_by_id(&entry.id);
                    }
                }
                continue;
            }
        };
        match try_deliver_to_member(core, &entry.org, &entry.member, &entry.hosts, &frame).await {
            SendOutcome::Delivered => {
                core.peer().outbox.remove_by_id(&entry.id);
                if let QueuedKind::ForwardAsk { ask } = &entry.payload {
                    if let Some(teammate) = peer::member_teammate(core, &entry.org, &entry.member) {
                        let _ = person_calls::mark_forwarded(
                            core,
                            &ask.forward_id,
                            CallForwarded {
                                to: teammate,
                                org: entry.org.clone(),
                                note: ask.note.clone(),
                                at: entry.created_at,
                                queued: false,
                            },
                        );
                    }
                }
                if let QueuedKind::GiveItem { item } = &entry.payload {
                    let hosts = peer::hosts_for_member(core, &entry.org, &entry.member);
                    core.peer().outbox.note_recent_given(
                        item.item_id.clone(),
                        entry.org.clone(),
                        entry.member.clone(),
                        hosts,
                    );
                }
            }
            SendOutcome::Refused(reason) => {
                if is_pending_trust(&reason) || is_retryable_peer_refusal(&reason) {
                    let _ = core
                        .peer()
                        .outbox
                        .record_retry(&entry.id, epoch_ms(), reason);
                } else {
                    core.peer().outbox.remove_by_id(&entry.id);
                    if let QueuedKind::ForwardAsk { ask } = &entry.payload {
                        let _ = person_calls::reclaim_forwarded(core, &ask.forward_id);
                    }
                }
            }
            SendOutcome::Unreachable => {
                let _ = core.peer().outbox.record_retry(
                    &entry.id,
                    epoch_ms(),
                    "teammate host unreachable".into(),
                );
            }
        }
    }
}

pub(crate) fn clean_note(note: Option<String>) -> Option<String> {
    let trimmed = note?.trim().to_owned();
    if trimmed.is_empty() || may_hold_secret(&trimmed) {
        return None;
    }
    let clipped: String = trimmed.chars().take(MAX_NOTE_CHARS).collect();
    Some(clipped)
}

pub(crate) fn project_key_and_name(core: &Core, folder: &str) -> (String, String) {
    let path = Path::new(folder);
    let key = shares::share_keys(core, path)
        .into_iter()
        .next()
        .unwrap_or_default();
    let name = core
        .workspaces()
        .projects()
        .into_iter()
        .find(|p| p.path == path)
        .map(|p| p.name)
        .or_else(|| path.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_default();
    (key, name)
}

pub(crate) fn first_name(name: &str) -> &str {
    name.split_whitespace()
        .next()
        .filter(|part| !part.is_empty())
        .unwrap_or(name)
}

// ---------- Client Call RPCs ----------

/// Lists org teammates available in the unified "Send to teammate" dropdown.
pub(crate) fn send_targets(core: &Core, params: SendTargetsParams) -> Vec<SendTeammateTarget> {
    let mut by_key: BTreeMap<(String, String), SendTeammateTarget> = BTreeMap::new();
    let online = peer::online_members(core);
    let registry_online = peer::registry_online_members(core);

    let folders: Vec<String> = match params.project.as_deref().filter(|p| !p.trim().is_empty()) {
        Some(project) => {
            let resolved = core
                .workspaces()
                .projects()
                .into_iter()
                .find(|p| p.id == project || p.path.to_string_lossy() == project)
                .map(|p| p.path.to_string_lossy().into_owned())
                .unwrap_or_else(|| project.to_owned());
            vec![resolved]
        }
        None => core
            .workspaces()
            .projects()
            .into_iter()
            .map(|p| p.path.to_string_lossy().into_owned())
            .collect(),
    };

    for folder in folders {
        for info in peer::teammates_of(core, &folder) {
            let is_online = info.status == TeammateStatus::Online
                || info.org_online
                || online.contains(&(info.org_id.clone(), info.person.member.clone()));
            let connected = info.status != TeammateStatus::NotSharing
                || info.has_host
                || !peer::hosts_for_member(core, &info.org_id, &info.person.member).is_empty();
            let queued_count = core
                .peer()
                .outbox
                .queued_count(&info.org_id, &info.person.member);
            by_key
                .entry((info.org_id.clone(), info.person.member.clone()))
                .and_modify(|existing| {
                    existing.online |= is_online;
                    existing.connected |= connected;
                })
                .or_insert(SendTeammateTarget {
                    person: info.person,
                    org: info.org_id,
                    org_name: info.org_name,
                    online: is_online,
                    connected,
                    queued_count,
                });
        }
    }

    // Also include active org members from registry even if no specific project matched.
    for (org, org_name, person, has_host) in peer::registry_teammates(core) {
        let member_key = (org.clone(), person.member.clone());
        let is_online =
            online.contains(&member_key) || (has_host && registry_online.contains(&member_key));
        let queued_count = core.peer().outbox.queued_count(&org, &person.member);
        by_key
            .entry(member_key)
            .and_modify(|existing| {
                existing.online |= is_online;
                existing.connected |= has_host;
            })
            .or_insert(SendTeammateTarget {
                person,
                org,
                org_name,
                online: is_online,
                connected: has_host,
                queued_count,
            });
    }

    let mut targets: Vec<SendTeammateTarget> = by_key.into_values().collect();
    sikemux_base::sort::by(&mut targets, |a, b| {
        b.online
            .cmp(&a.online)
            .then_with(|| b.connected.cmp(&a.connected))
            .then_with(|| {
                a.person
                    .name
                    .to_lowercase()
                    .cmp(&b.person.name.to_lowercase())
            })
    });
    targets
}

pub(crate) fn require_connected_teammate(
    core: &Core,
    org: &str,
    member: &str,
) -> CoreResult<(Teammate, Vec<String>)> {
    if shares::hidden(core, org) || !shares::active(core, org) {
        return Err("This org's Team plan is not active".into());
    }
    if core
        .harness()
        .mailbox
        .asks
        .teammates
        .is_revoked(Some(org), member)
    {
        return Err("Sending to that teammate is revoked on this host".into());
    }
    let teammate = peer::member_teammate(core, org, member)
        .ok_or_else(|| CoreError::from("That teammate is not in your org"))?;
    let hosts = peer::hosts_for_member(core, org, member);
    if hosts.is_empty() {
        return Err(format!("{} has no connected host yet", teammate.name).into());
    }
    Ok((teammate, hosts))
}

fn collect_ask_pages(core: &Core, call: &PersonCall) -> Vec<ForwardedPageBlob> {
    let Some(data_dir) = core.config().data_dir.clone() else {
        return Vec::new();
    };
    let pages_dir = data_dir.join(crate::pages::FOLDER);
    let mut out = Vec::new();
    for page in call.pages().take(MAX_ASK_PAGES) {
        let Ok(raw) = crate::pages::read_html(&pages_dir, &page.id) else {
            continue;
        };
        let Ok(inlined) = crate::pages::for_share(&pages_dir, &page.id, &raw, MAX_ARTIFACT_BYTES)
        else {
            continue;
        };
        let closed = crate::pages::network_closed(&crate::pages::prepare(&inlined), &[]);
        out.push(ForwardedPageBlob {
            id: page.id.clone(),
            title: page.title.clone(),
            html: closed,
        });
    }
    out
}

fn collect_ask_pictures(call: &PersonCall) -> Vec<ForwardedPictureBlob> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let paths = call
        .options
        .iter()
        .filter_map(|o| o.picture.as_deref())
        .chain(call.evidence.iter().filter_map(|e| e.picture.as_deref()));
    for path_str in paths {
        if !seen.insert(path_str.to_owned()) {
            continue;
        }
        let path = Path::new(path_str);
        let Ok(meta) = std::fs::metadata(path) else {
            continue;
        };
        if meta.len() > MAX_ASK_PICTURE_BYTES as u64 {
            continue;
        }
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "picture.png".to_owned());
        out.push(ForwardedPictureBlob {
            name,
            bytes_b64: base64::engine::general_purpose::STANDARD.encode(bytes),
        });
    }
    out
}

/// Forwards an open ask to a connected teammate over direct E2EE peer QUIC.
pub(crate) async fn forward_ask(
    core: &Arc<Core>,
    access_peer: &AccessPeer,
    params: ForwardAskParams,
) -> CoreResult<SendDeliveryResult> {
    let call = person_calls::check_forwardable(core, access_peer, &params.id)?;
    forward_ask_call(core, call, params.org, params.member, params.note, None).await
}

/// Forwards an already-opened ask directly to a connected teammate (used by targeted agent `ask(to: ...)`).
pub(crate) async fn forward_ask_for_agent(
    core: &Arc<Core>,
    call: PersonCall,
    org: String,
    member: String,
    note: Option<String>,
    caller_agent_id: Option<&str>,
) -> CoreResult<SendDeliveryResult> {
    forward_ask_call(core, call, org, member, note, caller_agent_id).await
}

async fn forward_ask_call(
    core: &Arc<Core>,
    call: PersonCall,
    org: String,
    member: String,
    note: Option<String>,
    caller_agent_id: Option<&str>,
) -> CoreResult<SendDeliveryResult> {
    let (teammate, hosts) = require_connected_teammate(core, &org, &member)?;
    let sender_host = core
        .servers()
        .for_org_str(&org)
        .and_then(|(server, _)| server.remote.core_id())
        .ok_or_else(|| CoreError::from("This host's peer identity is not ready yet"))?;
    let note = clean_note(note);
    let (project_key, project_name) = project_key_and_name(core, &call.project);

    let (pages, pictures) = {
        let core_clone = core.clone();
        let call_clone = call.clone();
        blocking(move || {
            Ok((
                collect_ask_pages(&core_clone, &call_clone),
                collect_ask_pictures(&call_clone),
            ))
        })
        .await?
    };

    if let Some((policy, excerpts)) =
        crate::server::space::summary_egress::resolve_active_egress_policy(
            core,
            caller_agent_id,
            &call.project,
            Some(&org),
        )
        .map_err(CoreError::from)?
    {
        if !pictures.is_empty() {
            return Err(CoreError::from(
                "Teammate ask blocked by SummaryOnlyEgressGate: binary image attachments cannot be verified as summary-only.",
            ));
        }
        let project_root = (!call.project.is_empty()).then_some(Path::new(&call.project));
        let excerpt_refs: Vec<&str> = excerpts.iter().map(String::as_str).collect();
        for page in &pages {
            crate::server::space::summary_egress::enforce_html_unmodified_strict(
                &page.html,
                policy.clone(),
                vec![format!("page:{}", page.id)],
                excerpt_refs.clone(),
                project_root,
            )
            .map_err(|reason| {
                CoreError::from(format!(
                    "Teammate ask page `{}` blocked by SummaryOnlyEgressGate: {reason}",
                    page.id
                ))
            })?;
        }
    }

    let mut sanitized = call.clone();
    sanitized.tab = None;
    sanitized.forwarded = None;
    sanitized.returned_by = None;
    sanitized.snoozed_until = None;
    sanitized.shown_in.clear();
    sanitized.opened.clear();

    let payload = ForwardedAskPayload {
        forward_id: call.id.clone(),
        sender_host,
        project_key,
        project_name,
        call: sanitized,
        note: note.clone(),
        pages,
        pictures,
    };
    let now = epoch_ms();
    person_calls::mark_forwarded(
        core,
        &call.id,
        CallForwarded {
            to: teammate.clone(),
            org: org.clone(),
            note: note.clone(),
            at: now,
            queued: true,
        },
    )?;

    let frame = PeerSay::ForwardAsk {
        id: 1,
        ask: Box::new(payload.clone()),
    };
    match try_deliver_to_member(core, &org, &member, &hosts, &frame).await {
        SendOutcome::Delivered => {
            let _ = person_calls::mark_forwarded(
                core,
                &call.id,
                CallForwarded {
                    to: teammate.clone(),
                    org,
                    note,
                    at: now,
                    queued: false,
                },
            );
            Ok(SendDeliveryResult {
                delivered: true,
                queued: false,
                teammate_name: teammate.name,
                item_id: Some(call.id),
            })
        }
        SendOutcome::Unreachable => {
            core.peer().outbox.enqueue(OutboxEntry::new(
                format!("ask:{}", call.id),
                org,
                member,
                hosts,
                now,
                QueuedKind::ForwardAsk {
                    ask: Box::new(payload),
                },
            ));
            Ok(SendDeliveryResult {
                delivered: false,
                queued: true,
                teammate_name: teammate.name,
                item_id: Some(call.id),
            })
        }
        SendOutcome::Refused(reason) if is_pending_trust(&reason) => {
            core.peer().outbox.enqueue(OutboxEntry::new(
                format!("ask:{}", call.id),
                org,
                member,
                hosts,
                now,
                QueuedKind::ForwardAsk {
                    ask: Box::new(payload),
                },
            ));
            Ok(SendDeliveryResult {
                delivered: false,
                queued: true,
                teammate_name: teammate.name,
                item_id: Some(call.id),
            })
        }
        SendOutcome::Refused(reason) => {
            let _ = person_calls::reclaim_forwarded(core, &call.id);
            Err(reason.into())
        }
    }
}

/// Reclaims a forwarded ask back to the sender's Story Deck (powers "Answer myself" and 3s Undo).
pub(crate) async fn reclaim_ask(
    core: &Arc<Core>,
    access_peer: &AccessPeer,
    params: ReclaimAskParams,
) -> CoreResult<()> {
    person_calls::check_reclaim_client(access_peer)?;
    core.peer()
        .outbox
        .remove_by_id(&format!("ask:{}", params.id));
    let Some((org, member)) = person_calls::reclaim_forwarded(core, &params.id)? else {
        return Ok(());
    };
    cancel_forwarded_ask_async(core, org, member, params.id);
    Ok(())
}

/// Receiver sends a forwarded ask back to the sender's Story Deck.
pub(crate) async fn send_back_ask(
    core: &Arc<Core>,
    access_peer: &AccessPeer,
    params: SendBackAskParams,
) -> CoreResult<()> {
    let (org, host, forward_id) = person_calls::forwarded_source(core, access_peer, &params.id)?;
    let action = ForwardedAskAction::SendBack {
        note: clean_note(params.note),
    };
    let frame = PeerSay::ForwardedAskReply {
        id: 1,
        reply: ForwardedAskReplyPayload { forward_id, action },
    };
    match send_frame_to_host(core, &org, &host, &frame).await {
        SendOutcome::Delivered => {
            person_calls::settle_sent_back(core, &params.id);
            Ok(())
        }
        SendOutcome::Refused(reason) => Err(reason.into()),
        SendOutcome::Unreachable => {
            Err("Could not reach the sender's host right now. Try again shortly.".into())
        }
    }
}

/// Sends a standalone copy of an artifact directly to a teammate over E2EE peer QUIC.
pub(crate) async fn send_artifact(
    core: &Arc<Core>,
    access_peer: &AccessPeer,
    params: SendArtifactParams,
) -> CoreResult<SendDeliveryResult> {
    person_calls::check_reclaim_client(access_peer)?;
    send_artifact_inner(core, params, None, None).await
}

/// Sends a standalone copy of an artifact for a trusted, rate-limited agent.
pub(crate) async fn send_artifact_for_agent(
    core: &Arc<Core>,
    params: SendArtifactParams,
    caller_agent_id: Option<&str>,
    caller_project: Option<&Path>,
) -> CoreResult<SendDeliveryResult> {
    send_artifact_inner(core, params, caller_agent_id, caller_project).await
}

async fn send_artifact_inner(
    core: &Arc<Core>,
    params: SendArtifactParams,
    caller_agent_id: Option<&str>,
    caller_project: Option<&Path>,
) -> CoreResult<SendDeliveryResult> {
    if !crate::pages::is_page_id(&params.page_id) {
        return Err("that is not a valid artifact id".into());
    }
    let (teammate, hosts) = require_connected_teammate(core, &params.org, &params.member)?;
    let data_dir = core
        .config()
        .data_dir
        .clone()
        .ok_or_else(|| CoreError::from("this core keeps no pages"))?;
    let pages_dir = data_dir.join(crate::pages::FOLDER);
    let index = core.harness().page_index.clone();
    let page_id = params.page_id.clone();
    let (mut title, project_folder, html, kind) = blocking(move || {
        let raw = crate::pages::read_html(&pages_dir, &page_id)
            .map_err(|_| CoreError::from("that artifact is gone"))?;
        let inlined = crate::pages::for_share(&pages_dir, &page_id, &raw, MAX_ARTIFACT_BYTES)
            .map_err(CoreError::from)?;
        let closed = crate::pages::network_closed(&crate::pages::prepare(&inlined), &[]);
        let title = index
            .title_of(&page_id)
            .or_else(|| crate::pages::title(&pages_dir, &page_id))
            .unwrap_or_else(|| "Artifact".to_owned());
        let project_folder = index
            .shown_by(&page_id)
            .map(|(_, folder)| folder)
            .unwrap_or_default();
        // A teammate's chat passed on to someone else stays a chat.
        let kind = match index.sender_of(&page_id).map(|sender| sender.kind) {
            Some(ReceivedKind::Chat) => GiveItemKind::Chat,
            _ => GiveItemKind::Artifact,
        };
        Ok((title, project_folder, closed, kind))
    })
    .await?;

    let mut note = clean_note(params.note);
    let effective_project = if !project_folder.is_empty() {
        project_folder.as_str()
    } else {
        caller_project.and_then(|p| p.to_str()).unwrap_or_default()
    };
    let project_root = (!effective_project.is_empty()).then_some(Path::new(effective_project));
    if let Some((policy, excerpts)) =
        crate::server::space::summary_egress::resolve_active_egress_policy(
            core,
            caller_agent_id,
            effective_project,
            Some(&params.org),
        )
        .map_err(CoreError::from)?
    {
        let excerpt_refs: Vec<&str> = excerpts.iter().map(String::as_str).collect();
        crate::server::space::summary_egress::enforce_html_unmodified_strict(
            &html,
            policy,
            vec![format!("page:{}", params.page_id)],
            excerpt_refs,
            project_root,
        )
        .map_err(|reason| {
            CoreError::from(format!(
                "Teammate artifact `{}` blocked by SummaryOnlyEgressGate: {reason}",
                params.page_id
            ))
        })?;
        title = crate::server::peer_a2a::enforce_a2a_field_summary_egress(
            core,
            caller_agent_id,
            project_root,
            &params.org,
            &title,
        )
        .map_err(CoreError::from)?;
        if let Some(n) = note.as_deref() {
            note = Some(
                crate::server::peer_a2a::enforce_a2a_summary_egress(
                    core,
                    caller_agent_id,
                    project_root,
                    &params.org,
                    n,
                )
                .map_err(CoreError::from)?,
            );
        }
    }

    let (project_key, project_name) = if project_folder.is_empty() {
        (String::new(), String::new())
    } else {
        project_key_and_name(core, &project_folder)
    };
    let item_id = uuid::Uuid::new_v4().simple().to_string();
    let payload = GiveItemPayload {
        item_id: item_id.clone(),
        project_key,
        project_name,
        kind,
        title,
        note,
        html,
        image_b64: None,
        image_name: None,
    };
    deliver_given_item(core, params.org, params.member, teammate, hosts, payload).await
}

/// Sends a self-contained HTML snapshot (such as a deck) to a teammate as an Artifact.
pub(crate) async fn send_html(
    core: &Arc<Core>,
    access_peer: &AccessPeer,
    params: SendHtmlParams,
) -> CoreResult<SendDeliveryResult> {
    person_calls::check_reclaim_client(access_peer)?;
    if params.html.is_empty() {
        return Err("nothing to send".into());
    }
    if params.html.len() > MAX_ARTIFACT_BYTES {
        return Err("that snapshot is larger than 12 MB".into());
    }
    let (teammate, hosts) = require_connected_teammate(core, &params.org, &params.member)?;
    let raw = params.html;
    let html = blocking(move || {
        let closed = crate::pages::network_closed(&crate::pages::prepare(&raw), &[]);
        if closed.len() > MAX_ARTIFACT_BYTES {
            return Err(CoreError::from("that snapshot is larger than 12 MB"));
        }
        Ok(closed)
    })
    .await?;
    let title: String = params
        .title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(120)
        .collect();
    let title = if title.is_empty() {
        "Deck".to_owned()
    } else {
        title
    };
    let (project_key, project_name) = params
        .project
        .as_deref()
        .filter(|p| !p.trim().is_empty())
        .map(|p| project_key_and_name(core, p))
        .unwrap_or_default();
    let payload = GiveItemPayload {
        item_id: uuid::Uuid::new_v4().simple().to_string(),
        project_key,
        project_name,
        kind: GiveItemKind::Artifact,
        title,
        note: clean_note(params.note),
        html,
        image_b64: None,
        image_name: None,
    };
    deliver_given_item(core, params.org, params.member, teammate, hosts, payload).await
}

/// Sends a secret-scrubbed read-only copy of a chat to a teammate over E2EE peer QUIC.
pub(crate) async fn send_chat(
    core: &Arc<Core>,
    access_peer: &AccessPeer,
    params: SendChatParams,
) -> CoreResult<SendDeliveryResult> {
    person_calls::check_reclaim_client(access_peer)?;
    let (teammate, hosts) = require_connected_teammate(core, &params.org, &params.member)?;
    let bundle = snapshot_chat(core, &params.agent_id)?;
    let (project_key, _) = project_key_and_name(core, &bundle.project_folder);
    let html = render_chat_snapshot_html(&bundle);
    let item_id = uuid::Uuid::new_v4().simple().to_string();
    let payload = GiveItemPayload {
        item_id,
        project_key,
        project_name: bundle.project_name,
        kind: GiveItemKind::Chat,
        title: bundle.title,
        note: clean_note(params.note),
        html,
        image_b64: None,
        image_name: None,
    };
    deliver_given_item(core, params.org, params.member, teammate, hosts, payload).await
}

/// Sends a screenshot directly to a teammate over E2EE peer QUIC.
pub(crate) async fn send_screenshot(
    core: &Arc<Core>,
    access_peer: &AccessPeer,
    params: SendScreenshotParams,
) -> CoreResult<SendDeliveryResult> {
    person_calls::check_reclaim_client(access_peer)?;
    let (teammate, hosts) = require_connected_teammate(core, &params.org, &params.member)?;
    let bytes = match (params.path.as_deref(), params.base64.as_deref()) {
        (Some(path), _) => {
            let path = PathBuf::from(path);
            blocking(move || {
                let meta = std::fs::metadata(&path)
                    .map_err(|e| CoreError::from(format!("could not read screenshot: {e}")))?;
                if meta.len() > MAX_SCREENSHOT_BYTES as u64 {
                    return Err("screenshot is larger than 10 MB".into());
                }
                std::fs::read(&path)
                    .map_err(|e| CoreError::from(format!("could not read screenshot: {e}")))
            })
            .await?
        }
        (None, Some(b64)) => {
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(b64.trim())
                .map_err(|_| CoreError::from("screenshot image data is invalid"))?;
            if decoded.len() > MAX_SCREENSHOT_BYTES {
                return Err("screenshot is larger than 10 MB".into());
            }
            decoded
        }
        (None, None) => return Err("screenshot requires a file path or image data".into()),
    };
    let name = safe_filename(&params.name, "screenshot.png");
    let image_b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    let (project_key, project_name) = params
        .project
        .as_deref()
        .filter(|p| !p.trim().is_empty())
        .map(|p| project_key_and_name(core, p))
        .unwrap_or_default();
    let item_id = uuid::Uuid::new_v4().simple().to_string();
    let payload = GiveItemPayload {
        item_id,
        project_key,
        project_name,
        kind: GiveItemKind::Screenshot,
        title: name.clone(),
        note: clean_note(params.note),
        html: String::new(),
        image_b64: Some(image_b64),
        image_name: Some(name),
    };
    deliver_given_item(core, params.org, params.member, teammate, hosts, payload).await
}

async fn deliver_given_item(
    core: &Arc<Core>,
    org: String,
    member: String,
    teammate: Teammate,
    hosts: Vec<String>,
    payload: GiveItemPayload,
) -> CoreResult<SendDeliveryResult> {
    let item_id = payload.item_id.clone();
    let frame = PeerSay::GiveItem {
        id: 1,
        item: Box::new(payload.clone()),
    };
    match try_deliver_to_member(core, &org, &member, &hosts, &frame).await {
        SendOutcome::Delivered => {
            core.peer()
                .outbox
                .note_recent_given(item_id.clone(), org, member, hosts);
            Ok(SendDeliveryResult {
                delivered: true,
                queued: false,
                teammate_name: teammate.name,
                item_id: Some(item_id),
            })
        }
        SendOutcome::Unreachable => {
            core.peer().outbox.enqueue(OutboxEntry::new(
                format!("give:{item_id}"),
                org,
                member,
                hosts,
                epoch_ms(),
                QueuedKind::GiveItem {
                    item: Box::new(payload),
                },
            ));
            Ok(SendDeliveryResult {
                delivered: false,
                queued: true,
                teammate_name: teammate.name,
                item_id: Some(item_id),
            })
        }
        SendOutcome::Refused(reason) if is_pending_trust(&reason) => {
            core.peer().outbox.enqueue(OutboxEntry::new(
                format!("give:{item_id}"),
                org,
                member,
                hosts,
                epoch_ms(),
                QueuedKind::GiveItem {
                    item: Box::new(payload),
                },
            ));
            Ok(SendDeliveryResult {
                delivered: false,
                queued: true,
                teammate_name: teammate.name,
                item_id: Some(item_id),
            })
        }
        SendOutcome::Refused(reason) => Err(reason.into()),
    }
}

/// Cancels a just-sent Artifact, Chat, or Screenshot (3s Undo toast).
pub(crate) async fn cancel_send(
    core: &Arc<Core>,
    access_peer: &AccessPeer,
    params: CancelSendParams,
) -> CoreResult<bool> {
    person_calls::check_reclaim_client(access_peer)?;
    if core
        .peer()
        .outbox
        .remove_by_id(&format!("give:{}", params.item_id))
    {
        return Ok(true);
    }
    let Some(recent) = core.peer().outbox.take_recent_given(&params.item_id) else {
        return Ok(false);
    };
    let frame = PeerSay::CancelGivenItem {
        id: 1,
        item_id: recent.item_id.clone(),
    };
    match try_deliver_to_member(core, &recent.org, &recent.member, &recent.hosts, &frame).await {
        SendOutcome::Delivered => Ok(true),
        SendOutcome::Unreachable => {
            core.peer().outbox.enqueue(OutboxEntry::new(
                format!("cancel-give:{}", recent.item_id),
                recent.org,
                recent.member,
                recent.hosts,
                epoch_ms(),
                QueuedKind::CancelGivenItem {
                    item_id: recent.item_id,
                },
            ));
            Ok(true)
        }
        SendOutcome::Refused(_) => Ok(false),
    }
}

// ---------- RepoAbove hooks ----------

pub(crate) fn reply_forwarded_ask(
    core: &Arc<Core>,
    org: String,
    host: String,
    forward_id: String,
    action: ForwardedAskAction,
) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + '_>> {
    Box::pin(async move {
        let frame = PeerSay::ForwardedAskReply {
            id: 1,
            reply: ForwardedAskReplyPayload { forward_id, action },
        };
        match send_frame_to_host(core, &org, &host, &frame).await {
            SendOutcome::Delivered => Ok(()),
            SendOutcome::Refused(reason) => Err(reason),
            SendOutcome::Unreachable => Err(
                "Could not reach the sender's host. Your answer was not delivered; try again or press Send back.".into(),
            ),
        }
    })
}

pub(crate) fn cancel_forwarded_ask_async(
    core: &Arc<Core>,
    org: String,
    member: String,
    forward_id: String,
) {
    let core = core.clone();
    sikemux_base::runtime::spawn_task(async move {
        let hosts = peer::hosts_for_member(&core, &org, &member);
        let frame = PeerSay::CancelForwardedAsk {
            id: 1,
            forward_id: forward_id.clone(),
        };
        if matches!(
            try_deliver_to_member(&core, &org, &member, &hosts, &frame).await,
            SendOutcome::Unreachable
        ) {
            core.peer().outbox.enqueue(OutboxEntry::new(
                format!("cancel-ask:{forward_id}"),
                org,
                member,
                hosts,
                epoch_ms(),
                QueuedKind::CancelForwardedAsk { forward_id },
            ));
        }
    });
}

// ---------- Server-side peer frame handlers ----------

pub(crate) fn sender_teammate(core: &Core, ticket: &PeerTicket) -> Teammate {
    let picture =
        peer::member_teammate(core, &ticket.org, &ticket.member).and_then(|tm| tm.picture);
    Teammate {
        member: ticket.member.clone(),
        name: ticket.member_name.clone(),
        picture,
        you: false,
    }
}

pub(crate) fn sender_teammate_v2(core: &Core, ticket: &PeerTicketV2) -> Teammate {
    let picture =
        peer::member_teammate(core, &ticket.to_org, &ticket.member).and_then(|tm| tm.picture);
    Teammate {
        member: ticket.member.clone(),
        name: ticket.member_name.clone(),
        picture,
        you: false,
    }
}

pub(crate) fn receiver_project_folder(core: &Core, org: &str, project_key: &str) -> Option<String> {
    if !project_key.is_empty() {
        if let Some(folder) = peer::local_folder_for_key(core, org, project_key) {
            return Some(folder);
        }
    }
    None
}

pub(crate) async fn handle_forward_ask(
    core: &Arc<Core>,
    ticket: &PeerTicket,
    from: &str,
    id: u64,
    ask: ForwardedAskPayload,
) -> PeerHear {
    if ask.sender_host != from {
        return PeerHear::Ack {
            id,
            ok: false,
            reason: Some("sender host does not match peer ticket".into()),
        };
    }
    let sender = sender_teammate(core, ticket);
    let local_folder = receiver_project_folder(core, &ticket.org, &ask.project_key);
    let trust_project = local_folder.clone().unwrap_or_else(|| {
        core.workspaces()
            .projects()
            .first()
            .map(|p| p.path.to_string_lossy().into_owned())
            .unwrap_or_default()
    });
    let asker = Asker {
        org: ticket.org.clone(),
        member: ticket.member.clone(),
        name: ticket.member_name.clone(),
        picture: sender.picture.clone(),
        agent: ask.call.asker.name.clone(),
        agent_cli: Some(ask.call.asker.cli.clone()),
    };
    if let Err(reason) =
        teammate_asks::check_peer_send_trust(core, &asker, &trust_project, &ask.call.whole_text())
    {
        return PeerHear::Ack {
            id,
            ok: false,
            reason: Some(reason),
        };
    }

    // Store attached artifact pages locally (linked to the call; no public /p/ link).
    let mut call = ask.call;
    call.project = local_folder.unwrap_or_else(|| {
        if !ask.project_name.is_empty() {
            ask.project_name.clone()
        } else {
            trust_project.clone()
        }
    });
    call.from_person = Some(sender);
    call.from_note = clean_note(ask.note);
    call.tab = None;
    call.forwarded = None;
    call.returned_by = None;

    if let Some(data_dir) = core.config().data_dir.clone() {
        let pages_dir = data_dir.join(crate::pages::FOLDER);
        let index = core.harness().page_index.clone();
        let project_for_page = call.project.clone();
        let pages_to_save = ask.pages;
        let pictures_to_save = ask.pictures;
        let pic_dir = data_dir.join(FORWARDED_PICTURES_DIR);
        let saved_pics = blocking(move || {
            for blob in pages_to_save {
                if !crate::pages::is_page_id(&blob.id) || blob.html.len() > MAX_ARTIFACT_BYTES {
                    continue;
                }
                if crate::pages::write_compressed_html(&pages_dir, &blob.id, &blob.html).is_ok() {
                    let _ = index.add(&page_index::Shown {
                        id: blob.id,
                        title: blob.title,
                        project: project_for_page.clone(),
                        agent: String::new(),
                        name: String::new(),
                        ask: None,
                    });
                }
            }
            let mut pic_map: BTreeMap<String, String> = BTreeMap::new();
            if !pictures_to_save.is_empty() {
                let _ = sikemux_process::files::private_folder(&pic_dir);
                for blob in pictures_to_save {
                    let Ok(bytes) =
                        base64::engine::general_purpose::STANDARD.decode(&blob.bytes_b64)
                    else {
                        continue;
                    };
                    if bytes.len() > MAX_ASK_PICTURE_BYTES {
                        continue;
                    }
                    let safe = safe_filename(&blob.name, "picture.png");
                    let raw_id = uuid::Uuid::new_v4().simple().to_string();
                    let short = raw_id.get(..8).unwrap_or(&raw_id);
                    let unique = format!("{short}-{safe}");
                    let dest = pic_dir.join(unique);
                    if std::fs::write(&dest, bytes).is_ok() {
                        pic_map.insert(blob.name, dest.to_string_lossy().into_owned());
                    }
                }
            }
            Ok(pic_map)
        })
        .await
        .unwrap_or_default();

        if !saved_pics.is_empty() {
            for opt in &mut call.options {
                if let Some(orig) = opt.picture.as_deref() {
                    let name = Path::new(orig)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    opt.picture = saved_pics.get(&name).cloned();
                }
            }
            for ev in &mut call.evidence {
                if let Some(orig) = ev.picture.as_deref() {
                    let name = Path::new(orig)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    ev.picture = saved_pics.get(&name).cloned();
                }
            }
        }
    }

    let page_ids: Vec<String> = call.pages().map(|p| p.id.clone()).collect();
    let call_id = person_calls::raise_forwarded(
        core,
        ticket.org.clone(),
        ticket.member.clone(),
        from.to_owned(),
        ask.forward_id,
        call,
    );
    if !page_ids.is_empty() {
        core.harness().page_index.link_calls(&page_ids, &call_id);
        core.changed(What::Read(Topic::Pages));
    }

    PeerHear::Ack {
        id,
        ok: true,
        reason: None,
    }
}

pub(crate) fn handle_cancel_forwarded_ask(
    core: &Core,
    ticket: &PeerTicket,
    id: u64,
    forward_id: String,
) -> PeerHear {
    let _ = person_calls::close_forwarded(core, &ticket.org, &ticket.member, &forward_id);
    PeerHear::Ack {
        id,
        ok: true,
        reason: None,
    }
}

pub(crate) async fn handle_forwarded_ask_reply(
    core: &Arc<Core>,
    ticket: &PeerTicket,
    id: u64,
    reply: ForwardedAskReplyPayload,
) -> PeerHear {
    let sender = sender_teammate(core, ticket);
    match reply.action {
        ForwardedAskAction::Answer {
            option,
            options,
            note,
            words,
        } => {
            match person_calls::answer_from_teammate(
                core,
                &ticket.org,
                &ticket.member,
                &ticket.member_name,
                &reply.forward_id,
                option,
                options,
                note,
                words,
            )
            .await
            {
                Ok(()) => {
                    core.peer()
                        .outbox
                        .remove_by_id(&format!("ask:{}", reply.forward_id));
                    PeerHear::Ack {
                        id,
                        ok: true,
                        reason: None,
                    }
                }
                Err(error) => PeerHear::Ack {
                    id,
                    ok: false,
                    reason: Some(error.message),
                },
            }
        }
        ForwardedAskAction::SendBack { .. } => {
            match person_calls::mark_returned(core, &reply.forward_id, &ticket.org, sender) {
                Ok(true) => {
                    core.peer()
                        .outbox
                        .remove_by_id(&format!("ask:{}", reply.forward_id));
                    PeerHear::Ack {
                        id,
                        ok: true,
                        reason: None,
                    }
                }
                Ok(false) => PeerHear::Ack {
                    id,
                    ok: false,
                    reason: Some("that ask is no longer open".into()),
                },
                Err(error) => PeerHear::Ack {
                    id,
                    ok: false,
                    reason: Some(error.message),
                },
            }
        }
    }
}

pub(crate) async fn handle_give_item(
    core: &Arc<Core>,
    ticket: &PeerTicket,
    id: u64,
    item: GiveItemPayload,
) -> PeerHear {
    if !crate::pages::is_page_id(&item.item_id) || item.html.len() > MAX_ARTIFACT_BYTES {
        return PeerHear::Ack {
            id,
            ok: false,
            reason: Some("invalid item payload".into()),
        };
    }
    let sender = sender_teammate(core, ticket);
    let local_folder = receiver_project_folder(core, &ticket.org, &item.project_key);
    let trust_project = local_folder.clone().unwrap_or_else(|| {
        core.workspaces()
            .projects()
            .first()
            .map(|p| p.path.to_string_lossy().into_owned())
            .unwrap_or_default()
    });
    let asker = Asker {
        org: ticket.org.clone(),
        member: ticket.member.clone(),
        name: ticket.member_name.clone(),
        picture: sender.picture.clone(),
        agent: first_name(&ticket.member_name).to_owned(),
        agent_cli: None,
    };
    if let Err(reason) =
        teammate_asks::check_peer_send_trust(core, &asker, &trust_project, &item.title)
    {
        return PeerHear::Ack {
            id,
            ok: false,
            reason: Some(reason),
        };
    }
    let Some(data_dir) = core.config().data_dir.clone() else {
        return PeerHear::Ack {
            id,
            ok: false,
            reason: Some("this host keeps no pages store".into()),
        };
    };

    let received_kind = match item.kind {
        GiveItemKind::Artifact => ReceivedKind::Artifact,
        GiveItemKind::Chat => ReceivedKind::Chat,
        GiveItemKind::Screenshot => ReceivedKind::Screenshot,
    };
    let pages_dir = data_dir.join(crate::pages::FOLDER);
    let images_dir = data_dir.join(RECEIVED_IMAGES_DIR);
    let index = core.harness().page_index.clone();
    let item_id = item.item_id.clone();
    let title = item.title.clone();
    let html = item.html;
    let image_b64 = item.image_b64;
    let image_name = item.image_name;
    let note = clean_note(item.note);
    let project_name = (!item.project_name.is_empty()).then_some(item.project_name);
    let call_project = local_folder.clone().unwrap_or_else(|| {
        project_name
            .clone()
            .unwrap_or_else(|| trust_project.clone())
    });
    let stored_project = local_folder.unwrap_or_default();
    let org = ticket.org.clone();
    let share_sender = sender.clone();
    let share_item_id = item_id.clone();
    let share_title = title.clone();
    let share_note = note.clone();

    let saved = blocking(move || {
        let mut image_path = None;
        let mut rendered_html = html;
        if let Some(b64) = image_b64 {
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(&b64)
                .map_err(|_| CoreError::from("invalid screenshot data"))?;
            if decoded.len() > MAX_SCREENSHOT_BYTES {
                return Err("screenshot is too large".into());
            }
            let _ = sikemux_process::files::private_folder(&images_dir);
            let safe = safe_filename(
                image_name.as_deref().unwrap_or("screenshot.png"),
                "screenshot.png",
            );
            let dest = images_dir.join(format!("{item_id}-{safe}"));
            std::fs::write(&dest, decoded)
                .map_err(|e| CoreError::from(format!("could not save screenshot: {e}")))?;
            image_path = Some(dest.to_string_lossy().into_owned());
            if received_kind == ReceivedKind::Screenshot {
                rendered_html = render_screenshot_html(&safe, image_mime(&safe), &b64);
            }
        } else if received_kind == ReceivedKind::Screenshot {
            return Err("screenshot payload is missing image data".into());
        }
        crate::pages::write_compressed_html(&pages_dir, &item_id, &rendered_html)
            .map_err(|e| CoreError::from(format!("could not write received page: {e}")))?;
        let page_sender = PageSender {
            person: sender.clone(),
            org: Some(org),
            note,
            kind: received_kind,
            received_at: epoch_ms(),
            baton_id: None,
            image_path,
            project_name,
            unread: true,
        };
        index
            .add_received(
                &page_index::Shown {
                    id: item_id,
                    title,
                    project: stored_project,
                    agent: format!("teammate:{}", sender.member),
                    name: sender.name,
                    ask: None,
                },
                &page_sender,
            )
            .map_err(CoreError::from)?;
        Ok(())
    })
    .await;

    match saved {
        Ok(()) => {
            let (kind_noun, fallback_title) = match received_kind {
                ReceivedKind::Artifact => ("an artifact", "Shared artifact"),
                ReceivedKind::Chat => ("a chat", "Shared chat"),
                ReceivedKind::Screenshot => ("a screenshot", "Shared screenshot"),
            };
            let display_title = if share_title.trim().is_empty() {
                fallback_title.to_owned()
            } else {
                share_title
            };
            let question = format!("{} shared {kind_noun}", share_sender.name);
            person_calls::raise_teammate_share(
                core,
                person_calls::TeammateShare {
                    project: call_project,
                    item_id: share_item_id,
                    title: display_title,
                    question,
                    from_person: share_sender,
                    from_note: share_note,
                    work: None,
                },
            );
            core.changed(What::Read(Topic::Pages));
            PeerHear::Ack {
                id,
                ok: true,
                reason: None,
            }
        }
        Err(error) => PeerHear::Ack {
            id,
            ok: false,
            reason: Some(error.message),
        },
    }
}

pub(crate) async fn handle_cancel_given_item(
    core: &Arc<Core>,
    ticket: &PeerTicket,
    id: u64,
    item_id: String,
) -> PeerHear {
    let Some(data_dir) = core.config().data_dir.clone() else {
        return PeerHear::Ack {
            id,
            ok: false,
            reason: None,
        };
    };
    let pages_dir = data_dir.join(crate::pages::FOLDER);
    let index = core.harness().page_index.clone();
    let member = ticket.member.clone();
    let cancel_item_id = item_id.clone();
    let removed = blocking(move || {
        let Some(sender) = index.sender_of(&item_id) else {
            return Ok(false);
        };
        if sender.person.member != member {
            return Ok(false);
        }
        if let Ok(Some(removed_sender)) = index.remove_received(&item_id) {
            crate::pages::remove_page_files(&pages_dir, &item_id);
            if let Some(image_path) = removed_sender.image_path {
                let _ = std::fs::remove_file(image_path);
            }
            return Ok(true);
        }
        Ok(false)
    })
    .await
    .unwrap_or(false);

    if removed {
        person_calls::settle_teammate_share(core, &cancel_item_id, CallResult::Withdrawn);
        core.changed(What::Read(Topic::Pages));
    }
    PeerHear::Ack {
        id,
        ok: true,
        reason: None,
    }
}

// ---------- Chat snapshots ----------

/// What a teammate is shown of a chat, with secrets and email addresses taken out.
struct ChatSnapshot {
    project_folder: String,
    project_name: String,
    title: String,
    agent_name: String,
    model: Option<String>,
    exchanges: Vec<(String, String)>,
}

fn snapshot_chat(core: &Core, agent_id: &str) -> CoreResult<ChatSnapshot> {
    let agent = core.workspaces().agent_or_gone(agent_id)?;
    let project = core.workspaces().project_info(&agent.project).or_else(|| {
        (core.workspaces().projects().into_iter())
            .find(|project| agent.cwd.starts_with(&project.path))
    });
    let (folder, name) = match project {
        Some(project) => (project.path, Some(project.name)),
        None => {
            let name = agent.cwd.file_name();
            let name = name.map(|name| name.to_string_lossy().into_owned());
            (agent.cwd.clone(), name)
        }
    };
    let (exchanges, model) = handoff::said_with_model(core, &agent);
    let title = scrub_one_line(&agent.title, 120)
        .or_else(|| scrub_one_line(&exchanges.first()?.asked, 120))
        .unwrap_or_else(|| "Shared chat".to_owned());
    Ok(ChatSnapshot {
        project_folder: folder.to_string_lossy().into_owned(),
        project_name: name.unwrap_or_else(|| "Workspace".to_owned()),
        title,
        agent_name: (agent.name.clone())
            .or_else(|| core.names().name(&agent.id))
            .unwrap_or_else(|| agent.provider.clone()),
        model: model.or(agent.model),
        exchanges: (exchanges.iter())
            .map(|exchange| {
                let asked = scrub_text(&exchange.asked, 2_400).unwrap_or_default();
                let answered = scrub_text(&exchange.answered, 4_800).unwrap_or_default();
                (asked, answered)
            })
            .filter(|(asked, answered)| !asked.is_empty() || !answered.is_empty())
            .collect(),
    })
}

fn looks_like_email(token: &str) -> bool {
    let trimmed = token.trim_matches(|ch: char| {
        !ch.is_ascii_alphanumeric() && !matches!(ch, '@' | '.' | '_' | '-' | '+')
    });
    let Some((local, domain)) = trimmed.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !local.contains('@')
        && !domain.contains('@')
}

fn scrub_text(input: &str, max_chars: usize) -> Option<String> {
    let mut cleaned_lines = Vec::new();
    for line in input.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if may_hold_secret(trimmed) {
            continue;
        }
        let redacted_words: Vec<&str> = trimmed
            .split_whitespace()
            .map(|word| {
                if looks_like_email(word) {
                    "[redacted]"
                } else {
                    word
                }
            })
            .collect();
        let rebuilt = redacted_words.join(" ");
        if !rebuilt.is_empty() && !may_hold_secret(&rebuilt) {
            cleaned_lines.push(rebuilt);
        }
    }
    if cleaned_lines.is_empty() {
        return None;
    }
    let joined = cleaned_lines.join("\n");
    let clipped: String = joined.chars().take(max_chars).collect();
    if clipped.len() < joined.len() {
        Some(format!("{}...", clipped.trim_end()))
    } else {
        Some(clipped)
    }
}

fn scrub_one_line(input: &str, max_chars: usize) -> Option<String> {
    let single = input.split_whitespace().collect::<Vec<_>>().join(" ");
    scrub_text(&single, max_chars)
}

// ---------- Standalone HTML renderers ----------

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn render_chat_snapshot_html(bundle: &ChatSnapshot) -> String {
    let mut blocks = String::new();
    for (asked, answered) in &bundle.exchanges {
        if !asked.is_empty() {
            blocks.push_str(
                "<div class=\"msg user\"><div class=\"who\">Prompt</div><div class=\"body\">",
            );
            blocks.push_str(&escape_html(asked).replace('\n', "<br>"));
            blocks.push_str("</div></div>");
        }
        if !answered.is_empty() {
            blocks.push_str(&format!(
                "<div class=\"msg agent\"><div class=\"who\">@{}</div><div class=\"body\">",
                escape_html(&bundle.agent_name)
            ));
            blocks.push_str(&escape_html(answered).replace('\n', "<br>"));
            blocks.push_str("</div></div>");
        }
    }
    if blocks.is_empty() {
        blocks.push_str(&format!(
            "<div class=\"msg agent\"><div class=\"who\">@{}</div><div class=\"body\">Nothing has been said in this chat yet.</div></div>",
            escape_html(&bundle.agent_name)
        ));
    }
    let meta = match &bundle.model {
        Some(model) => format!(
            "{} · @{} · {}",
            bundle.project_name, bundle.agent_name, model
        ),
        None => format!("{} · @{}", bundle.project_name, bundle.agent_name),
    };
    let raw = format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>{title}</title>
<style>
:root {{ color-scheme: dark; }}
body {{ margin: 0; padding: 24px 28px 40px; background: #0b0b0d; color: #e7e5ef; font: 14px/1.6 -apple-system, BlinkMacSystemFont, "SF Pro Text", sans-serif; }}
.wrap {{ max-width: 720px; margin: 0 auto; }}
.head {{ border-bottom: 1px solid #1e1e21; padding-bottom: 14px; margin-bottom: 20px; }}
.head h1 {{ margin: 0 0 4px; font-size: 18px; font-weight: 600; }}
.meta {{ color: #8f8d9a; font-size: 12.5px; }}
.msg {{ margin-bottom: 16px; padding: 12px 14px; border-radius: 10px; border: 1px solid #1e1e21; }}
.msg.user {{ background: #171719; }}
.msg.agent {{ background: #131316; }}
.who {{ font-size: 11px; text-transform: uppercase; letter-spacing: .12em; color: #8f8d9a; margin-bottom: 6px; font-weight: 600; }}
.body {{ white-space: pre-wrap; word-break: break-word; color: #e7e5ef; }}
</style>
</head>
<body>
<div class="wrap">
  <div class="head">
    <h1>{title}</h1>
    <div class="meta">{meta}</div>
  </div>
  {blocks}
</div>
</body>
</html>"#,
        title = escape_html(&bundle.title),
        meta = escape_html(&meta),
    );
    crate::pages::network_closed(&crate::pages::prepare(&raw), &[])
}

fn render_screenshot_html(name: &str, mime: &str, b64: &str) -> String {
    let raw = format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>{title}</title>
<style>
:root {{ color-scheme: dark; }}
body {{ margin: 0; padding: 24px; background: #060607; color: #e7e5ef; display: flex; flex-direction: column; align-items: center; justify-content: center; min-height: 100vh; box-sizing: border-box; font-family: -apple-system, BlinkMacSystemFont, sans-serif; }}
img {{ max-width: 100%; max-height: 85vh; border-radius: 8px; border: 1px solid #1e1e21; }}
</style>
</head>
<body>
<img src="data:{mime};base64,{b64}" alt="{title}">
</body>
</html>"#,
        title = escape_html(name),
    );
    crate::pages::network_closed(&crate::pages::prepare(&raw), &[])
}

fn safe_filename(raw: &str, fallback: &str) -> String {
    let base = Path::new(raw)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(fallback);
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .take(96)
        .collect();
    if cleaned.is_empty() || cleaned.starts_with('.') {
        fallback.to_owned()
    } else {
        cleaned
    }
}

fn image_mime(name: &str) -> &'static str {
    match Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        _ => "image/png",
    }
}

#[cfg(test)]
#[path = "peer_send_tests.rs"]
mod tests;
