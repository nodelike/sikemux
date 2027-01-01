//! Unified per-(org, teammate) coordination posture, per-project Pause/Resume switch, and
//! inbound firewall controls for outside MCP callers and worker status pings.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sikemux_calls::board::{SetTeammateAskTrustParams, TeammateAskingParams};
use sikemux_calls::peer_a2a::{A2ATrustListParams, SetTeammateA2ATrustParams};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::calls::{CallOutcome, CallResult, PersonCall};
use sikemux_view::peer_a2a::{A2ATrustEntry, A2ATrustLevel, A2ATrustPosture};
use sikemux_view::task_list::{AskingOff, ProjectTasks, TeammateAsks};
use sikemux_view::teammates::{
    ProjectAskSummary, TeamSharing, Teammate as ViewTeammate, TeammateTrust, TeammateTrustState,
    WorkIntakeMode,
};

use super::changed::{ChangedCore, Topic, What};
use super::connection::blocking;
use super::kept::Kept as KeptFile;
use super::person_calls::{self, TEAMMATE_TRUST};
use super::roster;
use super::Core;
use crate::server::parts::Parts;
use crate::server::repo_state::RepoParts;
use crate::server::workspace_state::WorkspaceParts;

const FILE: &str = "teammates.json";
const HOUR_MS: u64 = 60 * 60 * 1000;
const PING_WINDOW_MS: u64 = 10 * 60 * 1000;
const PING_BURST_CAP: usize = 3;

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
    pub(crate) state: A2ATrustPosture,
    #[serde(default)]
    pub(crate) updated_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) first_message_preview: Option<String>,
    #[serde(default)]
    pub(crate) work_intake: WorkIntakeMode,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Kept {
    #[serde(default)]
    postures: BTreeMap<String, A2ATrustRecord>,
    #[serde(default)]
    paused_projects: BTreeSet<String>,
}

#[derive(Default)]
struct OutsideGate {
    in_flight: HashMap<String, usize>,
    reads: HashMap<String, Vec<u64>>,
    writes: HashMap<String, Vec<u64>>,
    ping_bursts: HashMap<String, Vec<u64>>,
}

pub(crate) struct Teammates {
    file: KeptFile,
    kept: Mutex<Kept>,
    outside_gate: Mutex<OutsideGate>,
}

impl Teammates {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        let file = KeptFile::new(data_dir, FILE);
        let kept: Kept = file.load();
        Self {
            file,
            kept: Mutex::new(kept),
            outside_gate: Mutex::default(),
        }
    }

    pub(crate) fn posture_for(&self, org: &str, member: &str) -> Option<A2ATrustPosture> {
        let kept = self.kept.locked();
        kept.postures
            .values()
            .find(|r| r.member == member && org_ids_match(&r.org, org))
            .map(|r| r.state)
    }

    fn note_pending(
        &self,
        org: &str,
        member: &str,
        name: String,
        picture: Option<String>,
        preview: Option<String>,
    ) -> bool {
        let mut kept = self.kept.locked();
        if kept
            .postures
            .values()
            .any(|r| r.member == member && org_ids_match(&r.org, org))
        {
            return false;
        }
        let key = format!("{org}|{member}");
        kept.postures.insert(
            key,
            A2ATrustRecord {
                scope_id: org.to_owned(),
                org: org.to_owned(),
                org_slug: None,
                member: member.to_owned(),
                name,
                picture,
                state: A2ATrustPosture::Pending,
                updated_at: epoch_ms(),
                first_message_preview: preview,
                work_intake: WorkIntakeMode::AskFirst,
            },
        );
        self.file.save_soon(&*kept);
        true
    }

    pub(crate) fn is_project_paused(&self, project: &str) -> bool {
        let norm = normalize_project_key(project);
        let kept = self.kept.locked();
        kept.paused_projects
            .iter()
            .any(|p| normalize_project_key(p) == norm)
    }

    fn set_project_paused(&self, project: &str, paused: bool) {
        let norm = normalize_project_key(project).to_owned();
        let mut kept = self.kept.locked();
        if paused {
            kept.paused_projects.insert(norm);
        } else {
            kept.paused_projects
                .retain(|p| normalize_project_key(p) != norm);
        }
        self.file.save_soon(&*kept);
    }

    fn set_posture(
        &self,
        org: &str,
        member: &str,
        name: String,
        picture: Option<String>,
        state: A2ATrustPosture,
        work_intake: Option<WorkIntakeMode>,
    ) -> A2ATrustRecord {
        let key = format!("{org}|{member}");
        let mut kept = self.kept.locked();
        let existing_intake = kept
            .postures
            .get(&key)
            .map(|r| r.work_intake)
            .unwrap_or_default();
        let effective_intake = if matches!(state, A2ATrustPosture::Allowed { .. }) {
            work_intake.unwrap_or(existing_intake)
        } else {
            WorkIntakeMode::AskFirst
        };
        let record = A2ATrustRecord {
            scope_id: org.to_owned(),
            org: org.to_owned(),
            org_slug: None,
            member: member.to_owned(),
            name,
            picture,
            state,
            updated_at: epoch_ms(),
            first_message_preview: kept
                .postures
                .get(&key)
                .and_then(|r| r.first_message_preview.clone()),
            work_intake: effective_intake,
        };
        kept.postures.insert(key, record.clone());
        self.file.save_soon(&*kept);
        record
    }

    fn all_records(&self) -> Vec<A2ATrustRecord> {
        self.kept.locked().postures.values().cloned().collect()
    }
}

