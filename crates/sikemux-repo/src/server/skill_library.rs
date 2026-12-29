//! The host's skills: the Sikemux library every agent here is handed, and
//! the person's own global skills beside it, which Sikemux never changes
//! unless asked to move one in. Any client manages them through these calls.

use crate::server::changed::ChangedCore;
use crate::server::changed::What;
use crate::server::serving::ServeParts;
use crate::server::watch_hub::{WatchHandle, WatchHub};
use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::skill_library::{
    GlobalSkillAdded, Located, Named, NewSkill, OwnSkills, SkillsOverview, Source,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use notify::RecursiveMode;
use sikemux_process::sync::Locked;

use super::changed::Topic;
use crate::agent_catalog::AgentKind;
use crate::skills::{self, Skill};

use super::connection::blocking;
use super::{Core, CoreError, CoreResult};

/// The most global skills kept as newly added until the person answers.
const MAX_ADDED: usize = 64;

/// The global skills that appeared since the core started, until moved in.
fn newly_added() -> std::sync::MutexGuard<'static, Vec<GlobalSkillAdded>> {
    static ADDED: Mutex<Vec<GlobalSkillAdded>> = Mutex::new(Vec::new());
    ADDED.locked()
}

/// Each agent's own global skills folder, with the agents that read it,
/// whether or not it exists yet. These belong to the person; Sikemux only reads them.
fn global_folders() -> Vec<(&'static str, PathBuf)> {
    let Some(home) = sikemux_process::paths::home() else {
        return Vec::new();
    };
    let mut folders: Vec<(&'static str, PathBuf)> = AgentKind::ALL
        .into_iter()
        .filter_map(|kind| Some((kind.entry().label, kind.ops().skills_folder()?)))
        .collect();
    folders.push(("Codex and other agents", home.join(".agents/skills")));
    let mut seen = Vec::new();
    folders.retain(|(_, folder)| {
        let real = sikemux_process::files::real_path(folder).unwrap_or_else(|_| folder.clone());
        let fresh = !seen.contains(&real);
        seen.push(real);
        fresh
    });
    folders
}

/// The skills an agent saved in its own folder. A link into another folder
/// (agentctl fans ~/skills out this way) is the shared skill, not its own.
fn own_skills_in(folder: &Path) -> Vec<Skill> {
    let mut found = skills::list_in(folder);
    found.retain(|skill| {
        !std::fs::symlink_metadata(&skill.path).is_ok_and(|meta| meta.file_type().is_symlink())
    });
    found
}

fn library_overview(data_dir: &Path, folders: Vec<(&'static str, PathBuf)>) -> SkillsOverview {
    let library = skills::list(data_dir);
    let own: Vec<OwnSkills> = folders
        .into_iter()
        .map(|(agent, folder)| OwnSkills {
            agent: agent.to_owned(),
            skills: own_skills_in(&folder),
            folder,
        })
        .filter(|own| !own.skills.is_empty())
        .collect();
    let clashes = library
        .iter()
        .filter(|skill| {
            own.iter()
                .any(|own| own.skills.iter().any(|theirs| theirs.name == skill.name))
        })
        .map(|skill| skill.name.clone())
        .collect();
    SkillsOverview {
        library: skills::library(data_dir),
        skills: library,
        own,
        clashes,
    }
}

/// Moves one of the person's own skills into the library. Only a skill that
/// sits directly in a known global skills folder can move.
fn adopt_global(
    data_dir: &Path,
    folders: &[(&'static str, PathBuf)],
    path: &Path,
) -> Result<Skill, String> {
    let known = folders
        .iter()
        .any(|(_, folder)| path.parent() == Some(folder.as_path()));
    if !known {
        return Err(format!(
            "{} is not in an agent's skills folder",
            path.display()
        ));
    }
    let skill = skills::install_folder(data_dir, path)?;
    std::fs::remove_dir_all(path).map_err(|error| {
        format!(
            "{} is in Sikemux now, but its old folder stayed: {error}",
            skill.name
        )
    })?;
    Ok(skill)
}

/// Runs `work` on the library in the data folder, off the async threads.
async fn on_library<T: Send + 'static>(
    core: &Core,
    work: impl FnOnce(&Path) -> CoreResult<T> + Send + 'static,
) -> CoreResult<T> {
    let data_dir = core
        .data_dir()
        .clone()
        .ok_or_else(|| CoreError::from("this host keeps no skills"))?;
    blocking(move || work(&data_dir)).await
}

pub async fn overview(core: &Core) -> CoreResult<SkillsOverview> {
    on_library(core, |data_dir| {
        Ok(library_overview(data_dir, global_folders()))
    })
    .await
}

pub async fn added(core: &Core) -> CoreResult<Vec<GlobalSkillAdded>> {
    on_library(core, |_| Ok(newly_added().clone())).await
}

pub async fn create(core: &Core, skill: NewSkill) -> CoreResult<Skill> {
    let created = on_library(core, move |data_dir| {
        Ok(skills::create(
            data_dir,
            &skill.name,
            &skill.description,
            &skill.body,
        )?)
    })
    .await?;
    core.changed(What::Read(Topic::Skills));
    Ok(created)
}

pub async fn install(core: &Core, from: Source) -> CoreResult<Skill> {
    let installed = on_library(core, move |data_dir| {
        let source = from.source.trim();
        Ok(if source.starts_with('/') {
            skills::install_folder(data_dir, Path::new(source))?
        } else {
            let subfolder = from
                .subfolder
                .as_deref()
                .map(str::trim)
                .filter(|path| !path.is_empty());
            skills::install_git(data_dir, source, subfolder)?
        })
    })
    .await?;
    core.changed(What::Read(Topic::Skills));
    Ok(installed)
}

pub async fn remove(core: &Core, named: Named) -> CoreResult<()> {
    on_library(core, move |data_dir| {
        Ok(skills::remove(data_dir, &named.name)?)
    })
    .await?;
    core.changed(What::Read(Topic::Skills));
    Ok(())
}

pub async fn adopt(core: &Core, located: Located) -> CoreResult<Skill> {
    let adopted = on_library(core, move |data_dir| {
        let skill = adopt_global(data_dir, &global_folders(), &located.path)?;
        newly_added().retain(|added| added.path != located.path);
        Ok(skill)
    })
    .await?;
    core.changed(What::Read(Topic::Skills));
    Ok(adopted)
}

fn added_skills(
    folders: &[(&'static str, PathBuf)],
    known: &mut HashSet<PathBuf>,
) -> Vec<GlobalSkillAdded> {
    let mut added = Vec::new();
    for (agent, folder) in folders {
        for skill in own_skills_in(folder) {
            if known.insert(skill.path.clone()) {
                added.push(GlobalSkillAdded {
                    agent: (*agent).to_owned(),
                    name: skill.name,
                    path: skill.path,
                });
            }
        }
    }
    added
}

/// A folder's real path, also for one not made yet: macOS reports changes
/// under real paths, and a home or config folder may be reached through a link.
pub fn resolved(folder: &Path) -> PathBuf {
    let Some(existing) = folder.ancestors().find(|above| above.exists()) else {
        return folder.to_path_buf();
    };
    let rest = folder.strip_prefix(existing).unwrap_or(Path::new(""));
    sikemux_process::files::real_path(existing)
        .unwrap_or_else(|_| existing.to_path_buf())
        .join(rest)
}

/// Where to watch for a folder and how deeply: the folder itself recursively, or the
/// nearest existing ancestor (recursive on macOS for FSEvents, shallow elsewhere).
pub fn watch_target(folder: &Path) -> (PathBuf, RecursiveMode) {
    let folder = resolved(folder);
    let target = folder
        .ancestors()
        .find(|above| above.is_dir())
        .unwrap_or(&folder)
        .to_path_buf();
    let mode = if target == folder || cfg!(target_os = "macos") {
        RecursiveMode::Recursive
    } else {
        RecursiveMode::NonRecursive
    };
    (target, mode)
}

/// Whether a change at `path` can add a skill: it is inside a skills folder,
/// or on the way to one that is not made yet.
fn concerns(path: &Path, folders: &[PathBuf]) -> bool {
    folders
        .iter()
        .any(|folder| path.starts_with(folder) || folder.starts_with(path))
}

/// Watches each agent's global skills folder while the core runs, including
/// one that does not exist yet, and tells every client about a skill that
/// shows up in one, so the person can move it in.
pub fn watch_global(core: &Arc<Core>) {
    let hub = core.watch_hub().clone();
    let core = Arc::downgrade(core);
    sikemux_base::runtime::spawn_task(async move {
        let Ok(folders) = sikemux_base::runtime::spawn_blocking(global_folders).await else {
            return;
        };
        watch_folders(&hub, folders, |skill| {
            let Some(core) = core.upgrade() else {
                return;
            };
            let mut kept = newly_added();
            if kept.len() >= MAX_ADDED {
                kept.remove(0);
            }
            kept.push(skill);
            drop(kept);
            core.changed(What::Read(Topic::Skills));
        })
        .await;
    });
}

async fn follow_watch_targets(
    watcher: &Arc<WatchHandle>,
    folders: &[(&'static str, PathBuf)],
    watching: &mut HashMap<PathBuf, RecursiveMode>,
) {
    let paths: Vec<PathBuf> = folders.iter().map(|(_, folder)| folder.clone()).collect();
    let current = watching.clone();
    let watcher = Arc::clone(watcher);
    if let Ok(Some(watched)) = sikemux_base::runtime::spawn_blocking(move || {
        let mut targets: HashMap<PathBuf, RecursiveMode> = HashMap::new();
        for folder in paths {
            let (target, mode) = watch_target(&folder);
            let entry = targets.entry(target).or_insert(mode);
            if mode == RecursiveMode::Recursive {
                *entry = RecursiveMode::Recursive;
            }
        }
        if targets == current {
            None
        } else {
            Some(watcher.set_paths(targets))
        }
    })
    .await
    {
        *watching = watched;
    }
}

async fn watch_folders(
    hub: &Arc<WatchHub>,
    folders: Vec<(&'static str, PathBuf)>,
    mut tell: impl FnMut(GlobalSkillAdded),
) {
    let Ok((mut known, real)) = sikemux_base::runtime::spawn_blocking({
        let folders = folders.clone();
        move || {
            let mut known = HashSet::new();
            added_skills(&folders, &mut known);
            let real: Vec<PathBuf> = folders.iter().map(|(_, folder)| resolved(folder)).collect();
            (known, real)
        }
    })
    .await
    else {
        return;
    };
    let (changed, mut changes) = tokio::sync::mpsc::unbounded_channel::<()>();
    let watcher = Arc::new(hub.subscribe(move |event| {
        if event.paths.iter().any(|path| concerns(path, &real)) {
            let _ = changed.send(());
        }
    }));
    let mut watching: HashMap<PathBuf, RecursiveMode> = HashMap::new();
    follow_watch_targets(&watcher, &folders, &mut watching).await;
    while changes.recv().await.is_some() {
        tokio::time::sleep(Duration::from_millis(500)).await;
        while changes.try_recv().is_ok() {}
        follow_watch_targets(&watcher, &folders, &mut watching).await;
        let Ok((next_known, added)) = sikemux_base::runtime::spawn_blocking({
            let folders = folders.clone();
            move || {
                let added = added_skills(&folders, &mut known);
                (known, added)
            }
        })
        .await
        else {
            return;
        };
        known = next_known;
        for added in added {
            tell(added);
        }
    }
}

#[cfg(test)]
#[path = "skill_library_tests.rs"]
mod tests;
