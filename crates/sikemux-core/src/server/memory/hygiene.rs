//! Automatic memory hygiene: supersede-chain compaction, normalized deduplication, stale/retired
//! pruning, and auxiliary metadata cleanup so org/project memory stays fast and bounded at 10,000+
//! entries without ever dropping pinned invariants or active person-authored rules.

use std::collections::{HashMap, HashSet};

use sikemux_process::sync::Locked;
use sikemux_view::memory::{CheckOutcome, Knowledge, MemoryRule, Stale, Store};
use sikemux_view::slice::Decision;

use super::{tell_clients, Core, Held};
use crate::server::parts::Parts;

/// Cadence for background hygiene passes inside `check::settle`.
pub(super) const HYGIENE_EVERY_MS: u64 = 6 * 60 * 60 * 1000;
/// Superseded entries older than 14 days (or beyond the per-kind cap) are compacted away.
pub(super) const SUPERSEDED_RETENTION_MS: u64 = 14 * 24 * 60 * 60 * 1000;
/// Unpinned stale agent knowledge/rules older than 30 days (or beyond the stale cap) are pruned.
pub(super) const STALE_PRUNE_MS: u64 = 30 * 24 * 60 * 60 * 1000;
/// Unpinned retired decisions older than 30 days (or beyond the retired cap) are pruned.
pub(super) const RETIRED_DECISION_PRUNE_MS: u64 = 30 * 24 * 60 * 60 * 1000;
/// Cross-host personal sync tombstones older than 90 days are pruned.
pub(super) const TOMBSTONE_RETENTION_MS: u64 = 90 * 24 * 60 * 60 * 1000;

pub(super) const MAX_SUPERSEDED_RETAINED: usize = 128;
pub(super) const MAX_STALE_RETAINED: usize = 256;
pub(super) const MAX_RETIRED_DECISIONS_RETAINED: usize = 128;
pub(super) const MAX_TOMBSTONES: usize = 4_096;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct HygieneReport {
    pub chains_compressed: usize,
    pub duplicates_merged: usize,
    pub superseded_pruned: usize,
    pub stale_pruned: usize,
    pub retired_decisions_pruned: usize,
    pub dangling_goals_decoupled: usize,
    pub metadata_pruned: usize,
    pub tombstones_pruned: usize,
}

impl HygieneReport {
    pub(super) fn changed(&self) -> bool {
        self.chains_compressed > 0
            || self.duplicates_merged > 0
            || self.superseded_pruned > 0
            || self.stale_pruned > 0
            || self.retired_decisions_pruned > 0
            || self.dangling_goals_decoupled > 0
            || self.metadata_pruned > 0
            || self.tombstones_pruned > 0
    }
}

