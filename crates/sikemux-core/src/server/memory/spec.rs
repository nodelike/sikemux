use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::memory::{Learned, MemoryRule, Store};
use sikemux_view::playbook::Entry;
use sikemux_view::slice::Decision;

use super::{Core, Held};
use crate::server::access::Peer;
use crate::server::changed::{ChangedCore, Topic, What};
use crate::server::parts::Parts;

const GENESIS: &str = "genesis";
const MAX_RECEIPTS: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum SpecKind {
    Rule,
    Decision,
}

impl SpecKind {
    fn tag(self) -> &'static str {
        match self {
            Self::Rule => "rule",
            Self::Decision => "decision",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum SpecSigner {
    LocalPerson,
    OrgAdmin,
    Agent,
}

impl SpecSigner {
    fn tag(self) -> &'static str {
        match self {
            Self::LocalPerson => "local_person",
            Self::OrgAdmin => "org_admin",
            Self::Agent => "agent",
        }
    }

    pub(crate) fn from_learned(learned: &Learned, store: Store) -> Self {
        if learned.agent.is_some() {
            Self::Agent
        } else if store == Store::Org {
            Self::OrgAdmin
        } else {
            Self::LocalPerson
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum SpecAction {
    Added,
    Updated,
    Retired,
    Overruled,
    Restored,
    Synced,
}

impl SpecAction {
    fn tag(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Updated => "updated",
            Self::Retired => "retired",
            Self::Overruled => "overruled",
            Self::Restored => "restored",
            Self::Synced => "synced",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SpecReceipt {
    pub seq: u64,
    pub kind: SpecKind,
    pub entry_id: u64,
    pub action: SpecAction,
    pub signer: SpecSigner,
    pub signed_at: u64,
    pub text_hash: String,
    pub prev_hash: String,
    pub entry_hash: String,
}

/// Signed hash-chained Kernel Spec ledger unifying Person Rules and Decisions in one store.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SpecLedger {
    #[serde(default)]
    pub next_seq: u64,
    #[serde(default)]
    pub base_hash: String,
    #[serde(default)]
    pub head_hash: String,
    #[serde(default)]
    pub prefix_hash: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub receipts: Vec<SpecReceipt>,
}

impl SpecLedger {
    pub(crate) fn is_empty(&self) -> bool {
        self.next_seq == 0 && self.receipts.is_empty() && self.prefix_hash.is_empty()
    }

    pub(crate) fn append(
        &mut self,
        kind: SpecKind,
        entry_id: u64,
        action: SpecAction,
        signer: SpecSigner,
        signed_at: u64,
        payload: &str,
    ) {
        if self.base_hash.is_empty() {
            self.base_hash = GENESIS.to_owned();
        }
        let prev_hash = if self.head_hash.is_empty() {
            self.base_hash.clone()
        } else {
            self.head_hash.clone()
        };
        self.next_seq += 1;
        let seq = self.next_seq;
        let text_hash = sha256_hex(payload.as_bytes());
        let entry_hash = receipt_hash(
            seq, kind, entry_id, action, signer, signed_at, &text_hash, &prev_hash,
        );
        self.head_hash = entry_hash.clone();
        self.receipts.push(SpecReceipt {
            seq,
            kind,
            entry_id,
            action,
            signer,
            signed_at,
            text_hash,
            prev_hash,
            entry_hash,
        });
        while self.receipts.len() > MAX_RECEIPTS {
            let dropped = self.receipts.remove(0);
            self.base_hash = dropped.entry_hash;
        }
    }

    pub(crate) fn refresh_prefix_hash(&mut self, rules: &[MemoryRule], decisions: &[Decision]) {
        let mut active_rules: Vec<&MemoryRule> = rules
            .iter()
            .filter(|rule| rule.learned.agent.is_none() && rule.superseded_by.is_none())
            .collect();
        sikemux_base::sort::by_key(&mut active_rules, |rule| rule.id);

        let mut standing_decisions: Vec<&Decision> = decisions
            .iter()
            .filter(|decision| decision.retired.is_none() && decision.superseded_by.is_none())
            .collect();
        sikemux_base::sort::by_key(&mut standing_decisions, |decision| decision.id);

        let mut hasher = Sha256::new();
        for rule in active_rules {
            hasher.update(b"R|");
            hasher.update(rule.id.to_le_bytes());
            hasher.update([u8::from(rule.pinned)]);
            hasher.update(rule.text.as_bytes());
            hasher.update(b"\n");
        }
        for decision in standing_decisions {
            hasher.update(b"D|");
            hasher.update(decision.id.to_le_bytes());
            hasher.update([u8::from(decision.pinned)]);
            hasher.update(decision.text.as_bytes());
            if let Some(why) = &decision.why {
                hasher.update(b"|");
                hasher.update(why.as_bytes());
            }
            hasher.update(b"\n");
        }
        self.prefix_hash = hex_digest(hasher.finalize());
    }

    pub(crate) fn digest(&self) -> Option<String> {
        let head = short_hex(&self.head_hash);
        let prefix = short_hex(&self.prefix_hash);
        match (head, prefix) {
            (Some(head), Some(prefix)) => Some(format!("spec:{head}:{prefix}")),
            (Some(head), None) => Some(format!("spec:{head}")),
            (None, Some(prefix)) => Some(format!("spec:prefix:{prefix}")),
            (None, None) => None,
        }
    }

    pub(crate) fn merge_from(&mut self, other: SpecLedger) {
        if self.receipts.is_empty() {
            *self = other;
            return;
        }
        for receipt in other.receipts {
            self.append(
                receipt.kind,
                receipt.entry_id,
                receipt.action,
                receipt.signer,
                receipt.signed_at,
                &receipt.text_hash,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn receipt_hash(
    seq: u64,
    kind: SpecKind,
    entry_id: u64,
    action: SpecAction,
    signer: SpecSigner,
    signed_at: u64,
    text_hash: &str,
    prev_hash: &str,
) -> String {
    let material = format!(
        "{seq}|{}|{entry_id}|{}|{}|{signed_at}|{text_hash}|{prev_hash}",
        kind.tag(),
        action.tag(),
        signer.tag()
    );
    sha256_hex(material.as_bytes())
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex_digest(hasher.finalize())
}

fn hex_digest(bytes: impl AsRef<[u8]>) -> String {
    let mut out = String::with_capacity(bytes.as_ref().len() * 2);
    for byte in bytes.as_ref() {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn short_hex(value: &str) -> Option<&str> {
    if value.is_empty() {
        return None;
    }
    Some(value.get(..12).unwrap_or(value))
}

pub(super) fn sign_rule(
    held: &mut Held,
    rule_id: u64,
    action: SpecAction,
    signer: SpecSigner,
    payload: &str,
) {
    held.spec
        .append(SpecKind::Rule, rule_id, action, signer, epoch_ms(), payload);
    held.spec.refresh_prefix_hash(&held.rules, &held.decisions);
}

/// Syncs a board decision mutation into the unified signed Kernel Spec ledger, advancing the
/// cache-safe delta stream and notifying Playbook clients.
pub(crate) fn on_board_decisions_changed(
    core: &Core,
    project: &str,
    decisions: Vec<Decision>,
    decision_id: u64,
    by_person: bool,
    line: String,
) {
    let action = if line.contains("overruled") {
        SpecAction::Overruled
    } else if line.contains("restored") {
        SpecAction::Restored
    } else if line.contains("retired") {
        SpecAction::Retired
    } else if line.contains("updated") {
        SpecAction::Updated
    } else {
        SpecAction::Added
    };
    let signer = if by_person {
        SpecSigner::LocalPerson
    } else {
        SpecSigner::Agent
    };
    let key = {
        let mut state = core.memory().state.locked();
        let key = state.key_of(project);
        let held = state
            .held
            .entry(key.clone())
            .or_insert_with(|| Held::new(&key, Store::Project));
        held.decisions = decisions;
        held.spec.append(
            SpecKind::Decision,
            decision_id,
            action,
            signer,
            epoch_ms(),
            &line,
        );
        held.spec.refresh_prefix_hash(&held.rules, &held.decisions);
        core.memory().save(&mut state, &key);
        key
    };
    core.memory().record_change(Some(key), line);
    core.changed(What::Read(Topic::Playbook));
}

/// All non-superseded decisions across stores applying to `project` (plus `own`), newest first.
pub(crate) fn all_decisions(core: &Core, project: &str) -> Vec<Decision> {
    let state = core.memory().state.locked();
    let mut seen = std::collections::HashSet::new();
    let mut decisions = Vec::new();
    for held in state.applying(project) {
        for decision in &held.decisions {
            if decision.superseded_by.is_none() && seen.insert(decision.id) {
                decisions.push(decision.clone());
            }
        }
    }
    let own_key = state.key_of(project);
    if let Some(held) = state.held.get(&own_key) {
        for decision in &held.decisions {
            if decision.superseded_by.is_none() && seen.insert(decision.id) {
                decisions.push(decision.clone());
            }
        }
    }
    sikemux_base::sort::by_key(&mut decisions, |decision| {
        std::cmp::Reverse(decision.learned.at)
    });
    decisions
}

/// Standing decisions across stores applying to `project` (project, space, org, personal),
/// plus `own` when not already in `applying`, preserving each entry's owning [`Store`].
pub(crate) fn standing_decisions_with_scope(core: &Core, project: &str) -> Vec<(Store, Decision)> {
    let state = core.memory().state.locked();
    let mut seen = std::collections::HashSet::new();
    let mut decisions = Vec::new();
    for held in state.applying(project) {
        for decision in &held.decisions {
            if decision.retired.is_none()
                && decision.superseded_by.is_none()
                && seen.insert(decision.id)
            {
                decisions.push((held.store, decision.clone()));
            }
        }
    }
    let own_key = state.key_of(project);
    if let Some(held) = state.held.get(&own_key) {
        for decision in &held.decisions {
            if decision.retired.is_none()
                && decision.superseded_by.is_none()
                && seen.insert(decision.id)
            {
                decisions.push((held.store, decision.clone()));
            }
        }
    }
    decisions
}

/// Standing decisions across stores applying to `project` (project, space, org, personal),
/// oldest first within each store.
pub(crate) fn standing_decisions(core: &Core, project: &str) -> Vec<Decision> {
    standing_decisions_with_scope(core, project)
        .into_iter()
        .map(|(_, decision)| decision)
        .collect()
}

/// Standing decisions belonging strictly to `project`'s own store (for org-peer sharing without
/// leaking personal or unrelated space decisions).
pub(crate) fn own_standing_decisions(core: &Core, project: &str) -> Vec<Decision> {
    let state = core.memory().state.locked();
    let key = state.key_of(project);
    state
        .held
        .get(&key)
        .map(|held| {
            held.decisions
                .iter()
                .filter(|decision| decision.retired.is_none() && decision.superseded_by.is_none())
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// Pinned standing decisions in the unified Kernel Spec ledger for `project`, oldest first.
pub(crate) fn pinned_decisions(core: &Core, project: &str) -> Vec<Decision> {
    standing_decisions(core, project)
        .into_iter()
        .filter(|decision| decision.pinned)
        .collect()
}

/// Pinned + recent standing decisions since `since` from the unified Kernel Spec ledger, newest first.
pub(crate) fn standing_since(core: &Core, project: &str, since: u64, most: usize) -> Vec<Decision> {
    let all = standing_decisions(core, project);
    let mut pinned: Vec<Decision> = all.iter().filter(|d| d.pinned).cloned().collect();
    pinned.reverse();
    let mut recent: Vec<Decision> = all
        .into_iter()
        .filter(|d| !d.pinned && d.learned.at >= since)
        .collect();
    recent.reverse();
    let mut out = pinned;
    out.extend(recent);
    out.truncate(most);
    out
}

/// Unified Playbook read: Person Rules, Agent Notes, Decisions, and signed Kernel Spec digest.
pub(crate) fn for_playbook(
    core: &Core,
    project: &str,
    peer: &Peer,
) -> (Vec<Entry>, Vec<Entry>, Vec<Decision>, Option<String>) {
    let (rules, notes) = super::for_playbook(core, project, peer);
    let decisions = all_decisions(core, project);
    let digest = {
        let state = core.memory().state.locked();
        let key = state.key_of(project);
        state.held.get(&key).and_then(|held| held.spec.digest())
    };
    (rules, notes, decisions, digest)
}
