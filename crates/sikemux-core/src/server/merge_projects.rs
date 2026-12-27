//! Folds projects of this host into another one, all of it or nothing, and takes them out again
//! while that can still be undone. No folder moves and nothing on disk is deleted.

mod docs;
mod journal;
mod marks;
mod refusals;
mod steps;
#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::time::{Duration, Instant};

use sikemux_calls::merge_projects::{
    MergePreview, MergeProjectsParams, MergeProjectsResult, MergeSource, UndoProjectMergeParams,
};
use sikemux_process::clock::epoch_ms;
use sikemux_view::changed::Topic;
use sikemux_view::workspace::ProjectInfo;

use crate::server::changed::{ChangedCore, What};
use crate::server::chat_state::ChatParts;
use crate::server::connection::blocking;
use crate::server::parts::{PartCore, Parts};
use crate::server::project_move::ProjectAt;
use crate::server::rename_project::{agent_is_busy, moving_alone};
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{board, chat, chief, memory, Core, CoreError, CoreResult};

use journal::{Journal, Phase};
use marks::Marks;

const UNDO_FOR: Duration = Duration::from_secs(15 * 60);
const CHIEF_STOPS_IN: Duration = Duration::from_secs(20);
const SAVED_IN: Duration = Duration::from_secs(60);
const TRIES: usize = 3;

pub(crate) fn preview(core: &Core, params: &MergeProjectsParams) -> MergePreview {
    let refusal = refusals::refusal(core, params).err();
    let sources: Vec<ProjectInfo> = (params.source_project_ids.iter())
        .filter_map(|id| core.workspaces().project_info(id))
        .collect();
    let seats = core.workspaces().project_info(&params.target_project_id);
    let seats = seats.map(|target| Seats::between(core, &target, &sources));
    let sources = (sources.iter())
        .map(|source| {
            let folder = source.path.to_string_lossy();
            let holds = board::merge::holds(core, &folder);
            let agents: Vec<_> = (core.workspaces().agents().into_iter())
                .filter(|agent| agent.project == source.id)
                .collect();
            MergeSource {
                project_id: source.id.clone(),
                name: source.name.clone(),
                chats: agents.len(),
                tasks: holds.cards,
                notes: memory::merging::notes(core, &folder),
                decisions: holds.decisions,
                triggers: marks::trigger_count(core, source),
                working: (agents.iter())
                    .filter(|agent| agent_is_busy(core, agent))
                    .count(),
                chief_steps_down: seats.as_ref().is_some_and(|seats| {
                    (seats.stand_down.iter()).any(|(_, project)| project.id == source.id)
                }),
                chief_working: working_chief(core, source).is_some(),
            }
        })
        .collect();
    MergePreview { sources, refusal }
}

/// Who sits as the chief once projects are merged.
struct Seats {
    sitting: Option<String>,
    /// The chief that takes the empty seat, with which one of its project it is.
    takes: Option<(String, u32)>,
    /// The chiefs that become normal chats, with the project each led.
    stand_down: Vec<(String, ProjectInfo)>,
}

impl Seats {
    fn between(core: &Core, target: &ProjectInfo, sources: &[ProjectInfo]) -> Self {
        let own = seated(core, target);
        let takes = (own.is_none())
            .then(|| {
                (sources.iter())
                    .filter_map(|source| Some((seated(core, source)?, source.chief_count)))
                    .max_by_key(|(chief, _)| chief::person_wrote_at(core, chief))
            })
            .flatten();
        let sitting = own.or_else(|| takes.as_ref().map(|(chief, _)| chief.clone()));
        let stand_down = (sources.iter())
            .filter_map(|source| Some((source.chief.clone()?, source.clone())))
            .filter(|(chief, _)| {
                sitting.as_ref() != Some(chief)
                    && (core.workspaces().agent(chief).is_some()
                        || core.workspaces().closed_agent(chief).is_some())
            })
            .collect();
        Self {
            sitting,
            takes,
            stand_down,
        }
    }
}

