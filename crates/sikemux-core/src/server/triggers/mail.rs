//! Native zero-LLM Mail Trigger Daemon (`TriggerWhen::Mail`).
//!
//! Shares ONE deterministic Rust filter, anti-autoresponder, and persistent two-level dedupe core
//! across two lightweight local backends:
//! - Gmail REST API `users.history.list` delta sync (60-120s poll, 2 quota units/call).
//! - Pure-Rust IMAP IDLE push over already-linked `tokio-rustls` (re-IDLE every 15m, clean
//!   reconnect across laptop sleep and network drops).
//!
//! Quiet inboxes burn 0 LLM tokens and 0 browser tabs until a genuine matching human email arrives.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::chat::{FiredRequest, RequestHeader};

use crate::server::chat::reset::when;
use crate::server::hosts::lease::{PollerLeaseClaim, LEASE_RENEW_INTERVAL_MS, LEASE_TTL_MS};
use crate::server::kept::Kept;
use crate::server::mail::auth::{
    force_refresh_gmail_token, is_gmail_unauthorized, resolve_account, resolve_auth,
    sanitize_alias, MailAccount, MailBackend, MailSpaceScope, ResolvedAuth,
};
use crate::server::mail::gmail::{self, HistoryError};
use crate::server::mail::imap::{IdleEvent, ImapAuth, ImapSession};
use crate::server::mail::mime::{
    extract_email_address, normalize_message_id, parse_raw_message, ParsedHeaders,
};
use crate::server::mail::outlook;
use crate::server::mail::sanitize::{wrap_untrusted_mail, EnvelopeMeta};
use crate::server::parts::Parts;
use crate::server::Core;

use super::cloud::{poller_host_capabilities, poller_scope_id};
use super::dispatch::{fire, on_board, on_work};
use super::{Firing, Trigger, MAX_HELD_REQUESTS};

const STATE_FILE: &str = "mail-trigger-state.json";
const DEFAULT_POLL_SECS: u64 = 90;
const MIN_POLL_SECS: u64 = 60;
const MAX_POLL_SECS: u64 = 300;
const IMAP_IDLE_REFRESH: Duration = Duration::from_secs(15 * 60);
const MAX_SEEN_KEYS: usize = 10_000;
/// Bounded maximum number of recent mail dedupe keys exported into Tier-1 E2EE sync.
pub(crate) const MAX_SYNC_MAIL_SEEN_KEYS: usize = 500;
const MAX_BACKOFF_SECS: u64 = 60;
const INITIAL_BACKOFF_SECS: u64 = 2;

const AUTOMATED_LOCAL_PARTS: [&str; 12] = [
    "noreply",
    "no-reply",
    "no_reply",
    "donotreply",
    "do-not-reply",
    "do_not_reply",
    "mailer-daemon",
    "postmaster",
    "bounce",
    "bounces",
    "notifications",
    "automated",
];

const NOISE_LABELS: [&str; 7] = [
    "SPAM",
    "TRASH",
    "DRAFT",
    "SENT",
    "CATEGORY_PROMOTIONS",
    "CATEGORY_SOCIAL",
    "CATEGORY_FORUMS",
];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MailTriggerSpec {
    /// Opaque mail account id (resolved via `mail::auth::resolve_account`).
    pub(crate) account: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) from: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) subject_contains: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) labels: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) exclude_labels: Vec<String>,
    #[serde(default)]
    pub(crate) include_bulk: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) poll_interval_secs: Option<u64>,
}

