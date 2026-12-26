//! The sheet that brings a shared project's repositories onto this host: cloned, or found
//! where the person already has them.

use std::collections::BTreeSet;
use std::path::Path;
use std::rc::Rc;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Context, InteractiveElement, IntoElement, ParentElement,
    PathPromptOptions, SharedString, Styled, Window,
};
use sikemux_calls::call;
use sikemux_calls::org_catalog::{OrgCatalogScanAndLinkParams, OrgCatalogScanAndLinkResult};
use sikemux_view::workspace::{AttachedRepo, ProjectInfo};

use crate::core::Target;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::org_projects::{check_list, check_row, elsewhere, short};
use crate::theme::{self, Tokens, SPACE_2, SPACE_3, TEXT_SM};
use crate::toast;
use crate::ui::{self, dialog, Clicks as _};
use crate::workbench::Workbench;

/// The repositories ticked to bring here, while the sheet asking is open.
pub struct GettingCode {
    place: Place,
    project: String,
    picked: BTreeSet<String>,
    search: Search,
}

/// Looking for the project's code in a folder the person chose.
enum Search {
    Idle,
    Looking(String),
    Said(String),
    Failed(String),
}

#[derive(Clone, Copy, PartialEq)]
enum Look {
    /// One folder that is a repository itself.
    One,
    /// Every repository a folder holds.
    Inside,
}

/// The repositories to begin with: the main one, or the first when none is marked, and any
/// already found on this host. The rest are the person's to add.
fn first_picked(project: &ProjectInfo) -> BTreeSet<String> {
    let main = (project.repos.iter())
        .find(|repo| repo.primary)
        .or(project.repos.first())
        .map(|repo| repo.id.as_str());
    let picked: BTreeSet<String> = elsewhere(project)
        .filter(|repo| Some(repo.id.as_str()) == main || repo.suggested_local_path.is_some())
        .map(|repo| repo.id.clone())
        .collect();
    match picked.is_empty() {
        true => (elsewhere(project).take(1))
            .map(|repo| repo.id.clone())
            .collect(),
        false => picked,
    }
}

fn picked<'a>(
    bench: &Workbench,
    getting: &GettingCode,
    project: &'a ProjectInfo,
) -> Vec<&'a AttachedRepo> {
    elsewhere(project)
        .filter(|repo| getting.picked.contains(&repo.id))
        .filter(|repo| !bench.repo_arriving(&project.id, &repo.id))
        .collect()
}

/// What a finished look through a folder has to say about `project` and its neighbours.
fn found_words(project: &str, root: &str, found: &OrgCatalogScanAndLinkResult) -> String {
    let fresh = |here: bool| {
        (found.linked.iter())
            .filter(|repo| !repo.already_linked && (repo.project_id == project) == here)
            .count()
    };
    match (fresh(true), fresh(false)) {
        (0, 0) if found.scanned_repos == 0 => t!("No repositories in {folder}.", folder = root),
        (0, 0) => t!("Nothing new to link in {folder}.", folder = root),
        (here, 0) => t!("Linked {count} from {folder}.", count = here, folder = root),
        (0, others) => t!("Linked {count} in your other projects.", count = others),
        (here, others) => t!(
            "Linked {here} here and {others} in your other projects.",
            here = here,
            others = others
        ),
    }
}

impl Workbench {
    /// Asks which of the project's repositories to bring here.
    pub(crate) fn choose_code(&mut self, project: &ProjectInfo, cx: &mut Context<Self>) {
        self.overlays.getting_code = Some(GettingCode {
            place: self.place(),
            project: project.id.clone(),
            picked: first_picked(project),
            search: Search::Idle,
        });
        cx.notify();
    }

    fn code_sheet_is_for(&self, place: &Place, project: &str) -> bool {
        (self.overlays.getting_code.as_ref())
            .is_some_and(|getting| getting.project == project && &getting.place == place)
    }

    fn close_code(&mut self, cx: &mut Context<Self>) {
        self.overlays.getting_code = None;
        cx.notify();
    }

    fn get_picked(&mut self, cx: &mut Context<Self>) {
        let Some(getting) = self.overlays.getting_code.as_ref() else {
            return;
        };
        let Some(project) = (self.project_on(&getting.place, &getting.project)).cloned() else {
            return self.close_code(cx);
        };
        let picked: Vec<_> = picked(self, getting, &project)
            .into_iter()
            .cloned()
            .collect();
        if picked.is_empty() {
            return;
        }
        self.close_code(cx);
        self.get_repos(&project, picked, cx);
    }

