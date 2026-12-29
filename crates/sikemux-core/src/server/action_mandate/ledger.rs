//! Append-only bounded audit & spend ledger for `ActionMandate` evaluations and executions.
//!
//! Records approved, auto-executed, escalated, and denied mandated actions per org/project so
//! rolling spend ceilings (`window_secs`) and future UI/audit views operate on real core data.
//! Spend entries are tracked separately from denial/escalation audit events so spam cannot evict
//! rolling spend totals, and in-flight reservations close TOCTOU double-spend races.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use uuid::Uuid;

use super::{MandateEffect, MandateSurface, TrustBoundary};
use crate::server::kept::Kept;
use crate::server::space::summary_egress::scrub_egress_pii_text;

const LEDGER_FILE: &str = "action-mandate-ledger.json";
const MAX_LEDGER_ENTRIES: usize = 2_048;
const MAX_SPEND_ENTRIES: usize = 32_768;
const MAX_SPEND_RETENTION_MS: u64 = 30 * 24 * 3_600 * 1_000;
const IN_FLIGHT_STALE_MS: u64 = 15 * 60 * 1_000;
const MAX_TARGET_CHARS: usize = 160;
const MAX_REASON_CHARS: usize = 240;

/// Final lifecycle disposition recorded in the mandate ledger.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MandateDisposition {
    ExecutedAuto,
    ExecutedApproved,
    EscalatedForApproval,
    Denied,
}

impl MandateDisposition {
    /// Counts toward rolling monetary spend ceilings.
    pub fn counts_as_spend(self) -> bool {
        matches!(self, Self::ExecutedAuto | Self::ExecutedApproved)
    }
}

/// One persisted audit/spend entry in the project/org mandate ledger.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MandateLedgerEntry {
    pub id: String,
    pub timestamp_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    pub project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    pub surface: MandateSurface,
    pub trust_boundary: TrustBoundary,
    pub action: String,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mandate_rule_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matched_rule_ids: Vec<String>,
    pub effect: MandateEffect,
    pub disposition: MandateDisposition,
    pub actor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Input used to append an entry to the mandate ledger.
#[derive(Clone, Debug)]
pub struct NewLedgerEntry {
    pub org_id: Option<String>,
    pub project: String,
    pub agent_id: Option<String>,
    pub surface: MandateSurface,
    pub trust_boundary: TrustBoundary,
    pub action: String,
    pub target: String,
    pub amount: Option<f64>,
    pub currency: Option<String>,
    pub mandate_rule_id: Option<String>,
    pub matched_rule_ids: Vec<String>,
    pub effect: MandateEffect,
    pub disposition: MandateDisposition,
    pub actor: String,
    pub reason: Option<String>,
}

/// Query filter for `actionMandateLedger`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LedgerQuery {
    #[serde(default)]
    pub org_id: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub surface: Option<MandateSurface>,
    #[serde(default)]
    pub rule_id: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// Query response containing matching entries and executed spend totals per currency.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LedgerReport {
    pub entries: Vec<MandateLedgerEntry>,
    pub spend_totals_by_currency: BTreeMap<String, f64>,
    pub total_matched: usize,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredLedger {
    #[serde(default)]
    entries: Vec<MandateLedgerEntry>,
    /// Dedicated spend-only log never evicted by Denied/Escalated audit traffic.
    #[serde(default)]
    spend_entries: Vec<MandateLedgerEntry>,
}

#[derive(Clone, Debug)]
struct InFlightSpend {
    timestamp_ms: u64,
    org_id: Option<String>,
    project: String,
    rule_ids: Vec<String>,
    amount: f64,
    currency: Option<String>,
}

#[derive(Default)]
struct LedgerState {
    stored: StoredLedger,
    in_flight: BTreeMap<String, InFlightSpend>,
    fail_closed_reason: Option<String>,
}

pub(crate) struct MandateLedger {
    file: Kept,
    state: Mutex<LedgerState>,
}

