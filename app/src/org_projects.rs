//! Projects an organization shares: how one is marked, what its person may do in it, and
//! bringing the repositories it lists onto this computer.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::Disableable;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Context, Div, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, PathPromptOptions, SharedString, StatefulInteractiveElement, Styled, Window,
};
use sikemux_calls::call;
use sikemux_calls::org_catalog::{
    OrgCatalogCloneRepoParams, OrgCatalogConnectProjectParams, OrgCatalogKeepLocalParams,
    OrgCatalogLinkRepoParams,
};
use sikemux_calls::workspace::RemoveProjectParams;
use sikemux_view::org_catalog::OrgSyncState;
use sikemux_view::workspace::{AttachedRepo, ProjectInfo};

use crate::core::Target;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::theme::{
    self, radius_1, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_3, TEXT_2XS_H, TEXT_SM, TEXT_XS,
};
use crate::toast;
use crate::ui::{self, dialog, Button, Clicks as _, Variant};
use crate::workbench::Workbench;

/// What the person may do in a project.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    /// Everything: it is their own, or their role in it changes things.
    Open,
    View,
    Archived,
    /// The organization no longer shares it with them.
    Gone,
}

impl Access {
    pub(crate) fn of(project: &ProjectInfo) -> Self {
        let Some(link) = &project.org_project else {
            return Self::Open;
        };
        match link.org_sync_state {
            OrgSyncState::Revoked => Self::Gone,
            OrgSyncState::Archived => Self::Archived,
            OrgSyncState::Active if link.is_viewer() => Self::View,
            OrgSyncState::Active => Self::Open,
        }
    }

    pub(crate) fn ended(self) -> bool {
        matches!(self, Self::Archived | Self::Gone)
    }

    fn word(self) -> Option<&'static str> {
        match self {
            Self::Open => None,
            Self::View => Some(t!("View only")),
            Self::Archived => Some(t!("Archived")),
            Self::Gone => Some(t!("Not shared any more")),
        }
    }
}

/// The organization `project` is shared with, by id and name.
pub(crate) fn org_of<'a>(
    bench: &'a Workbench,
    project: &'a ProjectInfo,
) -> Option<(&'a str, &'a str)> {
    let shared = (project.shared.as_ref())
        .filter(|shared| !shared.name.is_empty())
        .map(|shared| (shared.org.as_str(), shared.name.as_str()));
    shared.or_else(|| {
        let id = project.org_project.as_ref()?.org_id.as_str();
        Some((id, crate::servers::org_name(bench, id)?))
    })
}

/// The word beside a project's name when the person can't do everything in it.
pub(crate) fn access_tag(project: &ProjectInfo, cx: &App) -> Option<Div> {
    Access::of(project).word().map(|word| tag(word, cx))
}

pub(crate) fn tag(word: impl Into<SharedString>, cx: &App) -> Div {
    let t = Tokens::get(cx);
    div()
        .flex_none()
        .px(px(6.))
        .py(px(1.))
        .rounded(radius_1())
        .border(theme::border())
        .border_color(t.border_strong)
        .text_size(theme::ui_text(TEXT_2XS_H))
        .text_color(t.text_secondary)
        .child(word.into())
}

