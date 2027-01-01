//! Workstream v2 core projection, single-RTT mobile Work feed/detail, and
//! external-blocker refresh hook (Decision #1010, Track 2 PR 2.1).

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::{json, Value};
use sikemux_board::server::board::barriers::{
    self as board_barriers, AddWaitBarrierInput, WaitParticipantInput,
};
use sikemux_board::server::board::work::{self as board_work, WorkBatonSignal, WorkFoldContext};
use sikemux_calls::board::BoardParams;
use sikemux_calls::work::{
    DeviceHostSummary, WorkActivityRow, WorkCheckExternalParams, WorkCheckExternalResult,
    WorkDeliverableView, WorkDetailParams, WorkDetailResult, WorkFeedCounts, WorkFeedEntry,
    WorkFeedParams, WorkFeedResult, WorkFeedScope, WorkPromoteRunParams, WorkPromoteRunResult,
    WorkRunNowParams, WorkRunNowResult, WorkRunsParams, WorkRunsResult, WorkSetLifecycleParams,
    WorkSetLifecycleResult, WorkSetPausedParams, WorkSetPausedResult,
};
use sikemux_process::clock::epoch_ms;
use sikemux_view::calls::{CallState, PersonCall};
use sikemux_view::work::{
    BatonHop, RunOutcome, WaitBarrierKind, WaitDelegationRecord, WaitParticipantStatus,
    WorkExecutionHost, WorkState, WorkStreamItem, WorkStreamView, WorkWaitBarrier,
};

use crate::cli::protocol::HarnessRequest;

use super::board;
use super::board_state::BoardParts;
use super::connection::blocking;
use super::parts::Parts;
use super::remote_state::RemoteParts;
use super::workspace_state::WorkspaceParts;
use super::Core;

pub(crate) async fn read(core: &Arc<Core>, params: BoardParams) -> Result<WorkStreamView, String> {
    let read = core.clone();
    blocking(move || {
        let folder = board::project_at(&read, &params.project)?;
        Ok(of_folder(&read, &folder))
    })
    .await
    .map_err(|error| error.to_string())
}

/// Cross-project Living Work feed for mobile & desktop in a single round-trip.
pub(crate) async fn feed(
    core: &Arc<Core>,
    params: WorkFeedParams,
) -> Result<WorkFeedResult, String> {
    let read = core.clone();
    blocking(move || Ok(feed_sync(&read, params)))
        .await
        .map_err(|error| error.to_string())
}

/// Full One-Column Living Work hydration for a single Work item in one round-trip.
pub(crate) async fn detail(
    core: &Arc<Core>,
    params: WorkDetailParams,
) -> Result<WorkDetailResult, String> {
    let read = core.clone();
    blocking(move || detail_sync(&read, params).map_err(Into::into))
        .await
        .map_err(|error| error.to_string())
}

fn host_summary(core: &Core) -> DeviceHostSummary {
    let host_id = core
        .servers()
        .any_host_key()
        .map(|key| key.public().to_string())
        .unwrap_or_else(|| super::hosts::machine::LOCAL_KEY.to_owned());
    let host_name = super::host::shown_name(core);
    let kind = super::host::kind();
    let frozen = super::swarm_safety::summary(core).frozen;
    DeviceHostSummary {
        host_id,
        host_name,
        kind,
        shed: None,
        frozen,
    }
}

fn execution_host_from_summary(host: &DeviceHostSummary) -> WorkExecutionHost {
    WorkExecutionHost {
        host_id: host.host_id.clone(),
        host_name: host.host_name.clone(),
        is_shed: host.shed.is_some(),
        org_name: host.shed.as_ref().map(|shed| shed.org_name.clone()),
    }
}

fn open_calls_by_id(core: &Core) -> HashMap<String, PersonCall> {
    super::person_calls::shown(core)
        .into_iter()
        .filter(|call| call.state == CallState::Open)
        .map(|call| (call.id.clone(), call))
        .collect()
}