/// Canonical duplicate-detection key: lowercase with all whitespace collapsed to single spaces.
pub(super) fn normalized_key(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_space = true;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn stale_since(stale: &Stale) -> u64 {
    match stale {
        Stale::Failed { since, .. } | Stale::CodeChanged { since, .. } => *since,
        Stale::Disputed { by, .. } => by.at,
    }
}

fn rule_ts(rule: &MemoryRule) -> u64 {
    rule.updated_at.unwrap_or(rule.learned.at)
}

fn knowledge_ts(known: &Knowledge) -> u64 {
    known.updated_at.unwrap_or(known.learned.at)
}

fn decision_ts(decision: &Decision) -> u64 {
    let retired = decision.retired.as_ref().map_or(0, |by| by.at);
    let restored = decision.restored.unwrap_or(0);
    decision.learned.at.max(retired).max(restored)
}

/// Path-compresses transitive supersede links (`A -> B -> C` becomes `A -> C`) with cycle guards.
fn compress_supersede_links(links: &HashMap<u64, u64>, start: u64) -> Option<u64> {
    let mut current = *links.get(&start)?;
    let mut visited = HashSet::new();
    visited.insert(start);
    for _ in 0..64 {
        if !visited.insert(current) {
            break;
        }
        match links.get(&current) {
            Some(&next) if next != current => current = next,
            _ => break,
        }
    }
    (current != start).then_some(current)
}

fn compress_rules_chains(rules: &mut [MemoryRule]) -> usize {
    let links: HashMap<u64, u64> = rules
        .iter()
        .filter_map(|r| r.superseded_by.map(|by| (r.id, by)))
        .collect();
    let mut changed = 0;
    for rule in rules {
        if let Some(old) = rule.superseded_by {
            if let Some(final_id) = compress_supersede_links(&links, rule.id) {
                if final_id != old {
                    rule.superseded_by = Some(final_id);
                    changed += 1;
                }
            }
        }
    }
    changed
}

fn compress_knowledge_chains(knowledge: &mut [Knowledge]) -> usize {
    let links: HashMap<u64, u64> = knowledge
        .iter()
        .filter_map(|k| k.superseded_by.map(|by| (k.id, by)))
        .collect();
    let mut changed = 0;
    for known in knowledge {
        if let Some(old) = known.superseded_by {
            if let Some(final_id) = compress_supersede_links(&links, known.id) {
                if final_id != old {
                    known.superseded_by = Some(final_id);
                    changed += 1;
                }
            }
        }
    }
    changed
}

fn compress_decision_chains(decisions: &mut [Decision]) -> usize {
    let links: HashMap<u64, u64> = decisions
        .iter()
        .filter_map(|d| d.superseded_by.map(|by| (d.id, by)))
        .collect();
    let mut changed = 0;
    for decision in decisions {
        if let Some(old) = decision.superseded_by {
            if let Some(final_id) = compress_supersede_links(&links, decision.id) {
                if final_id != old {
                    decision.superseded_by = Some(final_id);
                    changed += 1;
                }
            }
        }
    }
    changed
}

fn record_personal_tombstone(held: &mut Held, sync_id: Option<String>, now: u64) {
    if held.store == Store::Personal {
        if let Some(sid) = sync_id {
            held.tombstones
                .entry(sid)
                .and_modify(|prev| *prev = (*prev).max(now))
                .or_insert(now);
        }
    }
}

fn dedup_rules(held: &mut Held, now: u64) -> usize {
    let mut by_text: HashMap<String, Vec<usize>> = HashMap::new();
    for (idx, rule) in held.rules.iter().enumerate() {
        if rule.superseded_by.is_some() {
            continue;
        }
        let key = normalized_key(&rule.text);
        if key.is_empty() {
            continue;
        }
        by_text.entry(key).or_default().push(idx);
    }

    let mut drop_indices: HashSet<usize> = HashSet::new();
    let mut remap: HashMap<u64, u64> = HashMap::new();
    let mut promote_anchors: Vec<(usize, Vec<String>, bool)> = Vec::new();

    for indices in by_text.into_values() {
        if indices.len() <= 1 {
            continue;
        }
        let Some(&winner_idx) = indices.iter().max_by_key(|&&idx| {
            held.rules.get(idx).map(|r| {
                (
                    r.learned.agent.is_none(),
                    r.pinned,
                    r.stale.is_none(),
                    rule_ts(r),
                    r.id,
                )
            })
        }) else {
            continue;
        };
        let Some(winner) = held.rules.get(winner_idx) else {
            continue;
        };
        let winner_id = winner.id;
        let winner_is_person = winner.learned.agent.is_none();
        let mut extra_anchors = Vec::new();
        let mut inherit_pin = false;
        for idx in indices {
            if idx == winner_idx {
                continue;
            }
            let Some(dup) = held.rules.get(idx) else {
                continue;
            };
            if dup.pinned && (dup.learned.agent.is_none() == winner_is_person) {
                inherit_pin = true;
            }
            for path in &dup.anchored_paths {
                if !winner.anchored_paths.contains(path) && !extra_anchors.contains(path) {
                    extra_anchors.push(path.clone());
                }
            }
            remap.insert(dup.id, winner_id);
            drop_indices.insert(idx);
        }
        if !extra_anchors.is_empty() || inherit_pin {
            promote_anchors.push((winner_idx, extra_anchors, inherit_pin));
        }
    }

    if drop_indices.is_empty() {
        return 0;
    }

    for (winner_idx, anchors, inherit_pin) in promote_anchors {
        if let Some(winner) = held.rules.get_mut(winner_idx) {
            if inherit_pin {
                winner.pinned = true;
            }
            winner.anchored_paths.extend(anchors);
        }
    }

    let mut tombstones = Vec::new();
    let mut idx = 0usize;
    held.rules.retain(|rule| {
        let keep = !drop_indices.contains(&idx);
        if !keep {
            tombstones.push(rule.sync_id.clone());
        }
        idx += 1;
        keep
    });
    for sid in tombstones {
        record_personal_tombstone(held, sid, now);
    }
    for rule in &mut held.rules {
        if let Some(target) = rule.superseded_by.and_then(|id| remap.get(&id).copied()) {
            if target != rule.id {
                rule.superseded_by = Some(target);
            }
        }
    }
    drop_indices.len()
}

fn dedup_knowledge(held: &mut Held, now: u64) -> usize {
    let mut by_text: HashMap<String, Vec<usize>> = HashMap::new();
    for (idx, known) in held.knowledge.iter().enumerate() {
        if known.superseded_by.is_some() {
            continue;
        }
        let key = normalized_key(&known.text);
        if key.is_empty() {
            continue;
        }
        by_text.entry(key).or_default().push(idx);
    }

    let mut drop_indices: HashSet<usize> = HashSet::new();
    let mut remap: HashMap<u64, u64> = HashMap::new();
    let mut merges: Vec<(usize, Vec<String>, Vec<String>, bool)> = Vec::new();

    for indices in by_text.into_values() {
        if indices.len() <= 1 {
            continue;
        }
        let Some(&winner_idx) = indices.iter().max_by_key(|&&idx| {
            held.knowledge.get(idx).map(|k| {
                let verified = k
                    .checked
                    .as_ref()
                    .is_some_and(|c| c.outcome == CheckOutcome::Passed);
                (
                    k.pinned,
                    k.stale.is_none(),
                    verified,
                    k.learned.agent.is_none(),
                    knowledge_ts(k),
                    k.id,
                )
            })
        }) else {
            continue;
        };
        let Some(winner) = held.knowledge.get(winner_idx) else {
            continue;
        };
        let winner_id = winner.id;
        let mut extra_about = Vec::new();
        let mut extra_anchors = Vec::new();
        let mut inherit_pin = false;
        for idx in indices {
            if idx == winner_idx {
                continue;
            }
            let Some(dup) = held.knowledge.get(idx) else {
                continue;
            };
            if dup.pinned {
                inherit_pin = true;
            }
            for tag in &dup.about {
                if !winner.about.contains(tag) && !extra_about.contains(tag) {
                    extra_about.push(tag.clone());
                }
            }
            for path in &dup.anchored_paths {
                if !winner.anchored_paths.contains(path) && !extra_anchors.contains(path) {
                    extra_anchors.push(path.clone());
                }
            }
            remap.insert(dup.id, winner_id);
            drop_indices.insert(idx);
        }
        if !extra_about.is_empty() || !extra_anchors.is_empty() || inherit_pin {
            merges.push((winner_idx, extra_about, extra_anchors, inherit_pin));
        }
    }

    if drop_indices.is_empty() {
        return 0;
    }

    for (winner_idx, about, anchors, inherit_pin) in merges {
        if let Some(winner) = held.knowledge.get_mut(winner_idx) {
            if inherit_pin {
                winner.pinned = true;
            }
            winner.about.extend(about);
            winner.about.truncate(super::MAX_ABOUT);
            winner.anchored_paths.extend(anchors);
        }
    }

    let mut tombstones = Vec::new();
    let mut idx = 0usize;
    held.knowledge.retain(|known| {
        let keep = !drop_indices.contains(&idx);
        if !keep {
            tombstones.push(known.sync_id.clone());
        }
        idx += 1;
        keep
    });
    for sid in tombstones {
        record_personal_tombstone(held, sid, now);
    }
    for known in &mut held.knowledge {
        if let Some(target) = known.superseded_by.and_then(|id| remap.get(&id).copied()) {
            if target != known.id {
                known.superseded_by = Some(target);
            }
        }
    }
    drop_indices.len()
}

fn dedup_decisions(held: &mut Held) -> usize {
    let mut by_text: HashMap<String, Vec<usize>> = HashMap::new();
    for (idx, decision) in held.decisions.iter().enumerate() {
        if decision.retired.is_some() || decision.superseded_by.is_some() {
            continue;
        }
        let key = normalized_key(&decision.text);
        if key.is_empty() {
            continue;
        }
        by_text.entry(key).or_default().push(idx);
    }

    let mut drop_indices: HashSet<usize> = HashSet::new();
    let mut remap: HashMap<u64, u64> = HashMap::new();
    let mut merges: Vec<(usize, Option<String>, Vec<String>, bool)> = Vec::new();

    for indices in by_text.into_values() {
        if indices.len() <= 1 {
            continue;
        }
        let Some(&winner_idx) = indices.iter().max_by_key(|&&idx| {
            held.decisions.get(idx).map(|d| {
                (
                    d.pinned,
                    d.learned.agent.is_none(),
                    d.why.is_some(),
                    decision_ts(d),
                    d.id,
                )
            })
        }) else {
            continue;
        };
        let Some(winner) = held.decisions.get(winner_idx) else {
            continue;
        };
        let winner_id = winner.id;
        let mut fallback_why = None;
        let mut extra_anchors = Vec::new();
        let mut inherit_pin = false;
        for idx in indices {
            if idx == winner_idx {
                continue;
            }
            let Some(dup) = held.decisions.get(idx) else {
                continue;
            };
            if dup.pinned {
                inherit_pin = true;
            }
            if winner.why.is_none() && fallback_why.is_none() {
                fallback_why = dup.why.clone();
            }
            for path in &dup.anchored_paths {
                if !winner.anchored_paths.contains(path) && !extra_anchors.contains(path) {
                    extra_anchors.push(path.clone());
                }
            }
            remap.insert(dup.id, winner_id);
            drop_indices.insert(idx);
        }
        if fallback_why.is_some() || !extra_anchors.is_empty() || inherit_pin {
            merges.push((winner_idx, fallback_why, extra_anchors, inherit_pin));
        }
    }

    if drop_indices.is_empty() {
        return 0;
    }

    for (winner_idx, why, anchors, inherit_pin) in merges {
        if let Some(winner) = held.decisions.get_mut(winner_idx) {
            if inherit_pin {
                winner.pinned = true;
            }
            if winner.why.is_none() {
                winner.why = why;
            }
            winner.anchored_paths.extend(anchors);
        }
    }

    let mut idx = 0usize;
    held.decisions.retain(|_| {
        let keep = !drop_indices.contains(&idx);
        idx += 1;
        keep
    });
    for decision in &mut held.decisions {
        if let Some(target) = decision
            .superseded_by
            .and_then(|id| remap.get(&id).copied())
        {
            if target != decision.id {
                decision.superseded_by = Some(target);
            }
        }
    }
    drop_indices.len()
}

fn prune_superseded_rules(held: &mut Held, now: u64) -> usize {
    let mut superseded: Vec<(usize, u64, u64)> = held
        .rules
        .iter()
        .enumerate()
        .filter(|(_, r)| r.superseded_by.is_some())
        .map(|(idx, r)| (idx, rule_ts(r), r.id))
        .collect();
    if superseded.is_empty() {
        return 0;
    }
    sikemux_base::sort::by(&mut superseded, |a, b| {
        b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2))
    });
    let cutoff = now.saturating_sub(SUPERSEDED_RETENTION_MS);
    let mut drop_indices = HashSet::new();
    for (rank, (idx, ts, _)) in superseded.into_iter().enumerate() {
        if rank >= MAX_SUPERSEDED_RETAINED || ts <= cutoff {
            drop_indices.insert(idx);
        }
    }
    if drop_indices.is_empty() {
        return 0;
    }
    let mut tombstones = Vec::new();
    let mut idx = 0usize;
    held.rules.retain(|rule| {
        let keep = !drop_indices.contains(&idx);
        if !keep {
            tombstones.push(rule.sync_id.clone());
        }
        idx += 1;
        keep
    });
    for sid in tombstones {
        record_personal_tombstone(held, sid, now);
    }
    drop_indices.len()
}

