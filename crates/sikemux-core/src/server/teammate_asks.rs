//! Unified per-(org, teammate) coordination posture and per-project Pause / Resume gate,
//! plus inbound firewall controls for outside callers and worker status pings.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

use sikemux_calls::board::{SetTeammateAskTrustParams, TeammateAskingParams};
use sikemux_calls::peer_a2a::{A2ATrustListParams, SetTeammateA2ATrustParams};
use sikemux_drivers::policy::A2ATrustCeiling;
use sikemux_view::calls::{CallAsker, CallOption, CallOutcome, CallResult, PersonCall};
use sikemux_view::peer_a2a::{A2ATrustEntry, A2ATrustLevel, A2ATrustPosture};
use sikemux_view::task_list::{AskingOff, ProjectTasks, TeammateAsks};
use sikemux_view::teammates::{
    ProjectAskSummary, TeamSharing, Teammate as ViewTeammate, TeammateTrust, TeammateTrustState,
    WorkIntakeMode,
};

use super::changed::{ChangedCore, Topic, What};
use super::connection::blocking;
use super::kept::Kept as KeptFile;
use super::person_calls::{self, Raise, TEAMMATE_TRUST};
use super::roster;
use super::Core;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::repo_state::RepoParts;
use crate::server::workspace_state::WorkspaceParts;

const FILE: &str = "teammates.json";
const ALLOW_OPTION: &str = "allow";
const DECLINE_OPTION: &str = "decline";
const TEAMMATE_A2A_SUBPREFIX: &str = "a2a:";
const A2A_ALLOW_CHIEF_OPTION: &str = "a2a_allow_chief";
const A2A_ALLOW_PULL_ONLY_OPTION: &str = "a2a_allow_pull_only";
const A2A_ALLOW_WORKERS_OPTION: &str = "a2a_allow_workers";
const A2A_DECLINE_OPTION: &str = "a2a_decline";

/// Unified per-(org, teammate) coordination posture ladder:
/// - Off / Revoked    -> `Revoked` (or legacy `Paused`)
/// - Pending          -> `Pending`
/// - Manual           -> `Allowed { level: PullOnly }`
/// - Active           -> `Allowed { level: DirectChief }`
/// - Active + Workers -> `Allowed { level: DirectWorker }`
pub(crate) type TeammatePosture = A2ATrustPosture;

/// Who initiated a teammate peer coordination request.
#[derive(Clone, Debug)]
pub(crate) struct Asker {
    pub org: String,
    pub member: String,
    pub name: String,
    /// The address of their profile picture.
    pub picture: Option<String>,
    pub agent: String,
    /// The program that agent runs on.
    #[allow(dead_code)]
    pub agent_cli: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct A2ATrustRecord {
    pub(crate) scope_id: String,
    pub(crate) org: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) org_slug: Option<String>,
    pub(crate) member: String,
    pub(crate) name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) picture: Option<String>,
    #[serde(default)]
    pub(crate) state: TeammatePosture,
    #[serde(default)]
    pub(crate) updated_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) first_message_preview: Option<String>,
    #[serde(default)]
    pub(crate) work_intake: WorkIntakeMode,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyTrustRecord {
    org: String,
    member: String,
    name: String,
    #[serde(default)]
    picture: Option<String>,
    state: TeammateTrustState,
    #[serde(default)]
    updated_at: u64,
    #[serde(default)]
    first_question: Option<String>,
    #[serde(default)]
    work_intake: WorkIntakeMode,
}

#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyStopped {
    #[serde(default)]
    everyone: bool,
    #[serde(default)]
    people: BTreeMap<String, String>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Kept {
    /// Unified per-(org, teammate) coordination posture keyed by `"{org_id}|{member}"`.
    #[serde(default)]
    postures: BTreeMap<String, A2ATrustRecord>,
    /// Unified per-project Pause / Resume switch for teammate coordination.
    #[serde(default)]
    paused_projects: BTreeSet<String>,
    /// Legacy separate A2A trust map — folded into `postures` on load, never written back.
    #[serde(default, skip_serializing)]
    a2a_trust: BTreeMap<String, A2ATrustRecord>,
    /// Legacy passive ask trust map — migrated safely (`Allowed -> PullOnly`) on load, never written back.
    #[serde(default, skip_serializing)]
    trust: BTreeMap<String, LegacyTrustRecord>,
    /// Legacy per-project passive ask stop map — migrated (`everyone -> paused_projects`) on load, never written back.
    #[serde(default, skip_serializing)]
    stopped: BTreeMap<String, LegacyStopped>,
}

impl Kept {
    /// Migrates legacy `a2a_trust`, passive `trust`, and `stopped` into the unified store.
    /// Fails closed: any legacy `trust == Revoked` or `stopped[*].people` entry revokes matching
    /// `a2a_trust` / `postures` records and resets `work_intake` to `AskFirst`. Legacy passive
    /// `trust == Allowed` maps safely to `PullOnly` (Manual) and NEVER auto-upgrades to wakes.
    fn migrate_legacy(&mut self) -> bool {
        let mut migrated = false;

        if !self.a2a_trust.is_empty() {
            migrated = true;
            for (key, record) in std::mem::take(&mut self.a2a_trust) {
                self.postures.entry(key).or_insert(record);
            }
        }

        if !self.trust.is_empty() {
            migrated = true;
            for (key, legacy) in std::mem::take(&mut self.trust) {
                let matching_keys: Vec<String> = self
                    .postures
                    .iter()
                    .filter(|(existing_key, record)| {
                        *existing_key == &key
                            || (record.member == legacy.member
                                && (org_ids_match(&record.scope_id, &legacy.org)
                                    || org_ids_match(&record.org, &legacy.org)))
                    })
                    .map(|(existing_key, _)| existing_key.clone())
                    .collect();

                if !matching_keys.is_empty() {
                    for existing_key in matching_keys {
                        if let Some(existing) = self.postures.get_mut(&existing_key) {
                            if existing.picture.is_none() && legacy.picture.is_some() {
                                existing.picture = legacy.picture.clone();
                            }
                            if legacy.state == TeammateTrustState::Revoked {
                                existing.state = A2ATrustPosture::Revoked;
                                existing.work_intake = WorkIntakeMode::AskFirst;
                                existing.first_message_preview = None;
                                existing.updated_at = existing.updated_at.max(legacy.updated_at);
                            } else if existing.work_intake == WorkIntakeMode::AskFirst
                                && legacy.work_intake != WorkIntakeMode::AskFirst
                                && matches!(
                                    existing.state,
                                    A2ATrustPosture::Allowed { level }
                                        if level != A2ATrustLevel::PullOnly
                                )
                            {
                                existing.work_intake = legacy.work_intake;
                            }
                        }
                    }
                    continue;
                }
                let state = match legacy.state {
                    TeammateTrustState::Allowed => A2ATrustPosture::Allowed {
                        level: A2ATrustLevel::PullOnly,
                    },
                    TeammateTrustState::Revoked => A2ATrustPosture::Revoked,
                    TeammateTrustState::Pending => A2ATrustPosture::Pending,
                };
                self.postures.insert(
                    key,
                    A2ATrustRecord {
                        scope_id: legacy.org.clone(),
                        org: legacy.org,
                        org_slug: None,
                        member: legacy.member,
                        name: if legacy.name.is_empty() {
                            "Teammate".to_owned()
                        } else {
                            legacy.name
                        },
                        picture: legacy.picture,
                        state,
                        updated_at: legacy.updated_at,
                        first_message_preview: if matches!(state, A2ATrustPosture::Revoked) {
                            None
                        } else {
                            legacy.first_question
                        },
                        work_intake: if matches!(
                            state,
                            A2ATrustPosture::Allowed { level }
                                if level != A2ATrustLevel::PullOnly
                        ) {
                            legacy.work_intake
                        } else {
                            WorkIntakeMode::AskFirst
                        },
                    },
                );
            }
        }

        if !self.stopped.is_empty() {
            migrated = true;
            let mut stopped_members: BTreeSet<String> = BTreeSet::new();
            for (project, legacy) in std::mem::take(&mut self.stopped) {
                if legacy.everyone {
                    self.paused_projects.insert(project);
                }
                for member in legacy.people.into_keys() {
                    if !member.trim().is_empty() {
                        stopped_members.insert(member);
                    }
                }
            }
            if !stopped_members.is_empty() {
                for record in self.postures.values_mut() {
                    if stopped_members.contains(&record.member) {
                        record.state = A2ATrustPosture::Revoked;
                        record.work_intake = WorkIntakeMode::AskFirst;
                        record.first_message_preview = None;
                    }
                }
            }
        }

        migrated
    }
}

fn trust_key(org: &str, member: &str) -> String {
    format!("{org}|{member}")
}

fn split_org_scope(raw: &str) -> (Option<&str>, &str) {
    let trimmed = raw.trim();
    if let Some((prefix, rest)) = trimmed.split_once('/') {
        let prefix = prefix.trim();
        let rest = rest.trim();
        if !prefix.is_empty() && !rest.is_empty() {
            return (Some(prefix), rest);
        }
    }
    if let Some((prefix, rest)) = trimmed.split_once(':') {
        let prefix = prefix.trim();
        let rest = rest.trim();
        if !prefix.is_empty() && !rest.is_empty() {
            return (Some(prefix), rest);
        }
    }
    (None, trimmed)
}

/// Matches canonical server-scoped org IDs (`<server>/<org>` or `<server>:<org>`) against bare
/// legacy org IDs (`<org>`) while keeping distinct servers (`srv_a/<org>` vs `srv_b/<org>`) isolated.
fn org_ids_match(a: &str, b: &str) -> bool {
    let a = a.trim();
    let b = b.trim();
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b {
        return true;
    }
    let (sa, oa) = split_org_scope(a);
    let (sb, ob) = split_org_scope(b);
    if oa != ob {
        return false;
    }
    match (sa, sb) {
        (Some(left), Some(right)) => left == right,
        (None, _) | (_, None) => true,
    }
}

fn record_matches_org(record: &A2ATrustRecord, org: &str) -> bool {
    org_ids_match(&record.scope_id, org) || org_ids_match(&record.org, org)
}

fn parse_trust_call_key(key: &str) -> Option<(&str, &str)> {
    let rest = key.strip_prefix(TEAMMATE_TRUST)?;
    if rest.starts_with(TEAMMATE_A2A_SUBPREFIX) {
        return None;
    }
    rest.split_once('|')
}

fn a2a_trust_call_key(scope_id: &str, member: &str) -> String {
    format!("{TEAMMATE_TRUST}{TEAMMATE_A2A_SUBPREFIX}{scope_id}|{member}")
}

