//! Writing tasks and the check into a project's `sikemux.json`, as the person asks.

use super::*;
use crate::server::changed::ChangedCore;
use crate::server::parts::Parts;
pub use sikemux_calls::tasks::{AddParams, RemoveTaskParams, SetCheckParams, TaskAdded};

/// Saves a task the person wrote; answers its id.
pub(crate) async fn add(core: &Arc<Core>, params: AddParams) -> CoreResult<TaskAdded> {
    let core = core.clone();
    blocking(move || {
        let project = PathBuf::from(&params.project);
        let cwd = params
            .cwd
            .as_deref()
            .map(|cwd| cwd.trim().trim_start_matches("./").trim_matches('/'))
            .filter(|cwd| !cwd.is_empty())
            .unwrap_or(".")
            .to_owned();
        let task = AddedTask {
            label: params.label.trim().to_owned(),
            command: params.command.trim().to_owned(),
            cwd,
        };
        let task_id = if params.team {
            detect::save_team(&project, &task)?
        } else {
            detect::save_personal(&project, &task)?
        };
        if let Some(old) = params.replaces.filter(|old| *old != task_id) {
            detect::remove_saved(&project, &old)?;
        }
        core.changed(What::ReadIn(Topic::Tasks, Some(&params.project), None));
        Ok(TaskAdded { task_id })
    })
    .await
}

/// Names the project's check command in its `sikemux.json`.
pub(crate) async fn set_check(core: &Arc<Core>, params: SetCheckParams) -> CoreResult<Value> {
    let core = core.clone();
    blocking(move || {
        let project = PathBuf::from(&params.project);
        detect::save_check(&project, &params.command)?;
        core.harness().changed();
        core.changed(What::ReadIn(Topic::Tasks, Some(&params.project), None));
        Ok(Value::Null)
    })
    .await
}

pub(crate) async fn remove(core: &Arc<Core>, params: RemoveTaskParams) -> CoreResult<Value> {
    let core = core.clone();
    blocking(move || {
        detect::remove_saved(Path::new(&params.project), &params.task_id)?;
        core.changed(What::ReadIn(Topic::Tasks, Some(&params.project), None));
        Ok(Value::Null)
    })
    .await
}