fn prune_superseded_knowledge(held: &mut Held, now: u64) -> usize {
    let mut superseded: Vec<(usize, u64, u64)> = held
        .knowledge
        .iter()
        .enumerate()
        .filter(|(_, k)| k.superseded_by.is_some())
        .map(|(idx, k)| (idx, knowledge_ts(k), k.id))
        .collect();
    if superseded.is_empty() {
        return 0;
    }
    sikemux_base::sort::by(&mut superseded, |a, b| {
        b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2))
    });
    let cutoff = now.saturating_sub(SUPERSEDED_RETENTION_MS);
    let mut drop_indices = HashSet::new();
    for (rank, (idx, ts, _)) in superseded.into_iter().enumerate() {
        if rank >= MAX_SUPERSEDED_RETAINED || ts <= cutoff {
            drop_indices.insert(idx);
        }
    }
    if drop_indices.is_empty() {
        return 0;
    }
    let mut tombstones = Vec::new();
    let mut idx = 0usize;
    held.knowledge.retain(|known| {
        let keep = !drop_indices.contains(&idx);
        if !keep {
            tombstones.push(known.sync_id.clone());
        }
        idx += 1;
        keep
    });
    for sid in tombstones {
        record_personal_tombstone(held, sid, now);
    }
    drop_indices.len()
}

