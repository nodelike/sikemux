//! Projects the core makes rather than finds: a new repository from just a name, or a clone of
//! one by its URL. Both go in the folder the person keeps projects in. A clone becomes a project
//! at once and comes down in the background, its progress in the project's `cloning`.

use crate::server::changed::ChangedCore;
use crate::server::workspace::AddProjectParamsExt;
use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::new_project::repo_name;
pub use sikemux_calls::new_project::{AttachRepoSpec, CloneProjectParams, NewProjectParams};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use sikemux_process::sync::Locked;
use sikemux_view::workspace::{Cloning, ProjectInfo};
use tokio::io::AsyncReadExt;
use tokio::task::AbortHandle;

use super::changed::{Topic, What};
use super::connection::blocking;
use super::workspace::AddProjectParams;
use super::{Core, CoreError, CoreResult};
use crate::git::{git_command, Git};

/// The clones under way, by project id.
#[derive(Default)]
pub struct Clones(Mutex<HashMap<String, Running>>);

struct Running {
    shown: Cloning,
    folder: PathBuf,
    task: Option<AbortHandle>,
}

impl Clones {
    pub fn of(&self, project: &str) -> Option<Cloning> {
        self.0
            .locked()
            .get(project)
            .map(|clone| clone.shown.clone())
    }

    fn set(&self, project: &str, change: impl FnOnce(&mut Cloning)) {
        if let Some(clone) = self.0.locked().get_mut(project) {
            change(&mut clone.shown);
        }
    }

    /// Whether git is still cloning into `folder`, which is no repository to read until it is done.
    pub fn holds(&self, folder: &Path) -> bool {
        (self.0.locked().values()).any(|clone| clone.folder == folder)
    }

    /// Stops the clone into `project`, answering whether one was there.
    pub fn stop(&self, project: &str) -> bool {
        let Some(Running { task, .. }) = self.0.locked().remove(project) else {
            return false;
        };
        if let Some(task) = task {
            task.abort();
        }
        true
    }
}

/// A folder name from what the person called the project: `Pinball Stats` is `pinball-stats`.
pub fn folder_name(name: &str) -> String {
    let mut folder = String::new();
    for c in name.trim().chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() || c == '.' || c == '_' {
            folder.push(c);
        } else if !folder.ends_with('-') && !folder.is_empty() {
            folder.push('-');
        }
    }
    let folder: String = folder.trim_matches(['-', '.']).chars().take(64).collect();
    match folder.trim_end_matches('-') {
        "" => "project".into(),
        folder => folder.to_owned(),
    }
}

fn inside_work_tree(dir: &Path) -> bool {
    Git::quick(dir)
        .trimmed(&["rev-parse", "--is-inside-work-tree"])
        .is_ok_and(|inside| inside == "true")
}

/// The folder the person keeps projects in: their first project root, else the folder most of
/// this host's projects sit in, else the home folder. Never inside a git working tree, where a
/// new repository would land as a stray one in someone else's.
pub fn projects_folder(core: &Core) -> Option<PathBuf> {
    let roots = (core.preferences().get().project_roots.into_iter())
        .map(|root| sikemux_process::paths::expand_home(&root.path))
        .filter(|root| root.is_dir());
    let mut parents: Vec<PathBuf> = (core.workspaces().projects().into_iter())
        .filter(|project| {
            !project.space_home && !core.workspaces().is_managed_project(&project.path)
        })
        .filter_map(|project| project.path.parent().map(Path::to_path_buf))
        .collect();
    parents.sort();
    let mut groups: Vec<&[PathBuf]> = parents.chunk_by(|a, b| a == b).collect();
    sikemux_base::sort::by_key(&mut groups, |same| std::cmp::Reverse(same.len()));
    let beside = groups.iter().filter_map(|same| same.first().cloned());
    roots
        .chain(beside)
        .chain(sikemux_process::paths::home())
        .find(|parent| !inside_work_tree(parent))
}

/// Makes a new empty folder for `name` in `parent`, `name-2` and on when it is taken. Making it
/// claims it, so two asks for one name never share a folder.
pub fn claim_folder(parent: &Path, name: &str) -> Result<PathBuf, String> {
    std::fs::create_dir_all(parent)
        .map_err(|error| format!("could not make {}: {error}", parent.display()))?;
    for n in 1..100 {
        let dir = parent.join(match n {
            1 => name.to_owned(),
            n => format!("{name}-{n}"),
        });
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("could not make {}: {error}", dir.display())),
        }
    }
    Err(format!(
        "{} already has too many folders named {name}",
        parent.display()
    ))
}

fn home_of(core: &Core) -> CoreResult<PathBuf> {
    projects_folder(core)
        .ok_or_else(|| CoreError::from("this host has no folder outside a git repository for it"))
}