    /// Says how looking for the project's code goes, in a toast once the sheet is closed.
    fn say_of_code(
        &mut self,
        place: &Place,
        project: &str,
        search: Search,
        cx: &mut Context<Self>,
    ) {
        let open = self.overlays.getting_code.as_mut();
        match open.filter(|getting| getting.project == project && &getting.place == place) {
            Some(getting) => getting.search = search,
            None => match search {
                Search::Idle | Search::Looking(_) => {}
                Search::Said(words) => self.notify(toast::success(words), cx),
                Search::Failed(words) => self.notify(toast::error(words), cx),
            },
        }
        cx.notify();
    }

    /// Asks for a folder, then links what it holds of the organization's code.
    fn look_for_code(&mut self, look: Look, cx: &mut Context<Self>) {
        let Some(getting) = self.overlays.getting_code.as_ref() else {
            return;
        };
        let project = getting.project.clone();
        let Some(org) = (self.project_on(&getting.place, &project))
            .and_then(|project| Some(project.org_project.as_ref()?.org_id.clone()))
        else {
            return;
        };
        let place = getting.place.clone();
        let target = Target::new(&self.asks, place.clone());
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(match look {
                Look::One => t!("Link").into(),
                Look::Inside => t!("Scan").into(),
            }),
        });
        cx.spawn(async move |bench, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let Some(root) = paths.into_iter().next() else {
                return;
            };
            let folder = short(&root.to_string_lossy());
            let _ = bench.update(cx, |bench, cx| {
                bench.say_of_code(&place, &project, Search::Looking(folder.clone()), cx)
            });
            let found = target
                .request_typed::<call::OrgCatalogScanAndLink>(OrgCatalogScanAndLinkParams {
                    root_dir: root.clone(),
                    org_id: Some(org),
                    max_depth: (look == Look::One).then_some(0),
                    dry_run: look == Look::One,
                })
                .await;
            let _ = bench.update(cx, |bench, cx| match (found, look) {
                (Err(error), _) => bench.say_of_code(&place, &project, Search::Failed(error), cx),
                (Ok(found), Look::One) => {
                    bench.link_found(&place, &project, &root, &folder, &found, cx)
                }
                (Ok(found), Look::Inside) => {
                    bench.linked_inside(&place, &project, &folder, &found, cx)
                }
            });
        })
        .detach();
    }

    /// Links `root` as the repository of `project` it was found to be.
    fn link_found(
        &mut self,
        place: &Place,
        project_id: &str,
        root: &Path,
        folder: &str,
        found: &OrgCatalogScanAndLinkResult,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.project_on(place, project_id).cloned() else {
            return;
        };
        let matched = (found.linked.iter()).find(|repo| repo.project_id == project_id);
        let missing = matched.and_then(|matched| {
            elsewhere(&project)
                .find(|repo| repo.org_repo_id.as_deref() == Some(matched.org_repo_id.as_str()))
        });
        let refused = match (missing, matched) {
            (Some(repo), _) => {
                let mut repo = repo.clone();
                repo.suggested_local_path = Some(root.to_string_lossy().into_owned());
                let last = elsewhere(&project).count() == 1;
                self.say_of_code(place, project_id, Search::Idle, cx);
                if last && self.code_sheet_is_for(place, project_id) {
                    self.close_code(cx);
                }
                return self.get_repos(&project, vec![repo], cx);
            }
            (None, Some(matched)) => t!(
                "{name} is here already, at {folder}.",
                name = matched.repo_alias,
                folder = short(&matched.path.to_string_lossy())
            ),
            (None, None) if found.scanned_repos == 0 => {
                t!("{folder} isn't a repository.", folder = folder)
            }
            (None, None) => t!(
                "{folder} isn't one of {name}'s repositories.",
                folder = folder,
                name = project.name
            ),
        };
        self.say_of_code(place, project_id, Search::Failed(refused), cx);
    }

    fn linked_inside(
        &mut self,
        place: &Place,
        project: &str,
        folder: &str,
        found: &OrgCatalogScanAndLinkResult,
        cx: &mut Context<Self>,
    ) {
        self.refresh_git_repos(cx);
        let words = found_words(project, folder, found);
        let more = (self.project_on(place, project)).is_some_and(|project| {
            elsewhere(project).any(|repo| {
                !(found.linked.iter())
                    .any(|linked| Some(&linked.org_repo_id) == repo.org_repo_id.as_ref())
            })
        });
        if !more && self.code_sheet_is_for(place, project) {
            self.close_code(cx);
        }
        self.say_of_code(place, project, Search::Said(words), cx);
    }
}

