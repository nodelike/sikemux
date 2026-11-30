//! Entry-level E2EE cross-host sync for `Store::Personal` ("Yours") through the core-owned
//! `sikemux-personal` mod. Each personal rule or knowledge entry travels as its own document keyed
//! by its stable `sync_id` UUID with an `updated_at` timestamp, and retired or moved-out entries
//! travel as tombstones so offline edits across hosts merge cleanly without numeric ID collisions.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::memory::{Knowledge, MemoryRule, Stale, Store};

use super::{tell_clients, Held, State, MAX_ENTRIES, PERSONAL};
use crate::server::parts::Parts;
use crate::server::Core;

pub(crate) const COLLECTION: &str = "memory";
const VALUE_KEY: &str = "json";
const TOMBSTONE_TTL_MS: u64 = 90 * 24 * 60 * 60 * 1000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum SyncDoc {
    Rule {
        updated_at: u64,
        rule: Box<MemoryRule>,
    },
    Knowledge {
        updated_at: u64,
        knowledge: Box<Knowledge>,
    },
    Tombstone {
        updated_at: u64,
    },
}

impl SyncDoc {
    fn from_value(doc: &Value) -> Option<Self> {
        let raw = doc.get(VALUE_KEY)?.as_str()?;
        serde_json::from_str(raw).ok()
    }

    fn to_map(&self) -> Option<Map<String, Value>> {
        let raw = serde_json::to_string(self).ok()?;
        Some(Map::from_iter([(VALUE_KEY.to_owned(), Value::String(raw))]))
    }
}

fn rule_ts(rule: &MemoryRule) -> u64 {
    rule.updated_at.unwrap_or(rule.learned.at)
}

fn knowledge_ts(known: &Knowledge) -> u64 {
    known.updated_at.unwrap_or(known.learned.at)
}

fn normalize_rule(rule: &MemoryRule, sync_id: &str, updated_at: u64) -> MemoryRule {
    MemoryRule {
        id: 0,
        text: rule.text.clone(),
        sensitive: rule.sensitive,
        learned: rule.learned.clone(),
        was: rule.was.clone(),
        moved: None,
        pinned: rule.pinned,
        supersedes: None,
        superseded_by: rule.superseded_by.map(|_| 0),
        sync_id: Some(sync_id.to_owned()),
        updated_at: Some(updated_at),
        anchored_paths: rule.anchored_paths.clone(),
        anchored_sha: rule.anchored_sha.clone(),
        stale: match &rule.stale {
            Some(Stale::Failed { .. } | Stale::CodeChanged { .. }) => None,
            other => other.clone(),
        },
    }
}

fn normalize_knowledge(known: &Knowledge, sync_id: &str, updated_at: u64) -> Knowledge {
    let stale = match &known.stale {
        Some(Stale::Failed { .. } | Stale::CodeChanged { .. }) => None,
        other => other.clone(),
    };
    Knowledge {
        id: 0,
        text: known.text.clone(),
        about: known.about.clone(),
        sensitive: known.sensitive,
        check: known.check.clone(),
        learned: known.learned.clone(),
        was: known.was.clone(),
        checked: None,
        stale,
        moved: None,
        pinned: known.pinned,
        supersedes: None,
        superseded_by: known.superseded_by.map(|_| 0),
        sync_id: Some(sync_id.to_owned()),
        updated_at: Some(updated_at),
        anchored_paths: known.anchored_paths.clone(),
        anchored_sha: known.anchored_sha.clone(),
    }
}

fn apply_remote_rule(local: &mut MemoryRule, remote: &MemoryRule, sync_id: &str, updated_at: u64) {
    local.text = remote.text.clone();
    local.sensitive = remote.sensitive;
    local.learned = remote.learned.clone();
    local.was = remote.was.clone();
    local.pinned = remote.pinned;
    local.superseded_by = match (local.superseded_by, remote.superseded_by) {
        (Some(existing), Some(_)) => Some(existing),
        (None, Some(_)) => Some(0),
        (_, None) => None,
    };
    local.sync_id = Some(sync_id.to_owned());
    local.updated_at = Some(updated_at);
}