pub(crate) fn feed_sync(core: &Core, params: WorkFeedParams) -> WorkFeedResult {
    let now_ms = epoch_ms();
    let host = host_summary(core);
    let exec_host = execution_host_from_summary(&host);
    let workspace = core.workspaces().view();
    let spaces: HashMap<String, String> = workspace
        .spaces
        .into_iter()
        .map(|space| (space.id, space.name))
        .collect();
    let open_calls = open_calls_by_id(core);

    let scope = params.scope.unwrap_or(WorkFeedScope::All);
    let limit = params.limit.unwrap_or(100).clamp(1, 500) as usize;

    let mut counts = WorkFeedCounts::default();
    let mut entries = Vec::new();

    for project in workspace.projects {
        let folder = project.path.to_string_lossy().into_owned();
        let space_name = project
            .space
            .as_deref()
            .and_then(|id| spaces.get(id).cloned());
        let stream = of_folder_at(core, &folder, now_ms);

        for mut item in stream.items {
            if item.execution_host.is_none() {
                item.execution_host = Some(exec_host.clone());
            }

            counts.total = counts.total.saturating_add(1);
            if item.lifecycle.is_standing() {
                counts.standing = counts.standing.saturating_add(1);
            }
            match item.state {
                WorkState::NeedsYou => counts.needs_you = counts.needs_you.saturating_add(1),
                WorkState::Running => counts.running = counts.running.saturating_add(1),
                WorkState::BlockedExternal => {
                    counts.blocked_external = counts.blocked_external.saturating_add(1)
                }
                WorkState::WithOthers => counts.with_others = counts.with_others.saturating_add(1),
                WorkState::Watching => counts.watching = counts.watching.saturating_add(1),
                WorkState::Paused => counts.paused = counts.paused.saturating_add(1),
                WorkState::Done => {
                    if item.done_today {
                        counts.done_today = counts.done_today.saturating_add(1);
                    }
                }
            }

            if !params.include_done && item.state.is_done() {
                continue;
            }
            let matches_scope = match scope {
                WorkFeedScope::All | WorkFeedScope::Unknown => true,
                WorkFeedScope::NeedsYou => item.state == WorkState::NeedsYou,
                WorkFeedScope::Standing => item.lifecycle.is_standing(),
                WorkFeedScope::Active => item.state.is_active(),
            };
            if !matches_scope {
                continue;
            }

            let pending_ask = item
                .ask_id
                .as_deref()
                .and_then(|id| open_calls.get(id).cloned());
            let state_label = item.state.clean_label().to_owned();

            entries.push(WorkFeedEntry {
                project: folder.clone(),
                project_id: project.id.clone(),
                project_name: project.name.clone(),
                project_identity: project.identity.clone(),
                space_name: space_name.clone(),
                state_label,
                item,
                pending_ask,
                execution_lease: project.execution_lease.clone(),
            });
        }
    }

    sikemux_base::sort::by(&mut entries, |left, right| {
        left.item
            .state
            .sort_rank()
            .cmp(&right.item.state.sort_rank())
            .then_with(|| Reverse(left.item.updated_at).cmp(&Reverse(right.item.updated_at)))
            .then_with(|| left.project.cmp(&right.project))
            .then_with(|| left.item.id.cmp(&right.item.id))
    });
    entries.truncate(limit);

    WorkFeedResult {
        items: entries,
        counts,
        host,
        computed_at: now_ms,
    }
}

pub(crate) fn detail_sync(
    core: &Core,
    params: WorkDetailParams,
) -> Result<WorkDetailResult, String> {
    let now_ms = epoch_ms();
    let folder = board::project_at(core, &params.project)?;
    let host = host_summary(core);
    let exec_host = execution_host_from_summary(&host);

    let workspace = core.workspaces().view();
    let project_info = workspace
        .projects
        .iter()
        .find(|project| project.path.to_string_lossy() == folder);
    let project_name = project_info
        .map(|project| project.name.clone())
        .unwrap_or_else(|| {
            std::path::Path::new(&folder)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(&folder)
                .to_owned()
        });
    let project_identity = project_info.and_then(|project| project.identity.clone());
    let space_name = project_info
        .and_then(|project| project.space.as_deref())
        .and_then(|space_id| {
            workspace
                .spaces
                .iter()
                .find(|space| space.id == space_id)
                .map(|space| space.name.clone())
        });
    let execution_lease = project_info.and_then(|project| project.execution_lease.clone());

    let stream = of_folder_at(core, &folder, now_ms);
    let work_key = format!("task:{}", params.work_id);
    let mut item = stream
        .items
        .into_iter()
        .find(|entry| entry.id == work_key || entry.task_id == Some(params.work_id))
        .ok_or_else(|| {
            format!(
                "Work #{} was not found in {}",
                params.work_id, params.project
            )
        })?;

    if item.execution_host.is_none() {
        item.execution_host = Some(exec_host);
    }

    let open_calls = open_calls_by_id(core);
    let pending_ask = item
        .ask_id
        .as_deref()
        .and_then(|id| open_calls.get(id).cloned());

    let run_limit = params.run_limit.unwrap_or(20).clamp(1, 200) as usize;
    let (runs, runs_next_before) =
        match board::standing_trigger_target(core, &folder, params.work_id) {
            Ok(target) => {
                core.boards()
                    .runs
                    .list(&target.key, params.work_id, None, None, run_limit)
            }
            Err(_) => (Vec::new(), None),
        };
    let runs_has_more = runs_next_before.is_some();

    let graduation_candidates = super::person_calls::graduation_candidates(core, &folder)
        .into_iter()
        .filter(|cand| {
            !item.rules.iter().any(|rule| {
                rule.text
                    .trim()
                    .eq_ignore_ascii_case(cand.proposed_rule.trim())
            })
        })
        .collect();

    let deliverables = resolve_deliverables(core, &item, pending_ask.as_ref(), &runs, &open_calls);
    let activity = fold_activity(&item.baton_history);

    let card = (board::project_view(core, &folder).cards.into_iter())
        .find(|card| card.id == params.work_id);
    // The stream carries the request cut short; this is where all of it is read.
    let request = (card.as_ref()).map(|card| card.details.trim().to_owned());
    item.details = request.filter(|words| !words.is_empty()).or(item.details);
    let board_owner = card.and_then(|card| card.owner);
    let mut related_agents: Vec<String> = Vec::new();
    if let Some(id) = board_owner.as_ref() {
        related_agents.push(id.clone());
    }
    if let Some(id) = pending_ask
        .as_ref()
        .map(|call| call.asker.agent_id.clone())
        .filter(|id| !id.is_empty())
    {
        related_agents.push(id);
    }
    if let Some(id) = item
        .standing
        .as_ref()
        .and_then(|standing| standing.standing_seat.clone())
    {
        related_agents.push(id);
    }
    for run in &runs {
        if let Some(id) = run.agent_id.as_ref() {
            related_agents.push(id.clone());
        }
    }
    let steer_agent_id = pending_ask
        .as_ref()
        .map(|call| call.asker.agent_id.clone())
        .filter(|id| !id.is_empty())
        .or_else(|| {
            item.standing
                .as_ref()
                .and_then(|standing| standing.standing_seat.clone())
        })
        .or_else(|| runs.first().and_then(|run| run.agent_id.clone()))
        .or(board_owner)
        .or_else(|| project_info.and_then(|project| project.chief.clone()));
    if let Some(id) = steer_agent_id.as_ref() {
        related_agents.push(id.clone());
    }
    core.work_graph()
        .note_work_viewed(params.work_id, related_agents);

    let triggers = item.triggers.clone();
    let playbook = item.rules.clone();
    let state_label = item.state.clean_label().to_owned();

    Ok(WorkDetailResult {
        project: folder,
        project_name,
        project_identity,
        space_name,
        state_label,
        item,
        pending_ask,
        runs,
        runs_has_more,
        runs_next_before,
        triggers,
        playbook,
        graduation_candidates,
        deliverables,
        activity,
        steer_agent_id,
        execution_lease,
        host,
    })
}

