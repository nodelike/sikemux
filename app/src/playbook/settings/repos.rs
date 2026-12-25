//! The repositories attached to a project, and those found in its folder that could be.

use std::path::{Path, PathBuf};

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::Styled;
use gpui_kit::{div, px, AnyElement, Context, Entity, IntoElement, ParentElement, SharedString};

use super::general::short_path;
use super::layout::{match_row, setting_row, value_pill};
use crate::hosts::Place;
use crate::icons::Icon;
use crate::playbook::PlaybookTab;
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
    let mut rows = Vec::new();

    for (index, repo) in project.repos.iter().enumerate() {
        let Some(repo_path) = repo.path.as_deref() else {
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
        let controls = div()
            .flex()
            .items_center()
            .gap(SPACE_1)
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
            .child(
                IconButton::new(("home-set-repo-detach", index), Icon::Close, t!("Detach"))
                    .small()
                    .on_click(move |_, _, cx| detach(cx)),
            )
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

    if project.repos.is_empty() && match_row(query, "repositories git attach") {
        rows.push(setting_row(
            t!("No repositories"),
            Some(t!("Chats, tasks and files work without one.").into()),
            true,
            narrow,
            div().into_any_element(),
            cx,
        ));
    }

    let found: Vec<_> = (settings.repos.iter().flatten())
        .filter(|found| {
            !project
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

    // Only this computer's folders can be picked with its own dialog.
    let action = (bench.place() == Place::This).then(|| {
        let (this, id) = (this.clone(), project.id.clone());
        Button::new("home-set-repos-attach", t!("Attach…"), Variant::Ghost)
            .icon(Icon::Plus)
            .sized(24., 9., TEXT_XS)
            .on_click(move |_, _, cx| this.update(cx, |bench, cx| bench.choose_repos(&id, cx)))
            .into_any_element()
    });
    let count = several.then(|| project.repos.len().to_string().into());
    (!rows.is_empty()).then_some(Group {
        count,
        action,
        rows,
    })
}
