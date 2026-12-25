//! What Changes shows in a project without a repository: how to attach one.

use gpui_kit::{div, AnyElement, Context, FontWeight, IntoElement, ParentElement, Styled};

use crate::hosts::Place;
use crate::icons::Icon;
use crate::theme::{Tokens, SPACE_1H, SPACE_2, TEXT_XS_H};
use crate::ui::{self, Button, Variant};
use crate::workbench::Workbench;

/// What Changes says in a project with no repository: that there is nothing to follow yet, and
/// how to give it one.
pub fn none_yet(bench: &Workbench, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let project = bench.project();
    let cloning = project.is_some_and(|project| project.cloning.is_some());
    let attach = (project.filter(|project| !project.space_home && !cloning))
        .filter(|_| bench.place() == Place::This)
        .map(|project| project.id.clone());
    let elsewhere = (project.filter(|_| attach.is_some()))
        .filter(|project| crate::org_projects::elsewhere(project).next().is_some())
        .cloned();
    let attach = attach.filter(|_| elsewhere.is_none());
    let (title, said) = if elsewhere.is_some() {
        (
            t!("The code isn't on this computer yet"),
            t!("Get it to follow its changes, branches and worktrees here."),
        )
    } else if cloning {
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
        .children(elsewhere.map(|project| {
            div().pt(SPACE_2).child(
                Button::new("git-get-code", t!("Get the code…"), Variant::Outline)
                    .icon(Icon::Download)
                    .on_click(cx.listener(move |bench, _, _, cx| bench.choose_code(&project, cx))),
            )
        }))
        .into_any_element()
}