fn normalize_project_key(project: &str) -> &str {
    project.trim().trim_end_matches('/')
}

fn strip_org_prefix(raw: &str) -> &str {
    raw.rsplit_once(':').map_or(raw, |(_, tail)| tail)
}

fn org_ids_match(a: &str, b: &str) -> bool {
    a == b || strip_org_prefix(a) == strip_org_prefix(b)
}

fn posture_to_trust_state(state: A2ATrustPosture) -> TeammateTrustState {
    match state {
        A2ATrustPosture::Allowed { .. } => TeammateTrustState::Allowed,
        A2ATrustPosture::Pending => TeammateTrustState::Pending,
        A2ATrustPosture::Paused | A2ATrustPosture::Revoked => TeammateTrustState::Revoked,
    }
}

fn record_to_entry(_core: &Core, record: &A2ATrustRecord) -> A2ATrustEntry {
    let effective_level = match record.state {
        A2ATrustPosture::Allowed { level } => Some(level),
        _ => None,
    };
    A2ATrustEntry {
        org_id: record.org.clone(),
        org_slug: record.org_slug.clone(),
        member: record.member.clone(),
        name: record.name.clone(),
        posture: record.state,
        org_max_level: None,
        effective_level,
        org_a2a_enabled: true,
        updated_at: record.updated_at,
        first_message_preview: record.first_message_preview.clone(),
    }
}

pub(crate) fn is_project_paused(core: &Core, project: &str) -> bool {
    let teammates = &core.harness().mailbox.asks.teammates;
    if teammates.is_project_paused(project) {
        return true;
    }
    crate::server::board::project_at(core, project)
        .ok()
        .is_some_and(|resolved| teammates.is_project_paused(&resolved))
}

pub(crate) fn note_pending_a2a(core: &Core, org: &str, member: &str, name: &str, preview: &str) {
    let canonical = super::shares::canonical_org_id(core, org);
    let org_id = if canonical.is_empty() {
        org.to_owned()
    } else {
        canonical
    };
    let tm = super::peer::member_teammate(core, &org_id, member);
    let display_name = tm
        .as_ref()
        .map(|t| t.name.clone())
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| {
            if name.trim().is_empty() {
                member.to_owned()
            } else {
                name.trim().to_owned()
            }
        });
    let picture = tm.and_then(|t| t.picture);
    let clean_preview: String = preview.trim().chars().take(160).collect();
    let inserted = core.harness().mailbox.asks.teammates.note_pending(
        &org_id,
        member,
        display_name,
        picture,
        (!clean_preview.is_empty()).then_some(clean_preview),
    );
    if inserted {
        super::peer::changed(core);
        core.changed(What::Read(Topic::Boards));
    }
}

pub(crate) fn held_count(core: &Core) -> u32 {
    let open = person_calls::open_keyed_all(core, TEAMMATE_TRUST);
    u32::try_from(open.len()).unwrap_or(u32::MAX)
}

pub(crate) fn project_ask_summary(_core: &Core, _folder: &str) -> Option<ProjectAskSummary> {
    None
}

