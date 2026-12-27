//! The repositories attached to a project, and those found in its folder that could be.

use std::path::{Path, PathBuf};

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::Styled;
use gpui_kit::{div, px, AnyElement, Context, Entity, IntoElement, ParentElement, SharedString};
use sikemux_view::workspace::{AttachedRepo, ProjectInfo};

use super::general::short_path;
use super::layout::{match_row, setting_row, value_pill};
use crate::hosts::Place;
use crate::icons::Icon;
use crate::org_projects::{self, Access};
use crate::playbook::PlaybookTab;
use crate::project_repos::also_in;
use crate::theme::{Tokens, SPACE_1, TEXT_XS};
use crate::ui::{Button, IconButton, Variant};
use crate::workbench::Workbench;

/// How many repositories found in the folder are offered before the rest are only counted.
const OFFERED: usize = 5;

pub(super) struct Group {
    pub count: Option<SharedString>,
    pub action: Option<AnyElement>,
    pub rows: Vec<AnyElement>,
}

pub(super) fn repos_group(
    bench: &Workbench,
    settings: &PlaybookTab,
    folder: &str,
    query: &str,
    narrow: bool,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Option<Group> {
    let project =
        (bench.project_at(folder)).filter(|held| !held.space_home && held.cloning.is_none())?;
    let several = project.repos.len() > 1;
    let access = Access::of(project);
    let missing = org_projects::elsewhere(project).count();
    let none_here = missing > 0 && !project.has_local_repos();
    let folded = none_here && missing > 1 && !settings.repos_shown && query.is_empty();
    let mut rows = Vec::new();

    rows.extend(
        (query.is_empty())
            .then(|| crate::merge_projects::duplicate_line(bench, project, this, cx))
            .flatten()
            .map(|line| div().px(px(10.)).child(line).into_any_element()),
    );
    if folded {
        rows.push(folded_row(project, folder, narrow, this, cx));
    }
    for (index, repo) in project.repos.iter().enumerate() {
        let Some(repo_path) = repo.path.as_deref() else {
            if !folded && match_row(query, &format!("repositories git clone link {}", repo.name)) {
                rows.push(remote_row(bench, project, repo, index, narrow, this, cx));
            }
            continue;
        };
        let path = repo_path.to_string_lossy();
        if !match_row(query, &format!("repositories git {} {path}", repo.name)) {
            continue;
        }
        let branch = (repo.git.as_ref())
            .map(|git| git.branch.clone())
            .filter(|branch| !branch.is_empty());
        let on_repo = |act: fn(&mut Workbench, &_, &_, &mut Context<Workbench>)| {
            let (this, project, repo) = (this.clone(), project.clone(), repo.clone());
            move |cx: &mut gpui_kit::App| {
                this.update(cx, |bench, cx| act(bench, &project, &repo, cx));
            }
        };
        let (main, detach) = (
            on_repo(Workbench::make_main_repo),
            on_repo(Workbench::detach_repo),
        );
        let shared = match &repo.existing_project {
            Some(_) => Some(SharedString::from(t!("Also a project"))),
            None => Some(also_in(bench.projects(), &project.id, repo_path))
                .filter(|names| !names.is_empty())
                .map(|names| t!("Also in {projects}", projects = names.join(", ")).into()),
        };
        let controls = div()
            .flex()
            .items_center()
            .gap(SPACE_1)
            .children(shared.map(crate::ui::Tag::new))
            .children(branch.map(|branch| value_pill(branch, true, cx).max_w(px(180.))))
            .when(several, |row| {
                let primary = repo.primary;
                let (icon, tip) = if primary {
                    (Icon::StarFill, t!("The main repository"))
                } else {
                    (Icon::Star, t!("Make main"))
                };
                row.child(
                    IconButton::new(("home-set-repo-main", index), icon, tip)
                        .small()
                        .when(primary, |star| star.tint(Tokens::get(cx).accent))
                        .on_click(move |_, _, cx| {
                            if !primary {
                                main(cx);
                            }
                        }),
                )
            })
            .when(access == Access::Open, |row| {
                row.child(
                    IconButton::new(("home-set-repo-detach", index), Icon::Close, t!("Detach"))
                        .small()
                        .on_click(move |_, _, cx| detach(cx)),
                )
            })
            .into_any_element();
        rows.push(setting_row(
            repo.name.clone(),
            Some(short_path(&path).into()),
            false,
            narrow,
            controls,
            cx,
        ));
    }

    if project.repos.is_empty() && match_row(query, NO_CODE_ROW) {
        rows.push(setting_row(
            t!("No code attached"),
            None,
            true,
            narrow,
            div().into_any_element(),
            cx,
        ));
    }

    let found: Vec<_> = (settings.repos.iter().flatten())
        .filter(|found| {
            access == Access::Open
                && !project
                    .local_repos()
                    .any(|(_, path)| path == Path::new(&found.path))
                && match_row(query, &format!("repositories attach {}", found.name))
        })
        .collect();
    for (index, repo) in found.iter().take(OFFERED).enumerate() {
        let (this, id, path) = (this.clone(), project.id.clone(), PathBuf::from(&repo.path));
        let attach = Button::new(
            ("home-set-repo-attach", index),
            t!("Attach"),
            Variant::Ghost,
        )
        .sized(24., 9., TEXT_XS)
        .on_click(move |_, _, cx| {
            let path = path.clone();
            this.update(cx, |bench, cx| {
                let place = bench.place();
                bench.attach_repos(place, &id, vec![path], cx)
            });
        })
        .into_any_element();
        rows.push(setting_row(
            repo.name.clone(),
            Some(t!("Found in this folder, not attached").into()),
            false,
            narrow,
            attach,
            cx,
        ));
    }
    if found.len() > OFFERED {
        rows.push(setting_row(
            t!("{count} more in this folder", count = found.len() - OFFERED),
            None,
            false,
            narrow,
            div().into_any_element(),
            cx,
        ));
    }

    // Only this host's folders can be picked with its own dialog.
    let attach = (bench.place() == Place::This && access == Access::Open).then(|| {
        let (this, id) = (this.clone(), project.id.clone());
        Button::new("home-set-repos-attach", t!("Attach…"), Variant::Ghost)
            .icon(Icon::Plus)
            .sized(24., 9., TEXT_XS)
            .on_click(move |_, _, cx| this.update(cx, |bench, cx| bench.choose_repos(&id, cx)))
    });
    let rest = (missing > 0 && !none_here && !access.ended()).then(|| {
        let (this, project) = (this.clone(), project.clone());
        Button::new("home-set-repos-rest", t!("Get the rest…"), Variant::Ghost)
            .icon(Icon::Download)
            .sized(24., 9., TEXT_XS)
            .on_click(move |_, _, cx| this.update(cx, |bench, cx| bench.choose_code(&project, cx)))
    });
    let action = (attach.is_some() || rest.is_some()).then(|| {
        div()
            .flex()
            .when(settings.wide_gutter(), |column| {
                column.flex_col().items_start().ml(px(-9.))
            })
            .gap(SPACE_1)
            .children(attach)
            .children(rest)
            .into_any_element()
    });
    let all = project.repos.len();
    let count = match all - missing {
        here if missing > 0 && here > 0 => {
            Some(t!("{here} of {all}", here = here, all = all).into())
        }
        _ => several.then(|| all.to_string().into()),
    };
    (!rows.is_empty()).then_some(Group {
        count,
        action,
        rows,
    })
}

/// What a search finds the row of a project without repositories by.
pub(super) const NO_CODE_ROW: &str = "code repositories git attach";

/// All of a project's repositories in one row, for a person who may never need their code.
fn folded_row(
    project: &ProjectInfo,
    folder: &str,
    narrow: bool,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let (show, get) = (this.clone(), this.clone());
    let (folder, held) = (folder.to_owned(), project.clone());
    let controls = div()
        .flex()
        .gap(SPACE_1)
        .child(
            Button::new("home-set-repos-show", t!("Show"), Variant::Ghost)
                .sized(24., 9., TEXT_XS)
                .on_click(move |_, _, cx| {
                    show.update(cx, |bench, cx| {
                        if let Some(settings) = bench.settings_of(&folder) {
                            settings.repos_shown = true;
                        }
                        bench.parts.redraw_stage(cx);
                    })
                }),
        )
        .when(!Access::of(project).ended(), |row| {
            row.child(
                Button::new("home-set-repos-get", t!("Get the code…"), Variant::Outline)
                    .sized(24., 9., TEXT_XS)
                    .on_click(move |_, _, cx| {
                        get.update(cx, |bench, cx| bench.choose_code(&held, cx))
                    }),
            )
        })
        .into_any_element();
    setting_row(
        t!("{count} repositories", count = project.repos.len()),
        Some(t!("Not on this host yet. Chats and tasks work without it.").into()),
        true,
        narrow,
        controls,
        cx,
    )
}

/// A repository the organization lists that this host has no copy of.
fn remote_row(
    bench: &Workbench,
    project: &ProjectInfo,
    repo: &AttachedRepo,
    index: usize,
    narrow: bool,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let ended = Access::of(project).ended();
    let found = repo.suggested_local_path.as_ref();
    let controls = if bench.repo_arriving(&project.id, &repo.id) {
        crate::ui::sign_in::sliding_bar(format!("home-set-repo-arriving-{index}"), 70., cx)
    } else {
        let clone = {
            let (this, project) = (this.clone(), project.clone());
            let repo = AttachedRepo {
                suggested_local_path: None,
                ..repo.clone()
            };
            Button::new(("home-set-repo-clone", index), t!("Clone"), Variant::Ghost)
                .sized(24., 9., TEXT_XS)
                .on_click(move |_, _, cx| {
                    let repo = repo.clone();
                    this.update(cx, |bench, cx| {
                        bench.get_repos(bench.place(), &project, vec![repo], cx)
                    })
                })
        };
        let picks = bench.place() == Place::This;
        let link = (found.is_some() || picks).then(|| {
            let (this, project, repo) = (this.clone(), project.clone(), repo.clone());
            let label = if found.is_some() {
                t!("Link")
            } else {
                t!("Link…")
            };
            Button::new(("home-set-repo-link", index), label, Variant::Ghost)
                .sized(24., 9., TEXT_XS)
                .on_click(move |_, _, cx| {
                    let repo = repo.clone();
                    this.update(cx, |bench, cx| match repo.suggested_local_path {
                        Some(_) => bench.get_repos(bench.place(), &project, vec![repo], cx),
                        None => bench.link_repo_folder(&project, &repo, cx),
                    })
                })
        });
        div()
            .flex()
            .gap(SPACE_1)
            .when(!ended, |row| row.child(clone).children(link))
            .into_any_element()
    };
    let hint = match found {
        _ if bench.repo_arriving(&project.id, &repo.id) => t!("Cloning…").into(),
        Some(path) => t!("Found at {path}", path = short_path(path)).into(),
        None => t!("Not on this host").into(),
    };
    div()
        .child(setting_row(
            repo.name.clone(),
            Some(hint),
            false,
            narrow,
            controls,
            cx,
        ))
        .into_any_element()
}