fn resolve_deliverables(
    core: &Core,
    item: &WorkStreamItem,
    pending_ask: Option<&PersonCall>,
    runs: &[sikemux_view::work::WorkRun],
    open_calls: &HashMap<String, PersonCall>,
) -> Vec<WorkDeliverableView> {
    let mut call_titles: HashMap<&str, &str> = HashMap::new();
    let mut ordered_ids: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for id in &item.artifact_ids {
        if !id.trim().is_empty() && seen.insert(id.clone()) {
            ordered_ids.push(id.clone());
        }
    }
    if let Some(call) = pending_ask {
        for page in call.page.iter().chain(call.more_pages.iter()) {
            call_titles.insert(page.id.as_str(), page.title.as_str());
            if !page.id.trim().is_empty() && seen.insert(page.id.clone()) {
                ordered_ids.push(page.id.clone());
            }
        }
    }
    for run in runs {
        for id in &run.artifact_ids {
            if !id.trim().is_empty() && seen.insert(id.clone()) {
                ordered_ids.push(id.clone());
            }
        }
    }

    if ordered_ids.is_empty() {
        return Vec::new();
    }

    let open_call_ids: HashSet<String> = open_calls.keys().cloned().collect();
    let page_index = &core.harness().page_index;

    ordered_ids
        .into_iter()
        .map(|id| {
            if let Ok(Some(listed)) = page_index.get(&id, &open_call_ids) {
                WorkDeliverableView {
                    id,
                    title: listed.title,
                    asset_kind: (!listed.kind.is_empty()).then_some(listed.kind),
                    shown_at: Some(listed.shown_at),
                }
            } else {
                let title = call_titles
                    .get(id.as_str())
                    .copied()
                    .unwrap_or(&id)
                    .to_owned();
                WorkDeliverableView {
                    id,
                    title,
                    asset_kind: None,
                    shown_at: None,
                }
            }
        })
        .collect()
}

fn fold_activity(hops: &[BatonHop]) -> Vec<WorkActivityRow> {
    let mut rows = Vec::with_capacity(hops.len());
    let mut held_since = hops.first().map_or(0, |hop| hop.at);
    let mut before: Option<&BatonHop> = None;

    for hop in hops {
        let is_handoff = before.is_some_and(|prev| {
            prev.actor != hop.actor
                || prev.agent != hop.agent
                || matches!(
                    (hop.from_group.as_deref(), hop.to_group.as_deref()),
                    (Some(from), Some(to)) if from != to
                )
        });
        let (from_actor, held_ms) = if let (true, Some(prev)) = (is_handoff, before) {
            let start = held_since;
            held_since = hop.at;
            (Some(prev.actor.clone()), Some(hop.at.saturating_sub(start)))
        } else {
            (None, None)
        };
        rows.push(WorkActivityRow {
            actor: hop.actor.clone(),
            agent: hop.agent,
            at: hop.at,
            summary: hop.summary.clone(),
            from_actor,
            held_ms,
            from_group: hop.from_group.clone(),
            to_group: hop.to_group.clone(),
        });
        before = Some(hop);
    }

    rows.reverse();
    rows
}

pub(crate) fn build_context(
    core: &Core,
    folder: &str,
    now_ms: u64,
    calls: Vec<PersonCall>,
    teammate_tasks: Vec<sikemux_view::task_list::TeammateTask>,
) -> WorkFoldContext {
    WorkFoldContext {
        now_ms,
        calls,
        teammate_tasks,
        batons: baton_signals(core, folder),
        external_triggers: super::triggers::external_waits(core, folder),
    }
}

pub(crate) fn of_folder(core: &Core, folder: &str) -> WorkStreamView {
    of_folder_at(core, folder, epoch_ms())
}

pub(crate) fn of_folder_at(core: &Core, folder: &str, now_ms: u64) -> WorkStreamView {
    let calls = super::person_calls::shown(core)
        .into_iter()
        .filter(|call| call.state == CallState::Open && call.project == folder)
        .collect();

    let teammate_tasks = super::peer::tasks(core, folder);
    let context = build_context(core, folder, now_ms, calls, teammate_tasks);

    let mut view = board_work::work_stream(core, folder, context);
    let ledger_items = super::work_ledger::projected_items(core, folder, now_ms);
    if !ledger_items.is_empty() {
        view.items.extend(ledger_items);
        sikemux_base::sort::by(&mut view.items, |left, right| {
            left.state
                .sort_rank()
                .cmp(&right.state.sort_rank())
                .then_with(|| Reverse(left.updated_at).cmp(&Reverse(right.updated_at)))
                .then_with(|| left.id.cmp(&right.id))
        });
    }
    view
}

