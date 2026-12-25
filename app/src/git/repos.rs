//! A project's repositories, which the Changes tab lists until one is opened, with the main one
//! marked; or, in a project without any, how to attach one.

use std::path::Path;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled,
};

use crate::hosts::Place;
use crate::icons::Icon;
use crate::theme::{self, Tokens, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3, TEXT_2XS, TEXT_XS_H};
use crate::ui::{self, Button, Clicks, Variant};
use crate::workbench::Workbench;

/// What Changes says in a project with no repository: that there is nothing to follow yet, and
/// how to give it one.
fn none_yet(bench: &Workbench, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let project = bench.project();
    let cloning = project.is_some_and(|project| project.cloning.is_some());
    let attach = (project.filter(|project| !project.space_home && !cloning))
        .filter(|_| bench.place() == Place::This)
        .map(|project| project.id.clone());
    let (title, said) = if cloning {
        (
            t!("Cloning…"),
            t!("Changes show here once the repository is down."),
        )
    } else {
        (
            t!("No repository in this project"),
            t!("Attach one to follow its changes, branches and worktrees here."),
        )
    };
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(SPACE_1H)
        .child(ui::text(title, TEXT_XS_H, FontWeight::MEDIUM).text_color(t.text_secondary))
        .child(ui::meta(said, cx))
        .children(attach.map(|id| {
            div().pt(SPACE_2).child(
                Button::new(
                    "git-attach-repos",
                    t!("Attach repositories…"),
                    Variant::Outline,
                )
                .icon(Icon::Plus)
                .on_click(cx.listener(move |bench, _, _, cx| bench.choose_repos(&id, cx))),
            )
        }))
        .into_any_element()
}

pub fn picker(bench: &Workbench, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let folder = bench
        .watched
        .project
        .as_deref()
        .unwrap_or_default()
        .to_owned();
    let repos = bench.git_repos().cloned().unwrap_or_default();
    if repos.is_empty() {
        return none_yet(bench, cx);
    }
    let project = bench
        .project()
        .filter(|held| held.path == Path::new(&folder));
    let name = project.map_or_else(
        || ui::path::file_name(Path::new(&folder)),
        |project| project.name.clone(),
    );
    let count = if repos.len() == 1 {
        t!("1 repository").to_owned()
    } else {
        t!("{count} repositories", count = repos.len())
    };
    let rows = repos.iter().enumerate().map(|(index, repo)| {
        let path = repo.path.clone();
        let changes = repo.changes;
        let (ahead, behind) = (repo.ahead, repo.behind);
        let branch = Some(repo.branch.as_str()).filter(|branch| !branch.is_empty());
        let attached = project.and_then(|project| {
            let held = (project.repos.iter()).find(|held| held.path == Path::new(&path))?;
            Some((project.clone(), held.clone()))
        });
        let main = (attached.as_ref()).is_some_and(|(_, held)| held.primary);
        let opened = path;
        div()
            .id(("git-repo", index))
            .h(px(32.))
            .px(SPACE_2H)
            .flex()
            .items_center()
            .gap(SPACE_2)
            .rounded(theme::radius_2())
            .hover(move |row| row.bg(t.surface_hover))
            .clicks(cx.listener(move |bench, _, _, cx| bench.pick_git_repo(opened.clone(), cx)))
            .child(ui::icon(Icon::Git, 13.).text_color(if changes > 0 {
                t.git_modified
            } else {
                t.text_tertiary
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(crate::theme::ui_text(TEXT_XS_H))
                    .text_color(t.text_primary)
                    .child(repo.name.clone()),
            )
            .child(
                ui::mono(branch.unwrap_or(t!("no commits")).to_owned(), TEXT_2XS, cx)
                    .text_color(t.text_secondary),
            )
            .when(ahead > 0, |row| {
                row.child(ui::meta(format!("{ahead}↑"), cx))
            })
            .when(behind > 0, |row| {
                row.child(ui::meta(format!("{behind}↓"), cx))
            })
            .child(
                div()
                    .w(px(24.))
                    .text_right()
                    .font_family(theme::mono_font())
                    .text_size(crate::theme::ui_text(TEXT_2XS))
                    .text_color(if changes > 0 {
                        t.git_modified
                    } else {
                        t.text_tertiary
                    })
                    .child(if changes > 0 {
                        changes.to_string()
                    } else {
                        "—".into()
                    }),
            )
            .when_some(
                attached.filter(|_| repos.len() > 1),
                |row, (project, held)| {
                    row.child(
                        ui::IconButton::new(
                            ("git-repo-main", index),
                            if main { Icon::StarFill } else { Icon::Star },
                            if main {
                                t!("The main repository, opened first")
                            } else {
                                t!("Make main")
                            },
                        )
                        .small()
                        .tint(if main { t.accent } else { t.text_tertiary })
                        .on_click(cx.listener(move |bench, _, _, cx| {
                            cx.stop_propagation();
                            if !main {
                                bench.make_main_repo(&project, &held, cx);
                            }
                        })),
                    )
                },
            )
    });
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(
            div()
                .px(SPACE_3)
                .py(SPACE_2H)
                .flex()
                .items_center()
                .gap(SPACE_2)
                .border_b(crate::theme::border())
                .border_color(t.border)
                .child(ui::icon(Icon::Git, 13.).text_color(t.text_tertiary))
                .child(ui::text(name, TEXT_XS_H, FontWeight::MEDIUM).text_color(t.text_primary))
                .child(ui::meta(count, cx)),
        )
        .child(
            div()
                .id("git-repos")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p(SPACE_1H)
                .children(rows),
        )
        .into_any_element()
}