/// A way to bring code from a folder rather than a clone.
fn folder_row(
    id: &'static str,
    icon: Icon,
    label: &'static str,
    busy: bool,
    look: Look,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let this = cx.entity();
    div()
        .id(id)
        .h(px(32.))
        .mx(px(-8.))
        .px(px(8.))
        .rounded(theme::radius_2())
        .flex()
        .items_center()
        .gap(SPACE_2)
        .text_size(theme::ui_text(TEXT_SM))
        .text_color(if busy {
            t.text_tertiary
        } else {
            t.text_secondary
        })
        .when(!busy, |row| {
            row.hover(move |row| row.bg(t.surface_hover).text_color(t.text_primary))
                .clicks(move |_, _, cx| this.update(cx, |bench, cx| bench.look_for_code(look, cx)))
        })
        .child(ui::icon(icon, 14.).flex_none())
        .child(label)
        .into_any_element()
}

fn repo_row(
    getting: &GettingCode,
    arriving: bool,
    repo: &AttachedRepo,
    several: bool,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let here = repo.path.is_some();
    let main = repo.primary && several;
    let aside: Option<SharedString> = match (&repo.path, &repo.suggested_local_path) {
        (Some(_), _) => Some(t!("Here already").into()),
        _ if arriving => Some(t!("Arriving…").into()),
        (None, Some(path)) if main => Some(t!("Main, links {path}", path = short(path)).into()),
        (None, Some(path)) => Some(t!("Links {path}", path = short(path)).into()),
        (None, None) => main.then(|| t!("Main").into()),
    };
    let (this, id) = (cx.entity(), repo.id.clone());
    check_row(
        format!("get-code-{}", repo.id),
        repo.name.clone(),
        aside,
        here || arriving || getting.picked.contains(&repo.id),
        here || arriving,
        move |cx: &mut App| {
            let id = id.clone();
            this.update(cx, |bench, cx| {
                if let Some(getting) = bench.overlays.getting_code.as_mut() {
                    if !getting.picked.remove(&id) {
                        getting.picked.insert(id);
                    }
                }
                cx.notify();
            })
        },
        cx,
    )
}

pub fn view(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let getting = bench.overlays.getting_code.as_ref()?;
    let project = bench.project_on(&getting.place, &getting.project)?;
    let this = cx.entity();
    let several = project.repos.len() > 1;
    let rows: Vec<_> = (project.repos.iter())
        .map(|repo| {
            let arriving = bench.repo_arriving(&project.id, &repo.id);
            repo_row(getting, arriving, repo, several, cx)
        })
        .collect();
    let busy = matches!(getting.search, Search::Looking(_));
    let danger = Tokens::get(cx).danger;
    let note = match &getting.search {
        Search::Idle => dialog::fine_print(t!("Keep working while they arrive."), cx),
        Search::Looking(folder) => {
            div()
                .text_size(theme::ui_text(TEXT_SM))
                .child(ui::shimmer::shimmer(
                    "get-code-looking",
                    t!("Looking in {folder}…", folder = folder),
                ))
        }
        Search::Said(words) => dialog::fine_print(words, cx),
        Search::Failed(words) => dialog::fine_print(words, cx).text_color(danger),
    };
    // Only this host's folders can be picked with its own dialog.
    let folders = (getting.place == Place::This).then(|| {
        div()
            .flex()
            .flex_col()
            .child(folder_row(
                "get-code-link",
                Icon::Link,
                t!("Link existing folder…"),
                busy,
                Look::One,
                cx,
            ))
            .child(folder_row(
                "get-code-scan",
                Icon::Search,
                t!("Scan a folder for existing checkouts…"),
                busy,
                Look::Inside,
                cx,
            ))
    });
    let body = dialog::marked_body()
        .pt(SPACE_2)
        .gap(SPACE_3)
        .child(check_list("get-code-list", rows, cx))
        .children(folders)
        .child(note)
        .into_any_element();
    let close: dialog::Answer = {
        let this = this.clone();
        Rc::new(move |_: &mut Window, cx| this.update(cx, |bench, cx| bench.close_code(cx)))
    };
    let get: dialog::Answer =
        Rc::new(move |_, cx| this.update(cx, |bench, cx| bench.get_picked(cx)));
    let count = picked(bench, getting, project).len();
    let label = match count {
        0 => t!("Get repositories").to_owned(),
        1 => t!("Get 1 repository").to_owned(),
        count => t!("Get {count} repositories", count = count),
    };
    let accent = Tokens::get(cx).accent;
    let foot = dialog::hinted_foot(dialog::escape(t!("cancel"), cx), cx)
        .child(dialog::button(
            "get-code-cancel",
            t!("Cancel").into(),
            None,
            close.clone(),
            cx,
        ))
        .child(
            dialog::button("get-code-yes", label.into(), Some(accent), get.clone(), cx)
                .disabled(count == 0 || busy),
        );
    let title = t!("Get the code for {name}", name = project.name).into();
    Some(dialog::marked_sheet(Icon::Download, title, body, foot, get, close, cx).into_any_element())
}
