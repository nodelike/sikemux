//! Attaching repositories to a project, detaching them, and choosing its main one. The core keeps
//! the list; what shows it follows the view the core sends back.

use std::path::{Path, PathBuf};

use gpui_kit::{Context, PathPromptOptions};
use sikemux_calls::call;
use sikemux_calls::workspace::{
    AttachProjectFolderParams, AttachProjectRepoParams, DetachProjectFolderParams,
    DetachProjectRepoParams, SetPrimaryProjectRepoParams,
};
use sikemux_view::prefs::PreferenceChange;
use sikemux_view::workspace::{AttachedRepo, ProjectInfo, Workspace};

use crate::core::Target;
use crate::hosts::Place;
use crate::toast;
use crate::workbench::Workbench;

fn attaching(project: &str, path: PathBuf, primary: bool) -> AttachProjectRepoParams {
    AttachProjectRepoParams {
        project_id: project.to_owned(),
        path,
        name: None,
        primary,
    }
}

/// The names of the other `projects` that have the folder at `path` too.
pub(crate) fn also_in(projects: &[ProjectInfo], project: &str, path: &Path) -> Vec<String> {
    (projects.iter())
        .filter(|other| other.id != project)
        .filter(|other| other.local_repos().any(|(_, held)| held == path))
        .map(|other| other.name.clone())
        .collect()
}

/// The names as a sentence lists them, "Infra and Studio", or the first and how many more.
fn listed(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [only] => only.clone(),
        [one, other] => t!("{one} and {other}", one = one, other = other),
        [first, rest @ ..] => t!(
            "{name} and {count} others",
            name = first,
            count = rest.len()
        ),
    }
}

impl Workbench {
    fn projects_with(&self, place: &Place, project: &str, path: &Path) -> Vec<String> {
        also_in(self.projects_at(place), project, path)
    }

