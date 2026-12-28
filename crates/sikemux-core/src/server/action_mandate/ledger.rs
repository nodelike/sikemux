//! Append-only bounded audit & spend ledger for `ActionMandate` evaluations and executions.
//!
//! Records approved, auto-executed, escalated, and denied mandated actions per org/project so
//! rolling spend ceilings (`window_secs`) and future UI/audit views operate on real core data.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use uuid::Uuid;

use super::{MandateEffect, MandateSurface, TrustBoundary};
use crate::server::kept::Kept;
use crate::server::pii_scrub::scrub_pii;

const LEDGER_FILE: &str = "action-mandate-ledger.json";
const MAX_LEDGER_ENTRIES: usize = 2_048;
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
}

pub(crate) struct MandateLedger {
    file: Kept,
    stored: Mutex<StoredLedger>,
}

impl MandateLedger {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        let file = Kept::new(data_dir, LEDGER_FILE);
        Self {
            stored: Mutex::new(file.load()),
            file,
        }
    }

    pub(crate) fn flush(&self) {
        self.file.flush();
    }

    /// Appends one PII-scrubbed entry to the bounded mandate ledger.
    pub(crate) fn record(&self, new: NewLedgerEntry) -> MandateLedgerEntry {
        self.record_at(new, epoch_ms())
    }

    pub(crate) fn record_at(&self, new: NewLedgerEntry, now_ms: u64) -> MandateLedgerEntry {
        let clean_target = clip_chars(&scrub_pii(&new.target).text, MAX_TARGET_CHARS);
        let clean_reason = new
            .reason
            .map(|r| clip_chars(&scrub_pii(&r).text, MAX_REASON_CHARS));
        let clean_currency = new
            .currency
            .map(|c| c.trim().to_ascii_uppercase())
            .filter(|c| !c.is_empty());
        let clean_amount = new.amount.filter(|a| a.is_finite() && *a >= 0.0);

        let entry = MandateLedgerEntry {
            id: format!("mldg-{}", Uuid::now_v7()),
            timestamp_ms: now_ms,
            org_id: new.org_id,
            project: new.project,
            agent_id: new.agent_id,
            surface: new.surface,
            trust_boundary: new.trust_boundary,
            action: new.action,
            target: clean_target,
            amount: clean_amount,
            currency: clean_currency,
            mandate_rule_id: new.mandate_rule_id,
            effect: new.effect,
            disposition: new.disposition,
            actor: new.actor,
            reason: clean_reason,
        };

        let mut stored = self.stored.locked();
        stored.entries.push(entry.clone());
        if stored.entries.len() > MAX_LEDGER_ENTRIES {
            let overflow = stored.entries.len() - MAX_LEDGER_ENTRIES;
            stored.entries.drain(..overflow);
        }
        self.file.save_soon(&*stored);
        entry
    }

    /// Computes total executed spend for `rule_id` (or org/project scope) in the rolling window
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
        let stored = self.stored.locked();
        stored
            .entries
            .iter()
            .filter(|entry| {
                if entry.timestamp_ms < cutoff || !entry.disposition.counts_as_spend() {
                    return false;
                }
                if entry.mandate_rule_id.as_deref() != Some(rule_id) {
                    return false;
                }
                let scope_ok = match org_id {
                    Some(org) if !org.is_empty() => entry.org_id.as_deref() == Some(org),
                    _ => entry.project == project,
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
            .sum()
    }

    /// Queries the ledger newest-first with aggregated spend totals per currency.
    pub(crate) fn query(&self, filter: &LedgerQuery) -> LedgerReport {
        let limit = filter.limit.unwrap_or(100).clamp(1, 500);
        let stored = self.stored.locked();
        let matched: Vec<&MandateLedgerEntry> = stored
            .entries
            .iter()
            .rev()
            .filter(|entry| {
                if let Some(org) = filter.org_id.as_deref().filter(|s| !s.trim().is_empty()) {
                    if entry.org_id.as_deref() != Some(org.trim()) {
                        return false;
                    }
                }
                if let Some(proj) = filter.project.as_deref().filter(|s| !s.trim().is_empty()) {
                    if entry.project != proj.trim() {
                        return false;
                    }
                }
                if let Some(surface) = filter.surface {
                    if entry.surface != surface {
                        return false;
                    }
                }
                if let Some(rule_id) = filter.rule_id.as_deref().filter(|s| !s.trim().is_empty()) {
                    if entry.mandate_rule_id.as_deref() != Some(rule_id.trim()) {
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

fn clip_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let clipped: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{clipped}…")
}