fn prune_superseded_decisions(held: &mut Held, now: u64) -> usize {
    let mut superseded: Vec<(usize, u64, u64)> = held
        .decisions
        .iter()
        .enumerate()
        .filter(|(_, d)| d.superseded_by.is_some() && !d.pinned)
        .map(|(idx, d)| (idx, decision_ts(d), d.id))
        .collect();
    if superseded.is_empty() {
        return 0;
    }
    sikemux_base::sort::by(&mut superseded, |a, b| {
        b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2))
    });
    let cutoff = now.saturating_sub(SUPERSEDED_RETENTION_MS);
    let mut drop_indices = HashSet::new();
    for (rank, (idx, ts, _)) in superseded.into_iter().enumerate() {
        if rank >= MAX_SUPERSEDED_RETAINED || ts <= cutoff {
            drop_indices.insert(idx);
        }
    }
    if drop_indices.is_empty() {
        return 0;
    }
    let mut idx = 0usize;
    held.decisions.retain(|_| {
        let keep = !drop_indices.contains(&idx);
        idx += 1;
        keep
    });
    drop_indices.len()
}

fn prune_stale_agent_entries(held: &mut Held, now: u64) -> usize {
    let cutoff = now.saturating_sub(STALE_PRUNE_MS);
    let mut pruned = 0;

    // 1. Stale unpinned agent-authored rules past retention or cap.
    let mut stale_rules: Vec<(usize, u64, u64)> = held
        .rules
        .iter()
        .enumerate()
        .filter_map(|(idx, rule)| {
            if rule.pinned || rule.learned.agent.is_none() || rule.superseded_by.is_some() {
                return None;
            }
            rule.stale
                .as_ref()
                .map(|stale| (idx, stale_since(stale), rule.id))
        })
        .collect();
    sikemux_base::sort::by(&mut stale_rules, |a, b| {
        b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2))
    });
    let mut drop_rule_indices = HashSet::new();
    for (rank, (idx, since, _)) in stale_rules.into_iter().enumerate() {
        if rank >= MAX_STALE_RETAINED || since <= cutoff {
            drop_rule_indices.insert(idx);
        }
    }
    if !drop_rule_indices.is_empty() {
        let mut tombstones = Vec::new();
        let mut idx = 0usize;
        held.rules.retain(|rule| {
            let keep = !drop_rule_indices.contains(&idx);
            if !keep {
                tombstones.push(rule.sync_id.clone());
            }
            idx += 1;
            keep
        });
        for sid in tombstones {
            record_personal_tombstone(held, sid, now);
        }
        pruned += drop_rule_indices.len();
    }

    // 2. Stale unpinned agent-authored knowledge past retention or cap.
    let mut stale_knowledge: Vec<(usize, u64, u64)> = held
        .knowledge
        .iter()
        .enumerate()
        .filter_map(|(idx, known)| {
            if known.pinned || known.learned.agent.is_none() || known.superseded_by.is_some() {
                return None;
            }
            known
                .stale
                .as_ref()
                .map(|stale| (idx, stale_since(stale), known.id))
        })
        .collect();
    sikemux_base::sort::by(&mut stale_knowledge, |a, b| {
        b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2))
    });
    let mut drop_known_indices = HashSet::new();
    for (rank, (idx, since, _)) in stale_knowledge.into_iter().enumerate() {
        if rank >= MAX_STALE_RETAINED || since <= cutoff {
            drop_known_indices.insert(idx);
        }
    }
    if !drop_known_indices.is_empty() {
        let mut tombstones = Vec::new();
        let mut idx = 0usize;
        held.knowledge.retain(|known| {
            let keep = !drop_known_indices.contains(&idx);
            if !keep {
                tombstones.push(known.sync_id.clone());
            }
            idx += 1;
            keep
        });
        for sid in tombstones {
            record_personal_tombstone(held, sid, now);
        }
        pruned += drop_known_indices.len();
    }

    pruned
}