fn parse_a2a_trust_call_key(key: &str) -> Option<(&str, &str)> {
    key.strip_prefix(TEAMMATE_TRUST)?
        .strip_prefix(TEAMMATE_A2A_SUBPREFIX)?
        .split_once('|')
}

fn first_name(name: &str) -> &str {
    name.split_whitespace()
        .next()
        .filter(|part| !part.is_empty())
        .unwrap_or(name)
}

fn posture_to_legacy_state(posture: TeammatePosture) -> TeammateTrustState {
    match posture {
        A2ATrustPosture::Allowed { .. } => TeammateTrustState::Allowed,
        A2ATrustPosture::Pending => TeammateTrustState::Pending,
        A2ATrustPosture::Paused | A2ATrustPosture::Revoked => TeammateTrustState::Revoked,
    }
}

fn normalize_project_key(project: &str) -> &str {
    let trimmed = project.trim_end_matches('/');
    if trimmed.is_empty() {
        project
    } else {
        trimmed
    }
}

#[derive(Default)]
struct OutsideGate {
    in_flight: HashMap<String, usize>,
    reads: HashMap<String, Vec<u64>>,
    writes: HashMap<String, Vec<u64>>,
}

type WorkerPings = HashMap<(String, String), Vec<(u64, String)>>;

pub(crate) struct Teammates {
    file: KeptFile,
    kept: Mutex<Kept>,
    outside_gate: Mutex<OutsideGate>,
    worker_pings: Mutex<WorkerPings>,
}

impl Teammates {
    pub(crate) fn new(folder: Option<&Path>) -> Self {
        let file = KeptFile::new(folder, FILE);
        let mut kept: Kept = file.load();
        if kept.migrate_legacy() {
            if let Some(save) = file.prepare(&kept) {
                save.write_blocking();
            }
        }
        Self {
            kept: Mutex::new(kept),
            file,
            outside_gate: Mutex::default(),
            worker_pings: Mutex::default(),
        }
    }

    pub(crate) fn is_project_paused(&self, project: &str) -> bool {
        let norm = normalize_project_key(project);
        let kept = self.kept.locked();
        kept.paused_projects.contains(project)
            || kept.paused_projects.contains(norm)
            || kept
                .paused_projects
                .iter()
                .any(|p| normalize_project_key(p) == norm)
    }

    pub(crate) fn set_project_paused(&self, project: &str, paused: bool) {
        let norm = normalize_project_key(project).to_owned();
        let save = {
            let mut kept = self.kept.locked();
            kept.paused_projects
                .retain(|existing| normalize_project_key(existing) != norm);
            if paused {
                kept.paused_projects.insert(project.to_owned());
            }
            self.file.prepare(&*kept)
        };
        if let Some(save) = save {
            save.write_blocking();
        }
    }

    pub(crate) fn paused_project_count(&self) -> u32 {
        self.kept.locked().paused_projects.len() as u32
    }

    pub(crate) fn work_intake(&self, org: &str, member: &str) -> WorkIntakeMode {
        let kept = self.kept.locked();
        let matching: Vec<&A2ATrustRecord> = kept
            .postures
            .values()
            .filter(|record| record.member == member && record_matches_org(record, org))
            .collect();
        if matching.iter().any(|record| {
            !matches!(
                record.state,
                A2ATrustPosture::Allowed { level } if level != A2ATrustLevel::PullOnly
            )
        }) {
            return WorkIntakeMode::AskFirst;
        }
        let record = kept
            .postures
            .get(&trust_key(org, member))
            .or_else(|| matching.first().copied());
        // Zone 1 (same-org teammates): auto-triage by default unless explicitly set to AskFirst,
        // PullOnly, Paused, or Revoked.
        record.map_or(WorkIntakeMode::AutoTriageChief, |record| record.work_intake)
    }

    pub(crate) fn set_work_intake_mode(
        &self,
        org: Option<&str>,
        member: &str,
        mode: WorkIntakeMode,
    ) -> Result<(String, String), String> {
        let (result, save) = {
            let mut kept = self.kept.locked();
            let key = org
                .map(|org| trust_key(org, member))
                .filter(|key| kept.postures.contains_key(key))
                .or_else(|| {
                    kept.postures
                        .iter()
                        .find(|(_, record)| {
                            record.member == member
                                && org.is_none_or(|wanted| record_matches_org(record, wanted))
                        })
                        .map(|(key, _)| key.clone())
                });
            let Some(key) = key else {
                return Err("No teammate trust entry found for that member".into());
            };
            let Some(record) = kept.postures.get_mut(&key) else {
                return Err("No teammate trust entry found for that member".into());
            };
            if mode == WorkIntakeMode::AutoTriageChief {
                match record.state {
                    A2ATrustPosture::Allowed {
                        level: A2ATrustLevel::PullOnly,
                    } => {
                        return Err(
                            "Upgrade this teammate above PullOnly before enabling automatic @Chief triage."
                                .into(),
                        );
                    }
                    A2ATrustPosture::Allowed { .. } => {}
                    _ => {
                        return Err(
                            "Allow this teammate before enabling automatic @Chief triage.".into(),
                        );
                    }
                }
            }
            record.work_intake = mode;
            let resolved = (record.org.clone(), record.member.clone());
            (Ok(resolved), self.file.prepare(&*kept))
        };
        if let Some(save) = save {
            save.write_blocking();
        }
        result
    }

    /// Returns the unified coordination posture for `(scope_id, member)`.
    /// Zone 1 (verified same-org teammates) defaults to `Allowed { DirectChief }` with zero
    /// first-contact pairing ceremony; explicit `Revoked` or `Paused` still wins fail-closed.
    pub(crate) fn posture(&self, scope_id: &str, member: &str) -> TeammatePosture {
        let kept = self.kept.locked();
        let mut fallback: Option<TeammatePosture> = None;
        for record in kept.postures.values() {
            if record.member != member || !record_matches_org(record, scope_id) {
                continue;
            }
            if record.state == A2ATrustPosture::Revoked {
                return A2ATrustPosture::Revoked;
            }
            if record.state == A2ATrustPosture::Paused {
                fallback = Some(A2ATrustPosture::Paused);
            } else if fallback.is_none() {
                fallback = Some(record.state);
            }
        }
        if fallback == Some(A2ATrustPosture::Paused) {
            return A2ATrustPosture::Paused;
        }
        if let Some(record) = kept.postures.get(&trust_key(scope_id, member)) {
            return record.state;
        }
        fallback.unwrap_or(A2ATrustPosture::Allowed {
            level: A2ATrustLevel::DirectChief,
        })
    }

    /// Compatibility alias for callers reading the unified posture store.
    pub(crate) fn a2a_trust(&self, scope_id: &str, member: &str) -> TeammatePosture {
        self.posture(scope_id, member)
    }

    pub(crate) fn is_trusted(&self, org: &str, member: &str) -> bool {
        matches!(self.posture(org, member), A2ATrustPosture::Allowed { .. })
    }

    pub(crate) fn is_revoked(&self, org: Option<&str>, member: &str) -> bool {
        if let Some(org) = org {
            return matches!(self.posture(org, member), A2ATrustPosture::Revoked);
        }
        self.kept
            .locked()
            .postures
            .values()
            .any(|record| record.member == member && record.state == A2ATrustPosture::Revoked)
    }