pub(crate) fn of_project(core: &Core, folder: &str) -> Option<TeammateAsks> {
    let asks = &core.harness().mailbox.asks;
    let paused = asks.teammates.is_project_paused(folder);
    let org =
        super::shares::shared_with(core, folder).filter(|org| !super::shares::hidden(core, org))?;
    let org_name = super::shares::org_name(core, &org)
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "your org".to_owned());
    let teammates: Vec<TeammateTrust> = asks
        .teammates
        .all_records()
        .into_iter()
        .filter(|r| super::shares::orgs_equal(core, &r.org, &org))
        .map(|r| TeammateTrust {
            org: r.org,
            org_name: org_name.clone(),
            person: ViewTeammate {
                member: r.member,
                name: r.name,
                picture: r.picture,
                you: false,
            },
            state: posture_to_trust_state(r.state),
            updated_at: r.updated_at,
            call_id: None,
            first_question: r.first_message_preview,
            ask_count: 0,
            last_asked_at: None,
            work_intake: r.work_intake,
            org_auto_triage_allowed: true,
        })
        .collect();
    Some(TeammateAsks {
        off: paused.then_some(AskingOff::Stopped),
        stopped: Vec::new(),
        teammates,
        asks: Vec::new(),
    })
}

pub(crate) fn all_teammates(core: &Core) -> Vec<TeammateTrust> {
    core.harness()
        .mailbox
        .asks
        .teammates
        .all_records()
        .into_iter()
        .filter(|r| !super::shares::hidden(core, &r.org))
        .map(|r| {
            let org_name = super::shares::org_name(core, &r.org)
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| "your org".to_owned());
            TeammateTrust {
                org: r.org,
                org_name,
                person: ViewTeammate {
                    member: r.member,
                    name: r.name,
                    picture: r.picture,
                    you: false,
                },
                state: posture_to_trust_state(r.state),
                updated_at: r.updated_at,
                call_id: None,
                first_question: r.first_message_preview,
                ask_count: 0,
                last_asked_at: None,
                work_intake: r.work_intake,
                org_auto_triage_allowed: true,
            }
        })
        .collect()
}

pub(crate) fn trust_call_answered(core: &Arc<Core>, call: &PersonCall, key: &str) {
    person_calls::set_outcome(
        core,
        &call.id,
        CallOutcome {
            result: CallResult::Heard,
            healthy: None,
            roll_back: false,
            why: None,
            at: epoch_ms(),
        },
    );
    let trimmed = key.strip_prefix("a2a:").unwrap_or(key);
    let Some((org, member)) = trimmed.split_once('|') else {
        return;
    };
    let state = match call.answer.as_ref().and_then(|a| a.option.as_deref()) {
        Some("a2a_allow_workers") => A2ATrustPosture::Allowed {
            level: A2ATrustLevel::DirectWorker,
        },
        Some("a2a_allow_chief") | Some("allow") => A2ATrustPosture::Allowed {
            level: A2ATrustLevel::DirectChief,
        },
        Some("a2a_allow_pull_only") => A2ATrustPosture::Allowed {
            level: A2ATrustLevel::PullOnly,
        },
        _ => A2ATrustPosture::Revoked,
    };
    let tm = super::peer::member_teammate(core, org, member);
    let name = tm
        .as_ref()
        .map(|t| t.name.clone())
        .unwrap_or_else(|| member.to_owned());
    let picture = tm.and_then(|t| t.picture);
    core.harness()
        .mailbox
        .asks
        .teammates
        .set_posture(org, member, name, picture, state, None);
    super::peer::changed(core);
    core.changed(What::Read(Topic::Boards));
}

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
            .all_records()
            .into_iter()
            .filter(|r| filter.is_none_or(|o| super::shares::orgs_equal(&core, &r.org, o)))
            .map(|r| record_to_entry(&core, &r))
            .collect();
        entries.sort_by_key(|a| a.name.to_lowercase());
        Ok(entries)
    })
    .await
    .map_err(|e| e.to_string())
}