/// A new project (managed repo-free workspace by default when no folder, `init_git`, or attached
/// `repos` are supplied; creates a local folder when `folder` or `init_git` is requested).
pub async fn create(core: &Arc<Core>, params: NewProjectParams) -> CoreResult<ProjectInfo> {
    let name = params.name.trim().to_owned();
    if name.is_empty() {
        return Err("a new project needs a name".into());
    }
    let init_git = params.init_git;
    let has_repos = !params.repos.is_empty();
    let (dir, created_dir, managed_id) = match params.folder {
        Some(folder) => {
            if !folder.is_absolute() {
                return Err("a project's folder must be an absolute path".into());
            }
            let (dir, created) = blocking(move || {
                let existed = folder.exists();
                if existed && !folder.is_dir() {
                    return Err(format!("{} is not a folder", folder.display()).into());
                }
                if !existed {
                    std::fs::create_dir_all(&folder).map_err(|error| {
                        CoreError::from(format!("could not make {}: {error}", folder.display()))
                    })?;
                }
                let dir = sikemux_process::files::real_path(&folder).unwrap_or(folder);
                if init_git && !crate::git::is_git_repo(&dir) {
                    if let Err(error) = init_git_repo(&dir) {
                        if !existed {
                            let _ = std::fs::remove_dir_all(&dir);
                        }
                        return Err(error);
                    }
                }
                Ok((dir, !existed))
            })
            .await?;
            (dir, created, None)
        }
        None if !init_git && !has_repos => {
            let new_id = uuid::Uuid::new_v4().to_string();
            let dir = core.workspaces().project_dir(&new_id);
            let dir = blocking(move || {
                std::fs::create_dir_all(&dir).map_err(|error| {
                    CoreError::from(format!("could not make {}: {error}", dir.display()))
                })?;
                Ok(sikemux_process::files::real_path(&dir).unwrap_or(dir))
            })
            .await?;
            (dir, true, Some(new_id))
        }
        None if !init_git => match projects_folder(core) {
            Some(parent) => {
                let folder = folder_name(&name);
                let dir = blocking(move || claim_folder(&parent, &folder).map_err(CoreError::from))
                    .await?;
                (dir, true, None)
            }
            None => {
                let new_id = uuid::Uuid::new_v4().to_string();
                let dir = core.workspaces().project_dir(&new_id);
                let dir = blocking(move || {
                    std::fs::create_dir_all(&dir).map_err(|error| {
                        CoreError::from(format!("could not make {}: {error}", dir.display()))
                    })?;
                    Ok(sikemux_process::files::real_path(&dir).unwrap_or(dir))
                })
                .await?;
                (dir, true, Some(new_id))
            }
        },
        None => {
            let parent = home_of(core)?;
            let folder = folder_name(&name);
            let dir = blocking(move || {
                let dir = claim_folder(&parent, &folder)?;
                if let Err(error) = init_git_repo(&dir) {
                    let _ = std::fs::remove_dir_all(&dir);
                    return Err(error);
                }
                Ok(dir)
            })
            .await?;
            (dir, true, None)
        }
    };
    let mut project = match super::workspace::add_project(
        core,
        AddProjectParams {
            id: managed_id,
            space: params.space,
            ..AddProjectParams::named(dir.clone(), name)
        },
    )
    .await
    {
        Ok(project) => project,
        Err(error) => {
            if created_dir {
                let _ = std::fs::remove_dir_all(&dir);
            }
            return Err(error);
        }
    };
    for spec in params.repos {
        match super::workspace::attach_project_repo(
            core,
            super::workspace::AttachProjectRepoParams {
                project_id: project.id.clone(),
                path: spec.path,
                name: spec.name,
                primary: spec.primary,
            },
        )
        .await
        {
            Ok(updated) => project = updated,
            Err(error) => {
                let _ = super::workspace::drop_project(
                    core,
                    super::workspace::RemoveProjectParams {
                        path: project.path,
                        project_id: Some(project.id),
                    },
                );
                if created_dir {
                    let _ = std::fs::remove_dir_all(&dir);
                }
                return Err(error);
            }
        }
    }
    Ok(project)
}

fn init_git_repo(dir: &Path) -> CoreResult<()> {
    let branch = Git::quick(dir)
        .trimmed(&["config", "--get", "init.defaultBranch"])
        .ok()
        .filter(|branch| !branch.is_empty())
        .unwrap_or_else(|| "main".into());
    Git::quick(dir)
        .trimmed(&["init", "--quiet", "--initial-branch", &branch])
        .map(|_| ())
        .map_err(|error| CoreError::from(format!("git could not start the repository: {error}")))
}