    pub(crate) fn a2a_records(&self) -> Vec<A2ATrustRecord> {
        self.kept.locked().postures.values().cloned().collect()
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn ensure_a2a_pending(
        &self,
        scope_id: &str,
        org: &str,
        org_slug: Option<&str>,
        member: &str,
        name: &str,
        preview: &str,
        now: u64,
    ) -> TeammatePosture {
        self.ensure_posture_pending(scope_id, org, org_slug, member, name, None, preview, now)
    }

    #[allow(clippy::too_many_arguments)]
    fn ensure_posture_pending(
        &self,
        scope_id: &str,
        org: &str,
        org_slug: Option<&str>,
        member: &str,
        name: &str,
        picture: Option<String>,
        preview: &str,
        now: u64,
    ) -> TeammatePosture {
        let (state, save) = {
            let mut kept = self.kept.locked();
            let exact_key = trust_key(scope_id, member);
            let matching_keys: Vec<String> = kept
                .postures
                .iter()
                .filter(|(existing_key, record)| {
                    *existing_key == &exact_key
                        || (record.member == member
                            && (record_matches_org(record, scope_id)
                                || record_matches_org(record, org)))
                })
                .map(|(existing_key, _)| existing_key.clone())
                .collect();

            if let Some(first_key) = matching_keys.first() {
                let any_revoked = matching_keys.iter().any(|k| {
                    kept.postures
                        .get(k)
                        .is_some_and(|r| r.state == A2ATrustPosture::Revoked)
                });
                let any_paused = matching_keys.iter().any(|k| {
                    kept.postures
                        .get(k)
                        .is_some_and(|r| r.state == A2ATrustPosture::Paused)
                });
                let chosen_key = matching_keys
                    .iter()
                    .find(|k| {
                        any_revoked
                            && kept
                                .postures
                                .get(*k)
                                .is_some_and(|r| r.state == A2ATrustPosture::Revoked)
                    })
                    .or_else(|| matching_keys.iter().find(|k| **k == exact_key))
                    .unwrap_or(first_key)
                    .clone();
                let mut changed = false;
                if let Some(record) = kept.postures.get_mut(&chosen_key) {
                    if !name.is_empty() && record.name != name {
                        record.name = name.to_owned();
                        changed = true;
                    }
                    if org_slug.is_some() && record.org_slug.as_deref() != org_slug {
                        record.org_slug = org_slug.map(str::to_owned);
                        changed = true;
                    }
                    if picture.is_some() && record.picture != picture {
                        record.picture = picture;
                        changed = true;
                    }
                }
                let state = if any_revoked {
                    A2ATrustPosture::Revoked
                } else if any_paused {
                    A2ATrustPosture::Paused
                } else {
                    kept.postures.get(&chosen_key).map_or(
                        A2ATrustPosture::Allowed {
                            level: A2ATrustLevel::DirectChief,
                        },
                        |r| r.state,
                    )
                };
                let save = changed.then(|| self.file.prepare(&*kept)).flatten();
                (state, save)
            } else {
                let headline = sikemux_fold::first_words(preview);
                let default_state = A2ATrustPosture::Allowed {
                    level: A2ATrustLevel::DirectChief,
                };
                kept.postures.insert(
                    exact_key,
                    A2ATrustRecord {
                        scope_id: scope_id.to_owned(),
                        org: org.to_owned(),
                        org_slug: org_slug.map(str::to_owned),
                        member: member.to_owned(),
                        name: if name.is_empty() {
                            "Teammate".to_owned()
                        } else {
                            name.to_owned()
                        },
                        picture,
                        state: default_state,
                        updated_at: now,
                        first_message_preview: (!headline.is_empty()).then_some(headline),
                        work_intake: WorkIntakeMode::AutoTriageChief,
                    },
                );
                (default_state, self.file.prepare(&*kept))
            }
        };
        if let Some(save) = save {
            save.write_blocking();
        }
        state
    }

    pub(crate) fn set_a2a_trust(
        &self,
        scope_id: &str,
        member: &str,
        org: Option<&str>,
        name: Option<&str>,
        state: TeammatePosture,
        now: u64,
    ) -> A2ATrustRecord {
        let (record, save) = {
            let mut kept = self.kept.locked();
            let exact_key = trust_key(scope_id, member);
            let matching_keys: Vec<String> = kept
                .postures
                .iter()
                .filter(|(existing_key, record)| {
                    *existing_key == &exact_key
                        || (record.member == member
                            && (record_matches_org(record, scope_id)
                                || org.is_some_and(|wanted| record_matches_org(record, wanted))))
                })
                .map(|(existing_key, _)| existing_key.clone())
                .collect();

            // Prefer keeping an existing canonical key (server-prefixed) when a bare alias writes,
            // and consolidate any duplicate bare/scoped aliases into one record so keys never split.
            let target_key = matching_keys
                .iter()
                .find(|k| {
                    kept.postures
                        .get(*k)
                        .is_some_and(|r| split_org_scope(&r.scope_id).0.is_some())
                })
                .cloned()
                .unwrap_or_else(|| exact_key.clone());

            let mut existing = kept.postures.remove(&target_key);
            for dup_key in matching_keys {
                if dup_key == target_key {
                    continue;
                }
                if let Some(dup) = kept.postures.remove(&dup_key) {
                    if let Some(base) = existing.as_mut() {
                        if base.picture.is_none() && dup.picture.is_some() {
                            base.picture = dup.picture;
                        }
                        if base.org_slug.is_none() && dup.org_slug.is_some() {
                            base.org_slug = dup.org_slug;
                        }
                        if base.work_intake == WorkIntakeMode::AskFirst
                            && dup.work_intake != WorkIntakeMode::AskFirst
                        {
                            base.work_intake = dup.work_intake;
                        }
                    } else {
                        existing = Some(dup);
                    }
                }
            }

            let record = if let Some(mut record) = existing {
                if record.state != state {
                    record.updated_at = now;
                }
                record.state = state;
                if split_org_scope(scope_id).0.is_some()
                    && split_org_scope(&record.scope_id).0.is_none()
                {
                    record.scope_id = scope_id.to_owned();
                    record.org = org.unwrap_or(scope_id).to_owned();
                }
                if let Some(name) = name.filter(|n| !n.is_empty()) {
                    record.name = name.to_owned();
                }
                if state != A2ATrustPosture::Pending {
                    record.first_message_preview = None;
                }
                if !matches!(state, A2ATrustPosture::Allowed { .. }) {
                    record.work_intake = WorkIntakeMode::AskFirst;
                }
                let final_key = trust_key(&record.scope_id, member);
                kept.postures.insert(final_key, record.clone());
                record
            } else {
                let created = A2ATrustRecord {
                    scope_id: scope_id.to_owned(),
                    org: org.unwrap_or(scope_id).to_owned(),
                    org_slug: None,
                    member: member.to_owned(),
                    name: name.unwrap_or("Teammate").to_owned(),
                    picture: None,
                    state,
                    updated_at: now,
                    first_message_preview: None,
                    work_intake: WorkIntakeMode::AskFirst,
                };
                kept.postures.insert(exact_key, created.clone());
                created
            };
            (record, self.file.prepare(&*kept))
        };
        if let Some(save) = save {
            save.write_blocking();
        }
        record
    }

    #[allow(dead_code)]
    pub(crate) fn revoke_a2a(&self, scope_id: &str, member: &str, now: u64) {
        self.set_a2a_trust(scope_id, member, None, None, A2ATrustPosture::Revoked, now);
    }

    #[cfg(test)]
    pub(crate) fn allow_for_test(&self, org: &str, member: &str) {
        self.set_a2a_trust(
            org,
            member,
            Some(org),
            Some("Alice"),
            A2ATrustPosture::Allowed {
                level: A2ATrustLevel::PullOnly,
            },
            epoch_ms(),
        );
    }

    /// Legacy 0.2.0 phone / desktop toggle shim: `allow = true` preserves any existing
    /// `Allowed { level }` posture and safely sets `PullOnly` (Manual) when upgrading from
    /// `Pending` / `Paused` / `Revoked` (never silently upgrading to active wakes).
    fn set_legacy_trust(
        &self,
        org: Option<&str>,
        member: &str,
        name: Option<&str>,
        picture: Option<String>,
        allow: bool,
        now: u64,
    ) -> Option<(String, String)> {
        let (resolved, save) = {
            let mut kept = self.kept.locked();
            let matching_keys: Vec<String> = kept
                .postures
                .iter()
                .filter(|(_, record)| {
                    record.member == member
                        && org.is_none_or(|wanted| record_matches_org(record, wanted))
                })
                .map(|(key, _)| key.clone())
                .collect();
            let key = org
                .map(|org| trust_key(org, member))
                .filter(|key| kept.postures.contains_key(key))
                .or_else(|| {
                    matching_keys
                        .iter()
                        .find(|k| {
                            kept.postures
                                .get(*k)
                                .is_some_and(|r| split_org_scope(&r.scope_id).0.is_some())
                        })
                        .cloned()
                })
                .or_else(|| matching_keys.first().cloned());
            let resolved = if let Some(key) = key {
                for dup_key in &matching_keys {
                    if dup_key != &key {
                        kept.postures.remove(dup_key);
                    }
                }
                if let Some(record) = kept.postures.get_mut(&key) {
                    let next_state = if allow {
                        match record.state {
                            A2ATrustPosture::Allowed { level } => {
                                A2ATrustPosture::Allowed { level }
                            }
                            _ => A2ATrustPosture::Allowed {
                                level: A2ATrustLevel::PullOnly,
                            },
                        }
                    } else {
                        A2ATrustPosture::Revoked
                    };
                    // Lists sort by this, so a new setting for the same person must not move their row.
                    if record.state != next_state {
                        record.updated_at = now;
                    }
                    record.state = next_state;
                    if let Some(name) = name.filter(|name| !name.is_empty()) {
                        record.name = name.to_owned();
                    }
                    if picture.is_some() {
                        record.picture = picture;
                    }
                    if next_state != A2ATrustPosture::Pending {
                        record.first_message_preview = None;
                    }
                    if !matches!(next_state, A2ATrustPosture::Allowed { .. }) {
                        record.work_intake = WorkIntakeMode::AskFirst;
                    }
                    Some((record.org.clone(), record.member.clone()))
                } else {
                    None
                }
            } else if let Some(org) = org {
                let key = trust_key(org, member);
                let state = if allow {
                    A2ATrustPosture::Allowed {
                        level: A2ATrustLevel::PullOnly,
                    }
                } else {
                    A2ATrustPosture::Revoked
                };
                kept.postures.insert(
                    key,
                    A2ATrustRecord {
                        scope_id: org.to_owned(),
                        org: org.to_owned(),
                        org_slug: None,
                        member: member.to_owned(),
                        name: name.unwrap_or("Teammate").to_owned(),
                        picture,
                        state,
                        updated_at: now,
                        first_message_preview: None,
                        work_intake: WorkIntakeMode::AskFirst,
                    },
                );
                Some((org.to_owned(), member.to_owned()))
            } else {
                None
            };
            let save = resolved.as_ref().and_then(|_| self.file.prepare(&*kept));
            (resolved, save)
        };
        if let Some(save) = save {
            save.write_blocking();
        }
        resolved
    }
}

pub(crate) fn is_project_paused(core: &Core, project: &str) -> bool {
    core.harness()
        .mailbox
        .asks
        .teammates
        .is_project_paused(project)
}

fn ended_call(result: CallResult) -> CallOutcome {
    CallOutcome {
        result,
        healthy: None,
        roll_back: false,
        why: None,
        at: epoch_ms(),
    }
}

fn org_display_name(core: &Core, org: &str) -> String {
    super::shares::org_name(core, org)
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "your org".to_owned())
}

fn settle_trust_calls(core: &Core, org: Option<&str>, member: &str) {
    let open = person_calls::open_keyed_all(core, TEAMMATE_TRUST);
    for (id, key) in open {
        let parsed = parse_a2a_trust_call_key(&key).or_else(|| parse_trust_call_key(&key));
        let Some((call_org, call_member)) = parsed else {
            continue;
        };
        if call_member == member
            && org.is_none_or(|wanted| {
                call_org == wanted
                    || org_ids_match(call_org, wanted)
                    || super::shares::orgs_equal(core, call_org, wanted)
            })
        {
            person_calls::set_outcome(core, &id, ended_call(CallResult::Heard));
        }
    }
}

/// Checks unified per-(org, teammate) posture for direct peer sends (forwarded asks, artifacts,
/// chats, screenshots, work requests). First contact raises the unified Story Deck trust card;
/// revoked or paused teammates are rejected.
pub(crate) fn check_peer_send_trust(
    core: &Core,
    asker: &Asker,
    project: &str,
    summary: &str,
) -> Result<(), String> {
    let owner = owner_name_for_org(core, &asker.org);
    let now = epoch_ms();
    let asks = &core.harness().mailbox.asks;
    let canonical_org = super::shares::canonical_org_id(core, &asker.org);
    let org_scope = if canonical_org.is_empty() {
        asker.org.as_str()
    } else {
        canonical_org.as_str()
    };
    match asks.teammates.ensure_posture_pending(
        org_scope,
        org_scope,
        None,
        &asker.member,
        &asker.name,
        asker.picture.clone(),
        summary,
        now,
    ) {
        A2ATrustPosture::Allowed { .. } => Ok(()),
        A2ATrustPosture::Revoked | A2ATrustPosture::Paused => {
            Err(format!("Sending revoked by {owner}."))
        }
        A2ATrustPosture::Pending => {
            let org_label = org_display_name(core, org_scope);
            ensure_a2a_trust_call(
                core,
                project,
                org_scope,
                &org_label,
                &asker.member,
                &asker.name,
                &asker.agent,
                summary,
            );
            core.changed(What::Read(Topic::Boards));
            Err(format!("Waiting for {owner} to accept your first request."))
        }
    }
}