fn seated(core: &Core, project: &ProjectInfo) -> Option<String> {
    let chief = project.chief.clone()?;
    core.workspaces().agent(&chief).map(|_| chief)
}

fn working_chief(core: &Core, project: &ProjectInfo) -> Option<String> {
    let chief = seated(core, project)?;
    let agent = core.workspaces().agent(&chief)?;
    let waits = (core.chats().get(&chief)).is_some_and(|chat| chat.message_waiting());
    (waits || agent_is_busy(core, &agent)).then_some(chief)
}

fn project_at(project: &ProjectInfo) -> ProjectAt {
    let folder = project.path.to_string_lossy().into_owned();
    ProjectAt {
        id: project.id.clone(),
        name: project.name.clone(),
        key: project.identity.clone().unwrap_or_else(|| folder.clone()),
        folder,
    }
}

/// Runs to its end even when the client that asked goes away.
async fn to_the_end<T: Send + 'static>(
    work: impl std::future::Future<Output = CoreResult<T>> + Send + 'static,
) -> CoreResult<T> {
    tokio::spawn(work)
        .await
        .map_err(|error| CoreError::from(format!("the merge stopped: {error}")))?
}

pub(crate) async fn merge(
    core: &Arc<Core>,
    params: MergeProjectsParams,
) -> CoreResult<MergeProjectsResult> {
    let core = core.clone();
    to_the_end(async move {
        let journal = moving_alone(&core, async {
            let checked = core.clone();
            let asked = params.clone();
            let (_, sources) =
                blocking(move || refusals::refusal(&checked, &asked).map_err(CoreError::from))
                    .await?;
            stop_chiefs(&core, &sources, params.stop_chief).await?;
            let merging = core.clone();
            blocking(move || merge_now(&merging, &params)).await
        })
        .await;
        refresh(&core);
        let journal = journal?;
        steps::tell_merged(&core, &journal);
        expire_later(&core, &journal);
        let project = (core.workspaces().project_info(journal.target()))
            .ok_or("the project closed as the merge ended")?;
        Ok(MergeProjectsResult {
            merged: journal.source_names(),
            merge_id: journal.id,
            undo_until: journal.undo_until,
            project,
        })
    })
    .await
}