/// Handles "Check now" for a `BlockedExternal` work item by firing any linked external
/// trigger immediately and stamping the card's `last_checked_at` timestamp.
pub(crate) async fn check_external(
    core: &Arc<Core>,
    params: WorkCheckExternalParams,
) -> Result<WorkCheckExternalResult, String> {
    let folder = board::project_at(core, &params.project)?;
    let before = of_folder(core, &folder);
    let Some(item) = before.find(&params.work_id).cloned() else {
        return Ok(WorkCheckExternalResult {
            checked: false,
            triggered: false,
            message: format!("Work item {} was not found", params.work_id),
            work: None,
        });
    };

    let Some(blocker) = item.external_blocker.as_ref() else {
        return Ok(WorkCheckExternalResult {
            checked: false,
            triggered: false,
            message: "Work item has no active external blocker".to_owned(),
            work: Some(item),
        });
    };

    if !blocker.can_check_now {
        return Ok(WorkCheckExternalResult {
            checked: false,
            triggered: false,
            message: format!("{} cannot be polled on demand", blocker.label),
            work: Some(item),
        });
    }

    let triggered = match blocker.trigger_id {
        Some(trigger_id) => super::triggers::check_now(core, trigger_id).await,
        None => false,
    };

    let now = epoch_ms();
    if let Some(card_id) = item.task_id {
        let _ = board_work::mark_external_checked(core, &folder, card_id, now)?;
    }

    let updated = of_folder(core, &folder).find(&params.work_id).cloned();
    let message = if triggered {
        format!("Checked {} now", blocker.label)
    } else {
        format!("Refreshed {}", blocker.label)
    };

    Ok(WorkCheckExternalResult {
        checked: true,
        triggered,
        message,
        work: updated,
    })
}

/// Paginated sidecar run history for a Standing Work card.
pub(crate) async fn runs(
    core: &Arc<Core>,
    params: WorkRunsParams,
) -> Result<WorkRunsResult, String> {
    let read = core.clone();
    blocking(move || {
        let folder = board::project_at(&read, &params.project)?;
        let target = board::standing_trigger_target(&read, &folder, params.work_id)?;
        let limit = params.limit.unwrap_or(20).clamp(1, 200);
        let (runs, next_before) = read.boards().runs.list(
            &target.key,
            params.work_id,
            params.filter,
            params.before.as_deref(),
            limit,
        );
        let has_more = next_before.is_some();
        Ok(WorkRunsResult {
            runs,
            has_more,
            next_before,
        })
    })
    .await
    .map_err(|error| error.to_string())
}

/// Pauses or resumes a Standing Work card without deleting its triggers or rules.
pub(crate) async fn set_paused(
    core: &Arc<Core>,
    params: WorkSetPausedParams,
) -> Result<WorkSetPausedResult, String> {
    let read = core.clone();
    blocking(move || {
        let folder = board::project_at(&read, &params.project)?;
        let _ = board::set_paused(
            &read,
            &folder,
            &board::By::Person,
            params.work_id,
            params.paused,
            params.reason,
        )?;
        let board_view = board::project_view(&read, &folder);
        let work_key = format!("task:{}", params.work_id);
        let work = of_folder(&read, &folder).find(&work_key).cloned();
        let message = if params.paused {
            format!("Paused standing work #{}", params.work_id)
        } else {
            format!("Resumed standing work #{}", params.work_id)
        };
        Ok(WorkSetPausedResult {
            board: board_view,
            work,
            message,
        })
    })
    .await
    .map_err(|error| error.to_string())
}

/// Triggers an immediate manual run on a Standing Work card.
pub(crate) async fn run_now(
    core: &Arc<Core>,
    params: WorkRunNowParams,
) -> Result<WorkRunNowResult, String> {
    let target = {
        let read = core.clone();
        let project = params.project.clone();
        let work_id = params.work_id;
        blocking(move || {
            let folder = board::project_at(&read, &project)?;
            let target = board::standing_trigger_target(&read, &folder, work_id)?;
            if !target.is_standing {
                return Err(format!(
                    "Work #{work_id} is finite work; switch it to standing work first"
                )
                .into());
            }
            Ok(target)
        })
        .await
        .map_err(|error| error.to_string())?
    };

    let prompt = params
        .prompt
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            if target.details.trim().is_empty() {
                format!("Run standing work #{}: {}", target.work_id, target.title)
            } else {
                format!(
                    "Run standing work #{}: {}\n\n{}",
                    target.work_id, target.title, target.details
                )
            }
        });

    let now = epoch_ms();
    let run = core.boards().runs.start_run(
        &target.key,
        &target.project,
        target.work_id,
        None,
        Some("Manual run".to_owned()),
        None,
        now,
    );

    if let Err(error) = board::hand_off::take_up_standing(
        core.clone(),
        target.project.clone(),
        target.key.clone(),
        target.work_id,
        run.run_id.clone(),
        prompt,
        target.standing_seat,
        |_, _| {},
    )
    .await
    {
        let _ = core.boards().runs.finish_run(
            &target.key,
            target.work_id,
            &run.run_id,
            RunOutcome::Failed,
            format!("Failed to start run: {error}"),
            None,
            None,
            epoch_ms(),
        );
        return Err(error);
    }

    let updated = core
        .boards()
        .runs
        .get(&target.key, target.work_id, &run.run_id)
        .unwrap_or(run);
    let work_key = format!("task:{}", target.work_id);
    let work = of_folder(core, &target.project).find(&work_key).cloned();
    Ok(WorkRunNowResult { run: updated, work })
}