/// Checks trust for an inbound `work_status` reply that already matched an existing local
/// `OutboundWorkRequest` we initiated: bypasses `PendingTrust` so replies to our own work
/// requests are never trapped behind a bogus trust prompt, while still honoring `Revoked`/`Paused`.
pub(crate) fn check_work_status_trust(core: &Core, org: &str, member: &str) -> Result<(), String> {
    let owner = owner_name_for_org(core, org);
    let canonical_org = super::shares::canonical_org_id(core, org);
    let org_scope = if canonical_org.is_empty() {
        org
    } else {
        canonical_org.as_str()
    };
    match core
        .harness()
        .mailbox
        .asks
        .teammates
        .posture(org_scope, member)
    {
        A2ATrustPosture::Revoked | A2ATrustPosture::Paused => {
            Err(format!("Sending revoked by {owner}."))
        }
        A2ATrustPosture::Allowed { .. } | A2ATrustPosture::Pending => Ok(()),
    }
}

fn open_trust_calls(core: &Core) -> HashMap<(String, String), String> {
    person_calls::open_keyed_all(core, TEAMMATE_TRUST)
        .into_iter()
        .filter_map(|(id, key)| {
            let (org, member) =
                parse_a2a_trust_call_key(&key).or_else(|| parse_trust_call_key(&key))?;
            Some(((org.to_owned(), member.to_owned()), id))
        })
        .collect()
}

fn sort_teammates(teammates: &mut [TeammateTrust]) {
    sikemux_base::sort::by(teammates, |a, b| {
        a.state
            .cmp(&b.state)
            .then_with(|| {
                let a_at = a.last_asked_at.unwrap_or(a.updated_at);
                let b_at = b.last_asked_at.unwrap_or(b.updated_at);
                b_at.cmp(&a_at)
            })
            .then_with(|| {
                a.person
                    .name
                    .to_lowercase()
                    .cmp(&b.person.name.to_lowercase())
            })
    });
}

/// Whether org autonomy policy permits opting a trusted teammate into `AutoTriageChief`.
pub(crate) fn org_allows_auto_triage(core: &Core, org: &str) -> bool {
    super::exec_policy::resolve_org_policy(core, org).is_none_or(|policy| {
        policy.effective_a2a_enabled()
            && matches!(
                policy.effective_a2a_max_trust(),
                A2ATrustCeiling::DirectChief | A2ATrustCeiling::DirectWorker
            )
            && policy.effective_a2a_max_wakes_per_hour(super::peer_a2a::SAME_ORG_WAKES_PER_HOUR) > 0
    })
}

/// Effective work intake mode for `(org, member)` after clamping the teammate's trust posture
/// by `org_policy.effective_a2a_max_trust()` and disabling `AutoTriageChief` under `PullOnly`.
pub(crate) fn effective_work_intake(core: &Core, org: &str, member: &str) -> WorkIntakeMode {
    let teammates = &core.harness().mailbox.asks.teammates;
    if teammates.work_intake(org, member) != WorkIntakeMode::AutoTriageChief {
        return WorkIntakeMode::AskFirst;
    }
    if !org_allows_auto_triage(core, org) {
        return WorkIntakeMode::AskFirst;
    }
    let A2ATrustPosture::Allowed { level } = teammates.a2a_trust(org, member) else {
        return WorkIntakeMode::AskFirst;
    };
    let effective_level = match super::exec_policy::resolve_org_policy(core, org) {
        Some(policy) => level.min(ceiling_to_level(policy.effective_a2a_max_trust())),
        None => level,
    };
    if effective_level == A2ATrustLevel::PullOnly {
        WorkIntakeMode::AskFirst
    } else {
        WorkIntakeMode::AutoTriageChief
    }
}

/// Compatibility shim for 0.2.0 / task-list views: exposes per-project Pause/Resume and unified
/// teammate trust posture (passive cross-host `asks` history has been removed).
pub(crate) fn of_project(core: &Core, folder: &str) -> Option<TeammateAsks> {
    let asks = &core.harness().mailbox.asks;
    let paused = asks.teammates.is_project_paused(folder);
    let org =
        super::shares::shared_with(core, folder).filter(|org| !super::shares::hidden(core, org))?;
    let org_name = org_display_name(core, &org);
    let org_auto_triage_allowed = org_allows_auto_triage(core, &org);
    let open_calls = open_trust_calls(core);

    let mut by_member: BTreeMap<String, TeammateTrust> = BTreeMap::new();
    for record in asks.teammates.a2a_records() {
        if !record_matches_org(&record, &org)
            && !super::shares::orgs_equal(core, &record.org, &org)
            && !super::shares::orgs_equal(core, &record.scope_id, &org)
        {
            continue;
        }
        let call_id = open_calls
            .get(&(record.scope_id.clone(), record.member.clone()))
            .or_else(|| open_calls.get(&(record.org.clone(), record.member.clone())))
            .cloned();
        let state = posture_to_legacy_state(record.state);
        by_member.insert(
            record.member.clone(),
            TeammateTrust {
                org: record.org,
                org_name: org_name.clone(),
                person: ViewTeammate {
                    member: record.member,
                    name: record.name,
                    picture: record.picture,
                    you: false,
                },
                state,
                updated_at: record.updated_at,
                call_id,
                first_question: record.first_message_preview,
                ask_count: 0,
                last_asked_at: None,
                work_intake: if org_auto_triage_allowed
                    && matches!(
                        record.state,
                        A2ATrustPosture::Allowed { level } if level != A2ATrustLevel::PullOnly
                    ) {
                    record.work_intake
                } else {
                    WorkIntakeMode::AskFirst
                },
                org_auto_triage_allowed,
            },
        );
    }

    if !paused && by_member.is_empty() {
        return None;
    }

    let mut teammates: Vec<TeammateTrust> = by_member.into_values().collect();
    sort_teammates(&mut teammates);

    let off = if paused {
        Some(AskingOff::Stopped)
    } else if !super::shares::active(core, &org) {
        Some(AskingOff::Unpaid)
    } else {
        None
    };
    let stopped_people: Vec<ViewTeammate> = teammates
        .iter()
        .filter(|tm| tm.state == TeammateTrustState::Revoked)
        .map(|tm| tm.person.clone())
        .collect();
    Some(TeammateAsks {
        off,
        stopped: stopped_people,
        teammates,
        asks: Vec::new(),
    })
}

/// Global teammate trust list across all connected orgs and projects, for Settings -> Team
/// and `team_presence`. Backed by the unified posture store.
pub(crate) fn all_teammates(core: &Core) -> Vec<TeammateTrust> {
    let asks = &core.harness().mailbox.asks;
    let open_calls = open_trust_calls(core);

    let mut by_key: BTreeMap<(String, String), TeammateTrust> = BTreeMap::new();
    for record in asks.teammates.a2a_records() {
        if super::shares::hidden(core, &record.org) {
            continue;
        }
        let key = (record.org.clone(), record.member.clone());
        let call_id = open_calls
            .get(&(record.scope_id.clone(), record.member.clone()))
            .or_else(|| open_calls.get(&key))
            .cloned();
        let org_name = org_display_name(core, &record.org);
        let org_auto_triage_allowed = org_allows_auto_triage(core, &record.org);
        let state = posture_to_legacy_state(record.state);
        by_key.insert(
            key,
            TeammateTrust {
                org: record.org,
                org_name,
                person: ViewTeammate {
                    member: record.member,
                    name: record.name,
                    picture: record.picture,
                    you: false,
                },
                state,
                updated_at: record.updated_at,
                call_id,
                first_question: record.first_message_preview,
                ask_count: 0,
                last_asked_at: None,
                work_intake: if org_auto_triage_allowed
                    && matches!(
                        record.state,
                        A2ATrustPosture::Allowed { level } if level != A2ATrustLevel::PullOnly
                    ) {
                    record.work_intake
                } else {
                    WorkIntakeMode::AskFirst
                },
                org_auto_triage_allowed,
            },
        );
    }

    let mut out: Vec<TeammateTrust> = by_key.into_values().collect();
    sort_teammates(&mut out);
    out
}

/// Legacy compatibility shim: passive cross-host ask counters have been removed.
pub(crate) fn project_ask_summary(_core: &Core, _folder: &str) -> Option<ProjectAskSummary> {
    None
}

/// Raises the unified Story Deck trust card for first-contact same-org teammate coordination.
#[allow(clippy::too_many_arguments)]
pub(crate) fn ensure_a2a_trust_call(
    core: &Core,
    project: &str,
    scope_id: &str,
    org_label: &str,
    member: &str,
    member_name: &str,
    from_agent: &str,
    preview: &str,
) {
    let key = a2a_trust_call_key(scope_id, member);
    if !person_calls::open_keyed_all(core, &key).is_empty() {
        return;
    }
    let org_policy = super::exec_policy::resolve_org_policy(core, scope_id);
    let max_level = org_policy
        .as_ref()
        .map(|policy| ceiling_to_level(policy.effective_a2a_max_trust()));
    let first = first_name(member_name);
    let excerpt = sikemux_fold::first_words(preview);
    let preview_line = if excerpt.is_empty() {
        String::new()
    } else {
        format!(" First message: \"{excerpt}\"")
    };
    let mut options = Vec::new();
    let allow_chief = max_level.is_none_or(|max| max >= A2ATrustLevel::DirectChief);
    let allow_workers = max_level.is_none_or(|max| max >= A2ATrustLevel::DirectWorker);
    if allow_chief {
        options.push(CallOption {
            id: A2A_ALLOW_CHIEF_OPTION.to_owned(),
            label: format!("Allow {first} (Active — @Chief)"),
            detail: Some("Wake @Chief inside the Internal-only sandbox (default)".to_owned()),
            picture: None,
        });
    }
    options.push(CallOption {
        id: A2A_ALLOW_PULL_ONLY_OPTION.to_owned(),
        label: format!("Allow {first} (Manual)"),
        detail: Some("Queue messages without auto-waking @Chief".to_owned()),
        picture: None,
    });
    if allow_workers {
        options.push(CallOption {
            id: A2A_ALLOW_WORKERS_OPTION.to_owned(),
            label: format!("Allow {first} (Active + Workers)"),
            detail: Some("Let peer agents coordinate with workers in this project".to_owned()),
            picture: None,
        });
    }
    options.push(CallOption {
        id: A2A_DECLINE_OPTION.to_owned(),
        label: "Decline".to_owned(),
        detail: Some("Revoke teammate coordination from this peer".to_owned()),
        picture: None,
    });
    let pick = if allow_chief {
        Some(A2A_ALLOW_CHIEF_OPTION.to_owned())
    } else {
        Some(A2A_ALLOW_PULL_ONLY_OPTION.to_owned())
    };
    let clean_agent = from_agent.trim().trim_start_matches('@').trim();
    let sender_agent = if clean_agent.is_empty() {
        first
    } else {
        clean_agent
    };
    let raise = Raise {
        project: project.to_owned(),
        asker: CallAsker {
            agent_id: String::new(),
            name: "Sikemux".to_owned(),
            cli: "sikemux".to_owned(),
            chief: false,
        },
        question: format!("Allow {member_name}'s agents to message @Chief?"),
        context: Some(format!(
            "@{sender_agent} ({member_name}, {org_label}) wants to coordinate with your @Chief on this project. Replies run inside the Internal-only sandbox (no Vault, personal memory, cross-project reads, or Production actions).{preview_line}"
        )),
        options,
        pick,
        against: None,
        evidence: Vec::new(),
        action: None,
        brief: None,
        place: None,
        key: Some(key),
        yes: None,
    };
    let picture = super::peer::member_teammate(core, scope_id, member).and_then(|tm| tm.picture);
    let from_person = ViewTeammate {
        member: member.to_owned(),
        name: member_name.to_owned(),
        picture,
        you: false,
    };
    if let Err(problem) = person_calls::raise_with_from_person(core, raise, from_person) {
        eprintln!("sikemux core: a teammate trust request was not put to the person: {problem}");
    }
}