/// Starts cloning `url` into a new folder in the projects folder, a project from the start.
pub async fn clone(core: &Arc<Core>, params: CloneProjectParams) -> CoreResult<ProjectInfo> {
    let url = params.url.trim().to_owned();
    let name = repo_name(&url).ok_or("that does not look like a repository's address")?;
    let parent = home_of(core)?;
    let folder = name.clone();
    let dir = blocking(move || claim_folder(&parent, &folder).map_err(CoreError::from)).await?;
    let project = match super::workspace::add_project(
        core,
        AddProjectParams {
            space: params.space,
            ..AddProjectParams::named(dir.clone(), name)
        },
    )
    .await
    {
        Ok(project) => project,
        Err(error) => {
            let _ = std::fs::remove_dir(&dir);
            return Err(error);
        }
    };
    let cloning = Cloning {
        url: url.clone(),
        phase: "Starting".into(),
        ..Cloning::default()
    };
    core.clones().0.locked().insert(
        project.id.clone(),
        Running {
            shown: cloning,
            folder: project.path.clone(),
            task: None,
        },
    );
    let task = sikemux_base::runtime::spawn_task(run(core.clone(), project.id.clone(), url, dir));
    if let Some(clone) = core.clones().0.locked().get_mut(&project.id) {
        clone.task = Some(task.abort_handle());
    }
    core.changed(What::View);
    Ok(ProjectInfo {
        cloning: core.clones().of(&project.id),
        ..project
    })
}

async fn run(core: Arc<Core>, project: String, url: String, dir: PathBuf) {
    let said = clone_into(&core, &project, &url, &dir).await;
    match said {
        Ok(()) => {
            core.clones().0.locked().remove(&project);
            let _ = core
                .workspaces()
                .attach_project_repo(&project, dir.clone(), None, true);
            (core.workspace_above().projects_changed)(&core);
            let folder = dir.to_string_lossy();
            core.changed(What::ReadIn(Topic::Git, Some(&folder), None));
        }
        Err(error) => core.clones().set(&project, |cloning| {
            cloning.failed = Some(error);
        }),
    }
    core.changed(What::View);
}

async fn clone_into(core: &Core, project: &str, url: &str, dir: &Path) -> Result<(), String> {
    let mut command = git_command(dir);
    command.args(["clone", "--progress", "--", url, "."]);
    command.env(
        "GIT_SSH_COMMAND",
        sikemux_process::user_environment::var("GIT_SSH_COMMAND")
            .unwrap_or_else(|| "ssh -o BatchMode=yes -o ConnectTimeout=20".into()),
    );
    let mut child = sikemux_process::command::Command::into_async(command)
        .stdin(sikemux_process::command::Stdio::null())
        .stdout(sikemux_process::command::Stdio::null())
        .stderr(sikemux_process::command::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| format!("git did not start: {error}"))?;
    let mut stderr = child.stderr.take().ok_or("git's output was not kept")?;
    let mut said = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut last = String::new();
    loop {
        let read = stderr
            .read(&mut chunk)
            .await
            .map_err(|error| error.to_string())?;
        if read == 0 {
            break;
        }
        said.extend_from_slice(chunk.get(..read).unwrap_or_default());
        let text = String::from_utf8_lossy(&said);
        let mut lines = text
            .split(['\r', '\n'])
            .filter(|line| !line.trim().is_empty());
        if let Some(line) = lines.next_back() {
            if let Some((phase, percent)) = progress(line) {
                let shown = format!("{phase}{percent}");
                if shown != last {
                    last = shown;
                    core.clones().set(project, |cloning| {
                        cloning.phase = phase;
                        cloning.percent = percent;
                    });
                    core.changed(What::View);
                }
            }
        }
        if said.len() > 64 * 1024 {
            said.drain(..said.len() - 4096);
        }
    }
    let status = child.wait().await.map_err(|error| error.to_string())?;
    if status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&said);
    let why = (text.split(['\r', '\n']).map(str::trim))
        .rfind(|line| line.starts_with("fatal:") || line.starts_with("ERROR"))
        .or_else(|| text.lines().map(str::trim).rfind(|line| !line.is_empty()))
        .unwrap_or("git could not clone it");
    Err(why.trim_start_matches("fatal:").trim().to_owned())
}

/// The phase and how far the whole clone is from one of git's progress lines. Receiving the
/// objects is most of a clone, so it fills the middle of the bar.
fn progress(line: &str) -> Option<(String, u8)> {
    let line = line.trim().trim_start_matches("remote:").trim();
    let (phase, rest) = line.split_once(':')?;
    let percent: u8 = rest.trim().split('%').next()?.trim().parse().ok()?;
    let (from, span) = match phase {
        "Enumerating objects" | "Counting objects" | "Compressing objects" => (0, 10),
        "Receiving objects" => (10, 75),
        "Resolving deltas" => (85, 10),
        "Updating files" => (95, 5),
        _ => return None,
    };
    let whole = from + u32::from(percent.min(100)) * span / 100;
    Some((phase.to_owned(), whole as u8))
}

/// Removes the folder of a clone that was stopped or failed, which holds nothing to keep.
pub fn forget(core: &Core, project: &str, path: &Path) {
    if core.clones().stop(project) {
        let _ = std::fs::remove_dir_all(path);
    }
}