/// The line that says why a project is quieter than the person's own, with what they can do.
pub(crate) fn access_line(
    bench: &Workbench,
    project: &ProjectInfo,
    this: &Entity<Workbench>,
    cx: &App,
) -> Option<AnyElement> {
    let t = Tokens::get(cx);
    let access = Access::of(project);
    let (icon, words) = match access {
        Access::Open => return None,
        Access::View => (
            Icon::Eye,
            t!("Read everything and chat with your own agents. Contributors change tasks, asks and decisions.").to_owned(),
        ),
        Access::Archived => (
            Icon::Pause,
            match org_of(bench, project) {
                Some((_, org)) => t!("Archived in {org}. Your chats still work. What the team shared is read-only and no longer updates.", org = org),
                None => t!("Your chats still work. What the team shared is read-only and no longer updates.").to_owned(),
            },
        ),
        Access::Gone => (
            Icon::Lock,
            t!("You're not in this project any more. Your chats and folders stay here.").to_owned(),
        ),
    };
    let actions = (access == Access::Gone).then(|| {
        let (keep, drop) = (this.clone(), this.clone());
        let (kept, dropped) = (project.id.clone(), project.path.clone());
        div()
            .flex()
            .flex_none()
            .gap(SPACE_1)
            .child(
                Button::new("org-gone-remove", t!("Remove from rail"), Variant::Ghost)
                    .sized(24., 9., TEXT_XS)
                    .on_click(move |_, _, cx| {
                        let path = dropped.clone();
                        drop.update(cx, |bench, cx| bench.remove_ended(path, cx));
                    }),
            )
            .child(
                Button::new("org-gone-keep", t!("Keep as my own"), Variant::Outline)
                    .sized(24., 9., TEXT_XS)
                    .on_click(move |_, _, cx| {
                        keep.update(cx, |bench, cx| bench.keep_as_own(&kept, cx));
                    }),
            )
    });
    Some(
        div()
            .min_h(px(40.))
            .py(SPACE_1H)
            .flex()
            .items_center()
            .gap(SPACE_2)
            .text_size(theme::ui_text(TEXT_SM))
            .text_color(t.text_secondary)
            .child(ui::icon(icon, 14.).flex_none().text_color(t.text_tertiary))
            .child(div().flex_1().min_w_0().child(words))
            .children(actions)
            .into_any_element(),
    )
}

/// The repositories of `project` this computer has no copy of.
pub(crate) fn elsewhere(project: &ProjectInfo) -> impl Iterator<Item = &AttachedRepo> {
    (project.repos.iter()).filter(|repo| repo.path.is_none() && repo.org_repo_id.is_some())
}

impl Workbench {
    pub(crate) fn repo_arriving(&self, project: &str, repo: &str) -> bool {
        (self.repos_arriving.iter()).any(|(held, id)| held == project && id == repo)
    }

    /// Clones or links `repos` of an organization's project one after another.
    pub(crate) fn get_repos(
        &mut self,
        project: &ProjectInfo,
        repos: Vec<AttachedRepo>,
        cx: &mut Context<Self>,
    ) {
        let Some(link) = &project.org_project else {
            return;
        };
        let (org_id, org_project) = (link.org_id.clone(), link.org_project_id.clone());
        let target = self.target();
        let project = project.id.clone();
        let repos: Vec<_> = repos
            .into_iter()
            .filter(|repo| (self.repos_arriving).insert((project.clone(), repo.id.clone())))
            .collect();
        self.parts.redraw_stage(cx);
        cx.spawn(async move |bench, cx| {
            let mut here = Vec::new();
            let mut refused = Vec::new();
            for repo in repos {
                let answer = match (&repo.suggested_local_path, &repo.org_repo_id) {
                    (Some(path), Some(id)) => target
                        .request_typed::<call::OrgCatalogLinkRepo>(OrgCatalogLinkRepoParams {
                            project_id: project.clone(),
                            org_repo_id: id.clone(),
                            path: Some(PathBuf::from(path)),
                            scan: false,
                        })
                        .await
                        .map(|_| ()),
                    _ => target
                        .request_typed::<call::OrgCatalogCloneRepo>(OrgCatalogCloneRepoParams {
                            org_id: org_id.clone(),
                            project_id: org_project.clone(),
                            local_project_id: Some(project.clone()),
                            repo_id: repo.org_repo_id.clone(),
                            repo_alias: Some(repo.name.clone()),
                            space: None,
                            target_dir: None,
                        })
                        .await
                        .map(|_| ()),
                };
                match answer {
                    Ok(()) => here.push(repo.clone()),
                    Err(error) => refused.push((repo.name.clone(), error)),
                }
                let key = (project.clone(), repo.id.clone());
                let _ = bench.update(cx, |bench, cx| {
                    bench.repos_arriving.remove(&key);
                    bench.parts.redraw_stage(cx);
                });
            }
            let _ = bench.update(cx, |bench, cx| {
                bench.refresh_git_repos(cx);
                let said = match here.as_slice() {
                    [] => None,
                    [only] => Some(match &only.suggested_local_path {
                        Some(path) => t!("Linked {path}", path = short(path)),
                        None => t!("Cloned {name}", name = only.name),
                    }),
                    many => Some(t!("{count} repositories are here.", count = many.len())),
                };
                if let Some(said) = said {
                    bench.notify(toast::success(said), cx);
                }
                for (name, error) in refused {
                    let said = t!("Didn't get {name}: {error}", name = name, error = error);
                    bench.notify(toast::error(said).autohide(false), cx);
                }
            });
        })
        .detach();
    }