impl MandateLedger {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        let file = Kept::new(data_dir, LEDGER_FILE);
        let (mut stored, fail_closed_reason) = load_strict_ledger(data_dir);
        if fail_closed_reason.is_none() && stored.spend_entries.is_empty() {
            for entry in &stored.entries {
                if entry.disposition.counts_as_spend() && entry.amount.is_some() {
                    stored.spend_entries.push(entry.clone());
                }
            }
        }
        Self {
            state: Mutex::new(LedgerState {
                stored,
                in_flight: BTreeMap::new(),
                fail_closed_reason,
            }),
            file,
        }
    }

    pub(crate) fn fail_closed_reason(&self) -> Option<String> {
        self.state.locked().fail_closed_reason.clone()
    }

    pub(crate) fn flush(&self) {
        self.file.flush();
    }

    /// Appends one PII- and path-scrubbed entry to the bounded mandate ledger.
    pub(crate) fn record(&self, new: NewLedgerEntry) -> MandateLedgerEntry {
        self.record_at(new, epoch_ms())
    }

    pub(crate) fn record_at(&self, new: NewLedgerEntry, now_ms: u64) -> MandateLedgerEntry {
        let entry = build_sanitized_entry(new, now_ms);
        let mut state = self.state.locked();
        Self::push_entry_locked(&mut state, entry.clone(), now_ms);
        if state.fail_closed_reason.is_none() {
            self.file.save_soon(&state.stored);
        }
        entry
    }

    /// Atomically reserves an in-flight spend amount for `rule_ids` until execution settles.
    pub(crate) fn reserve_in_flight(
        &self,
        org_id: Option<String>,
        project: &str,
        rule_ids: Vec<String>,
        amount: f64,
        currency: Option<String>,
        now_ms: u64,
    ) -> Option<String> {
        if !amount.is_finite() || amount < 0.0 || rule_ids.is_empty() {
            return None;
        }
        let reservation_id = format!("mres-{}", Uuid::now_v7());
        let clean_project = sanitize_project_key(project);
        let clean_currency = currency
            .map(|c| c.trim().to_ascii_uppercase())
            .filter(|c| !c.is_empty());
        let mut state = self.state.locked();
        prune_stale_in_flight(&mut state.in_flight, now_ms);
        state.in_flight.insert(
            reservation_id.clone(),
            InFlightSpend {
                timestamp_ms: now_ms,
                org_id,
                project: clean_project,
                rule_ids,
                amount,
                currency: clean_currency,
            },
        );
        Some(reservation_id)
    }

    /// Atomically releases an in-flight spend reservation and records the settled entry.
    pub(crate) fn commit_reservation(
        &self,
        reservation_id: Option<&str>,
        new: NewLedgerEntry,
        now_ms: u64,
    ) -> MandateLedgerEntry {
        let entry = build_sanitized_entry(new, now_ms);
        let mut state = self.state.locked();
        if let Some(id) = reservation_id {
            state.in_flight.remove(id);
        }
        Self::push_entry_locked(&mut state, entry.clone(), now_ms);
        if state.fail_closed_reason.is_none() {
            self.file.save_soon(&state.stored);
        }
        entry
    }

    /// Releases an in-flight reservation when a call failed, erred, or held for approval.
    pub(crate) fn release_reservation(&self, reservation_id: &str) {
        self.state.locked().in_flight.remove(reservation_id);
    }

    fn push_entry_locked(state: &mut LedgerState, entry: MandateLedgerEntry, now_ms: u64) {
        if entry.disposition.counts_as_spend() && entry.amount.is_some() {
            state.stored.spend_entries.push(entry.clone());
            let min_ts = now_ms.saturating_sub(MAX_SPEND_RETENTION_MS);
            if state.stored.spend_entries.len() > MAX_SPEND_ENTRIES {
                state
                    .stored
                    .spend_entries
                    .retain(|e| e.timestamp_ms >= min_ts);
                if state.stored.spend_entries.len() > MAX_SPEND_ENTRIES {
                    let overflow = state.stored.spend_entries.len() - MAX_SPEND_ENTRIES;
                    state.stored.spend_entries.drain(..overflow);
                }
            }
        }
        state.stored.entries.push(entry);
        if state.stored.entries.len() > MAX_LEDGER_ENTRIES {
            let overflow = state.stored.entries.len() - MAX_LEDGER_ENTRIES;
            state.stored.entries.drain(..overflow);
        }
    }

    /// Computes total executed + in-flight reserved spend for `rule_id` in the rolling window
    /// ending at `now_ms`.
    pub(crate) fn rolling_spend(
        &self,
        org_id: Option<&str>,
        project: &str,
        rule_id: &str,
        currency: Option<&str>,
        window_secs: u64,
        now_ms: u64,
    ) -> f64 {
        let cutoff = now_ms.saturating_sub(window_secs.saturating_mul(1_000));
        let want_ccy = currency
            .map(|c| c.trim().to_ascii_uppercase())
            .filter(|c| !c.is_empty());
        let clean_project = sanitize_project_key(project);
        let mut state = self.state.locked();
        prune_stale_in_flight(&mut state.in_flight, now_ms);

        let settled: f64 = state
            .stored
            .spend_entries
            .iter()
            .filter(|entry| {
                if entry.timestamp_ms < cutoff || !entry.disposition.counts_as_spend() {
                    return false;
                }
                let matches_rule = entry.mandate_rule_id.as_deref() == Some(rule_id)
                    || entry.matched_rule_ids.iter().any(|id| id == rule_id);
                if !matches_rule {
                    return false;
                }
                let scope_ok = match org_id {
                    Some(org) if !org.is_empty() => entry.org_id.as_deref() == Some(org),
                    _ => entry.project == clean_project || entry.project == project,
                };
                if !scope_ok {
                    return false;
                }
                match want_ccy.as_deref() {
                    Some(ccy) => entry.currency.as_deref() == Some(ccy),
                    None => true,
                }
            })
            .filter_map(|entry| entry.amount)
            .filter(|amount| amount.is_finite() && *amount >= 0.0)
            .sum();

        let reserved: f64 = state
            .in_flight
            .values()
            .filter(|inflight| {
                if inflight.timestamp_ms < cutoff {
                    return false;
                }
                if !inflight.rule_ids.iter().any(|id| id == rule_id) {
                    return false;
                }
                let scope_ok = match org_id {
                    Some(org) if !org.is_empty() => inflight.org_id.as_deref() == Some(org),
                    _ => inflight.project == clean_project || inflight.project == project,
                };
                if !scope_ok {
                    return false;
                }
                match want_ccy.as_deref() {
                    Some(ccy) => inflight.currency.as_deref() == Some(ccy),
                    None => true,
                }
            })
            .map(|inflight| inflight.amount)
            .filter(|amount| amount.is_finite() && *amount >= 0.0)
            .sum();

        settled + reserved
    }

    /// Queries the ledger newest-first with aggregated spend totals per currency.
    pub(crate) fn query(&self, filter: &LedgerQuery) -> LedgerReport {
        let limit = filter.limit.unwrap_or(100).clamp(1, 500);
        let filter_project = filter
            .project
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(sanitize_project_key);
        let state = self.state.locked();
        let matched: Vec<&MandateLedgerEntry> = state
            .stored
            .entries
            .iter()
            .rev()
            .filter(|entry| {
                if let Some(org) = filter.org_id.as_deref().filter(|s| !s.trim().is_empty()) {
                    if entry.org_id.as_deref() != Some(org.trim()) {
                        return false;
                    }
                }
                if let Some(proj) = filter_project.as_deref() {
                    if entry.project != proj {
                        return false;
                    }
                }
                if let Some(surface) = filter.surface {
                    if entry.surface != surface {
                        return false;
                    }
                }
                if let Some(rule_id) = filter.rule_id.as_deref().filter(|s| !s.trim().is_empty()) {
                    let trimmed = rule_id.trim();
                    let matches_rule = entry.mandate_rule_id.as_deref() == Some(trimmed)
                        || entry.matched_rule_ids.iter().any(|id| id == trimmed);
                    if !matches_rule {
                        return false;
                    }
                }
                true
            })
            .collect();

        let total_matched = matched.len();
        let mut spend_totals_by_currency: BTreeMap<String, f64> = BTreeMap::new();
        for entry in &matched {
            if entry.disposition.counts_as_spend() {
                if let Some(amount) = entry.amount.filter(|a| a.is_finite() && *a >= 0.0) {
                    let key = entry
                        .currency
                        .clone()
                        .unwrap_or_else(|| "UNSPECIFIED".to_owned());
                    let total = spend_totals_by_currency.entry(key).or_insert(0.0);
                    *total += amount;
                }
            }
        }

        let entries = matched.into_iter().take(limit).cloned().collect();
        LedgerReport {
            entries,
            spend_totals_by_currency,
            total_matched,
        }
    }
}

