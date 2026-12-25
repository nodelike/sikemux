//! The palettes that open a project or a workspace in a window of its own.

use gpui_kit::{Context, Window};

use crate::icons::Icon;
use crate::palette::{Mark, Row, Spec};
use crate::store::WindowScope;
use crate::workbench::Workbench;

impl Workbench {
    pub(crate) fn toggle_project_windows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let projects =
            (self.this_view()).map_or(&[][..], |view| view.workspace.projects.as_slice());
        let rows = (projects.iter())
            .filter(|project| !project.space_home)
            .map(|project| {
                Row::new(project.id.clone(), project.name.clone())
                    .mark(Mark::Place(Icon::Folder))
                    .path(crate::ui::path::tilde(
                        &project.path.to_string_lossy(),
                        crate::ui::path::this_home().as_deref(),
                    ))
            })
            .collect();
        let spec = Spec::new(
            "palette.projectWindow",
            t!("open a project in a new window…"),
            rows,
            |row, bench, window, cx| {
                bench.open_scoped(WindowScope::Project(row.key.to_string()), window, cx)
            },
        )
        .empty(t!("no projects match"))
        .deck();
        self.toggle_palette(spec, window, cx);
    }

    pub(crate) fn toggle_space_windows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let spaces = (self.this_view()).map_or(&[][..], |view| view.workspace.spaces.as_slice());
        let rows = (spaces.iter())
            .map(|space| {
                Row::new(space.id.clone(), space.name.clone()).mark(Mark::Icon(Icon::Stack))
            })
            .collect();
        let spec = Spec::new(
            "palette.spaceWindow",
            t!("open a workspace in a new window…"),
            rows,
            |row, bench, window, cx| {
                bench.open_scoped(WindowScope::Space(row.key.to_string()), window, cx)
            },
        )
        .empty(t!("no workspaces match"))
        .deck();
        self.toggle_palette(spec, window, cx);
    }
}