    /// Asks where the person already has `repo`, and works from that folder.
    pub(crate) fn link_repo_folder(
        &mut self,
        project: &ProjectInfo,
        repo: &AttachedRepo,
        cx: &mut Context<Self>,
    ) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(t!("Link").into()),
        });
        let (project, mut repo) = (project.clone(), repo.clone());
        cx.spawn(async move |bench, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            repo.suggested_local_path =
                (paths.first()).map(|path| path.to_string_lossy().into_owned());
            if repo.suggested_local_path.is_some() {
                let _ = bench.update(cx, |bench, cx| bench.get_repos(&project, vec![repo], cx));
            }
        })
        .detach();
    }

    fn keep_as_own(&mut self, project: &str, cx: &mut Context<Self>) {
        let asked =
            (self.target()).request_typed::<call::OrgCatalogKeepLocal>(OrgCatalogKeepLocalParams {
                project_id: project.to_owned(),
            });
        self.report(
            asked,
            t!("The project was not kept"),
            |bench, kept: ProjectInfo, cx| {
                let said = t!("{name} is your own project now.", name = kept.name);
                bench.notify(toast::success(said), cx);
            },
            cx,
        );
    }

    fn remove_ended(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let asked = (self.target()).request_typed::<call::RemoveProject>(RemoveProjectParams {
            path,
            project_id: None,
        });
        self.report(
            asked,
            t!("The project was not removed"),
            |bench, _, cx| {
                let said = t!("Removed from the rail. Your folders are still on disk.");
                bench.notify(toast::success(said), cx);
            },
            cx,
        );
    }

    /// Asks which of the project's repositories to bring here; all of them to begin with.
    pub(crate) fn choose_code(&mut self, project: &ProjectInfo, cx: &mut Context<Self>) {
        self.overlays.getting_code = Some(GettingCode {
            place: self.place(),
            project: project.id.clone(),
            picked: elsewhere(project).map(|repo| repo.id.clone()).collect(),
        });
        cx.notify();
    }

    /// Asks whether the project is the one its organization already has, or another.
    pub(crate) fn ask_connect(&mut self, place: Place, project: &str, cx: &mut Context<Self>) {
        self.overlays.connecting_project = Some(Connecting {
            place,
            project: project.to_owned(),
            separate: false,
        });
        cx.notify();
    }

    fn close_connect(&mut self, cx: &mut Context<Self>) {
        self.overlays.connecting_project = None;
        cx.notify();
    }

    fn connect_picked(&mut self, cx: &mut Context<Self>) {
        let Some(connecting) = self.overlays.connecting_project.take() else {
            return;
        };
        cx.notify();
        let Some((folder, hint)) = (self.project_on(&connecting.place, &connecting.project))
            .and_then(|project| {
                let folder = project.path.to_string_lossy().into_owned();
                Some((folder, project.org_match_hint.clone()?))
            })
        else {
            return;
        };
        if connecting.separate {
            let org = Some(hint.org_id);
            return crate::task_share::share_project(self, connecting.place, folder, org, None, cx);
        }
        let org = crate::servers::org_name(self, &hint.org_id).map(str::to_owned);
        let asked = Target::new(&self.asks, connecting.place)
            .request_typed::<call::OrgCatalogConnectProject>(OrgCatalogConnectProjectParams {
                local_project_id: connecting.project,
                org_id: hint.org_id,
                org_project_id: hint.org_project_id,
            });
        self.report(
            asked,
            t!("The project was not connected"),
            move |bench, _, cx| {
                bench.refresh_git_repos(cx);
                let org = org.unwrap_or(hint.org_project_name);
                bench.notify(toast::success(t!("Connected to {org}", org = org)), cx);
            },
            cx,
        );
    }

    fn close_code(&mut self, cx: &mut Context<Self>) {
        self.overlays.getting_code = None;
        cx.notify();
    }

    fn get_picked(&mut self, cx: &mut Context<Self>) {
        let Some(getting) = self.overlays.getting_code.take() else {
            return;
        };
        cx.notify();
        let Some(project) = (self.project_on(&getting.place, &getting.project)).cloned() else {
            return;
        };
        let picked = elsewhere(&project)
            .filter(|repo| getting.picked.contains(&repo.id))
            .cloned()
            .collect();
        self.get_repos(&project, picked, cx);
    }
}