/// Promotes a Standing Work run into a Finite child Work inheriting the parent's playbook rules.
pub(crate) async fn promote_run(
    core: &Arc<Core>,
    params: WorkPromoteRunParams,
) -> Result<WorkPromoteRunResult, String> {
    let read = core.clone();
    blocking(move || {
        let folder = board::project_at(&read, &params.project)?;
        let (child, run) = board::promote_run(
            &read,
            &folder,
            &board::By::Person,
            params.work_id,
            &params.run_id,
            params.title,
            params.details,
        )?;
        let board_view = board::project_view(&read, &folder);
        Ok(WorkPromoteRunResult {
            child_work_id: child.id,
            board: board_view,
            run,
        })
    })
    .await
    .map_err(|error| error.to_string())
}

/// Transitions any Work card between `Finite` and `Standing`.
pub(crate) async fn set_lifecycle(
    core: &Arc<Core>,
    params: WorkSetLifecycleParams,
) -> Result<WorkSetLifecycleResult, String> {
    let read = core.clone();
    blocking(move || {
        let folder = board::project_at(&read, &params.project)?;
        let (_, paused_triggers) = board::set_lifecycle(
            &read,
            &folder,
            &board::By::Person,
            params.work_id,
            params.lifecycle,
            params.reason,
        )?;
        let board_view = board::project_view(&read, &folder);
        let work_key = format!("task:{}", params.work_id);
        let work = of_folder(&read, &folder).find(&work_key).cloned();
        let message = match params.lifecycle {
            sikemux_view::work::WorkLifecycle::Standing => {
                format!("Switched work #{} to standing work", params.work_id)
            }
            sikemux_view::work::WorkLifecycle::Finite => {
                if paused_triggers > 0 {
                    format!(
                        "Switched work #{} to finite work (paused {paused_triggers} trigger{})",
                        params.work_id,
                        if paused_triggers == 1 { "" } else { "s" }
                    )
                } else {
                    format!("Switched work #{} to finite work", params.work_id)
                }
            }
        };
        Ok(WorkSetLifecycleResult {
            board: board_view,
            work,
            paused_triggers,
            message,
        })
    })
    .await
    .map_err(|error| error.to_string())
}

fn baton_signals(core: &Core, folder: &str) -> Vec<WorkBatonSignal> {
    let mut signals: Vec<WorkBatonSignal> = Vec::new();
    for baton in core.batons().for_project(folder) {
        let actor = baton
            .from_teammate
            .as_ref()
            .map(|person| person.name.clone())
            .or_else(|| baton.source_agent_name.clone())
            .unwrap_or_else(|| "Handoff".to_owned());
        let summary = if !baton.summary.trim().is_empty() {
            baton.summary.clone()
        } else {
            format!("Handed off {}", baton.title)
        };
        signals.push(WorkBatonSignal {
            at: baton.created_at,
            actor,
            summary,
            from_group: None,
            to_group: None,
            task_id: None,
            agent_id: baton.source_agent_id.clone(),
        });
        if let (Some(resumed_agent_id), Some(resumed_at)) =
            (baton.resumed_agent_id.as_ref(), baton.resumed_at)
        {
            let resumed_actor = core
                .names()
                .name(resumed_agent_id)
                .unwrap_or_else(|| "Agents".to_owned());
            signals.push(WorkBatonSignal {
                at: resumed_at,
                actor: resumed_actor,
                summary: "Resumed from baton".to_owned(),
                from_group: None,
                to_group: None,
                task_id: None,
                agent_id: Some(resumed_agent_id.clone()),
            });
        }
    }
    signals
}

fn stakeholder_label_for(core: &Core, folder: &str, participant_ref: &str) -> Option<String> {
    let (org_id, scopes) = super::org_ops::scopes_for_folder(core, folder);
    core.org_ops()
        .stakeholders()
        .display_label_for_ref(org_id.as_deref(), &scopes, participant_ref)
}

fn chaser_agent_for_project(core: &Core, folder: &str, preferred: Option<&str>) -> Option<String> {
    if let Some(id) = preferred.filter(|s| !s.is_empty()) {
        return Some(id.to_owned());
    }
    core.workspaces()
        .projects()
        .into_iter()
        .find(|p| p.path == std::path::Path::new(folder))
        .and_then(|p| p.chief)
}

