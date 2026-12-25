use std::collections::HashSet;

use sikemux_calls::merge_projects::MergeProjectsParams;
use sikemux_process::clock::epoch_ms;
use sikemux_view::org_catalog::OrgSyncState;
use sikemux_view::workspace::ProjectInfo;

use crate::server::chat_state::ChatParts;
use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{board, memory, shares, Core, CoreResult};

use super::journal::{Journal, Phase};
use super::marks::Marks;
use super::{project_at, working_chief};

/// The project to merge into and those that go into it, or why they can't, said for the person.
pub(super) fn refusal(
    core: &Core,
    params: &MergeProjectsParams,
) -> Result<(ProjectInfo, Vec<ProjectInfo>), String> {
    if core.config().data_dir.is_none() {
        return Err("This host keeps nothing on disk, so it can't merge projects.".to_owned());
    }
    let gone = || "One of these projects is no longer on this host.".to_owned();
    let target = (core.workspaces().project_info(&params.target_project_id)).ok_or_else(gone)?;
    if params.source_project_ids.is_empty() {
        return Err(format!("Pick a project to merge into {}.", target.name));
    }
    let mut seen = HashSet::new();
    let mut sources = Vec::new();
    for id in &params.source_project_ids {
        let source = core.workspaces().project_info(id).ok_or_else(gone)?;
        if source.id == target.id {
            return Err(format!("{} can't be merged into itself.", source.name));
        }
        if !seen.insert(id) {
            return Err(format!("{} is picked twice.", source.name));
        }
        sources.push(source);
    }
    for project in std::iter::once(&target).chain(&sources) {
        stands_still(core, project)?;
    }
    for source in &sources {
        if source.space_home {
            return Err(format!(
                "{} is the home of its Space, so it can't be merged into another project.",
                source.name
            ));
        }
        shares_no_record(core, &target, source)?;
        let chief = working_chief(core, source);
        if chief.is_some_and(|chief| core.chats().get(&chief).is_none()) {
            return Err(works_in_terminal(source));
        }
    }
    same_org(core, &target, &sources)?;
    if let Some(refusal) = memory::merging::refusal(core) {
        return Err(refusal);
    }
    let ids: Vec<String> = sources.iter().map(|source| source.id.clone()).collect();
    (core.workspaces().before_merge(&target.id, &ids))
        .and_then(|before| before.attach())
        .map_err(|error| format!("{error}."))?;
    Ok((target, sources))
}

pub(super) fn works_in_terminal(project: &ProjectInfo) -> String {
    format!(
        "{}'s @Chief works in a terminal. Stop it there first.",
        project.name
    )
}

fn stands_still(core: &Core, project: &ProjectInfo) -> Result<(), String> {
    let name = &project.name;
    if core.clones().of(&project.id).is_some() {
        return Err(format!(
            "{name} is still cloning a repo. Merge once it's done."
        ));
    }
    if board::merge::kept_elsewhere(core, &project.path.to_string_lossy()) {
        return Err(format!(
            "{name}'s tasks are kept on another computer. Merge it there."
        ));
    }
    Ok(())
}

/// Clones of one repository keep one board and memory between them, which can't leave with one.
fn shares_no_record(core: &Core, target: &ProjectInfo, source: &ProjectInfo) -> Result<(), String> {
    let key = project_at(source).key;
    if key == project_at(target).key {
        return Ok(());
    }
    let other = (core.workspaces().projects().into_iter())
        .find(|other| other.id != source.id && project_at(other).key == key);
    other.map_or(Ok(()), |other| {
        Err(format!(
            "{} and {} are clones of one repo and share their tasks. Merge those two first.",
            source.name, other.name
        ))
    })
}

fn same_org(core: &Core, target: &ProjectInfo, sources: &[ProjectInfo]) -> Result<(), String> {
    let org_of = |project: &ProjectInfo| {
        (project.org_project.as_ref())
            .map(|link| link.org_id.clone())
            .or_else(|| {
                shares::effective_shared_org(core, &project.path.to_string_lossy())
                    .map(|shared| shared.org)
            })
    };
    let called = |org: &str| shares::org_name(core, org).unwrap_or_else(|| "its org".to_owned());
    if let Some(link) = &target.org_project {
        if link.org_sync_state != OrgSyncState::Active {
            return Err(format!(
                "{} is no longer an active project of {}, so nothing can be merged into it.",
                target.name,
                called(&link.org_id)
            ));
        }
    }
    let into = org_of(target);
    for source in sources {
        let Some(org) = org_of(source) else {
            continue;
        };
        if into.as_ref() != Some(&org) {
            return Err(format!(
                "{} belongs to {}, and {} does not.",
                source.name,
                called(&org),
                target.name
            ));
        }
        let link = source.org_project.as_ref();
        if link.is_some_and(|link| link.org_sync_state == OrgSyncState::Active) {
            return Err(format!(
                "{} is a project of {} for everyone in it, so it can't be merged away here.",
                source.name,
                called(&org)
            ));
        }
    }
    Ok(())
}

/// Why the merge can't be undone any more, said for the person.
pub(super) fn undo_refusal(core: &Core, journal: &Journal, all: &[Journal]) -> CoreResult<()> {
    if epoch_ms() >= journal.undo_until {
        return Err("a merge can only be undone for 15 minutes".into());
    }
    if let Some(refusal) = core.workspaces().unmerge_refusal(&journal.before) {
        return Err(refusal.into());
    }
    let later = all.iter().find(|other| {
        other.id != journal.id
            && other.phase == Phase::Done
            && other.merged_at > journal.merged_at
            && other.target() == journal.target()
    });
    if let Some(later) = later {
        let names = later.source_names().join(", ");
        return Err(format!("{names} was merged in after this. Undo that first").into());
    }
    let target = (core.workspaces().project_info(journal.target()))
        .ok_or("the project it was merged into is gone")?;
    let now = Marks::of(core, &target)?;
    if let Some(what) = journal.marks.new_in(core, &now, journal.merged_at) {
        return Err(format!(
            "{} has {what} since the merge, so it can't be undone",
            target.name
        )
        .into());
    }
    let key = project_at(&target).key;
    for source in &journal.sources {
        if (source.moving.from.key == key) != source.moving.shares_record() {
            return Err(format!("{} was set up anew since the merge", target.name).into());
        }
    }
    Ok(())
}