fn apply_remote_knowledge(
    local: &mut Knowledge,
    remote: &Knowledge,
    sync_id: &str,
    updated_at: u64,
) {
    let text_changed = local.text != remote.text || local.check != remote.check;
    local.text = remote.text.clone();
    local.about = remote.about.clone();
    local.sensitive = remote.sensitive;
    local.check = remote.check.clone();
    local.learned = remote.learned.clone();
    local.was = remote.was.clone();
    local.pinned = remote.pinned;
    if text_changed {
        local.checked = None;
    }
    local.stale = match (&local.stale, &remote.stale) {
        (_, Some(disputed @ Stale::Disputed { .. })) => Some(disputed.clone()),
        (Some(failed @ Stale::Failed { .. }), None) if !text_changed => Some(failed.clone()),
        _ => None,
    };
    local.superseded_by = match (local.superseded_by, remote.superseded_by) {
        (Some(existing), Some(_)) => Some(existing),
        (None, Some(_)) => Some(0),
        (_, None) => None,
    };
    local.sync_id = Some(sync_id.to_owned());
    local.updated_at = Some(updated_at);
}

fn remote_wins(remote_ts: u64, local_ts: u64, remote_text: &str, local_text: &str) -> bool {
    remote_ts > local_ts || (remote_ts == local_ts && remote_text > local_text)
}

#[derive(Default)]
struct MergeOutcome {
    writes: Vec<(String, SyncDoc)>,
    local_changed: bool,
    deltas: Vec<String>,
}