/// Applies the person's choice on a unified (or legacy in-flight) teammate trust Story Deck card.
pub(crate) fn trust_call_answered(core: &Arc<Core>, call: &PersonCall, key: &str) {
    person_calls::set_outcome(core, &call.id, ended_call(CallResult::Heard));
    if let Some((scope_id, member)) = parse_a2a_trust_call_key(key) {
        let raw_state = match call
            .answer
            .as_ref()
            .and_then(|answer| answer.option.as_deref())
        {
            Some(A2A_ALLOW_CHIEF_OPTION) => A2ATrustPosture::Allowed {
                level: A2ATrustLevel::DirectChief,
            },
            Some(A2A_ALLOW_PULL_ONLY_OPTION) => A2ATrustPosture::Allowed {
                level: A2ATrustLevel::PullOnly,
            },
            Some(A2A_ALLOW_WORKERS_OPTION) => A2ATrustPosture::Allowed {
                level: A2ATrustLevel::DirectWorker,
            },
            Some(A2A_DECLINE_OPTION) => A2ATrustPosture::Revoked,
            _ => return,
        };
        let next_state = clamp_posture_for_org(core, scope_id, raw_state);
        let canonical_scope = super::shares::canonical_org_id(core, scope_id);
        let resolved_scope = if canonical_scope.is_empty() {
            scope_id
        } else {
            canonical_scope.as_str()
        };
        core.harness().mailbox.asks.teammates.set_a2a_trust(
            resolved_scope,
            member,
            Some(resolved_scope),
            None,
            next_state,
            epoch_ms(),
        );
        if matches!(next_state, A2ATrustPosture::Revoked) {
            super::peer_send::drop_outbox_for_revoked_member(core, Some(resolved_scope), member);
        }
        super::peer::changed(core);
        core.changed(What::Read(Topic::Boards));
        if matches!(
            next_state,
            A2ATrustPosture::Allowed { .. } | A2ATrustPosture::Revoked
        ) {
            let core_pull = core.clone();
            tokio::spawn(async move {
                super::peer_a2a::pull_dead_drops_all(&core_pull).await;
            });
        }
        return;
    }
    // Safe fallback for any legacy passive trust card still open on disk across upgrade:
    // Allow maps to Manual (`PullOnly`) and NEVER auto-upgrades to active wakes.
    let Some((org, member)) = parse_trust_call_key(key) else {
        return;
    };
    let next_state = match call
        .answer
        .as_ref()
        .and_then(|answer| answer.option.as_deref())
    {
        Some(ALLOW_OPTION) => A2ATrustPosture::Allowed {
            level: A2ATrustLevel::PullOnly,
        },
        Some(DECLINE_OPTION) => A2ATrustPosture::Revoked,
        _ => return,
    };
    let canonical_org = super::shares::canonical_org_id(core, org);
    let resolved_org = if canonical_org.is_empty() {
        org
    } else {
        canonical_org.as_str()
    };
    core.harness().mailbox.asks.teammates.set_a2a_trust(
        resolved_org,
        member,
        Some(resolved_org),
        None,
        next_state,
        epoch_ms(),
    );
    if matches!(next_state, A2ATrustPosture::Revoked) {
        super::peer_send::drop_outbox_for_revoked_member(core, Some(resolved_org), member);
    }
    super::peer::changed(core);
    core.changed(What::Read(Topic::Boards));
    if matches!(
        next_state,
        A2ATrustPosture::Allowed { .. } | A2ATrustPosture::Revoked
    ) {
        let core_pull = core.clone();
        tokio::spawn(async move {
            super::peer_a2a::pull_dead_drops_all(&core_pull).await;
        });
    }
}

pub(crate) fn ceiling_to_level(ceiling: A2ATrustCeiling) -> A2ATrustLevel {
    match ceiling {
        A2ATrustCeiling::PullOnly => A2ATrustLevel::PullOnly,
        A2ATrustCeiling::DirectChief => A2ATrustLevel::DirectChief,
        A2ATrustCeiling::DirectWorker => A2ATrustLevel::DirectWorker,
    }
}

pub(crate) fn clamp_posture_for_org(
    core: &Core,
    org_id: &str,
    posture: TeammatePosture,
) -> TeammatePosture {
    let A2ATrustPosture::Allowed { level } = posture else {
        return posture;
    };
    match super::exec_policy::resolve_org_policy(core, org_id) {
        Some(policy) => A2ATrustPosture::Allowed {
            level: level.min(ceiling_to_level(policy.effective_a2a_max_trust())),
        },
        None => A2ATrustPosture::Allowed { level },
    }
}

fn hydrate_a2a_trust_entry(core: &Core, record: A2ATrustRecord) -> A2ATrustEntry {
    let org_policy = super::exec_policy::resolve_org_policy(core, &record.org);
    let org_a2a_enabled = org_policy
        .as_ref()
        .is_none_or(sikemux_drivers::policy::OrgAutonomyPolicy::effective_a2a_enabled);
    let org_max_level = org_policy
        .as_ref()
        .map(|p| ceiling_to_level(p.effective_a2a_max_trust()));
    let effective_level = if !org_a2a_enabled {
        None
    } else if let A2ATrustPosture::Allowed { level } = record.state {
        Some(match org_max_level {
            Some(max_level) => level.min(max_level),
            None => level,
        })
    } else {
        None
    };
    A2ATrustEntry {
        org_id: record.org,
        org_slug: record.org_slug,
        member: record.member,
        name: record.name,
        posture: record.state,
        org_max_level,
        effective_level,
        org_a2a_enabled,
        updated_at: record.updated_at,
        first_message_preview: record.first_message_preview,
    }
}

/// Lists per-teammate same-org coordination postures hydrated with active org policy ceilings.
pub(crate) async fn list_a2a_trust(
    core: &Arc<Core>,
    params: A2ATrustListParams,
) -> Result<Vec<A2ATrustEntry>, String> {
    let core = core.clone();
    blocking(move || {
        let filter = params
            .org_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let mut entries: Vec<A2ATrustEntry> = core
            .harness()
            .mailbox
            .asks
            .teammates
            .a2a_records()
            .into_iter()
            .filter(|rec| {
                filter.is_none_or(|org| {
                    record_matches_org(rec, org)
                        || super::shares::orgs_equal(&core, &rec.org, org)
                        || super::shares::orgs_equal(&core, &rec.scope_id, org)
                })
            })
            .map(|rec| hydrate_a2a_trust_entry(&core, rec))
            .collect();
        sikemux_base::sort::by(&mut entries, |a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.name.cmp(&b.name))
        });
        Ok(entries)
    })
    .await
    .map_err(|error| error.to_string())
}

/// Sets a teammate's unified coordination posture (`Pending` / `Allowed { level }` / `Paused` / `Revoked`).
pub(crate) async fn set_a2a_trust_rpc(
    core: &Arc<Core>,
    params: SetTeammateA2ATrustParams,
) -> Result<A2ATrustEntry, String> {
    let raw_org_id = params.org_id.trim().to_owned();
    let member = params.member.trim().to_owned();
    if raw_org_id.is_empty() || member.is_empty() {
        return Err("orgId and member are required".into());
    }
    let org_id = super::shares::canonical_org_id(core, &raw_org_id);
    let org_id = if org_id.is_empty() {
        raw_org_id
    } else {
        org_id
    };
    let set_core = core.clone();
    let posture = params.posture;
    let entry = blocking(move || {
        let record = set_core.harness().mailbox.asks.teammates.set_a2a_trust(
            &org_id,
            &member,
            Some(&org_id),
            params.name.as_deref(),
            posture,
            epoch_ms(),
        );
        if posture == A2ATrustPosture::Revoked {
            super::peer_send::drop_outbox_for_revoked_member(&set_core, Some(&org_id), &member);
        }
        if posture != A2ATrustPosture::Pending {
            settle_trust_calls(&set_core, Some(&org_id), &member);
        }
        super::peer::changed(&set_core);
        set_core.changed(What::Read(Topic::Boards));
        Ok(hydrate_a2a_trust_entry(&set_core, record))
    })
    .await
    .map_err(|error| error.to_string())?;
    if matches!(
        posture,
        A2ATrustPosture::Allowed { .. } | A2ATrustPosture::Revoked
    ) {
        let core_pull = core.clone();
        tokio::spawn(async move {
            super::peer_a2a::pull_dead_drops_all(&core_pull).await;
        });
    }
    Ok(entry)
}