fn arm_chaser_triggers_for_barrier(
    core: &Core,
    folder: &str,
    work_id: u64,
    barrier: &mut WorkWaitBarrier,
    preferred_agent: Option<&str>,
) {
    let Some(agent_id) = chaser_agent_for_project(core, folder, preferred_agent) else {
        return;
    };
    if let Some(chaser) = barrier.chaser.as_mut() {
        if chaser.trigger_id.is_none() && !chaser.is_exhausted() {
            let remaining = chaser
                .max_reminders
                .saturating_sub(chaser.reminders_sent)
                .max(1);
            let title = format!("Chase #{work_id}: {}", barrier.label);
            let prompt = format!(
                "Wait barrier `{}` ({}) on work_{work_id} is due for a reminder check. Call `{}` with work_id `work_{work_id}`, barrierId `{}` before sending any follow-up.",
                barrier.id,
                barrier.label,
                sikemux_base::cli::tool_hints::WAIT_BARRIER_CHASE,
                barrier.id,
            );
            if let Ok(tid) = super::triggers::schedule_wait_chaser(
                core,
                &agent_id,
                folder,
                work_id,
                title,
                prompt,
                chaser.remind_after_secs,
                remaining,
            ) {
                chaser.trigger_id = Some(tid);
                let _ = board_barriers::link_chaser_trigger(
                    core,
                    folder,
                    work_id,
                    &barrier.id,
                    None,
                    tid,
                );
            }
        }
    }
    for participant in &mut barrier.participants {
        if let Some(chaser) = participant.chaser.as_mut() {
            if chaser.trigger_id.is_none()
                && !chaser.is_exhausted()
                && participant.status == WaitParticipantStatus::Pending
            {
                let remaining = chaser
                    .max_reminders
                    .saturating_sub(chaser.reminders_sent)
                    .max(1);
                let title = format!("Chase #{work_id}: {}", participant.display_label);
                let prompt = format!(
                    "Wait participant `{}` ({}) in barrier `{}` on work_{work_id} is due for a reminder check. Call `{}` with work_id `work_{work_id}`, barrierId `{}`, participantRef `{}` before sending any follow-up.",
                    participant.participant_ref,
                    participant.display_label,
                    barrier.id,
                    sikemux_base::cli::tool_hints::WAIT_BARRIER_CHASE,
                    barrier.id,
                    participant.participant_ref,
                );
                if let Ok(tid) = super::triggers::schedule_wait_chaser(
                    core,
                    &agent_id,
                    folder,
                    work_id,
                    title,
                    prompt,
                    chaser.remind_after_secs,
                    remaining,
                ) {
                    chaser.trigger_id = Some(tid);
                    let _ = board_barriers::link_chaser_trigger(
                        core,
                        folder,
                        work_id,
                        &barrier.id,
                        Some(&participant.participant_ref),
                        tid,
                    );
                }
            }
        }
    }
}

pub(crate) struct WorkWaitParticipantParam {
    pub participant_ref: String,
    pub display_label: Option<String>,
    pub external: Option<bool>,
    pub source_hint: Option<String>,
    pub remind_after_secs: Option<u64>,
    pub max_reminders: Option<u32>,
}

pub(crate) struct WorkWaitAddParams {
    pub folder: String,
    pub work_id: u64,
    pub id: Option<String>,
    pub label: String,
    pub kind: WaitBarrierKind,
    pub participants: Vec<WorkWaitParticipantParam>,
    pub remind_after_secs: Option<u64>,
    pub max_reminders: Option<u32>,
    pub chaser_agent_id: Option<String>,
}

pub(crate) struct WorkWaitAddResult {
    pub barrier: WorkWaitBarrier,
}

pub(crate) struct WorkWaitSettleParams {
    pub folder: String,
    pub work_id: u64,
    pub barrier_id: String,
    pub participant_ref: String,
    pub status: WaitParticipantStatus,
    pub note: Option<String>,
    pub actor: Option<String>,
}

pub(crate) struct WorkWaitSettleResult {
    pub barrier: WorkWaitBarrier,
    pub newly_settled: bool,
    pub impossible: bool,
}

pub(crate) struct WorkWaitDelegateParams {
    pub folder: String,
    pub work_id: u64,
    pub barrier_id: String,
    pub from_ref: String,
    pub to_ref: String,
    pub to_label: Option<String>,
    pub to_external: Option<bool>,
    pub delegated_by: Option<String>,
    pub reason: Option<String>,
    pub chaser_agent_id: Option<String>,
}

pub(crate) struct WorkWaitDelegateResult {
    pub barrier: WorkWaitBarrier,
    pub record: WaitDelegationRecord,
}

fn validate_participant_trigger_ownership(
    core: &Core,
    folder: &str,
    participant_ref: &str,
) -> Result<(), String> {
    if let Ok((sikemux_view::work::WaitParticipantKind::Trigger, bare)) =
        sikemux_view::work::WaitParticipantKind::parse_ref(participant_ref)
    {
        let trigger_id: u64 = bare.parse().map_err(|_| {
            format!(
                "Invalid trigger participant `{participant_ref}`; expected `trigger:<numeric-id>`"
            )
        })?;
        super::triggers::validate_barrier_trigger_ref(core, folder, trigger_id)?;
    }
    Ok(())
}

/// Adds a multi-party `WorkWaitBarrier` to a Work card and arms any configured chaser triggers.
pub(crate) async fn wait_add(
    core: &Arc<Core>,
    params: WorkWaitAddParams,
) -> Result<WorkWaitAddResult, String> {
    let core_bg = core.clone();
    blocking(move || {
        for p in &params.participants {
            validate_participant_trigger_ownership(&core_bg, &params.folder, &p.participant_ref)?;
        }
        let participants = params
            .participants
            .into_iter()
            .map(|p| {
                let display_label =
                    p.display_label
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| {
                            stakeholder_label_for(&core_bg, &params.folder, &p.participant_ref)
                        });
                WaitParticipantInput {
                    participant_ref: p.participant_ref,
                    display_label,
                    external: p.external,
                    source_hint: p.source_hint,
                    remind_after_secs: p.remind_after_secs,
                    max_reminders: p.max_reminders,
                }
            })
            .collect();
        let mut barrier = board_barriers::add_wait_barrier(
            &core_bg,
            &params.folder,
            params.work_id,
            AddWaitBarrierInput {
                id: params.id,
                label: params.label,
                kind: params.kind,
                participants,
                remind_after_secs: params.remind_after_secs,
                max_reminders: params.max_reminders,
            },
        )?;
        arm_chaser_triggers_for_barrier(
            &core_bg,
            &params.folder,
            params.work_id,
            &mut barrier,
            params.chaser_agent_id.as_deref(),
        );
        Ok(WorkWaitAddResult { barrier })
    })
    .await
    .map_err(|error| error.to_string())
}