fn merge_personal_state(
    state: &mut State,
    remote: BTreeMap<String, SyncDoc>,
    now: u64,
) -> MergeOutcome {
    let mut outcome = MergeOutcome::default();
    if !state.held.contains_key(PERSONAL) {
        if remote.is_empty() {
            return outcome;
        }
        state
            .held
            .insert(PERSONAL.to_owned(), Held::new(PERSONAL, Store::Personal));
    }

    let cutoff = now.saturating_sub(TOMBSTONE_TTL_MS);
    {
        let Some(personal) = state.held.get_mut(PERSONAL) else {
            return outcome;
        };
        let before_tomb = personal.tombstones.len();
        personal.tombstones.retain(|_, at| *at >= cutoff);
        if personal.tombstones.len() != before_tomb {
            outcome.local_changed = true;
        }
        for rule in &mut personal.rules {
            if rule.sync_id.is_none() {
                rule.sync_id = Some(uuid::Uuid::new_v4().to_string());
                outcome.local_changed = true;
            }
            if rule.updated_at.is_none() {
                rule.updated_at = Some(rule.learned.at);
                outcome.local_changed = true;
            }
        }
        for known in &mut personal.knowledge {
            if known.sync_id.is_none() {
                known.sync_id = Some(uuid::Uuid::new_v4().to_string());
                outcome.local_changed = true;
            }
            if known.updated_at.is_none() {
                known.updated_at = Some(known.learned.at);
                outcome.local_changed = true;
            }
        }
    }

    let remote_keys: HashSet<String> = remote.keys().cloned().collect();
    let mut queued: BTreeMap<String, SyncDoc> = BTreeMap::new();

    for (sid, doc) in &remote {
        match doc {
            SyncDoc::Tombstone {
                updated_at: remote_ts,
            } => {
                let Some(personal) = state.held.get_mut(PERSONAL) else {
                    break;
                };
                if let Some(pos) = personal
                    .rules
                    .iter()
                    .position(|r| r.sync_id.as_deref() == Some(sid.as_str()))
                {
                    if let Some(existing) = personal.rules.get(pos) {
                        let local_ts = rule_ts(existing);
                        if *remote_ts >= local_ts {
                            let removed = personal.rules.remove(pos);
                            personal
                                .tombstones
                                .entry(sid.clone())
                                .and_modify(|at| *at = (*at).max(*remote_ts))
                                .or_insert(*remote_ts);
                            outcome.local_changed = true;
                            outcome
                                .deltas
                                .push(format!("Rule #{} retired (synced).", removed.id));
                        } else {
                            let norm = normalize_rule(existing, sid, local_ts);
                            queued.insert(
                                sid.clone(),
                                SyncDoc::Rule {
                                    updated_at: local_ts,
                                    rule: Box::new(norm),
                                },
                            );
                        }
                    }
                } else if let Some(pos) = personal
                    .knowledge
                    .iter()
                    .position(|k| k.sync_id.as_deref() == Some(sid.as_str()))
                {
                    if let Some(existing) = personal.knowledge.get(pos) {
                        let local_ts = knowledge_ts(existing);
                        if *remote_ts >= local_ts {
                            let removed = personal.knowledge.remove(pos);
                            personal
                                .tombstones
                                .entry(sid.clone())
                                .and_modify(|at| *at = (*at).max(*remote_ts))
                                .or_insert(*remote_ts);
                            outcome.local_changed = true;
                            outcome
                                .deltas
                                .push(format!("Knowledge #{} retired (synced).", removed.id));
                        } else {
                            let norm = normalize_knowledge(existing, sid, local_ts);
                            queued.insert(
                                sid.clone(),
                                SyncDoc::Knowledge {
                                    updated_at: local_ts,
                                    knowledge: Box::new(norm),
                                },
                            );
                        }
                    }
                } else if *remote_ts >= cutoff {
                    let prev = personal.tombstones.get(sid).copied().unwrap_or(0);
                    if *remote_ts > prev {
                        personal.tombstones.insert(sid.clone(), *remote_ts);
                        outcome.local_changed = true;
                    }
                }
            }
            SyncDoc::Rule {
                updated_at: remote_ts,
                rule: remote_rule,
            } => {
                let tomb_ts = state
                    .held
                    .get(PERSONAL)
                    .and_then(|p| p.tombstones.get(sid).copied());
                if let Some(tomb_ts) = tomb_ts {
                    if tomb_ts >= *remote_ts {
                        queued.insert(
                            sid.clone(),
                            SyncDoc::Tombstone {
                                updated_at: tomb_ts,
                            },
                        );
                        continue;
                    }
                    if let Some(personal) = state.held.get_mut(PERSONAL) {
                        personal.tombstones.remove(sid);
                        outcome.local_changed = true;
                    }
                }

                let by_sid = state.held.get(PERSONAL).and_then(|p| {
                    p.rules
                        .iter()
                        .position(|r| r.sync_id.as_deref() == Some(sid.as_str()))
                });
                if let Some(pos) = by_sid {
                    let Some(local) = state
                        .held
                        .get_mut(PERSONAL)
                        .and_then(|p| p.rules.get_mut(pos))
                    else {
                        break;
                    };
                    let local_ts = rule_ts(local);
                    let norm_local = normalize_rule(local, sid, local_ts);
                    let norm_remote = normalize_rule(remote_rule, sid, *remote_ts);
                    if norm_local == norm_remote {
                        continue;
                    }
                    if remote_wins(*remote_ts, local_ts, &remote_rule.text, &local.text) {
                        apply_remote_rule(local, remote_rule, sid, *remote_ts);
                        outcome.local_changed = true;
                        if local.superseded_by.is_none() {
                            outcome.deltas.push(format!(
                                "Rule #{} updated (synced): {}",
                                local.id,
                                crate::text::one_line(&local.text)
                            ));
                        }
                    } else {
                        queued.insert(
                            sid.clone(),
                            SyncDoc::Rule {
                                updated_at: local_ts,
                                rule: Box::new(norm_local),
                            },
                        );
                    }
                    continue;
                }

                // Offline dedup: two hosts created the same rule text independently with different UUIDs.
                let by_text = state.held.get(PERSONAL).and_then(|p| {
                    p.rules
                        .iter()
                        .position(|r| r.text.eq_ignore_ascii_case(&remote_rule.text))
                });
                if let Some(pos) = by_text {
                    let Some(personal) = state.held.get_mut(PERSONAL) else {
                        break;
                    };
                    let Some((local_sid, local_ts, local_text)) =
                        personal.rules.get(pos).map(|r| {
                            (
                                r.sync_id.clone().unwrap_or_default(),
                                rule_ts(r),
                                r.text.clone(),
                            )
                        })
                    else {
                        continue;
                    };
                    let local_in_remote = remote_keys.contains(&local_sid);
                    if !local_in_remote || sid < &local_sid {
                        if local_in_remote {
                            let drop_ts = now.max(*remote_ts).max(local_ts);
                            personal.tombstones.insert(local_sid.clone(), drop_ts);
                            queued.insert(
                                local_sid,
                                SyncDoc::Tombstone {
                                    updated_at: drop_ts,
                                },
                            );
                        }
                        if let Some(entry) = personal.rules.get_mut(pos) {
                            if remote_wins(*remote_ts, local_ts, &remote_rule.text, &local_text) {
                                apply_remote_rule(entry, remote_rule, sid, *remote_ts);
                            } else {
                                entry.sync_id = Some(sid.clone());
                                let norm = normalize_rule(entry, sid, local_ts);
                                queued.insert(
                                    sid.clone(),
                                    SyncDoc::Rule {
                                        updated_at: local_ts,
                                        rule: Box::new(norm),
                                    },
                                );
                            }
                        }
                        outcome.local_changed = true;
                    } else {
                        let drop_ts = now.max(*remote_ts).max(local_ts);
                        personal.tombstones.insert(sid.clone(), drop_ts);
                        queued.insert(
                            sid.clone(),
                            SyncDoc::Tombstone {
                                updated_at: drop_ts,
                            },
                        );
                        if let Some(entry) = personal.rules.get_mut(pos) {
                            if remote_wins(*remote_ts, local_ts, &remote_rule.text, &local_text) {
                                apply_remote_rule(entry, remote_rule, &local_sid, *remote_ts);
                                let norm = normalize_rule(entry, &local_sid, *remote_ts);
                                queued.insert(
                                    local_sid,
                                    SyncDoc::Rule {
                                        updated_at: *remote_ts,
                                        rule: Box::new(norm),
                                    },
                                );
                            }
                        }
                        outcome.local_changed = true;
                    }
                    continue;
                }

                let room = state
                    .held
                    .get(PERSONAL)
                    .is_some_and(|p| p.len() < MAX_ENTRIES);
                if !room {
                    continue;
                }
                let new_id = state.next_id(PERSONAL);
                let mut incoming = normalize_rule(remote_rule, sid, *remote_ts);
                incoming.id = new_id;
                let delta_text = crate::text::one_line(&incoming.text);
                let superseded = incoming.superseded_by.is_some();
                if let Some(personal) = state.held.get_mut(PERSONAL) {
                    personal.rules.push(incoming);
                    outcome.local_changed = true;
                    if !superseded {
                        outcome
                            .deltas
                            .push(format!("Rule #{new_id} (synced): {delta_text}"));
                    }
                }
            }
            SyncDoc::Knowledge {
                updated_at: remote_ts,
                knowledge: remote_known,
            } => {
                let tomb_ts = state
                    .held
                    .get(PERSONAL)
                    .and_then(|p| p.tombstones.get(sid).copied());
                if let Some(tomb_ts) = tomb_ts {
                    if tomb_ts >= *remote_ts {
                        queued.insert(
                            sid.clone(),
                            SyncDoc::Tombstone {
                                updated_at: tomb_ts,
                            },
                        );
                        continue;
                    }
                    if let Some(personal) = state.held.get_mut(PERSONAL) {
                        personal.tombstones.remove(sid);
                        outcome.local_changed = true;
                    }
                }

                let by_sid = state.held.get(PERSONAL).and_then(|p| {
                    p.knowledge
                        .iter()
                        .position(|k| k.sync_id.as_deref() == Some(sid.as_str()))
                });
                if let Some(pos) = by_sid {
                    let Some(local) = state
                        .held
                        .get_mut(PERSONAL)
                        .and_then(|p| p.knowledge.get_mut(pos))
                    else {
                        break;
                    };
                    let local_ts = knowledge_ts(local);
                    let norm_local = normalize_knowledge(local, sid, local_ts);
                    let norm_remote = normalize_knowledge(remote_known, sid, *remote_ts);
                    if norm_local == norm_remote {
                        continue;
                    }
                    if remote_wins(*remote_ts, local_ts, &remote_known.text, &local.text) {
                        apply_remote_knowledge(local, remote_known, sid, *remote_ts);
                        outcome.local_changed = true;
                        if local.superseded_by.is_none() {
                            outcome.deltas.push(format!(
                                "Knowledge #{} updated (synced): {}",
                                local.id,
                                crate::text::one_line(&local.text)
                            ));
                        }
                    } else {
                        queued.insert(
                            sid.clone(),
                            SyncDoc::Knowledge {
                                updated_at: local_ts,
                                knowledge: Box::new(norm_local),
                            },
                        );
                    }
                    continue;
                }

                let by_text = state.held.get(PERSONAL).and_then(|p| {
                    p.knowledge
                        .iter()
                        .position(|k| k.text.eq_ignore_ascii_case(&remote_known.text))
                });
                if let Some(pos) = by_text {
                    let Some(personal) = state.held.get_mut(PERSONAL) else {
                        break;
                    };
                    let Some((local_sid, local_ts, local_text)) =
                        personal.knowledge.get(pos).map(|k| {
                            (
                                k.sync_id.clone().unwrap_or_default(),
                                knowledge_ts(k),
                                k.text.clone(),
                            )
                        })
                    else {
                        continue;
                    };
                    let local_in_remote = remote_keys.contains(&local_sid);
                    if !local_in_remote || sid < &local_sid {
                        if local_in_remote {
                            let drop_ts = now.max(*remote_ts).max(local_ts);
                            personal.tombstones.insert(local_sid.clone(), drop_ts);
                            queued.insert(
                                local_sid,
                                SyncDoc::Tombstone {
                                    updated_at: drop_ts,
                                },
                            );
                        }
                        if let Some(entry) = personal.knowledge.get_mut(pos) {
                            if remote_wins(*remote_ts, local_ts, &remote_known.text, &local_text) {
                                apply_remote_knowledge(entry, remote_known, sid, *remote_ts);
                            } else {
                                entry.sync_id = Some(sid.clone());
                                let norm = normalize_knowledge(entry, sid, local_ts);
                                queued.insert(
                                    sid.clone(),
                                    SyncDoc::Knowledge {
                                        updated_at: local_ts,
                                        knowledge: Box::new(norm),
                                    },
                                );
                            }
                        }
                        outcome.local_changed = true;
                    } else {
                        let drop_ts = now.max(*remote_ts).max(local_ts);
                        personal.tombstones.insert(sid.clone(), drop_ts);
                        queued.insert(
                            sid.clone(),
                            SyncDoc::Tombstone {
                                updated_at: drop_ts,
                            },
                        );
                        if let Some(entry) = personal.knowledge.get_mut(pos) {
                            if remote_wins(*remote_ts, local_ts, &remote_known.text, &local_text) {
                                apply_remote_knowledge(entry, remote_known, &local_sid, *remote_ts);
                                let norm = normalize_knowledge(entry, &local_sid, *remote_ts);
                                queued.insert(
                                    local_sid,
                                    SyncDoc::Knowledge {
                                        updated_at: *remote_ts,
                                        knowledge: Box::new(norm),
                                    },
                                );
                            }
                        }
                        outcome.local_changed = true;
                    }
                    continue;
                }

                let room = state
                    .held
                    .get(PERSONAL)
                    .is_some_and(|p| p.len() < MAX_ENTRIES);
                if !room {
                    continue;
                }
                let new_id = state.next_id(PERSONAL);
                let mut incoming = normalize_knowledge(remote_known, sid, *remote_ts);
                incoming.id = new_id;
                let delta_text = crate::text::one_line(&incoming.text);
                let superseded = incoming.superseded_by.is_some();
                if let Some(personal) = state.held.get_mut(PERSONAL) {
                    personal.knowledge.push(incoming);
                    outcome.local_changed = true;
                    if !superseded {
                        outcome
                            .deltas
                            .push(format!("Knowledge #{new_id} (synced): {delta_text}"));
                    }
                }
            }
        }
    }

    if let Some(personal) = state.held.get(PERSONAL) {
        for rule in &personal.rules {
            let Some(sid) = &rule.sync_id else {
                continue;
            };
            if !remote_keys.contains(sid) && !queued.contains_key(sid) {
                let ts = rule_ts(rule);
                queued.insert(
                    sid.clone(),
                    SyncDoc::Rule {
                        updated_at: ts,
                        rule: Box::new(normalize_rule(rule, sid, ts)),
                    },
                );
            }
        }
        for known in &personal.knowledge {
            let Some(sid) = &known.sync_id else {
                continue;
            };
            if !remote_keys.contains(sid) && !queued.contains_key(sid) {
                let ts = knowledge_ts(known);
                queued.insert(
                    sid.clone(),
                    SyncDoc::Knowledge {
                        updated_at: ts,
                        knowledge: Box::new(normalize_knowledge(known, sid, ts)),
                    },
                );
            }
        }
    }

    outcome.writes = queued.into_iter().collect();
    outcome
}