/// The repositories ticked to bring here, while the sheet asking is open.
pub struct GettingCode {
    place: Place,
    project: String,
    picked: BTreeSet<String>,
}

/// A project whose organization has one like it, while the sheet asks if they are the same.
pub struct Connecting {
    place: Place,
    project: String,
    separate: bool,
}

pub fn connect_view(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let connecting = bench.overlays.connecting_project.as_ref()?;
    let project = bench.project_on(&connecting.place, &connecting.project)?;
    let hint = project.org_match_hint.as_ref()?;
    let org = crate::servers::org_name(bench, &hint.org_id)?;
    let this = cx.entity();
    let offered = [
        (
            t!("Link {name}", name = project.name).into(),
            t!(
                "One project in your rail, shared with {org}. Nothing is copied or cloned.",
                org = org
            )
            .into(),
        ),
        (
            t!("Make a separate project").into(),
            t!(
                "{org} gets a second one, with this project's tasks and decisions.",
                org = org
            )
            .into(),
        ),
    ];
    let pick = {
        let this = this.clone();
        move |at: usize, cx: &mut App| {
            this.update(cx, |bench, cx| {
                if let Some(connecting) = bench.overlays.connecting_project.as_mut() {
                    connecting.separate = at == 1;
                }
                cx.notify();
            })
        }
    };
    let picked = usize::from(connecting.separate);
    let body = dialog::marked_body()
        .pt(SPACE_2)
        .child(dialog::choices("connect-as", offered, picked, pick, cx))
        .into_any_element();
    let close: dialog::Answer = {
        let this = this.clone();
        Rc::new(move |_: &mut Window, cx| this.update(cx, |bench, cx| bench.close_connect(cx)))
    };
    let connect: dialog::Answer =
        Rc::new(move |_, cx| this.update(cx, |bench, cx| bench.connect_picked(cx)));
    let accent = Tokens::get(cx).accent;
    let foot = dialog::hinted_foot(dialog::escape(t!("cancel"), cx), cx)
        .child(dialog::button(
            "connect-cancel",
            t!("Cancel").into(),
            None,
            close.clone(),
            cx,
        ))
        .child(dialog::button(
            "connect-yes",
            t!("Connect").into(),
            Some(accent),
            connect.clone(),
            cx,
        ));
    let title = t!(
        "{org} already has {name}",
        org = org,
        name = hint.org_project_name
    )
    .into();
    Some(dialog::marked_sheet(Icon::Link, title, body, foot, connect, close, cx).into_any_element())
}