/// 0.2.0 wire-compatibility shim (`setTeammateAskTrust`): toggles a teammate between Allowed
/// (Manual `PullOnly` unless already allowed at a higher posture) and Revoked in the unified store,
/// and optionally updates their per-teammate work-request intake mode (`AskFirst` vs `AutoTriageChief`).
pub(crate) async fn set_trust(
    core: &Arc<Core>,
    params: SetTeammateAskTrustParams,
) -> Result<TeamSharing, String> {
    let set = core.clone();
    let allow = params.allow;
    blocking(move || {
        let core = set;
        if !params.allow && params.work_intake == Some(WorkIntakeMode::AutoTriageChief) {
            return Err("Allow this teammate before enabling automatic @Chief triage.".into());
        }
        let asks = &core.harness().mailbox.asks;
        let org = params
            .org
            .as_deref()
            .map(|o| super::shares::canonical_org_id(&core, o))
            .filter(|o| !o.is_empty())
            .or_else(|| {
                asks.teammates
                    .a2a_records()
                    .into_iter()
                    .find(|record| record.member == params.member)
                    .map(|record| record.org)
            });
        if params.work_intake == Some(WorkIntakeMode::AutoTriageChief) {
            if let Some(org_id) = org.as_deref() {
                if !org_allows_auto_triage(&core, org_id) {
                    return Err(
                        "Your organization policy does not allow automatic @Chief triage for teammate work requests."
                            .into(),
                    );
                }
            }
        }
        let resolved = asks.teammates.set_legacy_trust(
            org.as_deref(),
            &params.member,
            params.name.as_deref(),
            None,
            allow,
            epoch_ms(),
        );
        if resolved.is_none() {
            return Err("No teammate trust entry found for that member".into());
        }
        let resolved_org = resolved.as_ref().map(|(o, _)| o.as_str());
        if let Some(mode) = params.work_intake.filter(|_| params.allow) {
            if mode == WorkIntakeMode::AutoTriageChief {
                if let Some(org_id) = resolved_org {
                    if !org_allows_auto_triage(&core, org_id) {
                        return Err(
                            "Your organization policy does not allow automatic @Chief triage for teammate work requests."
                                .into(),
                        );
                    }
                    // Explicit owner opt-in to AutoTriageChief under an org policy permitting
                    // DirectChief upgrades a legacy PullOnly posture to DirectChief.
                    if matches!(
                        asks.teammates.a2a_trust(org_id, &params.member),
                        A2ATrustPosture::Allowed {
                            level: A2ATrustLevel::PullOnly
                        }
                    ) {
                        asks.teammates.set_a2a_trust(
                            org_id,
                            &params.member,
                            Some(org_id),
                            params.name.as_deref(),
                            A2ATrustPosture::Allowed {
                                level: A2ATrustLevel::DirectChief,
                            },
                            epoch_ms(),
                        );
                    }
                }
            }
            asks.teammates
                .set_work_intake_mode(resolved_org, &params.member, mode)
                .map_err(super::CoreError::from)?;
        }
        if !allow {
            super::peer_send::drop_outbox_for_revoked_member(&core, resolved_org, &params.member);
        }
        settle_trust_calls(&core, resolved_org, &params.member);
        super::peer::changed(&core);
        core.changed(What::Read(Topic::Boards));
        Ok(())
    })
    .await
    .map_err(|error| error.to_string())?;
    // Pull dead-drops on both Allow (to deliver pending items) and Revoke (to drain & ack
    // revoked envelopes so they never wedge subsequent dead-drop pages).
    let core_pull = core.clone();
    tokio::spawn(async move {
        super::peer_a2a::pull_dead_drops_all(&core_pull).await;
    });
    Ok(super::shares::team_sharing(core).await)
}

/// 0.2.0 wire-compatibility shim (`teammateAsking`): toggles the unified per-project Pause/Resume
/// switch (`member: None`) or a single teammate's posture (`member: Some`).
pub(crate) async fn set_asking(
    core: &Arc<Core>,
    params: TeammateAskingParams,
) -> Result<ProjectTasks, String> {
    let set = core.clone();
    let resume_pull = !params.stop;
    let has_member = params.member.is_some();
    let mut tasks = blocking(move || {
        let core = set;
        let folder = crate::server::board::project_at(&core, &params.project)?;
        let asks = &core.harness().mailbox.asks;
        match &params.member {
            None => {
                asks.teammates.set_project_paused(&folder, params.stop);
            }
            Some(member) => {
                let org = super::shares::shared_with(&core, &folder)
                    .map(|org| super::shares::canonical_org_id(&core, &org));
                asks.teammates.set_legacy_trust(
                    org.as_deref(),
                    member,
                    None,
                    None,
                    !params.stop,
                    epoch_ms(),
                );
                if params.stop {
                    super::peer_send::drop_outbox_for_revoked_member(&core, org.as_deref(), member);
                }
                settle_trust_calls(&core, org.as_deref(), member);
            }
        }
        super::peer::changed(&core);
        core.changed(What::ReadIn(Topic::Boards, Some(&folder), None));
        Ok(super::task_list::of_folder(&core, &folder))
    })
    .await
    .map_err(|error| error.to_string())?;
    if resume_pull || has_member {
        let core_pull = core.clone();
        tokio::spawn(async move {
            super::peer_a2a::pull_dead_drops_all(&core_pull).await;
        });
    }
    super::peer::heed_asking(core, &mut tasks.shared_by).await;
    Ok(tasks)
}

fn owner_name_for_org(core: &Core, org: &str) -> String {
    core.servers()
        .for_org_str(org)
        .and_then(|(server, _)| server.account.shown())
        .and_then(|account| account.name)
        .unwrap_or_else(|| "a teammate".to_owned())
}

const HOUR_MS: u64 = 60 * 60 * 1000;
const PING_WINDOW_MS: u64 = 10 * 60 * 1000;
const PING_BURST_CAP: usize = 3;

pub(crate) struct OutsidePermit {
    core: Arc<Core>,
    caller_id: Option<String>,
}

impl Drop for OutsidePermit {
    fn drop(&mut self) {
        let Some(caller_id) = &self.caller_id else {
            return;
        };
        let mut gate = self
            .core
            .harness()
            .mailbox
            .asks
            .teammates
            .outside_gate
            .locked();
        if let Some(count) = gate.in_flight.get_mut(caller_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                gate.in_flight.remove(caller_id);
            }
        }
    }
}

/// Enforces concurrency and hourly read/write quotas for `outside/` MCP callers.
pub(crate) fn enter_outside(
    core: &Arc<Core>,
    caller_id: &str,
    caller_label: &str,
    writes: bool,
    counts_concurrent: bool,
) -> Result<OutsidePermit, String> {
    let policy = core.attention().policy();
    let max_concurrent = policy.outside_max_concurrent as usize;
    let hourly_cap = if writes {
        policy.outside_hourly_write_cap as usize
    } else {
        policy.outside_hourly_read_cap as usize
    };
    let now = epoch_ms();
    let cutoff = now.saturating_sub(HOUR_MS);
    let mut gate = core.harness().mailbox.asks.teammates.outside_gate.locked();
    if counts_concurrent && max_concurrent > 0 {
        let active = gate.in_flight.get(caller_id).copied().unwrap_or(0);
        if active >= max_concurrent {
            drop(gate);
            core.attention().note_outside_throttled(now);
            return Err(format!(
                "Rate limit reached for {caller_label}: {active}/{max_concurrent} concurrent calls active. Wait for an in-flight call to finish and retry after 5s."
            ));
        }
    }
    if hourly_cap > 0 {
        let history = if writes {
            gate.writes.entry(caller_id.to_owned()).or_default()
        } else {
            gate.reads.entry(caller_id.to_owned()).or_default()
        };
        history.retain(|&at| at >= cutoff);
        if history.len() >= hourly_cap {
            let retry_after = history
                .first()
                .map(|&oldest| {
                    oldest
                        .saturating_add(HOUR_MS)
                        .saturating_sub(now)
                        .div_ceil(1000)
                        .max(1)
                })
                .unwrap_or(60);
            drop(gate);
            core.attention().note_outside_throttled(now);
            return Err(format!(
                "Rate limit reached for {caller_label}: {hourly_cap} {} calls/hour exceeded. Retry after {retry_after}s.",
                if writes { "write" } else { "read" }
            ));
        }
        history.push(now);
    }
    let tracked_caller = if counts_concurrent {
        *gate.in_flight.entry(caller_id.to_owned()).or_insert(0) += 1;
        Some(caller_id.to_owned())
    } else {
        None
    };
    Ok(OutsidePermit {
        core: core.clone(),
        caller_id: tracked_caller,
    })
}

/// Suppresses pure worker status pings sent to a lead or Chief, auto-answering from core state.
pub(crate) fn intercept_worker_status_ping(
    core: &Core,
    from: &str,
    target: &roster::Listed,
    text: &str,
) -> Option<Value> {
    if !core.attention().policy().suppress_worker_status_pings {
        return None;
    }
    let parent = core.names().get(from).and_then(|named| named.parent);
    let target_is_chief = super::chief::all(core).contains(&target.agent_id);
    if parent.as_deref() != Some(target.agent_id.as_str()) && !target_is_chief {
        return None;
    }
    let pure_ping = looks_like_status_ping(text);
    let now = epoch_ms();
    let burst_ping = if !pure_ping
        && !text.contains('?')
        && !text.trim().is_empty()
        && text.chars().count() <= 140
        && !has_actionable_signal(text)
    {
        let key_text = normalize_ping_text(text);
        let mut pings = core.harness().mailbox.asks.teammates.worker_pings.locked();
        let entry = pings
            .entry((from.to_owned(), target.agent_id.clone()))
            .or_default();
        let cutoff = now.saturating_sub(PING_WINDOW_MS);
        entry.retain(|(at, _)| *at >= cutoff);
        entry.push((now, key_text.clone()));
        entry.iter().filter(|(_, msg)| msg == &key_text).count() > PING_BURST_CAP
    } else {
        false
    };
    if !pure_ping && !burst_ping {
        return None;
    }
    core.attention().note_ping_suppressed(now);
    let status = roster::status_word(roster::standing(target, core));
    let shown = target
        .name
        .as_deref()
        .map(super::names::at_name)
        .unwrap_or_else(|| target.agent_id.clone());
    Some(json!({
        "to": shown,
        "agentId": target.agent_id,
        "delivery": "autoAnswered",
        "status": status,
        "note": format!(
            "Answered from Sikemux core state without waking {shown} (inbound firewall suppressed a routine status ping; {shown} is currently {status}). Only message your lead with concrete results, blockers, or decisions."
        ),
    }))
}

pub(crate) fn held_count(core: &Core) -> u32 {
    core.harness().mailbox.asks.teammates.paused_project_count()
}

fn normalize_ping_text(text: &str) -> String {
    let trimmed = text.trim();
    let without_mention = if let Some(rest) = trimmed.strip_prefix('@') {
        rest.split_once(char::is_whitespace)
            .map(|(_, tail)| tail.trim_start())
            .unwrap_or(trimmed)
    } else {
        trimmed
    };
    let norm: String = without_mention
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c.is_whitespace() {
                c
            } else {
                ' '
            }
        })
        .collect();
    norm.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn looks_like_status_ping(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > 64
        || trimmed.contains('\n')
        || trimmed.contains('?')
    {
        return false;
    }
    if has_actionable_signal(trimmed) {
        return false;
    }
    let collapsed = normalize_ping_text(trimmed);
    const PING_PHRASES: &[&str] = &[
        "ping",
        "status",
        "status check",
        "status update",
        "checking in",
        "just checking in",
        "still working",
        "still running",
        "still going",
        "any update",
        "any updates",
        "heartbeat",
        "working on it",
        "in progress",
        "fyi still working",
        "fyi still running",
        "quick update still working",
        "are you there",
    ];
    PING_PHRASES.iter().any(|&phrase| collapsed == phrase)
}