/// Reconciles `Store::Personal` against the account's `sikemux-personal/memory` documents and
/// returns `(sync_id, doc_map)` writes to push back to the account.
pub(crate) fn sync_personal(
    core: &Core,
    account_docs: BTreeMap<String, Value>,
) -> Vec<(String, Map<String, Value>)> {
    let remote: BTreeMap<String, SyncDoc> = account_docs
        .into_iter()
        .filter_map(|(sid, doc)| Some((sid, SyncDoc::from_value(&doc)?)))
        .collect();
    let now = epoch_ms();
    let (outcome, saved_file) = {
        let mut state = core.memory().state.locked();
        let outcome = merge_personal_state(&mut state, remote, now);
        let file = outcome
            .local_changed
            .then(|| core.memory().save_synced(&mut state, PERSONAL))
            .flatten();
        (outcome, file)
    };
    if let Some(file) = saved_file {
        file.flush();
    }
    for line in &outcome.deltas {
        core.memory().record_change(None, line.clone());
    }
    if outcome.local_changed {
        tell_clients(core, false);
    }
    outcome
        .writes
        .into_iter()
        .filter_map(|(sid, doc)| Some((sid, doc.to_map()?)))
        .collect()
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::unwrap_used)]
mod tests {
    use super::*;
    use sikemux_view::memory::Learned;