fn load_strict_ledger(data_dir: Option<&Path>) -> (StoredLedger, Option<String>) {
    let Some(dir) = data_dir else {
        return (StoredLedger::default(), None);
    };
    let path = dir.join(LEDGER_FILE);
    match std::fs::read(&path) {
        Ok(bytes) => match sikemux_base::json::from_slice::<StoredLedger>(&bytes) {
            Ok(stored) => (stored, None),
            Err(err) => (
                StoredLedger::default(),
                Some(format!(
                    "Fail-closed: corrupted mandate ledger file `{LEDGER_FILE}` could not be parsed ({err})."
                )),
            ),
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => (StoredLedger::default(), None),
        Err(err) => (
            StoredLedger::default(),
            Some(format!(
                "Fail-closed: mandate ledger file `{LEDGER_FILE}` could not be read ({err})."
            )),
        ),
    }
}

fn build_sanitized_entry(new: NewLedgerEntry, now_ms: u64) -> MandateLedgerEntry {
    let clean_project = sanitize_project_key(&new.project);
    let clean_target = clip_chars(&scrub_egress_pii_text(&new.target), MAX_TARGET_CHARS);
    let clean_reason = new
        .reason
        .map(|r| clip_chars(&scrub_egress_pii_text(&r), MAX_REASON_CHARS));
    let clean_currency = new
        .currency
        .map(|c| c.trim().to_ascii_uppercase())
        .filter(|c| !c.is_empty());
    let clean_amount = new.amount.filter(|a| a.is_finite() && *a >= 0.0);
    let mut matched_rule_ids = new.matched_rule_ids;
    if let Some(primary) = new.mandate_rule_id.as_deref() {
        if !matched_rule_ids.iter().any(|id| id == primary) {
            matched_rule_ids.insert(0, primary.to_owned());
        }
    }

    MandateLedgerEntry {
        id: format!("mldg-{}", Uuid::now_v7()),
        timestamp_ms: now_ms,
        org_id: new.org_id,
        project: clean_project,
        agent_id: new.agent_id,
        surface: new.surface,
        trust_boundary: new.trust_boundary,
        action: new.action,
        target: clean_target,
        amount: clean_amount,
        currency: clean_currency,
        mandate_rule_id: new.mandate_rule_id,
        matched_rule_ids,
        effect: new.effect,
        disposition: new.disposition,
        actor: new.actor,
        reason: clean_reason,
    }
}

fn sanitize_project_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "/" {
        return trimmed.to_owned();
    }
    scrub_egress_pii_text(trimmed.trim_end_matches('/'))
}

fn prune_stale_in_flight(map: &mut BTreeMap<String, InFlightSpend>, now_ms: u64) {
    let cutoff = now_ms.saturating_sub(IN_FLIGHT_STALE_MS);
    map.retain(|_, v| v.timestamp_ms >= cutoff);
}

fn clip_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let clipped: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{clipped}…")
}
