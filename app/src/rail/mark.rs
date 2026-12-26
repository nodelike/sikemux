//! What a project or a workspace is marked with, wherever it is named.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{AnyElement, App, IntoElement, SharedString, Styled};
use sikemux_view::device::AccountOrg;
use sikemux_view::workspace::{space_home_project_id, ProjectInfo, SpaceInfo};

use crate::hosts::Place;
use crate::icons::Icon;
use crate::org_projects::{self, Access};
use crate::theme::Tokens;
use crate::ui;
use crate::workbench::Workbench;

/// The folder a project's row is marked with, wherever a project is named.
pub(crate) fn project_glyph(size: f32, cx: &App) -> gpui_kit::Svg {
    ui::icon(Icon::Folder, size).text_color(Tokens::get(cx).live)
}

#[derive(Clone)]
pub(crate) enum PlaceMark {
    Org {
        name: String,
        id: String,
        /// Drawn faint, since the project it marks is over.
        ended: bool,
    },
    /// A workspace's own icon.
    Icon(Option<Icon>),
    /// A project that is not in an org's catalog, even one whose board an org sees.
    Folder,
}

impl PlaceMark {
    pub(super) fn of_project(bench: &Workbench, project: Option<&ProjectInfo>) -> Self {
        let published = project.filter(|project| project.org_project.is_some());
        let org = published.and_then(|project| {
            let (id, name) = org_projects::org_of(bench, project)?;
            Some(Self::Org {
                name: name.to_owned(),
                id: id.to_owned(),
                ended: Access::of(project).ended(),
            })
        });
        org.unwrap_or(Self::Folder)
    }

    pub(super) fn of_space(space: &SpaceInfo, org: Option<&AccountOrg>) -> Self {
        match org {
            Some(org) => Self::Org {
                name: org.name.clone(),
                id: org.id.clone(),
                ended: false,
            },
            None => Self::Icon(Icon::named(&space.icon)),
        }
    }

    /// Fills `size` with an org's mark; a line icon weighs more, so it draws a little smaller.
    pub(crate) fn draw(&self, size: f32, cx: &App) -> AnyElement {
        match self {
            Self::Org { name, id, ended } => ui::org_mark(name, id, size, cx)
                .when(*ended, |mark| mark.opacity(0.45))
                .into_any_element(),
            Self::Icon(icon) => ui::icon(icon.unwrap_or(Icon::Folder), size - 2.)
                .text_color(Tokens::get(cx).text_secondary)
                .into_any_element(),
            Self::Folder => project_glyph(size - 1., cx).into_any_element(),
        }
    }
}

/// The name and mark of what the chief of `project` on `place` is the chief of: the project, or
/// the workspace whose home it is.
pub(crate) fn chief_of(
    bench: &Workbench,
    place: &Place,
    project: &ProjectInfo,
) -> (SharedString, PlaceMark) {
    let space = bench
        .view_at(place)
        .filter(|_| project.space_home)
        .and_then(|view| {
            (view.workspace.spaces.iter())
                .find(|space| space_home_project_id(&space.id) == project.id)
        });
    let Some(space) = space else {
        return (
            project.name.clone().into(),
            PlaceMark::of_project(bench, Some(project)),
        );
    };
    let orgs = crate::servers::orgs(bench);
    let org = org_of(space, &orgs);
    (space_name(space, org), PlaceMark::of_space(space, org))
}

pub(super) fn org_of<'a>(space: &SpaceInfo, orgs: &'a [AccountOrg]) -> Option<&'a AccountOrg> {
    let id = space.org_id.as_ref()?;
    orgs.iter().find(|org| org.id == *id)
}

/// What the row of a project outside its workspace's org catalog says on hover, so a folder among
/// the org's marks is explained, with what the org does see of it.
pub(super) fn local_tip(
    bench: &Workbench,
    project: &ProjectInfo,
    space: Option<&str>,
) -> Option<SharedString> {
    if project.org_project.is_some() {
        return None;
    }
    if let Some((_, org)) = org_projects::org_of(bench, project) {
        return Some(
            t!(
                "Local project — only its board is shared with {org}",
                org = org
            )
            .into(),
        );
    }
    let spaces = &bench.this_view()?.workspace.spaces;
    let space = spaces.iter().find(|held| Some(held.id.as_str()) == space)?;
    let org = crate::servers::org_name(bench, space.org_id.as_deref()?)?;
    Some(t!("Local project — not shared with {org}", org = org).into())
}

pub(super) fn space_name(space: &SpaceInfo, org: Option<&AccountOrg>) -> SharedString {
    org.map_or(&space.name, |org| &org.name).clone().into()
}