fn prune_retired_decisions(held: &mut Held, now: u64) -> usize {
    let cutoff = now.saturating_sub(RETIRED_DECISION_PRUNE_MS);
    let mut retired: Vec<(usize, u64, u64)> = held
        .decisions
        .iter()
        .enumerate()
        .filter_map(|(idx, d)| {
            if d.pinned {
                return None;
            }
            d.retired.as_ref().map(|by| (idx, by.at, d.id))
        })
        .collect();
    if retired.is_empty() {
        return 0;
    }
    sikemux_base::sort::by(&mut retired, |a, b| {
        b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2))
    });
    let mut drop_indices = HashSet::new();
    for (rank, (idx, at, _)) in retired.into_iter().enumerate() {
        if rank >= MAX_RETIRED_DECISIONS_RETAINED || at <= cutoff {
            drop_indices.insert(idx);
        }
    }
    if drop_indices.is_empty() {
        return 0;
    }
    let mut idx = 0usize;
    held.decisions.retain(|_| {
        let keep = !drop_indices.contains(&idx);
        idx += 1;
        keep
    });
    drop_indices.len()
}

fn prune_auxiliary_metadata(held: &mut Held, now: u64) -> (usize, usize) {
    let rule_ids: HashSet<u64> = held.rules.iter().map(|r| r.id).collect();
    let all_ids: HashSet<u64> = rule_ids
        .iter()
        .copied()
        .chain(held.knowledge.iter().map(|k| k.id))
        .collect();

    let mut meta_pruned = 0usize;

    let before = held.said_again_log.len();
    held.said_again_log.retain(|id, _| rule_ids.contains(id));
    meta_pruned += before - held.said_again_log.len();

    let before = held.graduation_prompted.len();
    held.graduation_prompted.retain(|id| rule_ids.contains(id));
    meta_pruned += before - held.graduation_prompted.len();

    let before = held.not_now.len();
    held.not_now.retain(|id| all_ids.contains(id));
    meta_pruned += before - held.not_now.len();

    let before = held.waiting.len();
    held.waiting.retain(|id| all_ids.contains(id));
    meta_pruned += before - held.waiting.len();

    let before = held.waiting_targets.len();
    held.waiting_targets.retain(|id, _| all_ids.contains(id));
    meta_pruned += before - held.waiting_targets.len();

    let before = held.dropped.len();
    held.dropped.retain(|id, _| all_ids.contains(id));
    meta_pruned += before - held.dropped.len();

    let before = held.refused.len();
    held.refused.retain(|id, _| all_ids.contains(id));
    meta_pruned += before - held.refused.len();

    let before = held.writers.len();
    held.writers.retain(|id, _| all_ids.contains(id));
    meta_pruned += before - held.writers.len();

    let cutoff = now.saturating_sub(TOMBSTONE_RETENTION_MS);
    let before = held.tombstones.len();
    held.tombstones.retain(|_, at| *at > cutoff);
    if held.tombstones.len() > MAX_TOMBSTONES {
        let mut by_age: Vec<(String, u64)> = held
            .tombstones
            .iter()
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        sikemux_base::sort::by(&mut by_age, |a, b| {
            b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0))
        });
        by_age.truncate(MAX_TOMBSTONES);
        held.tombstones = by_age.into_iter().collect();
    }
    let tombstones_pruned = before - held.tombstones.len();

    (meta_pruned, tombstones_pruned)
}