/// Settles, declines, or cancels one participant inside a `WorkWaitBarrier` and cancels obsolete
/// chaser triggers.
pub(crate) async fn wait_settle(
    core: &Arc<Core>,
    params: WorkWaitSettleParams,
) -> Result<WorkWaitSettleResult, String> {
    let core_bg = core.clone();
    blocking(move || {
        let settlement = board_barriers::settle_wait_participant(
            &core_bg,
            &params.folder,
            params.work_id,
            &params.barrier_id,
            &params.participant_ref,
            params.status,
            params.note.as_deref(),
            params.actor.as_deref(),
        )?;
        super::triggers::cancel_ids(&core_bg, &settlement.cancelled_trigger_ids);
        Ok(WorkWaitSettleResult {
            barrier: settlement.barrier,
            newly_settled: settlement.newly_settled,
            impossible: settlement.impossible,
        })
    })
    .await
    .map_err(|error| error.to_string())
}

/// Atomically delegates one pending participant slot in a `WorkWaitBarrier` to another stakeholder.
pub(crate) async fn wait_delegate(
    core: &Arc<Core>,
    params: WorkWaitDelegateParams,
) -> Result<WorkWaitDelegateResult, String> {
    let core_bg = core.clone();
    blocking(move || {
        validate_participant_trigger_ownership(&core_bg, &params.folder, &params.to_ref)?;
        let to_label = params
            .to_label
            .filter(|s| !s.trim().is_empty())
            .or_else(|| stakeholder_label_for(&core_bg, &params.folder, &params.to_ref));
        let delegated_by = params
            .delegated_by
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "You".to_owned());
        let mut result = board_barriers::delegate_wait(
            &core_bg,
            &params.folder,
            params.work_id,
            &params.barrier_id,
            &params.from_ref,
            &params.to_ref,
            to_label,
            params.to_external,
            &delegated_by,
            params.reason.as_deref(),
        )?;
        super::triggers::cancel_ids(&core_bg, &result.cancelled_trigger_ids);
        arm_chaser_triggers_for_barrier(
            &core_bg,
            &params.folder,
            params.work_id,
            &mut result.barrier,
            params.chaser_agent_id.as_deref(),
        );
        Ok(WorkWaitDelegateResult {
            barrier: result.barrier,
            record: result.record,
        })
    })
    .await
    .map_err(|error| error.to_string())
}

fn parse_barrier_kind(params: &Value) -> Result<WaitBarrierKind, String> {
    let mode = params
        .get("mode")
        .or_else(|| params.get("kind"))
        .and_then(Value::as_str)
        .unwrap_or("all_of")
        .trim()
        .to_ascii_lowercase();
    match mode.as_str() {
        "all_of" | "all" => Ok(WaitBarrierKind::AllOf),
        "any_of" | "any" => Ok(WaitBarrierKind::AnyOf),
        "quorum" => {
            let required = params
                .get("required")
                .or_else(|| params.get("quorum"))
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
                .ok_or_else(|| "`required` (>= 1) is required for `quorum` mode.".to_owned())?;
            Ok(WaitBarrierKind::Quorum { required })
        }
        other => Err(format!(
            "Unsupported wait barrier mode `{other}`. Use one of: all_of, any_of, quorum."
        )),
    }
}

fn parse_participant_status(raw: Option<&str>) -> Result<WaitParticipantStatus, String> {
    match raw
        .unwrap_or("settled")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "settled" | "approved" | "done" => Ok(WaitParticipantStatus::Settled),
        "declined" | "rejected" => Ok(WaitParticipantStatus::Declined),
        "cancelled" | "canceled" => Ok(WaitParticipantStatus::Cancelled),
        other => Err(format!(
            "Unsupported participant status `{other}`. Use settled, declined, or cancelled."
        )),
    }
}

