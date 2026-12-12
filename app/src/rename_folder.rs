//! Renaming a project's folder on disk, and pointing a project at where its folder went when it
//! was moved outside Sikemux. The core moves the folder and all it keeps by its path; this asks
//! for the name and takes what the window keeps by path along.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{
    div, AnyElement, AppContext, Context, Entity, IntoElement, ParentElement, PathPromptOptions,
    SharedString, Styled, Subscription, Window,
};
use sikemux_calls::call;
use sikemux_calls::workspace::RenameProjectParams;
use sikemux_process::files::{rebase_path, rebase_path_str};
use sikemux_view::workspace::Workspace;

use crate::core::Target;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_1H, SPACE_2, SPACE_3, TEXT_2XS, TEXT_LG, TEXT_XS};
use crate::toast;
use crate::ui::{self, dialog};
use crate::workbench::Workbench;

/// About how many letters of the new path the dialog shows before it drops folders from the
/// middle.
const SHOWN_PATH: usize = 46;

/// The folder being renamed, while its dialog is open.
pub struct Renaming {
    project: String,
    folder: PathBuf,
    name: Entity<InputState>,
    working: bool,
    /// Why the core would not rename it, until the name is typed in again.
    refused: Option<SharedString>,
    _typed: Subscription,
}

impl Renaming {
    fn typed(&self, cx: &gpui_kit::App) -> String {
        self.name.read(cx).value().trim().to_owned()
    }

    fn renames(&self, name: &str) -> bool {
        !name.is_empty() && name != ui::path::file_name(&self.folder)
    }
}

/// A folder as the person reads it: under `~`, short of `SHOWN_PATH` letters.
fn shown(path: &Path) -> String {
    let home = ui::path::this_home();
    let path = ui::path::tilde(&path.to_string_lossy(), home.as_deref());
    ui::path::middle(&path, SHOWN_PATH)
}