/// Runs full hygiene compaction on a single store in-place. Safe to call repeatedly; no-op for
/// mirrored copies owned by another host.
pub(super) fn compact_held(held: &mut Held, now: u64) -> HygieneReport {
    let mut report = HygieneReport::default();
    if held.mirrored {
        return report;
    }

    report.chains_compressed += compress_rules_chains(&mut held.rules);
    report.chains_compressed += compress_knowledge_chains(&mut held.knowledge);
    report.chains_compressed += compress_decision_chains(&mut held.decisions);

    report.duplicates_merged += dedup_rules(held, now);
    report.duplicates_merged += dedup_knowledge(held, now);
    report.duplicates_merged += dedup_decisions(held);

    // Re-compress once after dedup remaps any supersede targets.
    if report.duplicates_merged > 0 {
        report.chains_compressed += compress_rules_chains(&mut held.rules);
        report.chains_compressed += compress_knowledge_chains(&mut held.knowledge);
        report.chains_compressed += compress_decision_chains(&mut held.decisions);
    }

    report.superseded_pruned += prune_superseded_rules(held, now);
    report.superseded_pruned += prune_superseded_knowledge(held, now);
    report.superseded_pruned += prune_superseded_decisions(held, now);

    report.stale_pruned += prune_stale_agent_entries(held, now);
    report.retired_decisions_pruned += prune_retired_decisions(held, now);

    let (meta_pruned, tombstones_pruned) = prune_auxiliary_metadata(held, now);
    report.metadata_pruned = meta_pruned;
    report.tombstones_pruned = tombstones_pruned;

    if report.changed() {
        held.spec.refresh_prefix_hash(&held.rules, &held.decisions);
    }
    report
}

/// Clears `decision.goal` on mirrored project decisions whose card is no longer on the board,
/// preserving pinned and standing decisions intact.
pub(super) fn decouple_held_goals(held: &mut Held, live_cards: &HashSet<u64>) -> usize {
    if held.mirrored {
        return 0;
    }
    let mut decoupled = 0;
    for decision in &mut held.decisions {
        if let Some(goal_id) = decision.goal {
            if !live_cards.contains(&goal_id) {
                decision.goal = None;
                decoupled += 1;
            }
        }
    }
    if decoupled > 0 {
        held.spec.refresh_prefix_hash(&held.rules, &held.decisions);
    }
    decoupled
}