/// Harness tool handler for `task.wait`: multi-party `WorkWait` barriers (`AllOf`/`AnyOf`/`Quorum`),
/// atomic `delegate`, settlement, and bounded chaser ticks.
pub(crate) async fn tool_task_wait(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    let agent_id = super::caller::agent_of(request, "wait_barrier")?;
    let folder = super::caller::project_of(core, request);
    let op = request
        .params
        .get("op")
        .and_then(Value::as_str)
        .unwrap_or("list")
        .trim();
    if matches!(op, "add" | "settle" | "delegate" | "chase")
        && core.space().taint().state(&agent_id).read_untrusted
    {
        return Err(format!(
            "Blocked by untrusted-taint guard: this session read untrusted content and cannot run `task.wait.{op}`."
        ));
    }
    let work_id = super::delivery_contract::parse_work_id(&request.params)?
        .and_then(|work| work.board_id().and_then(|id| u64::try_from(id).ok()))
        .or_else(|| {
            request
                .params
                .get("task")
                .or_else(|| request.params.get("workId"))
                .and_then(Value::as_u64)
                .filter(|id| *id >= 1)
        })
        .ok_or_else(|| "`work_id` (e.g. 'work_42') is required.".to_owned())?;

    match op {
        "list" => {
            let barriers = board_barriers::list_wait_barriers(core, &folder, work_id)?;
            Ok(json!({
                "work_id": format!("work_{work_id}"),
                "task": work_id,
                "barriers": barriers,
            }))
        }
        "add" => {
            let label = request
                .params
                .get("label")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    format!(
                        "`label` is required for `{}` op `add`.",
                        sikemux_base::cli::tool_hints::WAIT_BARRIER
                    )
                })?
                .to_owned();
            let kind = parse_barrier_kind(&request.params)?;
            let raw_participants = request
                .params
                .get("participants")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    format!(
                        "`participants` array is required for `{}` op `add`.",
                        sikemux_base::cli::tool_hints::WAIT_BARRIER
                    )
                })?;
            let mut participants = Vec::with_capacity(raw_participants.len());
            for item in raw_participants {
                if let Some(ref_str) = item.as_str() {
                    participants.push(WorkWaitParticipantParam {
                        participant_ref: ref_str.to_owned(),
                        display_label: None,
                        external: None,
                        source_hint: None,
                        remind_after_secs: None,
                        max_reminders: None,
                    });
                } else if let Some(obj) = item.as_object() {
                    let participant_ref = obj
                        .get("participantRef")
                        .or_else(|| obj.get("ref"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            "Each participant object must include `participantRef`.".to_owned()
                        })?
                        .to_owned();
                    let display_label = obj
                        .get("displayLabel")
                        .or_else(|| obj.get("label"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                    participants.push(WorkWaitParticipantParam {
                        participant_ref,
                        display_label,
                        external: obj.get("external").and_then(Value::as_bool),
                        source_hint: obj
                            .get("sourceHint")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        remind_after_secs: obj.get("remindAfterSecs").and_then(Value::as_u64),
                        max_reminders: obj
                            .get("maxReminders")
                            .and_then(Value::as_u64)
                            .and_then(|v| u32::try_from(v).ok()),
                    });
                } else {
                    return Err(
                        "Each entry in `participants` must be an opaque ref string or object."
                            .to_owned(),
                    );
                }
            }
            let added = wait_add(
                core,
                WorkWaitAddParams {
                    folder,
                    work_id,
                    id: request
                        .params
                        .get("barrierId")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    label,
                    kind,
                    participants,
                    remind_after_secs: request
                        .params
                        .get("remindAfterSecs")
                        .and_then(Value::as_u64),
                    max_reminders: request
                        .params
                        .get("maxReminders")
                        .and_then(Value::as_u64)
                        .and_then(|v| u32::try_from(v).ok()),
                    chaser_agent_id: Some(agent_id),
                },
            )
            .await?;
            Ok(json!({
                "task": work_id,
                "barrier": added.barrier,
            }))
        }
        "settle" => {
            let barrier_id = request
                .params
                .get("barrierId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "`barrierId` is required for `settle`.".to_owned())?
                .to_owned();
            let participant_ref = request
                .params
                .get("participantRef")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "`participantRef` is required for `settle`.".to_owned())?
                .to_owned();
            let status =
                parse_participant_status(request.params.get("status").and_then(Value::as_str))?;
            let note = request
                .params
                .get("note")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let actor = request
                .params
                .get("actor")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| core.names().name(&agent_id));
            let settlement = wait_settle(
                core,
                WorkWaitSettleParams {
                    folder,
                    work_id,
                    barrier_id,
                    participant_ref,
                    status,
                    note,
                    actor,
                },
            )
            .await?;
            Ok(json!({
                "task": work_id,
                "barrier": settlement.barrier,
                "newlySettled": settlement.newly_settled,
                "impossible": settlement.impossible,
            }))
        }
        "delegate" => {
            let barrier_id = request
                .params
                .get("barrierId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "`barrierId` is required for `delegate`.".to_owned())?
                .to_owned();
            let from_ref = request
                .params
                .get("fromRef")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "`fromRef` is required for `delegate`.".to_owned())?
                .to_owned();
            let to_ref = request
                .params
                .get("toRef")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "`toRef` is required for `delegate`.".to_owned())?
                .to_owned();
            let to_label = request
                .params
                .get("toLabel")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let to_external = request.params.get("toExternal").and_then(Value::as_bool);
            let delegated_by = request
                .params
                .get("delegatedBy")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| core.names().name(&agent_id))
                .or_else(|| Some("Agents".to_owned()));
            let reason = request
                .params
                .get("reason")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let result = wait_delegate(
                core,
                WorkWaitDelegateParams {
                    folder,
                    work_id,
                    barrier_id,
                    from_ref,
                    to_ref,
                    to_label,
                    to_external,
                    delegated_by,
                    reason,
                    chaser_agent_id: Some(agent_id),
                },
            )
            .await?;
            Ok(json!({
                "task": work_id,
                "barrier": result.barrier,
                "delegation": result.record,
            }))
        }
        "chase" => {
            let barrier_id = request
                .params
                .get("barrierId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "`barrierId` is required for `chase`.".to_owned())?;
            let participant_ref = request
                .params
                .get("participantRef")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let tick = board_barriers::record_chaser_fired(
                core,
                &folder,
                work_id,
                barrier_id,
                participant_ref,
                epoch_ms(),
            )?;
            super::triggers::cancel_ids(core, &tick.cancelled_trigger_ids);
            Ok(json!({
                "task": work_id,
                "barrierId": tick.barrier_id,
                "fired": tick.fired,
                "exhausted": tick.exhausted,
                "remindersSent": tick.reminders_sent,
                "maxReminders": tick.max_reminders,
                "nextRemindAt": tick.next_remind_at,
                "pendingRefs": tick.pending_refs,
                "pendingLabels": tick.pending_labels,
            }))
        }
        other => Err(format!(
            "Unknown `{}` op `{other}`. Use one of: list, add, settle, delegate, chase.",
            sikemux_base::cli::tool_hints::WAIT_BARRIER
        )),
    }
}