    /// Asks which folders on this computer to attach to its project `id`.
    pub(crate) fn choose_repos(&mut self, id: &str, cx: &mut Context<Self>) {
        let project = id.to_owned();
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some(t!("Attach").into()),
        });
        cx.spawn(async move |bench, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let _ = bench.update(cx, |bench, cx| {
                let asked = matches!(paths.as_slice(), [only]
                    if bench.ask_attach_project(&Place::This, &project, only, cx));
                if !asked {
                    bench.attach_repos(Place::This, &project, paths, cx)
                }
            });
        })
        .detach();
    }

    /// Attaches the repositories at `paths` one after another, so they keep the order picked.
    pub(crate) fn attach_repos(
        &mut self,
        place: Place,
        project: &str,
        paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let shared = match paths.as_slice() {
            [only] => self.projects_with(&place, project, only),
            _ => Vec::new(),
        };
        let target = Target::new(&self.asks, place);
        let project = project.to_owned();
        cx.spawn(async move |bench, cx| {
            let mut attached = Vec::new();
            let mut refused = None;
            for path in paths {
                let name = crate::ui::path::file_name(&path);
                let asked = target
                    .request_typed::<call::AttachProjectRepo>(attaching(&project, path, false));
                match asked.await {
                    Ok(_) => attached.push(name),
                    Err(error) => refused = refused.or(Some(error)),
                }
            }
            let _ = bench.update(cx, |bench, cx| {
                match attached.as_slice() {
                    [] => {}
                    [only] if !shared.is_empty() => bench.notify(
                        toast::success(t!(
                            "Attached {name}. Same folder as in {projects}.",
                            name = only,
                            projects = listed(&shared)
                        )),
                        cx,
                    ),
                    [only] => bench.notify(toast::success(t!("Attached {name}", name = only)), cx),
                    many => bench.notify(
                        toast::success(t!("Attached {count} repositories", count = many.len())),
                        cx,
                    ),
                }
                if let Some(error) = refused {
                    bench.notify(
                        toast::error(t!("Not attached: {error}", error = error)).autohide(false),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    pub(crate) fn detach_repo(
        &mut self,
        project: &ProjectInfo,
        repo: &AttachedRepo,
        cx: &mut Context<Self>,
    ) {
        let place = self.place();
        let asked =
            self.target()
                .request_typed::<call::DetachProjectRepo>(DetachProjectRepoParams {
                    project_id: project.id.clone(),
                    repo_id: repo.id.clone(),
                });
        let back = repo.path.as_ref().map(|path| AttachProjectRepoParams {
            name: Some(repo.name.clone()),
            ..attaching(&project.id, path.clone(), repo.primary)
        });
        let name = repo.name.clone();
        let shared = (repo.path.as_ref())
            .map(|path| self.projects_with(&place, &project.id, path))
            .unwrap_or_default();
        self.report(
            asked,
            t!("The repository was not detached"),
            move |bench, _, cx| {
                let Some(back) = back.clone() else {
                    let said = t!("Detached {name}.", name = name);
                    bench.notify(toast::success(said), cx);
                    return;
                };
                let this = cx.weak_entity();
                let said = match shared.len() {
                    0 => t!("Detached {name}. Its folder stays on disk.", name = name),
                    1 => t!(
                        "Detached {name}. {project} still uses it.",
                        name = name,
                        project = listed(&shared)
                    ),
                    _ => t!(
                        "Detached {name}. {projects} still use it.",
                        name = name,
                        projects = listed(&shared)
                    ),
                };
                let undo = toast::undoable(said, move |_, cx| {
                    let (place, back) = (place.clone(), back.clone());
                    let _ = this.update(cx, |bench, cx| {
                        let asked = Target::new(&bench.asks, place)
                            .request_typed::<call::AttachProjectRepo>(back);
                        bench.report(asked, t!("Not attached"), |_, _, _| {}, cx);
                    });
                });
                bench.notify(undo, cx);
            },
            cx,
        );
    }

    /// Asks which folders on this computer to add to its project `id`'s files.
    pub(crate) fn choose_folders(&mut self, id: &str, cx: &mut Context<Self>) {
        let project = id.to_owned();
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some(t!("Attach").into()),
        });
        let target = Target::new(&self.asks, Place::This);
        cx.spawn(async move |bench, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let mut attached = Vec::new();
            let mut refused = None;
            for path in paths {
                let name = crate::ui::path::file_name(&path);
                let params = AttachProjectFolderParams {
                    project_id: project.clone(),
                    path,
                    name: None,
                };
                match (target.request_typed::<call::AttachProjectFolder>(params)).await {
                    Ok(_) => attached.push(name),
                    Err(error) => refused = Some(error),
                }
            }
            let _ = bench.update(cx, |bench, cx| {
                let said = match attached.as_slice() {
                    [] => None,
                    [only] => Some(t!("Attached {name}", name = only)),
                    many => Some(t!("Attached {count} folders", count = many.len())),
                };
                if let Some(said) = said {
                    bench.notify(toast::success(said), cx);
                }
                if let Some(error) = refused {
                    let said = t!("Not attached: {error}", error = error);
                    bench.notify(toast::error(said).autohide(false), cx);
                }
            });
        })
        .detach();
    }

    /// Takes the attached folder `id` out of the project in front, leaving it on disk.
    pub(crate) fn detach_folder(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some((project, folder)) = self.project().and_then(|project| {
            let folder = (project.attached_folders.iter()).find(|folder| folder.id == id)?;
            Some((project.id.clone(), folder.clone()))
        }) else {
            return;
        };
        let place = self.place();
        let asked =
            self.target()
                .request_typed::<call::DetachProjectFolder>(DetachProjectFolderParams {
                    project_id: project.clone(),
                    folder_id: folder.id.clone(),
                });
        self.report(
            asked,
            t!("The folder was not detached"),
            move |bench, _, cx| {
                let this = cx.weak_entity();
                let said = t!(
                    "Detached {name}. Its folder stays on disk.",
                    name = folder.name
                );
                let undo = toast::undoable(said, move |_, cx| {
                    let place = place.clone();
                    let back = AttachProjectFolderParams {
                        project_id: project.clone(),
                        path: folder.path.clone(),
                        name: Some(folder.name.clone()),
                    };
                    let _ = this.update(cx, |bench, cx| {
                        let asked = Target::new(&bench.asks, place)
                            .request_typed::<call::AttachProjectFolder>(back);
                        bench.report(asked, t!("Not attached"), |_, _, _| {}, cx);
                    });
                });
                bench.notify(undo, cx);
            },
            cx,
        );
    }

    /// Makes `repo` the one the project's git views and new worktrees start from.
    pub(crate) fn make_main_repo(
        &mut self,
        project: &ProjectInfo,
        repo: &AttachedRepo,
        cx: &mut Context<Self>,
    ) {
        // A pick kept for the folder would be opened ahead of the main one.
        let folder = project.path.to_string_lossy();
        let mut kept = self.preferences().default_git_repos.clone();
        if kept.remove(folder.as_ref()).is_some() {
            crate::settings::set(self, PreferenceChange::DefaultGitRepos(kept));
        }
        let asked = self.target().request_typed::<call::SetPrimaryProjectRepo>(
            SetPrimaryProjectRepoParams {
                project_id: project.id.clone(),
                repo_id: repo.id.clone(),
            },
        );
        let name = repo.name.clone();
        self.report(
            asked,
            t!("The main repository was not changed"),
            move |bench, _, cx| {
                bench.refresh_git_repos(cx);
                let said = t!("{name} is the main repository", name = name);
                bench.notify(toast::success(said), cx)
            },
            cx,
        );
    }

    /// Reads the project in front's repositories and folders again once the core lists different
    /// ones.
    pub(crate) fn follow_attached(&mut self, cx: &mut Context<Self>) {
        self.refresh_git_repos(cx);
        self.show_files();
        self.parts.redraw(&self.parts.agents, cx);
    }
}

/// Whether the project at `folder` has other repositories or folders, or another main one, in
/// `next`.
pub(crate) fn attached_moved(prev: &Workspace, next: &Workspace, folder: &str) -> bool {
    let held = |workspace: &Workspace| {
        (workspace.projects.iter())
            .find(|project| project.path == Path::new(folder))
            .map(|project| {
                let repos: Vec<_> = (project.repos.iter())
                    .map(|repo| (repo.path.clone(), repo.primary))
                    .collect();
                (repos, project.local_roots())
            })
    };
    held(prev) != held(next)
}
