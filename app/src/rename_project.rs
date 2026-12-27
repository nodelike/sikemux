//! Renaming a project: the name everyone reads, never its folder on disk. The rail edits it in
//! the project's own row and Settings in a field; both end up here.

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{
    div, px, AppContext, Context, Div, Entity, InteractiveElement, ParentElement, SharedString,
    Styled, Subscription, Window,
};
use sikemux_calls::call;
use sikemux_calls::workspace::UpdateProjectParams;
use sikemux_view::workspace::ProjectInfo;

use crate::core::Target;
use crate::hosts::Place;
use crate::theme::{self, radius_1, Tokens};
use crate::toast;
use crate::workbench::Workbench;

const LONGEST: usize = 72;

/// The project being named, while its rail row is a field.
pub struct Naming {
    place: Place,
    project: String,
    was: String,
    input: Entity<InputState>,
    _events: Subscription,
}

impl Naming {
    pub(crate) fn names(&self, place: &Place, project: &str) -> bool {
        self.project == project && self.place == *place
    }

    pub(crate) fn typed(&self, cx: &gpui_kit::App) -> SharedString {
        let typed = self.input.read(cx).value();
        match typed.trim() {
            "" => self.was.clone().into(),
            typed => typed.to_owned().into(),
        }
    }
}

/// Whether the person may name `project`: always their own, and an organization's when their
/// role in it manages the project.
pub(crate) fn can_rename(project: &ProjectInfo) -> bool {
    project.cloning.is_none()
        && !project.space_home
        && (project.org_project.as_ref()).is_none_or(|link| link.is_active() && link.can_manage)
}

impl Workbench {
    /// Turns the rail row of `project` into a field holding its name.
    pub(crate) fn rename_project(
        &mut self,
        place: Place,
        project: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = self
            .project_on(&place, project)
            .map(|held| held.name.clone())
        else {
            return;
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name.clone()));
        input.update(cx, |state, cx| {
            state.focus(window, cx);
            state.select_all(window, cx);
        });
        let events = cx.subscribe(&input, |bench, _, event: &InputEvent, cx| match event {
            InputEvent::PressEnter { .. } | InputEvent::Blur => bench.finish_naming(true, cx),
            InputEvent::Change => bench.parts.redraw_stage(cx),
            _ => {}
        });
        self.overlays.naming_project = Some(Naming {
            place,
            project: project.to_owned(),
            was: name,
            input,
            _events: events,
        });
        self.redraw_names(cx);
    }

    pub(crate) fn finish_naming(&mut self, save: bool, cx: &mut Context<Self>) {
        let Some(naming) = self.overlays.naming_project.take() else {
            return;
        };
        if save {
            let typed = naming.input.read(cx).value().to_string();
            self.save_project_name(naming.place, &naming.project, &typed, cx);
        }
        self.redraw_names(cx);
    }

    /// Gives `project` the name typed, unless nothing or the same name was. Answers whether it
    /// was asked for.
    pub(crate) fn save_project_name(
        &mut self,
        place: Place,
        project: &str,
        typed: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let name: String = typed.trim().chars().take(LONGEST).collect();
        let was = self.project_on(&place, project).map(|held| &held.name);
        if name.is_empty() || was.is_none_or(|was| *was == name) {
            return false;
        }
        let asked = Target::new(&self.asks, place)
            .request_typed::<call::UpdateProject>(UpdateProjectParams::name(project, name.clone()));
        self.report(
            asked,
            t!("The project was not renamed"),
            move |bench, _, cx| {
                let done = t!(
                    "Renamed to {name}. Its folder on disk is unchanged.",
                    name = name
                );
                bench.notify(toast::success(done), cx);
            },
            cx,
        );
        true
    }

    /// Draws again where a project's name and menu are: the stage and the project rail.
    pub(crate) fn redraw_names(&self, cx: &mut Context<Self>) {
        self.parts.redraw_stage(cx);
        self.parts.redraw(&self.parts.side, cx);
    }
}

/// The field in the rail row; Escape leaves the name as it was.
pub(crate) fn field(naming: &Naming, cx: &mut Context<Workbench>) -> Div {
    let t = Tokens::get(cx).clone();
    div()
        .key_context("Retitle")
        .on_action(
            cx.listener(|bench, _: &crate::keymap::CancelRetitle, _, cx| {
                bench.finish_naming(false, cx)
            }),
        )
        .w_full()
        .h(px(22.))
        .px(px(6.))
        .flex()
        .items_center()
        .rounded(radius_1())
        .border_1()
        .border_color(t.accent)
        .bg(t.surface_sunken)
        .child(
            Input::new(&naming.input)
                .appearance(false)
                .p_0()
                .text_size(theme::ui_text(13.))
                .text_color(t.text_primary),
        )
}