pub(crate) async fn set_a2a_trust_rpc(
    core: &Arc<Core>,
    params: SetTeammateA2ATrustParams,
) -> Result<A2ATrustEntry, String> {
    let raw_org_id = params.org_id.trim().to_owned();
    let member = params.member.trim().to_owned();
    if raw_org_id.is_empty() || member.is_empty() {
        return Err("orgId and member are required".into());
    }
    let core_clone = core.clone();
    blocking(move || {
        let canonical = super::shares::canonical_org_id(&core_clone, &raw_org_id);
        let org_id = if canonical.is_empty() {
            raw_org_id
        } else {
            canonical
        };
        let tm = super::peer::member_teammate(&core_clone, &org_id, &member);
        let name = tm
            .as_ref()
            .map(|t| t.name.clone())
            .unwrap_or_else(|| member.clone());
        let picture = tm.and_then(|t| t.picture);
        let record = core_clone.harness().mailbox.asks.teammates.set_posture(
            &org_id,
            &member,
            name,
            picture,
            params.posture,
            None,
        );
        super::peer::changed(&core_clone);
        core_clone.changed(What::Read(Topic::Boards));
        Ok(record_to_entry(&core_clone, &record))
    })
    .await
    .map_err(|e| e.to_string())
}

pub(crate) async fn set_trust(
    core: &Arc<Core>,
    params: SetTeammateAskTrustParams,
) -> Result<TeamSharing, String> {
    if !params.allow && params.work_intake == Some(WorkIntakeMode::AutoTriageChief) {
        return Err("Allow this teammate before enabling automatic @Chief triage.".into());
    }
    let set_core = core.clone();
    blocking(move || {
        let raw_org = params.org.as_deref().unwrap_or("").trim().to_owned();
        let org = super::shares::canonical_org_id(&set_core, &raw_org);
        let org_id = if org.is_empty() { raw_org } else { org };
        let tm = super::peer::member_teammate(&set_core, &org_id, &params.member);
        let name = params
            .name
            .filter(|n| !n.trim().is_empty())
            .or_else(|| tm.as_ref().map(|t| t.name.clone()))
            .unwrap_or_else(|| params.member.clone());
        let picture = tm.and_then(|t| t.picture);
        let state = if params.allow {
            A2ATrustPosture::Allowed {
                level: A2ATrustLevel::DirectChief,
            }
        } else {
            A2ATrustPosture::Revoked
        };
        set_core.harness().mailbox.asks.teammates.set_posture(
            &org_id,
            &params.member,
            name,
            picture,
            state,
            params.work_intake,
        );
        super::peer::changed(&set_core);
        set_core.changed(What::Read(Topic::Boards));
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(super::shares::team_sharing(core).await)
}

pub(crate) async fn set_asking(
    core: &Arc<Core>,
    params: TeammateAskingParams,
) -> Result<ProjectTasks, String> {
    let set_core = core.clone();
    let project = params.project.clone();
    let stop = params.stop;
    blocking(move || {
        let folder = crate::server::board::project_at(&set_core, &project)?;
        set_core
            .harness()
            .mailbox
            .asks
            .teammates
            .set_project_paused(&folder, stop);
        super::peer::changed(&set_core);
        set_core.changed(What::Read(Topic::Boards));
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?;
    let mut tasks = super::task_list::read(
        core,
        sikemux_calls::board::BoardParams {
            project: params.project,
        },
    )
    .await?;
    super::peer::heed_asking(core, &mut tasks.shared_by).await;
    Ok(tasks)
}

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
                "Rate limit reached for {caller_label}: {active}/{max_concurrent} concurrent calls active."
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
    let trimmed = text.trim();
    let lower = trimmed.to_ascii_lowercase();
    let looks_like_ping = trimmed.len() <= 140
        && (lower.starts_with("status")
            || lower.starts_with("ping")
            || lower.starts_with("still working")
            || lower.starts_with("update:")
            || lower == "ack"
            || lower == "acknowledged");
    if !looks_like_ping {
        return None;
    }
    let now = epoch_ms();
    let cutoff = now.saturating_sub(PING_WINDOW_MS);
    let mut gate = core.harness().mailbox.asks.teammates.outside_gate.locked();
    let entry = gate.ping_bursts.entry(from.to_owned()).or_default();
    entry.retain(|&at| at >= cutoff);
    if entry.len() >= PING_BURST_CAP {
        return Some(
            super::delivery_contract::DeliveryReceipt::new(
                target.agent_id.clone(),
                target.agent_id.clone(),
                super::delivery_contract::DELIVERY_NOT_SENT,
                "status_ping_rate_limited (do_not_retry; continue working and report only on completion or blocker)",
            )
            .into_value(),
        );
    }
    entry.push(now);
    None
}
