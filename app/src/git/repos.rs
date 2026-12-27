//! What Changes shows in a project without a repository: how to attach one.

use gpui_kit::{div, AnyElement, Context, IntoElement, ParentElement, Styled};

use crate::hosts::Place;
use crate::icons::Icon;
use crate::org_projects::Access;
use crate::ui::{self, Button, Variant};
use crate::workbench::Workbench;

/// What Changes says in a project with no repository: that there is nothing to follow yet, and
/// how to give it one.
pub fn none_yet(bench: &Workbench, cx: &mut Context<Workbench>) -> AnyElement {
    let project = bench.project();
    let cloning = project.is_some_and(|project| project.cloning.is_some());
    let attach = (project.filter(|project| !project.space_home && !cloning))
        .filter(|_| bench.place() == Place::This)
        .map(|project| project.id.clone());
    let elsewhere = (project.filter(|project| !project.space_home && !cloning))
        .filter(|project| !Access::of(project).ended())
        .filter(|project| crate::org_projects::elsewhere(project).next().is_some())
        .cloned();
    let attach = attach.filter(|_| elsewhere.is_none());
    let (title, said) = if elsewhere.is_some() {
        (
            t!("The code isn't on this host yet"),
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
    let get = elsewhere.map(|project| {
        Button::new("git-get-code", t!("Get the code…"), Variant::Outline)
            .icon(Icon::Download)
            .on_click(cx.listener(move |bench, _, _, cx| bench.choose_code(&project, cx)))
    });
    let attach = attach.map(|id| {
        Button::new(
            "git-attach-repos",
            t!("Attach repositories…"),
            Variant::Outline,
        )
        .icon(Icon::Plus)
        .on_click(cx.listener(move |bench, _, _, cx| bench.choose_repos(&id, cx)))
    });
    let mut state = ui::EmptyState::new(Icon::Git, title).why(said);
    if let Some(button) = get.or(attach) {
        state = state.action(button);
    }
    div()
        .size_full()
        .flex()
        .child(state.filling())
        .into_any_element()
}