impl Workbench {
    /// Asks what to call the folder of this host's project `id`.
    pub(crate) fn rename_folder(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = (self.projects_at(&Place::This).iter()).find(|held| held.id == id)
        else {
            return;
        };
        let (project, folder) = (project.id.clone(), project.path.clone());
        let name = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value(ui::path::file_name(&folder), window, cx);
            state.focus(window, cx);
            state.select_all(window, cx);
            state
        });
        let typed = cx.subscribe(&name, |bench, _, event: &InputEvent, cx| {
            if !matches!(event, InputEvent::Change) {
                return;
            }
            if let Some(renaming) = bench.overlays.renaming_folder.as_mut() {
                renaming.refused = None;
            }
            cx.notify();
        });
        self.overlays.renaming_folder = Some(Renaming {
            project,
            folder,
            name,
            working: false,
            refused: None,
            _typed: typed,
        });
        cx.notify();
    }

    fn close_rename(&mut self, cx: &mut Context<Self>) {
        self.overlays.renaming_folder = None;
        cx.notify();
    }

    fn rename_typed(&mut self, cx: &mut Context<Self>) {
        let Some(renaming) = self.overlays.renaming_folder.as_mut() else {
            return;
        };
        let name = renaming.typed(cx);
        if renaming.working || !renaming.renames(&name) {
            return;
        }
        renaming.working = true;
        renaming.refused = None;
        let project = renaming.project.clone();
        let asked =
            Target::here(&self.asks).request_typed::<call::RenameProject>(RenameProjectParams {
                project_id: Some(project.clone()),
                new_name: Some(name),
                ..RenameProjectParams::default()
            });
        cx.notify();
        cx.spawn(async move |bench, cx| {
            let answer = asked.await;
            let _ = bench.update(cx, |bench, cx| {
                let open = (bench.overlays.renaming_folder.as_mut())
                    .filter(|renaming| renaming.project == project);
                match (answer, open) {
                    (Ok(renamed), open) => {
                        if open.is_some() {
                            bench.overlays.renaming_folder = None;
                        }
                        let name = ui::path::file_name(&renamed.new_path);
                        let done = t!("Renamed folder to {name}", name = name);
                        bench.notify(toast::success(done), cx);
                    }
                    (Err(error), Some(renaming)) => {
                        renaming.working = false;
                        renaming.refused = Some(ui::sentence_case(&error).into());
                    }
                    (Err(error), None) => bench.notify(
                        toast::error(t!("The folder was not renamed: {error}", error = error))
                            .autohide(false),
                        cx,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Asks where the folder of this host's project `id` went after it was moved outside
    /// Sikemux, and points the project and all kept for it there.
    pub(crate) fn relocate_folder(&mut self, id: &str, cx: &mut Context<Self>) {
        let project = id.to_owned();
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(t!("Relocate").into()),
        });
        cx.spawn(async move |bench, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(folder) = paths.into_iter().next() else {
                return;
            };
            let asked = bench.update(cx, |bench, _| {
                Target::here(&bench.asks).request_typed::<call::RenameProject>(
                    RenameProjectParams {
                        project_id: Some(project),
                        new_path: Some(folder),
                        already_moved: true,
                        ..RenameProjectParams::default()
                    },
                )
            });
            let Ok(asked) = asked else {
                return;
            };
            let answer = asked.await;
            let _ = bench.update(cx, |bench, cx| match answer {
                Ok(moved) => {
                    let done = t!("Folder relocated to {path}", path = shown(&moved.new_path));
                    bench.notify(toast::success(done), cx);
                }
                Err(error) => bench.notify(
                    toast::error(t!("The folder was not relocated: {error}", error = error))
                        .autohide(false),
                    cx,
                ),
            });
        })
        .detach();
    }

    /// Takes what the window keeps by path along with the folders the core at `place` moved:
    /// open files with their unsaved edits, the file tree as the person opened it, and the
    /// Playbook tab where it was.
    pub(crate) fn follow_folders(
        &mut self,
        place: &Place,
        moved: &[(PathBuf, PathBuf)],
        cx: &mut Context<Self>,
    ) {
        let core = Target::new(&self.asks, place.clone());
        let in_front = self.place() == *place;
        for (from, to) in moved {
            crate::editor::renamed(self, place, from, to, cx);
            self.rename_desk_files(from, to, cx);
            self.files.follow(from, to, &core);
            if !in_front {
                continue;
            }
            let (old, new) = (from.to_string_lossy(), to.to_string_lossy());
            self.playbook_moved(&old, &new, cx);
            if let Some((folder, repo)) = self.git.picked.as_mut() {
                if let Some(at) = rebase_path_str(repo, from, to) {
                    *repo = at;
                }
                if *folder == old {
                    *folder = new.into_owned();
                }
            }
        }
    }
}

/// The folders that are somewhere else in `next` than in `prev`: each project's, and with them
/// each agent's worktree.
pub(crate) fn moved_folders(prev: &Workspace, next: &Workspace) -> Vec<(PathBuf, PathBuf)> {
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (at, project) in next.projects.iter().enumerate() {
        let was = (prev.projects.get(at))
            .filter(|was| was.id == project.id)
            .or_else(|| prev.projects.iter().find(|was| was.id == project.id));
        if let Some(was) = was.filter(|was| was.path != project.path) {
            moved.push((was.path.clone(), project.path.clone()));
        }
    }
    if moved.is_empty() {
        return moved;
    }
    for agent in &next.agents {
        let Some(worktree) = &agent.worktree else {
            continue;
        };
        let was = (prev.agents.iter())
            .find(|was| was.id == agent.id)
            .and_then(|was| was.worktree.as_ref())
            .filter(|was| was.path != worktree.path);
        let Some(was) = was else {
            continue;
        };
        let covered = (moved.iter())
            .any(|(from, to)| rebase_path(&was.path, from, to).as_ref() == Some(&worktree.path));
        if !covered {
            moved.push((was.path.clone(), worktree.path.clone()));
        }
    }
    moved
}

/// The dialog, while one is open.
pub fn view(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let renaming = bench.overlays.renaming_folder.as_ref()?;
    let t = Tokens::get(cx).clone();
    let name = renaming.typed(cx);
    let parent = renaming.folder.parent().unwrap_or(&renaming.folder);
    let becomes = div()
        .min_w_0()
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .text_color(t.text_tertiary)
        .child(ui::icon(Icon::Folder, 12.))
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_family(theme::mono_font())
                .text_size(theme::ui_text(TEXT_2XS))
                .child(shown(&parent.join(&name))),
        );
    let note = div()
        .text_size(theme::ui_text(TEXT_XS))
        .line_height(theme::ui_text(TEXT_LG))
        .text_color(t.text_tertiary)
        .child(t!(
            "Renames the folder on disk. Chats, memory, tasks and worktrees stay with it."
        ));
    let refused = renaming.refused.clone().map(|why| {
        div()
            .text_size(theme::ui_text(TEXT_XS))
            .line_height(theme::ui_text(TEXT_LG))
            .text_color(t.danger)
            .child(why)
    });
    let body = dialog::marked_body()
        .pt(SPACE_3)
        .gap(SPACE_2)
        .child(dialog::field(t!("Folder name"), &renaming.name, true, cx))
        .child(becomes)
        .child(note)
        .children(refused)
        .into_any_element();
    let this = cx.entity();
    let close: dialog::Answer = {
        let this = this.clone();
        Rc::new(move |_, cx| this.update(cx, |bench, cx| bench.close_rename(cx)))
    };
    let rename: dialog::Answer =
        Rc::new(move |_, cx| this.update(cx, |bench, cx| bench.rename_typed(cx)));
    let label = if renaming.working {
        t!("Renaming…")
    } else {
        t!("Rename")
    };
    let foot = dialog::hinted_foot(dialog::escape(t!("cancel"), cx), cx)
        .child(dialog::button(
            "rename-folder-cancel",
            t!("Cancel").into(),
            None,
            close.clone(),
            cx,
        ))
        .child(
            dialog::button(
                "rename-folder-yes",
                label.into(),
                Some(t.accent),
                rename.clone(),
                cx,
            )
            .disabled(!renaming.renames(&name))
            .busy(renaming.working),
        );
    let title = t!("Rename folder").into();
    Some(
        dialog::marked_sheet(Icon::Pencil, title, body, foot, rename, close, cx).into_any_element(),
    )
}