fn short(path: &str) -> String {
    let home = ui::path::this_home();
    ui::path::tilde(path, home.as_deref())
}

pub fn view(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let getting = bench.overlays.getting_code.as_ref()?;
    let project = bench.project_on(&getting.place, &getting.project)?;
    let this = cx.entity();
    let rows: Vec<_> = (project.repos.iter())
        .map(|repo| {
            let on = getting.picked.contains(&repo.id);
            let aside = match (&repo.path, &repo.suggested_local_path) {
                (Some(_), _) => Some(t!("Here already").into()),
                (None, Some(path)) => Some(t!("Links {path}", path = short(path)).into()),
                (None, None) => None,
            };
            let (this, id) = (this.clone(), repo.id.clone());
            check_row(
                format!("get-code-{}", repo.id),
                repo.name.clone(),
                aside,
                on || repo.path.is_some(),
                repo.path.is_some(),
                move |cx| {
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
        })
        .collect();
    let note = t!("Keep working while they arrive.");
    let body = dialog::marked_body()
        .pt(SPACE_2)
        .gap(SPACE_3)
        .child(check_list("get-code-list", rows, cx))
        .child(dialog::fine_print(note, cx))
        .into_any_element();
    let close: dialog::Answer = {
        let this = this.clone();
        Rc::new(move |_: &mut Window, cx| this.update(cx, |bench, cx| bench.close_code(cx)))
    };
    let get: dialog::Answer =
        Rc::new(move |_, cx| this.update(cx, |bench, cx| bench.get_picked(cx)));
    let count = getting.picked.len();
    let label = match count {
        1 => t!("Get 1 repository").to_owned(),
        count => t!("Get {count} repositories", count = count),
    };
    let t = Tokens::get(cx);
    let foot = dialog::hinted_foot(dialog::escape(t!("cancel"), cx), cx)
        .child(dialog::button(
            "get-code-cancel",
            t!("Cancel").into(),
            None,
            close.clone(),
            cx,
        ))
        .child(
            dialog::button(
                "get-code-yes",
                label.into(),
                Some(t.accent),
                get.clone(),
                cx,
            )
            .disabled(count == 0),
        );
    let title = t!("Get the code for {name}", name = project.name).into();
    Some(dialog::marked_sheet(Icon::Download, title, body, foot, get, close, cx).into_any_element())
}

/// A list of things to tick, scrolling once it is long.
pub(crate) fn check_list(id: &'static str, rows: Vec<AnyElement>, cx: &App) -> AnyElement {
    let line = Tokens::get(cx).border;
    div()
        .id(id)
        .max_h(px(226.))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .children(rows.into_iter().enumerate().map(|(at, row)| {
            div()
                .flex_none()
                .when(at > 0, |held| {
                    held.border_t(theme::border()).border_color(line)
                })
                .child(row)
        }))
        .into_any_element()
}

pub(crate) fn check_row(
    id: String,
    name: impl Into<SharedString>,
    aside: Option<SharedString>,
    on: bool,
    fixed: bool,
    toggle: impl Fn(&mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let toggle = Rc::new(toggle);
    let whole = toggle.clone();
    div()
        .id(SharedString::from(format!("{id}-row")))
        .h(px(32.))
        .flex()
        .items_center()
        .gap(SPACE_2)
        .when(!fixed, |row| row.clicks(move |_, _, cx| whole(cx)))
        .child(
            Checkbox::new(SharedString::from(id))
                .checked(on)
                .disabled(fixed)
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    toggle(cx)
                }),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(theme::ui_text(TEXT_SM))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if fixed {
                    t.text_tertiary
                } else {
                    t.text_primary
                })
                .child(name.into()),
        )
        .children(aside.map(|aside| {
            div()
                .flex_none()
                .max_w(px(210.))
                .truncate()
                .text_size(theme::ui_text(TEXT_2XS_H))
                .text_color(t.text_tertiary)
                .child(aside)
        }))
        .into_any_element()
}