    fn learned(at: u64) -> Learned {
        Learned {
            agent: None,
            name: None,
            feed: None,
            turn: None,
            at,
            with: None,
            person: Some("Kishore".to_owned()),
        }
    }

    fn rule(id: u64, sync_id: &str, text: &str, at: u64) -> MemoryRule {
        MemoryRule {
            id,
            text: text.to_owned(),
            sensitive: false,
            learned: learned(at),
            was: None,
            moved: None,
            pinned: true,
            supersedes: None,
            superseded_by: None,
            sync_id: Some(sync_id.to_owned()),
            updated_at: Some(at),
            anchored_paths: Vec::new(),
            anchored_sha: None,
            stale: None,
        }
    }

    fn fact(id: u64, sync_id: &str, text: &str, at: u64) -> Knowledge {
        Knowledge {
            id,
            text: text.to_owned(),
            about: Vec::new(),
            sensitive: true,
            check: None,
            learned: learned(at),
            was: None,
            checked: None,
            stale: None,
            moved: None,
            pinned: true,
            supersedes: None,
            superseded_by: None,
            sync_id: Some(sync_id.to_owned()),
            updated_at: Some(at),
            anchored_paths: Vec::new(),
            anchored_sha: None,
        }
    }

    #[test]
    fn offline_edits_and_tombstones_merge_without_numeric_id_collisions() {
        let now = 10_000;
        let mut mac_a = State::default();
        let mut proj_a = Held::new("proj-a", Store::Project);
        proj_a.next = 10;
        mac_a.held.insert("proj-a".to_owned(), proj_a);
        let mut pers_a = Held::new(PERSONAL, Store::Personal);
        pers_a.next = 12;
        pers_a
            .rules
            .push(rule(10, "uuid-1", "Use Gemini 4 Neon for reviews.", 1_000));
        pers_a
            .knowledge
            .push(fact(11, "uuid-2", "Work email: dev@example.com", 2_000));
        mac_a.held.insert(PERSONAL.to_owned(), pers_a);

        let mut mac_b = State::default();
        let mut proj_b = Held::new("proj-b", Store::Project);
        proj_b.next = 50;
        mac_b.held.insert("proj-b".to_owned(), proj_b);
        let mut pers_b = Held::new(PERSONAL, Store::Personal);
        pers_b.next = 51;
        // Same numeric id (10) could have existed in proj_b; personal rule uses uuid-3.
        pers_b
            .rules
            .push(rule(50, "uuid-3", "Keep responses terse.", 3_000));
        mac_b.held.insert(PERSONAL.to_owned(), pers_b);

        // Step 1: Mac A pushes to empty account.
        let mut cloud: BTreeMap<String, SyncDoc> = BTreeMap::new();
        let out_a = merge_personal_state(&mut mac_a, cloud.clone(), now);
        for (sid, doc) in out_a.writes {
            cloud.insert(sid, doc);
        }
        assert_eq!(cloud.len(), 2);

        // Step 2: Mac B syncs — pulls uuid-1 and uuid-2 with non-colliding IDs (>= 51) and pushes uuid-3.
        let out_b = merge_personal_state(&mut mac_b, cloud.clone(), now);
        assert!(out_b.local_changed);
        for (sid, doc) in out_b.writes {
            cloud.insert(sid, doc);
        }
        let pers_b = &mac_b.held[PERSONAL];
        assert_eq!(pers_b.rules.len(), 2);
        assert_eq!(pers_b.knowledge.len(), 1);
        let ids: HashSet<u64> = pers_b
            .rules
            .iter()
            .map(|r| r.id)
            .chain(pers_b.knowledge.iter().map(|k| k.id))
            .collect();
        assert_eq!(ids.len(), 3, "every local numeric ID must be unique");
        assert!(
            ids.iter().all(|id| *id >= 50),
            "never collides with proj-b IDs"
        );

        // Step 3: Mac A edits uuid-1 newer (t=4000) and retires uuid-2 (tombstone at t=4500) offline.
        {
            let pers_a = mac_a.held.get_mut(PERSONAL).unwrap();
            pers_a.rules[0].text = "Always use Gemini 4 Neon for reviews and audits.".to_owned();
            pers_a.rules[0].updated_at = Some(4_000);
            pers_a.knowledge.clear();
            pers_a.tombstones.insert("uuid-2".to_owned(), 4_500);
        }
        let out_a2 = merge_personal_state(&mut mac_a, cloud.clone(), now);
        for (sid, doc) in out_a2.writes {
            cloud.insert(sid, doc);
        }

        // Step 4: Mac B syncs — receives uuid-1 edit keeping its local ID, deletes uuid-2, stays convergent.
        let before_uuid1_id = mac_b.held[PERSONAL]
            .rules
            .iter()
            .find(|r| r.sync_id.as_deref() == Some("uuid-1"))
            .unwrap()
            .id;
        let out_b2 = merge_personal_state(&mut mac_b, cloud.clone(), now);
        assert!(out_b2.local_changed);
        assert!(out_b2.writes.is_empty(), "converged with no extra writes");
        let pers_b = &mac_b.held[PERSONAL];
        let uuid1 = pers_b
            .rules
            .iter()
            .find(|r| r.sync_id.as_deref() == Some("uuid-1"))
            .unwrap();
        assert_eq!(
            uuid1.id, before_uuid1_id,
            "existing local ID preserved on edit"
        );
        assert_eq!(
            uuid1.text,
            "Always use Gemini 4 Neon for reviews and audits."
        );
        assert!(
            pers_b.knowledge.is_empty(),
            "tombstone deleted uuid-2 on Mac B"
        );
        assert_eq!(pers_b.tombstones.get("uuid-2"), Some(&4_500));

        // Step 5: Mac A also has uuid-3 now and another sync round is a clean no-op.
        assert_eq!(mac_a.held[PERSONAL].rules.len(), 2);
        let noop = merge_personal_state(&mut mac_a, cloud, now);
        assert!(!noop.local_changed);
        assert!(noop.writes.is_empty());
    }
}
