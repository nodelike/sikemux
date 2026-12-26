//! Projects an organization shares: how one is marked, what its person may do in it, and
//! bringing the repositories it lists onto this host.

use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::Disableable;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Context, Entity, FontWeight, InteractiveElement, IntoElement,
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
use crate::theme::{self, Tokens, SPACE_1, SPACE_1H, SPACE_2, TEXT_2XS_H, TEXT_SM, TEXT_XS};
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

/// The organization whose catalog `project` is in, by id and name.
pub(crate) fn org_of<'a>(
    bench: &'a Workbench,
    project: &'a ProjectInfo,
) -> Option<(&'a str, &'a str)> {
    let link = project.org_project.as_ref()?;
    let name = crate::servers::org_name(bench, &link.org_id).or(link.org_name.as_deref())?;
    Some((&link.org_id, name))
}

/// The word beside a project's name when the person can't do everything in it.
pub(crate) fn access_tag(project: &ProjectInfo) -> Option<ui::Tag> {
    Access::of(project).word().map(ui::Tag::new)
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
    let actions = access.ended().then(|| {
        let place = bench.place();
        let (keep, drop) = (this.clone(), this.clone());
        let (kept, dropped) = (project.id.clone(), project.clone());
        let (keep_at, drop_at) = (place.clone(), place);
        div()
            .flex()
            .flex_none()
            .gap(SPACE_1)
            .child(
                Button::new("org-gone-remove", t!("Remove from rail"), Variant::Ghost)
                    .sized(24., 9., TEXT_XS)
                    .on_click(move |_, _, cx| {
                        drop.update(cx, |bench, cx| {
                            bench.remove_ended(drop_at.clone(), &dropped, cx)
                        });
                    }),
            )
            .child(
                Button::new("org-gone-keep", t!("Keep as my own"), Variant::Outline)
                    .sized(24., 9., TEXT_XS)
                    .on_click(move |_, _, cx| {
                        keep.update(cx, |bench, cx| {
                            bench.keep_as_own(keep_at.clone(), &kept, false, cx)
                        });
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

/// The repositories of `project` this host has no copy of.
pub(crate) fn elsewhere(project: &ProjectInfo) -> impl Iterator<Item = &AttachedRepo> {
    (project.repos.iter()).filter(|repo| repo.path.is_none() && repo.org_repo_id.is_some())
}

impl Workbench {
    pub(crate) fn repo_arriving(&self, project: &str, repo: &str) -> bool {
        (self.repos_arriving.iter()).any(|(held, id)| held == project && id == repo)
    }

    fn repos_arriving_moved(&self, cx: &mut Context<Self>) {
        self.parts.redraw_stage(cx);
        self.parts.redraw(&self.parts.agents, cx);
    }

    /// Clones or links `repos` of an organization's project one after another.
    pub(crate) fn get_repos(
        &mut self,
        place: Place,
        project: &ProjectInfo,
        repos: Vec<AttachedRepo>,
        cx: &mut Context<Self>,
    ) {
        let Some(link) = &project.org_project else {
            return;
        };
        let (org_id, org_project) = (link.org_id.clone(), link.org_project_id.clone());
        let target = Target::new(&self.asks, place);
        let project = project.id.clone();
        let repos: Vec<_> = repos
            .into_iter()
            .filter(|repo| (self.repos_arriving).insert((project.clone(), repo.id.clone())))
            .collect();
        self.repos_arriving_moved(cx);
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
                    bench.repos_arriving_moved(cx);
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
        let (place, project, mut repo) = (self.place(), project.clone(), repo.clone());
        cx.spawn(async move |bench, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            repo.suggested_local_path =
                (paths.first()).map(|path| path.to_string_lossy().into_owned());
            if repo.suggested_local_path.is_some() {
                let _ = bench.update(cx, |bench, cx| {
                    bench.get_repos(place, &project, vec![repo], cx)
                });
            }
        })
        .detach();
    }

    /// Takes the project out of its organization's catalog on this computer. `disconnect` is
    /// needed while the organization still shares it.
    pub(crate) fn keep_as_own(
        &mut self,
        place: Place,
        project: &str,
        disconnect: bool,
        cx: &mut Context<Self>,
    ) {
        let asked = Target::new(&self.asks, place).request_typed::<call::OrgCatalogKeepLocal>(
            OrgCatalogKeepLocalParams {
                project_id: project.to_owned(),
                disconnect,
            },
        );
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

    pub(crate) fn remove_ended(
        &mut self,
        place: Place,
        project: &ProjectInfo,
        cx: &mut Context<Self>,
    ) {
        let asked = Target::new(&self.asks, place).request_typed::<call::RemoveProject>(
            RemoveProjectParams {
                path: project.path.clone(),
                project_id: Some(project.id.clone()),
            },
        );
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

    /// Asks whether the project is the one its organization already has, or another.
    pub(crate) fn ask_connect(&mut self, place: Place, project: &str, cx: &mut Context<Self>) {
        self.overlays.connecting_project = Some(Connecting {
            place,
            project: project.to_owned(),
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
        let Some(hint) = (self.project_on(&connecting.place, &connecting.project))
            .and_then(|project| project.org_match_hint.clone())
        else {
            return;
        };
        let into = (hint.org_id, hint.org_project_id, hint.org_project_name);
        self.connect_project(connecting.place, connecting.project, into, cx);
    }

    /// Makes local project `project` the organization's project `into`: its org, id and name.
    pub(crate) fn connect_project(
        &mut self,
        place: Place,
        project: String,
        into: (String, String, String),
        cx: &mut Context<Self>,
    ) {
        let (org_id, org_project_id, name) = into;
        let asked = Target::new(&self.asks, place).request_typed::<call::OrgCatalogConnectProject>(
            OrgCatalogConnectProjectParams {
                local_project_id: project,
                org_id,
                org_project_id,
            },
        );
        self.report(
            asked,
            t!("The project was not connected"),
            move |bench, _, cx| {
                bench.refresh_git_repos(cx);
                bench.notify(toast::success(t!("Linked to {name}", name = name)), cx);
            },
            cx,
        );
    }
}

/// A project whose organization has one like it, while the sheet asks if they are the same.
pub struct Connecting {
    place: Place,
    project: String,
}

impl Connecting {
    /// Whether there is still something to ask about: the project may leave the rail, or its
    /// match go away, while the sheet is open.
    pub(crate) fn stands(&self, bench: &Workbench) -> bool {
        (bench.project_on(&self.place, &self.project))
            .is_some_and(|project| project.org_match_hint.is_some())
    }
}

pub fn connect_view(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let connecting = bench.overlays.connecting_project.as_ref()?;
    let project = bench.project_on(&connecting.place, &connecting.project)?;
    let hint = project.org_match_hint.as_ref()?;
    let org =
        crate::servers::org_name(bench, &hint.org_id).unwrap_or_else(|| t!("Your organization"));
    let this = cx.entity();
    let words = t!(
        "Linking {name} makes them one project in your rail, shared with {org}. Nothing is copied or cloned.",
        name = project.name,
        org = org
    );
    let body = dialog::marked_body()
        .child(dialog::prose(words, Tokens::get(cx)))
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
            t!("Link").into(),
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

pub(crate) fn short(path: &str) -> String {
    let home = ui::path::this_home();
    ui::path::tilde(path, home.as_deref())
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