/// Runs periodic hygiene compaction across all locally owned stores, returning the timestamp when
/// the next hygiene pass comes due.
pub(super) fn sweep(core: &Core, now: u64) -> Option<u64> {
    let mut changed_any = false;
    let mut stale_changed = false;
    let should_run = {
        let state = core.memory().state.locked();
        if state.last_hygiene_at > 0 && now < state.last_hygiene_at.saturating_add(HYGIENE_EVERY_MS)
        {
            return Some(state.last_hygiene_at.saturating_add(HYGIENE_EVERY_MS));
        }
        true
    };
    if should_run {
        let _ = crate::server::board::goal::decouple_dangling_goals_all(core);
    }
    let next_due = {
        let mut state = core.memory().state.locked();
        state.last_hygiene_at = now;
        let keys: Vec<String> = state.held.keys().cloned().collect();
        for key in keys {
            let folder = state.folder_of(&key).cloned();
            let live_cards = folder
                .as_deref()
                .and_then(|folder| crate::server::board::goal::live_card_ids(core, folder));
            let mut report = match state.held.get_mut(&key) {
                Some(held) => compact_held(held, now),
                None => continue,
            };
            if let Some(live) = live_cards.as_ref() {
                if let Some(held) = state.held.get_mut(&key) {
                    report.dangling_goals_decoupled += decouple_held_goals(held, live);
                }
            }
            if report.changed() {
                changed_any = true;
                if report.stale_pruned > 0 {
                    stale_changed = true;
                }
                core.memory().save(&mut state, &key);
            }
        }
        now.saturating_add(HYGIENE_EVERY_MS)
    };
    if changed_any {
        tell_clients(core, stale_changed);
    }
    Some(next_due)
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use sikemux_view::memory::Learned;

    const DAY_MS: u64 = 24 * 60 * 60 * 1000;

    fn learned_by(agent: Option<&str>, at: u64) -> Learned {
        Learned {
            agent: agent.map(str::to_owned),
            name: agent.map(|_| "Worker".to_owned()),
            feed: None,
            turn: None,
            at,
            with: None,
            person: agent.is_none().then(|| "Kishore".to_owned()),
        }
    }

    fn rule(id: u64, text: &str, agent: Option<&str>, at: u64, pinned: bool) -> MemoryRule {
        MemoryRule {
            id,
            text: text.to_owned(),
            sensitive: false,
            learned: learned_by(agent, at),
            was: None,
            moved: None,
            pinned,
            supersedes: None,
            superseded_by: None,
            sync_id: None,
            updated_at: None,
            anchored_paths: Vec::new(),
            anchored_sha: None,
            stale: None,
        }
    }

    fn knowledge(id: u64, text: &str, agent: Option<&str>, at: u64, pinned: bool) -> Knowledge {
        Knowledge {
            id,
            text: text.to_owned(),
            about: Vec::new(),
            sensitive: false,
            check: None,
            learned: learned_by(agent, at),
            was: None,
            checked: None,
            stale: None,
            moved: None,
            pinned,
            supersedes: None,
            superseded_by: None,
            sync_id: None,
            updated_at: None,
            anchored_paths: Vec::new(),
            anchored_sha: None,
        }
    }

    fn decision(id: u64, text: &str, at: u64, pinned: bool, goal: Option<u64>) -> Decision {
        Decision {
            id,
            text: text.to_owned(),
            why: None,
            goal,
            learned: learned_by(Some("agent-1"), at),
            was: None,
            retired: None,
            restored: None,
            asked: None,
            holder: None,
            pinned,
            supersedes: None,
            superseded_by: None,
            anchored_paths: Vec::new(),
            anchored_sha: None,
            stale: None,
        }
    }

    #[test]
    fn hygiene_compresses_chains_dedups_prunes_stale_and_preserves_pinned() {
        let now = 200 * DAY_MS;
        let mut held = Held::new("proj-a", Store::Project);

        // Transitive supersede chain: 1 -> 2 -> 3 (recent enough to stay, link compressed)
        let mut r1 = rule(1, "Old rule v1", Some("a"), now - 2 * DAY_MS, false);
        r1.superseded_by = Some(2);
        let mut r2 = rule(2, "Old rule v2", Some("a"), now - DAY_MS, false);
        r2.superseded_by = Some(3);
        let r3 = rule(3, "Current rule v3", Some("a"), now, false);

        // Aged superseded rule (> 14d) should be pruned
        let mut r_old_sup = rule(4, "Ancient superseded", Some("a"), now - 20 * DAY_MS, false);
        r_old_sup.superseded_by = Some(3);

        // Normalized duplicates: person rule wins over whitespace/case variant agent rule
        let r_person = rule(5, "Always use pnpm", None, now - 5 * DAY_MS, false);
        let r_dup_agent = rule(6, "  always   use   PNPM  ", Some("a"), now, false);

        // Stale unpinned agent rule > 30d pruned; pinned stale rule preserved
        let mut r_stale_old = rule(
            7,
            "Stale unpinned note",
            Some("a"),
            now - 40 * DAY_MS,
            false,
        );
        r_stale_old.stale = Some(Stale::CodeChanged {
            since: now - 35 * DAY_MS,
            paths: vec!["src/old.rs".to_owned()],
            sha: "abc".to_owned(),
        });
        let mut r_stale_pinned = rule(8, "Pinned invariant", Some("a"), now - 40 * DAY_MS, true);
        r_stale_pinned.stale = Some(Stale::CodeChanged {
            since: now - 35 * DAY_MS,
            paths: vec!["src/core.rs".to_owned()],
            sha: "abc".to_owned(),
        });

        held.rules = vec![
            r1,
            r2,
            r3,
            r_old_sup,
            r_person,
            r_dup_agent,
            r_stale_old,
            r_stale_pinned,
        ];

        // Duplicate knowledge merges `about` tags onto winner
        let mut k1 = knowledge(10, "SQLite uses WAL mode", Some("a"), now - DAY_MS, false);
        k1.about = vec!["crates/sikemux-core/src/db.rs".to_owned()];
        let mut k2 = knowledge(11, "sqlite   uses wal mode", None, now, false);
        k2.about = vec!["storage".to_owned()];
        // Aged stale agent knowledge pruned
        let mut k_stale = knowledge(12, "Dead endpoint", Some("a"), now - 45 * DAY_MS, false);
        k_stale.stale = Some(Stale::Failed {
            since: now - 40 * DAY_MS,
            why: "connection refused".to_owned(),
        });
        held.knowledge = vec![k1, k2, k_stale];

        // Decisions: aged retired unpinned pruned; pinned preserved; dangling goal decoupled
        let mut d_ret = decision(20, "Old retired", now - 40 * DAY_MS, false, Some(999));
        d_ret.retired = Some(learned_by(None, now - 35 * DAY_MS));
        let d_pin = decision(
            21,
            "Pinned architecture choice",
            now - 60 * DAY_MS,
            true,
            Some(999),
        );
        let d_live = decision(22, "Active goal decision", now - DAY_MS, false, Some(10));
        held.decisions = vec![d_ret, d_pin, d_live];

        // Orphaned auxiliary metadata for pruned/missing ids
        held.said_again_log.insert(7, vec![now - 40 * DAY_MS]);
        held.said_again_log.insert(5, vec![now]);
        held.graduation_prompted.insert(9999);
        held.not_now.insert(4);

        let report = compact_held(&mut held, now);
        assert!(report.chains_compressed >= 1);
        assert_eq!(report.duplicates_merged, 2);
        assert_eq!(report.superseded_pruned, 1);
        assert_eq!(report.stale_pruned, 2);
        assert_eq!(report.retired_decisions_pruned, 1);
        assert!(report.metadata_pruned >= 3);

        // Rule #1 now points straight to #3
        assert_eq!(
            held.rules
                .iter()
                .find(|r| r.id == 1)
                .and_then(|r| r.superseded_by),
            Some(3)
        );
        // Rule #4 (aged superseded), #6 (dup agent), #7 (aged stale) are gone
        assert!(!held.rules.iter().any(|r| matches!(r.id, 4 | 6 | 7)));
        // Rule #5 (person) and #8 (pinned) remain
        assert!(held.rules.iter().any(|r| r.id == 5));
        assert!(held.rules.iter().any(|r| r.id == 8 && r.pinned));

        // Knowledge #11 kept and absorbed #10's `about` path
        let kept_k = held
            .knowledge
            .iter()
            .find(|k| k.id == 11)
            .expect("winner k11");
        assert!(kept_k.about.contains(&"storage".to_owned()));
        assert!(kept_k
            .about
            .contains(&"crates/sikemux-core/src/db.rs".to_owned()));
        assert!(!held.knowledge.iter().any(|k| k.id == 10 || k.id == 12));

        // Dangling goal decoupled without losing pinned decision #21
        let live: HashSet<u64> = [10].into_iter().collect();
        let decoupled = decouple_held_goals(&mut held, &live);
        assert_eq!(decoupled, 1);
        let d21 = held
            .decisions
            .iter()
            .find(|d| d.id == 21)
            .expect("pinned d21");
        assert!(d21.pinned);
        assert_eq!(d21.goal, None);
        let d22 = held
            .decisions
            .iter()
            .find(|d| d.id == 22)
            .expect("live d22");
        assert_eq!(d22.goal, Some(10));
    }

    #[test]
    fn hygiene_bounds_store_at_10k_plus_scale() {
        let now = 500 * DAY_MS;
        let mut held = Held::new("org-scale", Store::Org);

        // 5 pinned invariants + 5,000 duplicate notes + 3,000 superseded + 2,500 aged stale = 10,505
        for i in 1..=5u64 {
            held.rules.push(rule(
                i,
                &format!("Pinned org rule #{i}"),
                None,
                now - DAY_MS,
                true,
            ));
        }
        for i in 6..=5_005u64 {
            held.knowledge.push(knowledge(
                i,
                &format!("Repeated org fact bucket {}", i % 50),
                Some("agent-1"),
                now - (i % 10) * DAY_MS,
                false,
            ));
        }
        for i in 5_006..=8_005u64 {
            let mut k = knowledge(
                i,
                &format!("Superseded entry #{i}"),
                Some("agent-1"),
                now - 3 * DAY_MS,
                false,
            );
            k.superseded_by = Some(1);
            held.knowledge.push(k);
        }
        for i in 8_006..=10_505u64 {
            let mut k = knowledge(
                i,
                &format!("Old stale note #{i}"),
                Some("agent-1"),
                now - 60 * DAY_MS,
                false,
            );
            k.stale = Some(Stale::CodeChanged {
                since: now - 45 * DAY_MS,
                paths: vec!["crates/sikemux-core/src/old.rs".to_owned()],
                sha: "deadbeef".to_owned(),
            });
            held.knowledge.push(k);
        }
        assert_eq!(held.len(), 10_505);

        let report = compact_held(&mut held, now);
        assert!(report.changed());
        assert_eq!(held.rules.len(), 5, "all pinned rules preserved");
        assert!(
            held.knowledge.len() <= 50 + MAX_SUPERSEDED_RETAINED,
            "10,500+ store must compact sharply: got {}",
            held.knowledge.len()
        );
        assert!(held.active_len() <= 55);
    }
}