async fn stop_chiefs(core: &Core, sources: &[ProjectInfo], stop: bool) -> CoreResult<()> {
    let mut stopping = Vec::new();
    for source in sources {
        let Some(chief) = working_chief(core, source) else {
            continue;
        };
        if !stop {
            return Err(format!("{}'s @Chief is mid-turn", source.name).into());
        }
        let chat = (core.chats().get(&chief)).ok_or_else(|| refusals::works_in_terminal(source))?;
        chat::stop_turn(&chat)?;
        stopping.push(source);
    }
    let deadline = Instant::now() + CHIEF_STOPS_IN;
    for source in stopping {
        while working_chief(core, source).is_some() {
            if Instant::now() >= deadline {
                return Err(format!("{}'s @Chief did not stop in time", source.name).into());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    Ok(())
}

fn merge_now(core: &Core, params: &MergeProjectsParams) -> CoreResult<Journal> {
    let mut tries = 0;
    let mut journal = loop {
        tries += 1;
        let (target, sources) = refusals::refusal(core, params)?;
        let journal = steps::prepare(core, &target, &sources)?;
        journal.write(core)?;
        // Another change can land between reading the projects and folding them.
        match core
            .workspaces()
            .merge_projects(&journal.before, &journal.added)
        {
            Ok(()) => break journal,
            Err(error) => {
                journal.delete(core)?;
                if tries == TRIES {
                    return Err(error);
                }
            }
        }
    };
    let merged = steps::forward(core, &mut journal).and_then(|()| finish(core, &mut journal));
    let Err(error) = merged else {
        return Ok(journal);
    };
    if let Err(stuck) = put_back(core, &mut journal) {
        eprintln!("sikemux core: a failed merge could not be put back: {stuck}");
        return Err(format!(
            "{error}. Putting it back failed too ({stuck}); Sikemux does that when it next starts"
        )
        .into());
    }
    Err(error)
}

fn finish(core: &Core, journal: &mut Journal) -> CoreResult<()> {
    let target = (core.workspaces().project_info(journal.target()))
        .ok_or("the project closed during the merge")?;
    journal.marks = Marks::of(core, &target)?;
    save_all(core)?;
    journal.merged_at = epoch_ms();
    journal.undo_until = journal.merged_at + UNDO_FOR.as_millis() as u64;
    journal.phase = Phase::Done;
    journal.write(core)
}

fn save_all(core: &Core) -> CoreResult<()> {
    match core.flush_parts_until(Instant::now() + SAVED_IN) {
        0 => Ok(()),
        _ => Err("this host took too long to save".into()),
    }
}

fn put_back(core: &Core, journal: &mut Journal) -> CoreResult<()> {
    journal.phase = Phase::Undoing;
    journal.write(core)?;
    steps::back(core, journal)?;
    save_all(core)?;
    forget(core, journal);
    steps::keep_older_undoable(core, journal, journal::all(core))?;
    journal.delete(core)
}

pub(crate) async fn undo(core: &Arc<Core>, params: UndoProjectMergeParams) -> CoreResult<()> {
    let core = core.clone();
    to_the_end(async move {
        let undoing = core.clone();
        let undone = blocking(move || {
            let core = &undoing;
            let journals = journal::all(core);
            let mut journal = (journals.iter())
                .find(|journal| journal.id == params.merge_id)
                .cloned()
                .ok_or("this merge can no longer be undone")?;
            if journal.phase == Phase::Done {
                refusals::undo_refusal(core, &journal, &journals)?;
            }
            put_back(core, &mut journal)?;
            CoreResult::Ok(journal)
        });
        let journal = moving_alone(&core, undone).await;
        refresh(&core);
        let journal = journal?;
        steps::tell_undone(&core, &journal);
        Ok(())
    })
    .await
}

/// Puts back the merges the last run of the core left half done.
pub(crate) fn recover(core: &Core) {
    for mut journal in journal::all(core) {
        if journal.phase == Phase::Done {
            continue;
        }
        if let Err(error) = put_back(core, &mut journal) {
            eprintln!(
                "sikemux core: the merge into {} could not be put back: {error}",
                journal.before.target.name
            );
        }
    }
}

/// Lets go of what each merge keeps for its undo as its time runs out.
pub(crate) fn watch_expiry(core: &Arc<Core>) {
    for journal in journal::all(core) {
        if journal.phase == Phase::Done {
            expire_later(core, &journal);
        }
    }
}

fn expire_later(core: &Arc<Core>, journal: &Journal) {
    let left = Duration::from_millis(journal.undo_until.saturating_sub(epoch_ms()));
    let core = Arc::downgrade(core);
    let id = journal.id.clone();
    tokio::spawn(async move {
        tokio::time::sleep(left).await;
        let Some(core) = core.upgrade() else {
            return;
        };
        let _still = core.workspaces().moves.read().await;
        let core = core.clone();
        let _ = blocking(move || {
            let found = journal::all(&core).into_iter().find(|kept| kept.id == id);
            if let Some(journal) = found.filter(|kept| kept.phase == Phase::Done) {
                forget(&core, &journal);
                journal.delete(&core)?;
            }
            Ok(())
        })
        .await;
    });
}

fn forget(core: &Core, journal: &Journal) {
    for source in &journal.sources {
        let folder = &source.moving.from.folder;
        core.harness().page_index.forget_merge(folder);
        core.activity_log().forget_merge(folder);
    }
}

fn refresh(core: &Core) {
    super::org_catalog::sync::wake_local_reconcile(core);
    core.hosts().copies.wake.now();
    for topic in [
        Topic::Boards,
        Topic::Memory,
        Topic::Tasks,
        Topic::Pages,
        Topic::Activity,
        Topic::Git,
    ] {
        core.changed(What::Read(topic));
    }
    core.changed(What::Agents);
    core.changed(What::ViewNow);
}
