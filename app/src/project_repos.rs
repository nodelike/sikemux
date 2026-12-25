//! Attaching repositories to a project, detaching them, and choosing its main one. The core keeps
//! the list; what shows it follows the view the core sends back.

use std::path::{Path, PathBuf};

use gpui_kit::{Context, PathPromptOptions};
use sikemux_calls::call;
use sikemux_calls::workspace::{
    AttachProjectRepoParams, DetachProjectRepoParams, SetPrimaryProjectRepoParams,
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

impl Workbench {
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
                bench.attach_repos(Place::This, &project, paths, cx)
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
        let back = AttachProjectRepoParams {
            name: Some(repo.name.clone()),
            ..attaching(&project.id, repo.path.clone(), repo.primary)
        };
        let name = repo.name.clone();
        self.report(
            asked,
            t!("The repository was not detached"),
            move |bench, _, cx| {
                let this = cx.weak_entity();
                let said = t!("Detached {name}. Its folder stays on disk.", name = name);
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

    /// Reads the project in front's repositories again once the core lists different ones, and
    /// lets go of a picked one that was detached.
    pub(crate) fn follow_attached(&mut self, cx: &mut Context<Self>) {
        let was = self.git_repo();
        let gone = match (&self.git.picked, self.project()) {
            (Some((folder, repo)), Some(project)) => {
                project.path == Path::new(folder)
                    && !project
                        .repos
                        .iter()
                        .any(|held| held.path == Path::new(repo))
            }
            _ => false,
        };
        if gone {
            self.git.picked = None;
            self.follow_git_repo(was, cx);
        }
        self.refresh_git_repos(cx);
    }
}

/// Whether the project at `folder` has other repositories, or another main one, in `next`.
pub(crate) fn attached_moved(prev: &Workspace, next: &Workspace, folder: &str) -> bool {
    let held = |workspace: &Workspace| {
        (workspace.projects.iter())
            .find(|project| project.path == Path::new(folder))
            .map(|project| {
                (project.repos.iter())
                    .map(|repo| (repo.path.clone(), repo.primary))
                    .collect::<Vec<_>>()
            })
    };
    held(prev) != held(next)
}
