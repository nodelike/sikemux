//! Workstream v2 core projection and external-blocker refresh hook (Decision #1010).

use std::sync::Arc;

use sikemux_board::server::board::work::{self as board_work, WorkBatonSignal, WorkFoldContext};
use sikemux_calls::board::BoardParams;
use sikemux_calls::work::{
    WorkCheckExternalParams, WorkCheckExternalResult, WorkPromoteRunParams, WorkPromoteRunResult,
    WorkRunNowParams, WorkRunNowResult, WorkRunsParams, WorkRunsResult, WorkSetLifecycleParams,
    WorkSetLifecycleResult, WorkSetPausedParams, WorkSetPausedResult,
};
use sikemux_process::clock::epoch_ms;
use sikemux_view::calls::CallState;
use sikemux_view::work::{RunOutcome, WorkStreamView};

use super::board;
use super::board_state::BoardParts;
use super::connection::blocking;
use super::parts::Parts;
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

pub(crate) fn of_folder(core: &Core, folder: &str) -> WorkStreamView {
    of_folder_at(core, folder, epoch_ms())
}

pub(crate) fn of_folder_at(core: &Core, folder: &str, now_ms: u64) -> WorkStreamView {
    let calls = super::person_calls::shown(core)
        .into_iter()
        .filter(|call| call.state == CallState::Open && !call.snoozed() && call.project == folder)
        .collect();

    let teammate_tasks = super::peer::tasks(core, folder);
    let batons = baton_signals(core, folder);
    let external_triggers = super::triggers::external_waits(core, folder);

    board_work::work_stream(
        core,
        folder,
        WorkFoldContext {
            now_ms,
            calls,
            teammate_tasks,
            batons,
            external_triggers,
        },
    )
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
                .unwrap_or_else(|| "Owner".to_owned());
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
