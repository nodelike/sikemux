//! Workstream v2 core projection and external-blocker refresh hook (Decision #1010).

use std::sync::Arc;

use sikemux_board::server::board::work::{self as board_work, WorkBatonSignal, WorkFoldContext};
use sikemux_calls::board::BoardParams;
use sikemux_calls::work::{WorkCheckExternalParams, WorkCheckExternalResult};
use sikemux_process::clock::epoch_ms;
use sikemux_view::calls::CallState;
use sikemux_view::work::WorkStreamView;

use super::board;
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