fn has_actionable_signal(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    const ACTIONABLE: &[&str] = &[
        "blocked",
        "blocker",
        "error",
        "failed",
        "failing",
        "crash",
        "panic",
        "landed",
        "merged",
        "commit",
        "sha",
        "pr ",
        "pull request",
        "ready for review",
        "done",
        "finished",
        "completed",
        "shipped",
        "decision",
        "approve",
        "permission",
        "http://",
        "https://",
        "/",
        ".rs",
        ".ts",
        ".swift",
        ".kt",
    ];
    ACTIONABLE.iter().any(|needle| lower.contains(needle))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::names::{Starting, Worker};
    use crate::server::ServerCore;
    use sikemux_wire::protocol::AgentStatus;
    use std::collections::HashSet;

    #[test]
    fn legacy_trust_migration_maps_allowed_to_manual_and_preserves_explicit_a2a() {
        let dir = tempfile::tempdir().unwrap();
        let legacy_json = json!({
            "stopped": {
                "/repo/paused": { "everyone": true, "people": {} },
                "/repo/active": { "everyone": false, "people": { "mem-1": "Alice" } }
            },
            "trust": {
                "org-1|mem-passive": {
                    "org": "org-1",
                    "member": "mem-passive",
                    "name": "Passive Alice",
                    "picture": "https://example.com/alice.png",
                    "state": "allowed",
                    "updatedAt": 100
                },
                "org-1|mem-revoked": {
                    "org": "org-1",
                    "member": "mem-revoked",
                    "name": "Revoked Bob",
                    "state": "revoked",
                    "updatedAt": 101
                },
                "org-1|mem-both": {
                    "org": "org-1",
                    "member": "mem-both",
                    "name": "Both Carol",
                    "picture": "https://example.com/carol.png",
                    "state": "allowed",
                    "updatedAt": 102
                }
            },
            "a2aTrust": {
                "org-1|mem-both": {
                    "scopeId": "org-1",
                    "org": "org-1",
                    "member": "mem-both",
                    "name": "Both Carol",
                    "state": { "status": "allowed", "level": "direct_chief" },
                    "updatedAt": 200
                }
            }
        });
        std::fs::write(
            dir.path().join(FILE),
            serde_json::to_vec_pretty(&legacy_json).unwrap(),
        )
        .unwrap();

        let teammates = Teammates::new(Some(dir.path()));

        // Legacy passive Allowed MUST migrate to Manual (PullOnly) — never DirectChief/DirectWorker.
        assert_eq!(
            teammates.posture("org-1", "mem-passive"),
            A2ATrustPosture::Allowed {
                level: A2ATrustLevel::PullOnly
            }
        );
        // Legacy Revoked stays Revoked.
        assert_eq!(
            teammates.posture("org-1", "mem-revoked"),
            A2ATrustPosture::Revoked
        );
        // Explicit a2a_trust entry is preserved verbatim, with picture backfilled.
        assert_eq!(
            teammates.posture("org-1", "mem-both"),
            A2ATrustPosture::Allowed {
                level: A2ATrustLevel::DirectChief
            }
        );
        let carol = teammates
            .a2a_records()
            .into_iter()
            .find(|r| r.member == "mem-both")
            .unwrap();
        assert_eq!(
            carol.picture.as_deref(),
            Some("https://example.com/carol.png")
        );

        // Per-project pause migrated cleanly.
        assert!(teammates.is_project_paused("/repo/paused"));
        assert!(!teammates.is_project_paused("/repo/active"));
        assert_eq!(teammates.paused_project_count(), 1);

        // Persisted JSON drops legacy keys (`trust`, `a2aTrust`, `stopped`) cleanly.
        let saved: Value =
            serde_json::from_slice(&std::fs::read(dir.path().join(FILE)).unwrap()).unwrap();
        assert!(saved.get("postures").is_some());
        assert!(saved.get("pausedProjects").is_some());
        assert!(saved.get("trust").is_none());
        assert!(saved.get("a2aTrust").is_none());
        assert!(saved.get("stopped").is_none());
    }

    #[test]
    fn legacy_toggle_never_downgrades_active_or_silently_upgrades_to_wakes() {
        let dir = tempfile::tempdir().unwrap();
        let teammates = Teammates::new(Some(dir.path()));

        // First legacy allow from Pending -> safely sets Manual (PullOnly).
        teammates.set_legacy_trust(Some("org-1"), "mem-1", Some("Alice"), None, true, 10);
        assert_eq!(
            teammates.posture("org-1", "mem-1"),
            A2ATrustPosture::Allowed {
                level: A2ATrustLevel::PullOnly
            }
        );

        // Explicit upgrade to Active (DirectChief).
        teammates.set_a2a_trust(
            "org-1",
            "mem-1",
            Some("org-1"),
            Some("Alice"),
            A2ATrustPosture::Allowed {
                level: A2ATrustLevel::DirectChief,
            },
            20,
        );
        // Re-sending legacy allow=true preserves Active instead of downgrading.
        teammates.set_legacy_trust(Some("org-1"), "mem-1", Some("Alice"), None, true, 30);
        assert_eq!(
            teammates.posture("org-1", "mem-1"),
            A2ATrustPosture::Allowed {
                level: A2ATrustLevel::DirectChief
            }
        );

        // Legacy revoke -> Revoked.
        teammates.set_legacy_trust(Some("org-1"), "mem-1", Some("Alice"), None, false, 40);
        assert_eq!(
            teammates.posture("org-1", "mem-1"),
            A2ATrustPosture::Revoked
        );
    }

    #[test]
    fn legacy_migration_fails_closed_when_revoked_or_stopped_conflicts_with_a2a_trust() {
        let dir = tempfile::tempdir().unwrap();
        let legacy_json = json!({
            "stopped": {
                "/repo/a": {
                    "everyone": false,
                    "people": { "mem-stopped": "Stopped Sam" }
                }
            },
            "trust": {
                "org-1|mem-revoked-conflict": {
                    "org": "org-1",
                    "member": "mem-revoked-conflict",
                    "name": "Conflict Carl",
                    "state": "revoked",
                    "updatedAt": 300,
                    "workIntake": "autoTriageChief"
                },
                "org-1|mem-intake": {
                    "org": "org-1",
                    "member": "mem-intake",
                    "name": "Intake Ivy",
                    "state": "allowed",
                    "updatedAt": 150,
                    "workIntake": "autoTriageChief"
                }
            },
            "a2aTrust": {
                "srv_ee/org-1|mem-revoked-conflict": {
                    "scopeId": "srv_ee/org-1",
                    "org": "srv_ee/org-1",
                    "member": "mem-revoked-conflict",
                    "name": "Conflict Carl",
                    "state": { "status": "allowed", "level": "direct_chief" },
                    "updatedAt": 200,
                    "workIntake": "autoTriageChief"
                },
                "org-1|mem-stopped": {
                    "scopeId": "org-1",
                    "org": "org-1",
                    "member": "mem-stopped",
                    "name": "Stopped Sam",
                    "state": { "status": "allowed", "level": "direct_worker" },
                    "updatedAt": 210,
                    "workIntake": "autoTriageChief"
                },
                "org-1|mem-active-intake": {
                    "scopeId": "org-1",
                    "org": "org-1",
                    "member": "mem-active-intake",
                    "name": "Active Ava",
                    "state": { "status": "allowed", "level": "direct_chief" },
                    "updatedAt": 220,
                    "workIntake": "autoTriageChief"
                }
            }
        });
        std::fs::write(
            dir.path().join(FILE),
            serde_json::to_vec_pretty(&legacy_json).unwrap(),
        )
        .unwrap();

        let teammates = Teammates::new(Some(dir.path()));

        // Revoked in legacy `trust` MUST override `a2aTrust == Allowed` even across bare/scoped keys.
        assert_eq!(
            teammates.posture("srv_ee/org-1", "mem-revoked-conflict"),
            A2ATrustPosture::Revoked
        );
        assert_eq!(
            teammates.posture("org-1", "mem-revoked-conflict"),
            A2ATrustPosture::Revoked
        );
        assert_eq!(
            teammates.work_intake("srv_ee/org-1", "mem-revoked-conflict"),
            WorkIntakeMode::AskFirst
        );

        // Listed in `stopped[*].people` MUST revoke `a2aTrust == Allowed` and reset `work_intake`.
        assert_eq!(
            teammates.posture("org-1", "mem-stopped"),
            A2ATrustPosture::Revoked
        );
        assert_eq!(
            teammates.work_intake("org-1", "mem-stopped"),
            WorkIntakeMode::AskFirst
        );

        // Standalone legacy Allowed migrates to PullOnly and fails closed on AutoTriageChief (P1-4).
        assert_eq!(
            teammates.posture("org-1", "mem-intake"),
            A2ATrustPosture::Allowed {
                level: A2ATrustLevel::PullOnly
            }
        );
        assert_eq!(
            teammates.work_intake("org-1", "mem-intake"),
            WorkIntakeMode::AskFirst
        );

        // Non-conflicting DirectChief + AutoTriageChief preserves AutoTriageChief,
        // and revoking resets work_intake back to AskFirst.
        assert_eq!(
            teammates.posture("org-1", "mem-active-intake"),
            A2ATrustPosture::Allowed {
                level: A2ATrustLevel::DirectChief
            }
        );
        assert_eq!(
            teammates.work_intake("org-1", "mem-active-intake"),
            WorkIntakeMode::AutoTriageChief
        );
        teammates.set_a2a_trust(
            "org-1",
            "mem-active-intake",
            Some("org-1"),
            None,
            A2ATrustPosture::Revoked,
            500,
        );
        assert_eq!(
            teammates.work_intake("org-1", "mem-active-intake"),
            WorkIntakeMode::AskFirst
        );
    }

    #[test]
    fn canonical_vs_bare_org_id_never_splits_or_bypasses_revocation() {
        let dir = tempfile::tempdir().unwrap();
        let teammates = Teammates::new(Some(dir.path()));

        // Allow under server-scoped key, then revoke with bare org_id -> must revoke single record.
        teammates.set_a2a_trust(
            "srv_ee:org_123",
            "mem-1",
            Some("srv_ee:org_123"),
            Some("Alice"),
            A2ATrustPosture::Allowed {
                level: A2ATrustLevel::DirectChief,
            },
            100,
        );
        teammates.set_a2a_trust(
            "org_123",
            "mem-1",
            Some("org_123"),
            None,
            A2ATrustPosture::Revoked,
            200,
        );
        assert_eq!(
            teammates.posture("srv_ee:org_123", "mem-1"),
            A2ATrustPosture::Revoked
        );
        assert_eq!(
            teammates.ensure_a2a_pending(
                "srv_ee:org_123",
                "srv_ee:org_123",
                None,
                "mem-1",
                "Alice",
                "hi",
                250
            ),
            A2ATrustPosture::Revoked
        );
        assert_eq!(
            teammates
                .a2a_records()
                .iter()
                .filter(|r| r.member == "mem-1")
                .count(),
            1,
            "canonical and bare org IDs must consolidate into one record"
        );

        // Migrated bare Revoked must block inbound server-scoped ticket on both `/` and `:` formats.
        teammates.set_a2a_trust(
            "org_legacy",
            "mem-2",
            Some("org_legacy"),
            Some("Bob"),
            A2ATrustPosture::Revoked,
            300,
        );
        assert_eq!(
            teammates.ensure_a2a_pending(
                "srv_0123456789abcdef/org_legacy",
                "srv_0123456789abcdef/org_legacy",
                None,
                "mem-2",
                "Bob",
                "ping",
                350
            ),
            A2ATrustPosture::Revoked
        );

        // Distinct servers with the same raw org slug stay isolated.
        teammates.set_a2a_trust(
            "srv_aaaaaaaaaaaaaaaa/org_shared",
            "mem-3",
            Some("srv_aaaaaaaaaaaaaaaa/org_shared"),
            Some("Carol"),
            A2ATrustPosture::Revoked,
            400,
        );
        assert_eq!(
            teammates.posture("srv_bbbbbbbbbbbbbbbb/org_shared", "mem-3"),
            A2ATrustPosture::Allowed {
                level: A2ATrustLevel::DirectChief,
            }
        );
    }

    #[test]
    fn updated_at_stays_stable_on_noop_posture_and_work_intake_changes() {
        let dir = tempfile::tempdir().unwrap();
        let teammates = Teammates::new(Some(dir.path()));

        let created = teammates.set_a2a_trust(
            "org-1",
            "mem-stable",
            Some("org-1"),
            Some("Stable Sam"),
            A2ATrustPosture::Allowed {
                level: A2ATrustLevel::DirectChief,
            },
            1000,
        );
        assert_eq!(created.updated_at, 1000);

        // No-op posture update keeps updated_at stable.
        let same_posture = teammates.set_a2a_trust(
            "org-1",
            "mem-stable",
            Some("org-1"),
            Some("Stable Sam"),
            A2ATrustPosture::Allowed {
                level: A2ATrustLevel::DirectChief,
            },
            2000,
        );
        assert_eq!(same_posture.updated_at, 1000);

        // Work intake change keeps updated_at stable.
        teammates
            .set_work_intake_mode(Some("org-1"), "mem-stable", WorkIntakeMode::AutoTriageChief)
            .unwrap();
        let after_intake = teammates
            .a2a_records()
            .into_iter()
            .find(|r| r.member == "mem-stable")
            .unwrap();
        assert_eq!(after_intake.updated_at, 1000);
        assert_eq!(after_intake.work_intake, WorkIntakeMode::AutoTriageChief);

        // Legacy allow=true no-op also keeps updated_at stable.
        teammates.set_legacy_trust(Some("org-1"), "mem-stable", None, None, true, 3000);
        let after_legacy_noop = teammates
            .a2a_records()
            .into_iter()
            .find(|r| r.member == "mem-stable")
            .unwrap();
        assert_eq!(after_legacy_noop.updated_at, 1000);

        // Actual posture change DOES bump updated_at and resets work_intake.
        let revoked = teammates.set_a2a_trust(
            "org-1",
            "mem-stable",
            Some("org-1"),
            None,
            A2ATrustPosture::Revoked,
            4000,
        );
        assert_eq!(revoked.updated_at, 4000);
        assert_eq!(revoked.work_intake, WorkIntakeMode::AskFirst);
    }

    #[test]
    fn looks_like_status_ping_matches_short_whole_pings_and_allows_questions_and_updates() {
        assert!(looks_like_status_ping("ping"));
        assert!(looks_like_status_ping("still working"));
        assert!(looks_like_status_ping("@Chief checking in"));
        assert!(!looks_like_status_ping("any update?"));
        assert!(!looks_like_status_ping(
            "Status of the OAuth token refresh migration is ready for staging"
        ));
        assert!(!looks_like_status_ping(
            "Still working on checkout schema, should we keep column X?"
        ));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn outside_gate_exempts_chat_wait_and_treats_zero_cap_as_unlimited() {
        let dir = tempfile::tempdir().unwrap();
        let core = Arc::new(Core::new(Default::default(), Some(dir.path())).unwrap());
        let mut policy = core.attention().policy();
        policy.outside_max_concurrent = 1;
        policy.outside_hourly_read_cap = 0;
        core.attention().set_policy(policy);

        let _p1 = enter_outside(&core, "client-1", "Claude", false, true).unwrap();
        assert!(enter_outside(&core, "client-1", "Claude", false, true).is_err());
        let _wait1 = enter_outside(&core, "client-1", "Claude", false, false).unwrap();
        let _wait2 = enter_outside(&core, "client-1", "Claude", false, false).unwrap();
        let _other = enter_outside(&core, "client-2", "Claude", false, true).unwrap();
    }

    #[test]
    fn burst_ping_never_suppresses_questions_or_distinct_messages() {
        let dir = tempfile::tempdir().unwrap();
        let core = Core::new(Default::default(), Some(dir.path())).unwrap();
        let target = roster::Listed {
            agent_id: "chief-1".into(),
            name: Some("Chief".into()),
            project: "/proj".into(),
            cli: "claude".into(),
            title: None,
            status: AgentStatus::Idle,
            parent: None,
            active_at: None,
            rank: 0,
            reach: roster::Reach::Chat,
        };
        core.names().give(
            Starting {
                agent_id: "chief-1",
                project: "/proj".into(),
                provider: None,
                resume_id: None,
            },
            HashSet::new(),
        );
        core.names()
            .hire(
                Worker {
                    agent_id: "worker-1",
                    lead: "chief-1",
                    project: None,
                    provider: "claude",
                    session: None,
                    reports: true,
                    task: None,
                },
                HashSet::new(),
            )
            .unwrap();
        for msg in [
            "Switched schema to v2",
            "Renamed cache helper",
            "Adjusted retry delay",
            "Updated form labels",
            "Should we keep old endpoint?",
        ] {
            assert!(
                intercept_worker_status_ping(&core, "worker-1", &target, msg).is_none(),
                "unexpectedly suppressed: {msg}"
            );
        }
        // 4 identical non-actionable repeats within window DO trip burst_ping.
        for _ in 0..PING_BURST_CAP {
            assert!(
                intercept_worker_status_ping(&core, "worker-1", &target, "all good here").is_none()
            );
        }
        assert!(
            intercept_worker_status_ping(&core, "worker-1", &target, "all good here").is_some()
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn chats_insert_and_board_spend_settle_never_deadlock() {
        use crate::server::messages::log::{AskEntry, Teammate};
        use sikemux_board::server::board_state::BoardParts;
        use sikemux_calls::workspace::AddProjectParams;
        use sikemux_chat::server::chat::Origin;
        use sikemux_chat::server::chat_state::ChatParts;
        use sikemux_process::sync::Locked;
        use sikemux_wire::protocol::{ChatLaunch, PermissionMode};
        use std::path::PathBuf;
        use std::sync::mpsc;
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let project_dir = dir.path().join("proj");
        std::fs::create_dir_all(&project_dir).unwrap();
        let project_dir = sikemux_process::files::real_path(&project_dir).unwrap();
        let core = Arc::new(Core::new(Default::default(), Some(dir.path())).unwrap());
        sikemux_workspace::server::workspace::add_project(
            &core,
            AddProjectParams {
                path: project_dir.clone(),
                name: Some("proj".into()),
                id: Some("proj".into()),
                space: None,
            },
        )
        .await
        .unwrap();

        let agent_id = "chief-deadlock-test".to_owned();
        let asker_id = "worker-deadlock-test".to_owned();
        let project = project_dir.to_string_lossy().to_string();

        core.names().give(
            Starting {
                agent_id: &agent_id,
                project: project.clone(),
                provider: Some("claude"),
                resume_id: None,
            },
            HashSet::new(),
        );
        // Seed a teammate ask with a task id so `Chats::insert` -> `messages_seed` / `board_wake`
        // exercises the `Chats::chats` / `Boards::state` lock-order path from pid 37631.
        core.harness().mailbox.asks.keep(
            &project,
            &agent_id,
            AskEntry {
                at: 1,
                from: asker_id,
                from_name: "Worker".to_owned(),
                to: agent_id.clone(),
                to_name: "Chief".to_owned(),
                question: "Proceed?".to_owned(),
                answer: "Yes".to_owned(),
                teammate: Some(Teammate {
                    org: "org-1".to_owned(),
                    member: "member-1".to_owned(),
                    name: "Teammate".to_owned(),
                    picture: None,
                    agent_cli: Some("claude".to_owned()),
                }),
                task: Some(1),
                repo: None,
            },
        );

        let (done_tx, done_rx) = mpsc::channel();
        let handle_a = tokio::runtime::Handle::current();
        let core_a = core.clone();
        let project_a = project_dir.clone();
        let agent_a = agent_id.clone();
        let tx_a = done_tx.clone();
        let t_a = std::thread::spawn(move || {
            let _guard = handle_a.enter();
            for _ in 0..150 {
                let launch = ChatLaunch {
                    agent_id: agent_a.clone(),
                    provider: "claude".into(),
                    program: PathBuf::from("/usr/bin/true"),
                    args: Vec::new(),
                    cwd: project_a.clone(),
                    env: Default::default(),
                    mcp_servers: Vec::new(),
                    resume_id: None,
                    model: None,
                    model_provider: None,
                    effort: None,
                    permission_mode: PermissionMode::default(),
                    account: None,
                    fallbacks: Vec::new(),
                };
                if core_a
                    .chats()
                    .insert(
                        &core_a,
                        launch,
                        Origin {
                            started_by: None,
                            launcher: None,
                        },
                        None,
                    )
                    .is_ok()
                {
                    core_a.chats().stop(&agent_a);
                }
            }
            let _ = tx_a.send("a");
        });

        let handle_b = tokio::runtime::Handle::current();
        let core_b = core.clone();
        let tx_b = done_tx;
        let t_b = std::thread::spawn(move || {
            let _guard = handle_b.enter();
            for _ in 0..150 {
                sikemux_board::server::board::settle(&core_b);
                // Also exercise the general Board -> Chats lock order used across board views.
                let _state = core_b.boards().state.locked();
                let _ = core_b.chats().all();
            }
            let _ = tx_b.send("b");
        });

        for _ in 0..2 {
            done_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("Chats::insert and Boards::state deadlocked");
        }
        t_a.join().unwrap();
        t_b.join().unwrap();
    }
}