impl MailTriggerSpec {
    pub(crate) fn poll_interval(&self) -> Duration {
        let secs = self
            .poll_interval_secs
            .unwrap_or(DEFAULT_POLL_SECS)
            .clamp(MIN_POLL_SECS, MAX_POLL_SECS);
        Duration::from_secs(secs)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MailWatch {
    pub(crate) spec: MailTriggerSpec,
    /// Sanitized opaque account alias for UI display (never raw PII email).
    pub(crate) account_alias: String,
}

impl MailWatch {
    pub(crate) fn from_params(core: &Core, value: &Value) -> Result<Self, String> {
        let obj = value
            .as_object()
            .ok_or_else(|| "mail must be an object with account and optional filters".to_owned())?;
        let account_ref = obj
            .get("account")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let account = resolve_account(core, account_ref)?;

        let from = parse_string_list(obj.get("from"), "mail.from")?;
        let domains = parse_string_list(obj.get("domains"), "mail.domains")?
            .into_iter()
            .map(|d| d.trim_start_matches('@').to_ascii_lowercase())
            .filter(|d| !d.is_empty())
            .collect();
        let subject_contains =
            parse_string_list(obj.get("subjectContains"), "mail.subjectContains")?;
        let labels = parse_string_list(obj.get("labels"), "mail.labels")?;
        let exclude_labels = parse_string_list(obj.get("excludeLabels"), "mail.excludeLabels")?;
        let thread_id = obj
            .get("threadId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let include_bulk = obj
            .get("includeBulk")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let poll_interval_secs = match obj.get("pollIntervalSecs") {
            None | Some(Value::Null) => None,
            Some(v) => {
                let n = v
                    .as_u64()
                    .ok_or_else(|| "mail.pollIntervalSecs must be a positive integer".to_owned())?;
                Some(n.clamp(MIN_POLL_SECS, MAX_POLL_SECS))
            }
        };

        Ok(Self {
            spec: MailTriggerSpec {
                account: account.id,
                from,
                domains,
                subject_contains,
                thread_id,
                labels,
                exclude_labels,
                include_bulk,
                poll_interval_secs,
            },
            account_alias: sanitize_alias(&account.alias),
        })
    }

    /// Returns a concise, PII-free filter summary for UI rows (Rule #15).
    pub(crate) fn summary(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if !self.spec.domains.is_empty() {
            parts.push(format!("domain {}", self.spec.domains.join(", ")));
        }
        if !self.spec.from.is_empty() {
            let count = self.spec.from.len();
            if count == 1 {
                parts.push("1 sender".to_owned());
            } else {
                parts.push(format!("{count} senders"));
            }
        }
        if !self.spec.subject_contains.is_empty() {
            parts.push(format!(
                "subject \"{}\"",
                self.spec.subject_contains.join(" | ")
            ));
        }
        if self.spec.thread_id.is_some() {
            parts.push("reply in thread".to_owned());
        }
        if !self.spec.labels.is_empty() {
            parts.push(format!("labels {}", self.spec.labels.join(", ")));
        }
        if parts.is_empty() {
            "new mail".to_owned()
        } else {
            parts.join(" · ")
        }
    }

    pub(crate) fn account_id(&self) -> &str {
        &self.spec.account
    }
}

/// Normalized inbound message shared identically by both Gmail and IMAP backends.
#[derive(Clone, Debug, Default)]
pub(crate) struct InboundMailEvent {
    pub(crate) provider_msg_id: String,
    pub(crate) thread_id: String,
    pub(crate) message_id: Option<String>,
    pub(crate) from: String,
    pub(crate) to: String,
    pub(crate) subject: String,
    pub(crate) date: Option<String>,
    pub(crate) body_text: String,
    pub(crate) labels: Vec<String>,
    pub(crate) headers: ParsedHeaders,
}

/// Shared deterministic anti-autoresponder & bulk filter.
///
/// Ignores auto-submitted replies, mailing lists, bounces, bulk/junk/promo mail, automated
/// no-reply addresses, and self-sends unless explicitly allowed by `spec`.
pub(crate) fn is_auto_or_bulk_message(
    headers: &ParsedHeaders,
    from_raw: &str,
    labels: &[String],
    self_addresses: &[String],
    spec: &MailTriggerSpec,
) -> bool {
    let from_addr = extract_email_address(from_raw).unwrap_or_default();
    let explicitly_watched_sender = !spec.from.is_empty()
        && spec.from.iter().any(|wanted| {
            let w = wanted.trim().to_ascii_lowercase();
            !w.is_empty() && (from_addr == w || from_raw.to_ascii_lowercase().contains(&w))
        });

    // 1. Suppress self-sent emails to prevent infinite trigger loops.
    if !from_addr.is_empty()
        && !explicitly_watched_sender
        && self_addresses
            .iter()
            .any(|own| own.trim().eq_ignore_ascii_case(&from_addr))
    {
        return true;
    }

    // 2. Suppress SPAM / TRASH / DRAFT / SENT / Promotions / Social / Forums unless requested.
    for label in labels {
        let upper = label.trim().to_ascii_uppercase();
        if upper == "SPAM" || upper == "TRASH" || upper == "DRAFT" || upper == "SENT" {
            let explicitly_requested = spec
                .labels
                .iter()
                .any(|l| l.trim().eq_ignore_ascii_case(&upper));
            if !explicitly_requested {
                return true;
            }
        }
        if !spec.include_bulk
            && NOISE_LABELS.contains(&upper.as_str())
            && !spec
                .labels
                .iter()
                .any(|l| l.trim().eq_ignore_ascii_case(&upper))
        {
            return true;
        }
    }

    if spec.include_bulk {
        return false;
    }

    // 3. RFC 3834 Auto-Submitted header.
    if let Some(auto) = headers.get("auto-submitted") {
        let val = auto.trim().to_ascii_lowercase();
        if !val.is_empty() && val != "no" {
            return true;
        }
    }

    // 4. Precedence header (`bulk`, `list`, `junk`, `auto_reply`).
    if let Some(prec) = headers.get("precedence") {
        let val = prec.trim().to_ascii_lowercase();
        if matches!(
            val.as_str(),
            "bulk" | "list" | "junk" | "auto_reply" | "auto-reply"
        ) {
            return true;
        }
    }

    // 5. Microsoft / Exchange / generic autoresponder headers.
    if headers
        .get("x-auto-response-suppress")
        .is_some_and(|v| !v.trim().is_empty())
    {
        return true;
    }
    for key in ["x-autoreply", "x-autorespond", "x-auto-reply"] {
        if let Some(val) = headers.get(key) {
            let lower = val.trim().to_ascii_lowercase();
            if !lower.is_empty() && lower != "no" && lower != "false" && lower != "0" {
                return true;
            }
        }
    }

    // 6. Bounce / Delivery Status Notification (DSN).
    if let Some(rp) = headers.get("return-path") {
        if rp.trim() == "<>" {
            return true;
        }
    }
    if let Some(ct) = headers.get("content-type") {
        let lower = ct.to_ascii_lowercase();
        if lower.contains("multipart/report") || lower.contains("delivery-status") {
            return true;
        }
    }

    // 7. Mailing list & marketing headers (`List-Unsubscribe`, `List-Id`).
    if !explicitly_watched_sender
        && (headers
            .get("list-unsubscribe")
            .is_some_and(|v| !v.trim().is_empty())
            || headers.get("list-id").is_some_and(|v| !v.trim().is_empty()))
    {
        return true;
    }

    // 8. Automated sender local-parts (`noreply@`, `mailer-daemon@`, etc.).
    if !explicitly_watched_sender {
        if let Some((local, _)) = from_addr.split_once('@') {
            let local_clean = local.split('+').next().unwrap_or(local);
            if AUTOMATED_LOCAL_PARTS
                .iter()
                .any(|p| local_clean == *p || local_clean.starts_with(&format!("{p}.")))
            {
                return true;
            }
        }
    }

    false
}

/// Shared deterministic matcher evaluated identically across Gmail and IMAP backends.
pub(crate) fn matches_spec(
    event: &InboundMailEvent,
    spec: &MailTriggerSpec,
    self_addresses: &[String],
) -> bool {
    if is_auto_or_bulk_message(
        &event.headers,
        &event.from,
        &event.labels,
        self_addresses,
        spec,
    ) {
        return false;
    }

    if let Some(want_thread) = &spec.thread_id {
        if event.thread_id != *want_thread {
            return false;
        }
    }

    let from_addr = extract_email_address(&event.from).unwrap_or_default();
    let from_lc = event.from.to_ascii_lowercase();

    if !spec.from.is_empty() {
        let ok = spec.from.iter().any(|wanted| {
            let w = wanted.trim().to_ascii_lowercase();
            !w.is_empty() && (from_addr == w || from_lc.contains(&w))
        });
        if !ok {
            return false;
        }
    }

    if !spec.domains.is_empty() {
        let sender_domain = from_addr.split_once('@').map(|(_, d)| d).unwrap_or("");
        let ok = spec.domains.iter().any(|dom| {
            let d = dom.trim().trim_start_matches('@').to_ascii_lowercase();
            !d.is_empty() && (sender_domain == d || sender_domain.ends_with(&format!(".{d}")))
        });
        if !ok {
            return false;
        }
    }

    if !spec.subject_contains.is_empty() {
        let subj_lc = event.subject.to_ascii_lowercase();
        let ok = spec.subject_contains.iter().any(|needle| {
            let n = needle.trim().to_ascii_lowercase();
            !n.is_empty() && subj_lc.contains(&n)
        });
        if !ok {
            return false;
        }
    }

    if !spec.labels.is_empty() {
        let has_all = spec.labels.iter().all(|req| {
            event
                .labels
                .iter()
                .any(|have| have.eq_ignore_ascii_case(req.trim()))
        });
        if !has_all {
            return false;
        }
    }

    if !spec.exclude_labels.is_empty() {
        let excluded = spec.exclude_labels.iter().any(|bad| {
            event
                .labels
                .iter()
                .any(|have| have.eq_ignore_ascii_case(bad.trim()))
        });
        if excluded {
            return false;
        }
    }

    true
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountCursor {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gmail_history_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imap_uidvalidity: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imap_last_uid: Option<u32>,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub updated_at_ms: u64,
}

/// Bounded E2EE sync payload for mail poller cursors and recent dedupe keys (zero email bodies/PII).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MailTriggerSyncSnapshot {
    #[serde(default)]
    pub accounts: BTreeMap<String, AccountCursor>,
    #[serde(default)]
    pub seen_keys: Vec<String>,
}

fn merge_account_cursor(local: &mut AccountCursor, incoming: &AccountCursor) -> bool {
    let mut changed = false;

    if let Some(inc_hist) = incoming.gmail_history_id.as_deref() {
        let take_incoming = match local.gmail_history_id.as_deref() {
            None => true,
            Some(loc_hist) => match (loc_hist.parse::<u64>(), inc_hist.parse::<u64>()) {
                (Ok(l), Ok(r)) => r > l,
                _ => loc_hist != inc_hist && incoming.updated_at_ms > local.updated_at_ms,
            },
        };
        if take_incoming {
            local.gmail_history_id = Some(inc_hist.to_owned());
            changed = true;
        }
    }

    if let Some(inc_uv) = incoming.imap_uidvalidity {
        match local.imap_uidvalidity {
            None => {
                local.imap_uidvalidity = Some(inc_uv);
                local.imap_last_uid = incoming.imap_last_uid;
                changed = true;
            }
            Some(loc_uv) if loc_uv == inc_uv => {
                if let Some(inc_uid) = incoming.imap_last_uid {
                    if local.imap_last_uid.is_none_or(|loc_uid| inc_uid > loc_uid) {
                        local.imap_last_uid = Some(inc_uid);
                        changed = true;
                    }
                }
            }
            Some(_) => {
                if incoming.updated_at_ms > local.updated_at_ms {
                    local.imap_uidvalidity = Some(inc_uv);
                    local.imap_last_uid = incoming.imap_last_uid;
                    changed = true;
                }
            }
        }
    }

    if incoming.updated_at_ms > local.updated_at_ms {
        local.updated_at_ms = incoming.updated_at_ms;
        changed = true;
    }

    changed
}

/// Captures mail poller cursors and bounded recent dedupe keys from `data_dir/mail-trigger-state.json`
/// for Tier-1 E2EE cloud state snapshots. Returns `None` if no state exists yet.
pub(crate) fn capture_mail_trigger_state(data_dir: &Path) -> Option<MailTriggerSyncSnapshot> {
    if !data_dir.join(STATE_FILE).is_file() {
        return None;
    }
    let store = MailTriggerStore::new(Some(data_dir));
    let snap = store.export_sync_snapshot();
    (!snap.accounts.is_empty() || !snap.seen_keys.is_empty()).then_some(snap)
}

/// Monotonically merges a decrypted Tier-1 E2EE mail cursor & dedupe snapshot into
/// `data_dir/mail-trigger-state.json` without ever regressing newer local cursors.
pub(crate) fn hydrate_mail_trigger_state(
    data_dir: &Path,
    snapshot: &MailTriggerSyncSnapshot,
) -> usize {
    if snapshot.accounts.is_empty() && snapshot.seen_keys.is_empty() {
        return 0;
    }
    let store = MailTriggerStore::new(Some(data_dir));
    store.merge_sync_snapshot(snapshot)
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedMailState {
    #[serde(default)]
    accounts: HashMap<String, AccountCursor>,
    #[serde(default)]
    seen_order: VecDeque<String>,
    #[serde(skip)]
    seen_set: HashSet<String>,
}

impl PersistedMailState {
    fn hydrate(&mut self) {
        self.seen_set.clear();
        for key in &self.seen_order {
            self.seen_set.insert(key.clone());
        }
    }

    fn insert_seen(&mut self, key: String) {
        if self.seen_set.insert(key.clone()) {
            self.seen_order.push_back(key);
            while self.seen_order.len() > MAX_SEEN_KEYS {
                if let Some(oldest) = self.seen_order.pop_front() {
                    self.seen_set.remove(&oldest);
                }
            }
        }
    }
}

/// Persistent cursor & two-level dedupe store surviving restarts and laptop sleep.
pub(crate) struct MailTriggerStore {
    kept: Kept,
    state: Mutex<PersistedMailState>,
}

impl MailTriggerStore {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        let kept = Kept::new(data_dir, STATE_FILE);
        let mut persisted: PersistedMailState = kept.load();
        persisted.hydrate();
        Self {
            kept,
            state: Mutex::new(persisted),
        }
    }

    pub(crate) fn cursor(&self, account_id: &str) -> AccountCursor {
        self.state
            .locked()
            .accounts
            .get(account_id)
            .cloned()
            .unwrap_or_default()
    }

    pub(crate) fn set_gmail_history_id(&self, account_id: &str, history_id: String) {
        let mut state = self.state.locked();
        let entry = state.accounts.entry(account_id.to_owned()).or_default();
        if entry.gmail_history_id.as_deref() == Some(history_id.as_str()) {
            return;
        }
        entry.gmail_history_id = Some(history_id);
        entry.updated_at_ms = epoch_ms();
        self.kept.save(&*state);
    }

    pub(crate) fn set_imap_cursor(&self, account_id: &str, uidvalidity: u32, last_uid: u32) {
        let mut state = self.state.locked();
        let entry = state.accounts.entry(account_id.to_owned()).or_default();
        if entry.imap_uidvalidity == Some(uidvalidity) && entry.imap_last_uid == Some(last_uid) {
            return;
        }
        entry.imap_uidvalidity = Some(uidvalidity);
        entry.imap_last_uid = Some(last_uid);
        entry.updated_at_ms = epoch_ms();
        self.kept.save(&*state);
    }

    /// Exports all mail account cursors and the newest `MAX_SYNC_MAIL_SEEN_KEYS` dedupe keys for
    /// Tier-1 E2EE cloud sync across failover hosts.
    pub(crate) fn export_sync_snapshot(&self) -> MailTriggerSyncSnapshot {
        let state = self.state.locked();
        let accounts = state
            .accounts
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let skip = state
            .seen_order
            .len()
            .saturating_sub(MAX_SYNC_MAIL_SEEN_KEYS);
        let seen_keys = state.seen_order.iter().skip(skip).cloned().collect();
        MailTriggerSyncSnapshot {
            accounts,
            seen_keys,
        }
    }

    /// Monotonically merges an incoming E2EE cursor & dedupe snapshot into this host's mail store.
    /// Returns the number of account cursors present in the incoming snapshot that were processed.
    pub(crate) fn merge_sync_snapshot(&self, incoming: &MailTriggerSyncSnapshot) -> usize {
        let mut state = self.state.locked();
        let mut changed = false;
        let mut merged_accounts = 0usize;
        for (account_id, cursor) in &incoming.accounts {
            let local = state.accounts.entry(account_id.clone()).or_default();
            if merge_account_cursor(local, cursor) {
                changed = true;
            }
            merged_accounts += 1;
        }
        let skip = incoming
            .seen_keys
            .len()
            .saturating_sub(MAX_SYNC_MAIL_SEEN_KEYS);
        for key in incoming.seen_keys.iter().skip(skip) {
            if !key.is_empty() && !state.seen_set.contains(key) {
                state.insert_seen(key.clone());
                changed = true;
            }
        }
        if changed {
            self.kept.save(&*state);
        }
        merged_accounts
    }

    /// Two-level dedupe across restarts: checks both normalized RFC `Message-ID` and
    /// `(account_id, provider_msg_id)` scoped to `trigger_id`. Returns `true` if unseen.
    pub(crate) fn record_if_unseen(
        &self,
        trigger_id: u64,
        account_id: &str,
        provider_msg_id: &str,
        message_id: Option<&str>,
    ) -> bool {
        let prov_key = format!("p:{trigger_id}:{account_id}:{provider_msg_id}");
        let msg_key = message_id
            .map(normalize_message_id)
            .filter(|id| !id.is_empty())
            .map(|id| format!("m:{trigger_id}:{id}"));

        let mut state = self.state.locked();
        if state.seen_set.contains(&prov_key) {
            return false;
        }
        if let Some(mk) = &msg_key {
            if state.seen_set.contains(mk) {
                return false;
            }
        }
        state.insert_seen(prov_key);
        if let Some(mk) = msg_key {
            state.insert_seen(mk);
        }
        self.kept.save(&*state);
        true
    }
}

/// Background zero-LLM Mail Trigger Daemon.
///
/// Maintains at most one lightweight worker task per actively watched mail account.
/// When zero mail triggers exist, zero network connections or polling tasks run.
pub(crate) async fn serve(core: Arc<Core>) {
    let mut workers: HashMap<String, tokio::task::JoinHandle<()>> = HashMap::new();
    loop {
        let watched_accounts = active_watched_accounts(&core);

        // Stop workers for accounts that no longer have active mail triggers.
        workers.retain(|account_id, handle| {
            let keep = watched_accounts.contains(account_id) && !handle.is_finished();
            if !keep {
                handle.abort();
            }
            keep
        });

        // Start a worker for each newly watched account.
        for account_id in watched_accounts {
            workers.entry(account_id.clone()).or_insert_with(|| {
                let core = core.clone();
                sikemux_base::runtime::spawn_task(async move {
                    run_account_worker(core, account_id).await;
                })
            });
        }

        // Wait until triggers change (or periodically reconcile every 60s).
        let wake = core.triggers().mail_wake.clone();
        let _ = tokio::time::timeout(Duration::from_secs(60), wake.notified()).await;
    }
}

fn active_watched_accounts(core: &Core) -> HashSet<String> {
    let state = core.triggers().state.locked();
    state
        .triggers
        .iter()
        .filter(|t| !t.rests() || (t.paused.is_some() && t.stopped.is_none()))
        .filter_map(|t| t.mail.as_ref().map(|m| m.account_id().to_owned()))
        .collect()
}

fn active_mail_triggers_for(core: &Core, account_id: &str) -> Vec<Trigger> {
    let state = core.triggers().state.locked();
    state
        .triggers
        .iter()
        .filter(|t| !t.rests() || (t.paused.is_some() && t.stopped.is_none()))
        .filter(|t| {
            t.mail
                .as_ref()
                .is_some_and(|m| m.account_id() == account_id)
        })
        .cloned()
        .collect()
}

fn min_poll_interval(triggers: &[Trigger]) -> Duration {
    triggers
        .iter()
        .filter_map(|t| t.mail.as_ref().map(|m| m.spec.poll_interval()))
        .min()
        .unwrap_or_else(|| Duration::from_secs(DEFAULT_POLL_SECS))
}

async fn release_mail_lease(core: &Core, active_lease: &mut Option<PollerLeaseClaim>) {
    if let Some(claim) = active_lease.take() {
        core.leases()
            .release_poller(
                core,
                &claim.scope_id,
                &claim.poller_key,
                claim.fencing_epoch,
            )
            .await;
    }
}

fn mail_lease_valid(core: &Core, claim: &PollerLeaseClaim) -> bool {
    core.leases()
        .can_emit_poller(
            &claim.scope_id,
            &claim.poller_key,
            &claim.holder_host,
            claim.fencing_epoch,
            epoch_ms(),
        )
        .is_ok()
}

async fn run_account_worker(core: Arc<Core>, account_id: String) {
    let mut backoff_secs = INITIAL_BACKOFF_SECS;
    let mut active_lease: Option<PollerLeaseClaim> = None;
    let poller_key = format!("mail:{account_id}");
    loop {
        let triggers = active_mail_triggers_for(&core, &account_id);
        if triggers.is_empty() {
            release_mail_lease(&core, &mut active_lease).await;
            return;
        }
        if super::super::swarm_safety::is_frozen(&core) || core.host_mode().is_draining_or_standby()
        {
            release_mail_lease(&core, &mut active_lease).await;
            tokio::time::sleep(Duration::from_secs(15)).await;
            continue;
        }
        let Some(account) = core
            .mail()
            .list_accounts_internal(&core)
            .into_iter()
            .find(|a| a.id == account_id)
        else {
            release_mail_lease(&core, &mut active_lease).await;
            tokio::time::sleep(Duration::from_secs(30)).await;
            continue;
        };

        let scope_id = poller_scope_id(&core, triggers.first());
        let lease_still_good = active_lease
            .as_ref()
            .is_some_and(|claim| claim.scope_id == scope_id && mail_lease_valid(&core, claim));
        if !lease_still_good {
            if active_lease
                .as_ref()
                .is_some_and(|claim| claim.scope_id != scope_id)
            {
                release_mail_lease(&core, &mut active_lease).await;
            } else {
                active_lease = None;
            }
            let req_caps = vec!["mail".to_owned()];
            let host_caps = poller_host_capabilities(&core, &["mail"]);
            match core
                .leases()
                .acquire_poller(
                    &core,
                    &scope_id,
                    &poller_key,
                    &req_caps,
                    &host_caps,
                    LEASE_TTL_MS,
                )
                .await
            {
                Ok(Some(claim)) => {
                    active_lease = Some(claim);
                }
                Ok(None) => {
                    let wake = core.triggers().mail_wake.clone();
                    let _ = tokio::time::timeout(
                        Duration::from_millis(LEASE_RENEW_INTERVAL_MS),
                        wake.notified(),
                    )
                    .await;
                    continue;
                }
                Err(error) => {
                    eprintln!(
                        "sikemux core: mail trigger worker for `{}` lease error ({backoff_secs}s): {error}",
                        account.alias
                    );
                    let wake = core.triggers().mail_wake.clone();
                    let _ =
                        tokio::time::timeout(Duration::from_secs(backoff_secs), wake.notified())
                            .await;
                    backoff_secs = (backoff_secs * 2).min(MAX_BACKOFF_SECS);
                    continue;
                }
            }
        }
        let Some(claim) = active_lease.clone() else {
            continue;
        };

        let result = match &account.backend {
            MailBackend::Gmail { .. } => poll_gmail_once(&core, &account, &triggers, &claim).await,
            MailBackend::MicrosoftGraph { .. } => {
                poll_outlook_once(&core, &account, &triggers, &claim).await
            }
            MailBackend::ImapSmtp { .. } => run_imap_idle_session(&core, &account, &claim).await,
        };

        match result {
            Ok(sleep_for) => {
                backoff_secs = INITIAL_BACKOFF_SECS;
                if !sleep_for.is_zero() {
                    let wake = core.triggers().mail_wake.clone();
                    let _ = tokio::time::timeout(sleep_for, wake.notified()).await;
                }
            }
            Err(error) => {
                eprintln!(
                    "sikemux core: mail trigger worker for `{}` paused ({backoff_secs}s): {error}",
                    account.alias
                );
                let wake = core.triggers().mail_wake.clone();
                let _ =
                    tokio::time::timeout(Duration::from_secs(backoff_secs), wake.notified()).await;
                backoff_secs = (backoff_secs * 2).min(MAX_BACKOFF_SECS);
            }
        }
    }
}

/// Gmail REST API `users.history.list` delta sync step (2 quota units per poll).
async fn poll_gmail_once(
    core: &Arc<Core>,
    account: &MailAccount,
    triggers: &[Trigger],
    claim: &PollerLeaseClaim,
) -> Result<Duration, String> {
    if !mail_lease_valid(core, claim) {
        return Ok(Duration::ZERO);
    }
    let ResolvedAuth::GmailBearer { mut access_token } = resolve_auth(core, account).await? else {
        return Err("Gmail backend requires an OAuth bearer token".to_owned());
    };
    let http = core.mail().http();
    let store = &core.triggers().mail_state;
    let mut self_addresses = account.self_addresses.clone();

    let cursor = store.cursor(&account.id);
    let Some(start_history_id) = cursor.gmail_history_id else {
        // First run: anchor at current historyId without replaying historical inbox mail.
        let profile = match gmail::get_profile(http, &access_token).await {
            Ok(profile) => profile,
            Err(err) if is_gmail_unauthorized(&err) => {
                if let Some(refreshed) =
                    force_refresh_gmail_token(core, account, &access_token).await
                {
                    access_token = refreshed;
                    gmail::get_profile(http, &access_token).await?
                } else {
                    return Err(err);
                }
            }
            Err(err) => return Err(err),
        };
        if !mail_lease_valid(core, claim) {
            return Ok(Duration::ZERO);
        }
        store.set_gmail_history_id(&account.id, profile.history_id);
        return Ok(min_poll_interval(triggers));
    };

    let history_result = match gmail::history_list_added(http, &access_token, &start_history_id)
        .await
    {
        Err(HistoryError::Other(err)) if is_gmail_unauthorized(&err) => {
            if let Some(refreshed) = force_refresh_gmail_token(core, account, &access_token).await {
                access_token = refreshed;
                gmail::history_list_added(http, &access_token, &start_history_id).await
            } else {
                Err(HistoryError::Other(err))
            }
        }
        other => other,
    };

    match history_result {
        Ok(delta) => {
            if !delta.added_message_ids.is_empty() {
                if self_addresses.is_empty() {
                    if let Ok(profile) = gmail::get_profile(http, &access_token).await {
                        if !profile.email_address.is_empty() {
                            self_addresses.push(profile.email_address);
                        }
                    }
                }
                for msg_id in &delta.added_message_ids {
                    if !mail_lease_valid(core, claim) {
                        return Ok(Duration::ZERO);
                    }
                    match gmail::get_message(http, &access_token, msg_id, "full").await {
                        Ok(msg) => {
                            if !mail_lease_valid(core, claim) {
                                return Ok(Duration::ZERO);
                            }
                            let event = InboundMailEvent {
                                provider_msg_id: msg.id,
                                thread_id: msg.thread_id,
                                message_id: msg.message_id,
                                from: msg.from,
                                to: msg.to,
                                subject: msg.subject,
                                date: msg.date,
                                body_text: msg.body_text,
                                labels: msg.labels,
                                headers: msg.headers,
                            };
                            dispatch_inbound_event(core, account, &self_addresses, &event);
                        }
                        Err(error) => {
                            eprintln!(
                                "sikemux core: failed fetching Gmail message {msg_id}: {error}"
                            );
                        }
                    }
                }
            }
            if !mail_lease_valid(core, claim) {
                return Ok(Duration::ZERO);
            }
            store.set_gmail_history_id(&account.id, delta.history_id);
            Ok(min_poll_interval(triggers))
        }
        Err(HistoryError::Expired) => {
            // Cursor expired (HTTP 404): cleanly re-anchor to current profile historyId.
            let profile = gmail::get_profile(http, &access_token).await?;
            if !mail_lease_valid(core, claim) {
                return Ok(Duration::ZERO);
            }
            store.set_gmail_history_id(&account.id, profile.history_id);
            Ok(min_poll_interval(triggers))
        }
        Err(HistoryError::Other(err)) => Err(err),
    }
}

/// Microsoft Graph Outlook inbox poll step (uses two-level dedupe + shared `matches_spec`).
async fn poll_outlook_once(
    core: &Arc<Core>,
    account: &MailAccount,
    triggers: &[Trigger],
    claim: &PollerLeaseClaim,
) -> Result<Duration, String> {
    if !mail_lease_valid(core, claim) {
        return Ok(Duration::ZERO);
    }
    let ResolvedAuth::MicrosoftGraphBearer { mut access_token } =
        resolve_auth(core, account).await?
    else {
        return Err("Outlook backend requires an OAuth bearer token".to_owned());
    };
    let http = core.mail().http();
    let messages = match outlook::list_recent_inbox(http, &access_token, 15).await {
        Ok(messages) => messages,
        Err(err) if is_gmail_unauthorized(&err) => {
            if let Some(refreshed) = force_refresh_gmail_token(core, account, &access_token).await {
                access_token = refreshed;
                outlook::list_recent_inbox(http, &access_token, 15).await?
            } else {
                return Err(err);
            }
        }
        Err(err) => return Err(err),
    };
    if !mail_lease_valid(core, claim) {
        return Ok(Duration::ZERO);
    }
    let self_addresses = account.self_addresses.clone();
    for msg in messages {
        if !mail_lease_valid(core, claim) {
            return Ok(Duration::ZERO);
        }
        let event = InboundMailEvent {
            provider_msg_id: msg.id,
            thread_id: msg.thread_id,
            message_id: msg.message_id,
            from: msg.from,
            to: msg.to,
            subject: msg.subject,
            date: msg.date,
            body_text: msg.body_text,
            labels: msg.labels,
            headers: msg.headers,
        };
        dispatch_inbound_event(core, account, &self_addresses, &event);
    }
    Ok(min_poll_interval(triggers))
}

/// Persistent RFC 2177 IMAP IDLE worker loop over already-linked `tokio-rustls`.
async fn run_imap_idle_session(
    core: &Arc<Core>,
    account: &MailAccount,
    claim: &PollerLeaseClaim,
) -> Result<Duration, String> {
    if !mail_lease_valid(core, claim) {
        return Ok(Duration::ZERO);
    }
    let MailBackend::ImapSmtp {
        imap_host,
        imap_port,
        mailbox,
        ..
    } = &account.backend
    else {
        return Err("IMAP worker invoked on non-IMAP account".to_owned());
    };
    let imap_auth = match resolve_auth(core, account).await? {
        ResolvedAuth::ImapSmtpPassword { username, password } => {
            ImapAuth::Login { username, password }
        }
        ResolvedAuth::ImapSmtpXOAuth2 {
            username,
            access_token,
        } => ImapAuth::XOAuth2 {
            username,
            access_token,
        },
        ResolvedAuth::GmailBearer { .. } | ResolvedAuth::MicrosoftGraphBearer { .. } => {
            return Err("IMAP backend requires IMAP credentials or XOAUTH2".to_owned());
        }
    };
    let mut self_addresses = account.self_addresses.clone();
    match &imap_auth {
        ImapAuth::Login { username, .. } | ImapAuth::XOAuth2 { username, .. } => {
            if username.contains('@')
                && !self_addresses
                    .iter()
                    .any(|a| a.eq_ignore_ascii_case(username))
            {
                self_addresses.push(username.clone());
            }
        }
    }

    let mut session = ImapSession::connect(imap_host, *imap_port, &imap_auth).await?;
    let selected = session.select(mailbox).await?;
    let store = &core.triggers().mail_state;
    let cursor = store.cursor(&account.id);

    let mut last_uid = match (cursor.imap_uidvalidity, cursor.imap_last_uid) {
        (Some(uv), Some(uid)) if uv == selected.uidvalidity => uid,
        _ => {
            if !mail_lease_valid(core, claim) {
                session.logout().await;
                return Ok(Duration::ZERO);
            }
            // First run or UIDVALIDITY changed: anchor at current UID tip without replaying history.
            let tip = selected.uidnext.saturating_sub(1);
            store.set_imap_cursor(&account.id, selected.uidvalidity, tip);
            tip
        }
    };

    loop {
        if active_mail_triggers_for(core, &account.id).is_empty() || !mail_lease_valid(core, claim)
        {
            session.logout().await;
            return Ok(Duration::ZERO);
        }

        // Fetch any messages with UID > last_uid.
        let search_expr = format!("UID {}:*", last_uid.saturating_add(1));
        let mut uids = session.uid_search(&search_expr).await?;
        uids.retain(|&u| u > last_uid);
        uids.sort_unstable();
        uids.dedup();

        for uid in uids {
            if !mail_lease_valid(core, claim) {
                session.logout().await;
                return Ok(Duration::ZERO);
            }
            if let Some(fetched) = session.uid_fetch_raw(uid).await? {
                if !mail_lease_valid(core, claim) {
                    session.logout().await;
                    return Ok(Duration::ZERO);
                }
                let parsed = parse_raw_message(&fetched.raw);
                let thread_id = parsed
                    .headers
                    .get("in-reply-to")
                    .map(normalize_message_id)
                    .filter(|id| !id.is_empty())
                    .or_else(|| parsed.message_id.clone())
                    .unwrap_or_else(|| format!("uid:{uid}"));
                let event = InboundMailEvent {
                    provider_msg_id: uid.to_string(),
                    thread_id,
                    message_id: parsed.message_id,
                    from: parsed.from,
                    to: parsed.to,
                    subject: parsed.subject,
                    date: parsed.date,
                    body_text: parsed.body_text,
                    labels: fetched.flags,
                    headers: parsed.headers,
                };
                dispatch_inbound_event(core, account, &self_addresses, &event);
            }
            last_uid = uid;
            store.set_imap_cursor(&account.id, selected.uidvalidity, last_uid);
        }

        // Wait in RFC 2177 IDLE (0 CPU, 0 LLM tokens, re-IDLE every 15m).
        let wake = core.triggers().mail_wake.clone();
        tokio::select! {
            idle_res = session.idle_wait(IMAP_IDLE_REFRESH) => {
                match idle_res? {
                    IdleEvent::NewMail | IdleEvent::Timeout => {}
                    IdleEvent::Disconnected => {
                        return Err("IMAP IDLE connection closed; reconnecting".to_owned());
                    }
                }
            }
            _ = wake.notified() => {
                if active_mail_triggers_for(core, &account.id).is_empty() {
                    session.logout().await;
                    return Ok(Duration::ZERO);
                }
                // Reconnect cleanly on next loop if triggers changed.
                session.logout().await;
                return Ok(Duration::ZERO);
            }
        }
    }
}

/// Evaluates all active mail triggers for `account` against one normalized `InboundMailEvent`
/// and fires matching triggers with sanitized `<untrusted_mail>` envelopes and mandatory taint.
pub(crate) fn dispatch_inbound_event(
    core: &Arc<Core>,
    account: &MailAccount,
    self_addresses: &[String],
    event: &InboundMailEvent,
) {
    let triggers = active_mail_triggers_for(core, &account.id);
    if triggers.is_empty() {
        return;
    }

    let safe_alias = sanitize_alias(&account.alias);
    for trigger in triggers {
        let Some(watch) = &trigger.mail else {
            continue;
        };
        if !matches_spec(event, &watch.spec, self_addresses) {
            continue;
        }
        if !core.triggers().mail_state.record_if_unseen(
            trigger.id,
            &account.id,
            &event.provider_msg_id,
            event.message_id.as_deref(),
        ) {
            continue;
        }

        let envelope = wrap_untrusted_mail(
            &EnvelopeMeta {
                account: &safe_alias,
                message_id: event.message_id.as_deref(),
                from: &event.from,
                to: &event.to,
                subject: &event.subject,
                date: event.date.as_deref(),
            },
            &event.body_text,
        );

        let fired_req = build_mail_fired_request(&safe_alias, event, envelope);

        // If the target chat is paused/closed (and not stopped), hold the wake until resumed.
        if trigger.paused.is_some() && trigger.stopped.is_none() && trigger.work_id.is_none() {
            let trigger_id = trigger.id;
            core.triggers().change(|state| {
                let Some(kept) = state.triggers.iter_mut().find(|t| t.id == trigger_id) else {
                    return;
                };
                kept.held.push(fired_req);
                if kept.held.len() > MAX_HELD_REQUESTS {
                    kept.held.remove(0);
                    kept.dropped += 1;
                }
            });
            continue;
        }
        if trigger.rests() {
            continue;
        }

        // Standing Work trigger: wakes the standing seat or fresh worker carrying the sanitized
        // `<untrusted_mail>` envelope (and marks the woken agent tainted inside `on_work`).
        if let (Some(project), Some(work_id)) = (trigger.work_project.clone(), trigger.work_id) {
            let core = core.clone();
            sikemux_base::runtime::spawn_task(async move {
                on_work(core, &trigger, &project, work_id, Some(&fired_req)).await;
            });
            continue;
        }

        // Board trigger: correlates by mail thread key and derives human subject title.
        if let Some(project) = trigger.board.clone() {
            let mail_subject = build_mail_subject(event);
            let core = core.clone();
            sikemux_base::runtime::spawn_task(async move {
                on_board(core, &trigger, &project, Some(&fired_req), mail_subject).await;
            });
            continue;
        }

        // Direct chat trigger: mark taint immediately before spawning delivery.
        core.space()
            .taint()
            .mark_untrusted(&trigger.agent_id, &format!("mail_trigger:{safe_alias}"));
        if let MailSpaceScope::Org { org_id } = &account.space_scope {
            core.space().taint().mark_org(&trigger.agent_id, org_id);
        }

        let in_flight = core.triggers().begin_firing(core, &trigger);
        let firing = Firing {
            trigger,
            late: None,
            last: false,
            request: Some(fired_req),
            in_flight,
        };
        sikemux_base::runtime::spawn_task(fire(core.clone(), firing));
    }
}

pub(super) fn sanitize_mail_subject_title(raw: &str) -> Option<String> {
    let cleaned = crate::text::one_line(raw);
    if cleaned.is_empty() {
        return None;
    }
    // Strip tokens containing `@` so no PII email addresses leak into card titles (Rule #15).
    let filtered = cleaned
        .split_whitespace()
        .filter(|tok| !tok.contains('@'))
        .collect::<Vec<_>>()
        .join(" ");
    let title = crate::text::clipped_line(&filtered, 140);
    (!title.is_empty()).then_some(title)
}

pub(super) fn build_mail_subject(
    event: &InboundMailEvent,
) -> Option<crate::server::board::Subject> {
    let mut keys = Vec::new();
    let thread = event.thread_id.trim();
    if !thread.is_empty() {
        keys.push(format!("mail:thread:{thread}"));
    } else if let Some(mid) = event
        .message_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        keys.push(format!("mail:message:{mid}"));
    }
    let title = sanitize_mail_subject_title(&event.subject);
    if keys.is_empty() && title.is_none() {
        return None;
    }
    Some(crate::server::board::Subject {
        about: if !thread.is_empty() {
            format!("mail:thread:{thread}")
        } else {
            String::new()
        },
        head: None,
        keys,
        title,
    })
}

fn build_mail_fired_request(
    account_alias: &str,
    event: &InboundMailEvent,
    envelope: String,
) -> FiredRequest {
    let mut headers = vec![
        RequestHeader {
            name: "Account".to_owned(),
            value: account_alias.to_owned(),
        },
        RequestHeader {
            name: "Thread-Id".to_owned(),
            value: event.thread_id.clone(),
        },
    ];
    if let Some(mid) = &event.message_id {
        headers.push(RequestHeader {
            name: "Message-Id".to_owned(),
            value: mid.clone(),
        });
    }
    let summary = sanitize_mail_subject_title(&event.subject)
        .unwrap_or_else(|| format!("New email in {account_alias}"));
    FiredRequest {
        method: "MAIL".to_owned(),
        received: when(epoch_ms()),
        query: String::new(),
        headers,
        body: envelope,
        body_tree: None,
        sender: None,
        summary: Some(summary),
    }
}

fn parse_string_list(value: Option<&Value>, field: &str) -> Result<Vec<String>, String> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            Ok(if trimmed.is_empty() {
                Vec::new()
            } else {
                vec![trimmed.to_owned()]
            })
        }
        Some(Value::Array(arr)) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                let s = item
                    .as_str()
                    .map(str::trim)
                    .ok_or_else(|| format!("{field} entries must be strings"))?;
                if !s.is_empty() {
                    out.push(s.to_owned());
                }
            }
            Ok(out)
        }
        Some(_) => Err(format!("{field} must be a string or array of strings")),
    }
}
