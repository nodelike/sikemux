use gpui_kit::base::Button as BaseButton;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    SharedString, Styled,
};
use sikemux_calls::tasks::{RunView, TaskView};
use sikemux_tasks::config::ConfigLoad;
use sikemux_view::runs::RunStatus;

use super::PlaybookTab;
use crate::icons::Icon;
use crate::theme::{
    self, Tokens, SPACE_1, SPACE_1H, SPACE_2H, TEXT_2XS, TEXT_2XS_H, TEXT_SM, TEXT_XS, TEXT_XS_H,
};
use crate::ui::{self, Button, IconButton, Variant};
use crate::workbench::Workbench;

const ROW: &str = "playbook-command-row";

pub(super) struct Group {
    pub(super) count: Option<SharedString>,
    pub(super) action: Option<AnyElement>,
    pub(super) rows: Vec<AnyElement>,
}

/// The project's commands that match `query`, by name, line or folder.
fn matching<'a>(bench: &'a Workbench, folder: &str, query: &'a str) -> Vec<&'a TaskView> {
    let starts_here = bench.runs_processes();
    let runs = &bench.feeds.in_front().runs;
    crate::tasks::own(bench, folder)
        // What still runs stays listed, so it can be stopped.
        .filter(|task| starts_here || run_of(runs, folder, task).is_some())
        .filter(|task| {
            query.is_empty()
                || format!("command {} {} {}", task.label, task.command, task.cwd)
                    .to_lowercase()
                    .contains(query)
        })
        .collect()
}

pub(super) fn filter_count(bench: &Workbench, folder: &str, query: &str) -> usize {
    matching(bench, folder, query).len()
}

/// The commands of the project at `folder`, and adding one.
pub(super) fn group(
    bench: &Workbench,
    settings: &PlaybookTab,
    folder: &str,
    query: &str,
    this: &Entity<Workbench>,
    cx: &App,
) -> Option<Group> {
    let tasks = matching(bench, folder, query);
    let starts_here = bench.runs_processes();
    let adds = query.is_empty() && crate::tasks::offered(bench, folder);
    if tasks.is_empty() && !adds {
        return None;
    }
    let runs = &bench.feeds.in_front().runs;
    let count = (!tasks.is_empty()).then(|| SharedString::from(tasks.len().to_string()));
    let rows = (tasks.iter().enumerate())
        .map(|(ix, task)| row(ix, task, runs, folder, starts_here, this, cx))
        .chain(adds.then(|| add_row(this, cx)))
        .collect();
    Some(Group {
        count,
        action: written_in(settings, this, cx),
        rows,
    })
}

/// Opens the sikemux.json the commands are written in.
fn written_in(settings: &PlaybookTab, this: &Entity<Workbench>, cx: &App) -> Option<AnyElement> {
    let path = match &settings.config.as_ref()?.load {
        ConfigLoad::Valid { path, .. } | ConfigLoad::Invalid { path, .. } => path.clone(),
        ConfigLoad::Absent { .. } => return None,
    };
    let t = Tokens::get(cx);
    let (hover, ink) = (t.surface_hover, t.text_primary);
    let this = this.clone();
    Some(
        BaseButton::new("playbook-commands-json")
            .h(px(24.))
            .px(px(7.))
            .ml(px(-7.))
            .rounded(theme::radius_2())
            .flex()
            .items_center()
            .gap(SPACE_1)
            .text_size(theme::ui_text(TEXT_XS))
            .text_color(t.text_tertiary)
            .hover(move |s| s.bg(hover).text_color(ink))
            .on_click(move |_, _, cx| {
                this.update(cx, |bench, cx| {
                    bench.open_file(std::path::Path::new(&path), cx)
                });
            })
            .child("sikemux.json")
            .child(ui::icon(Icon::ExternalLink, 11.))
            .into_any_element(),
    )
}

fn add_row(this: &Entity<Workbench>, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    let (hover, ink) = (t.surface_hover, t.text_primary);
    let this = this.clone();
    BaseButton::new("playbook-commands-add")
        .w_full()
        .h(px(32.))
        .px(px(14.))
        .rounded(theme::radius_2())
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .text_size(theme::ui_text(TEXT_XS_H))
        .text_color(t.text_tertiary)
        .hover(move |s| s.bg(hover).text_color(ink))
        .on_click(move |_, window, cx| {
            this.update(cx, |bench, cx| bench.add_task(window, cx));
        })
        .child(ui::icon(Icon::Plus, 12.))
        .child(t!("Add a command"))
        .into_any_element()
}

fn run_of<'a>(runs: &'a [RunView], folder: &str, task: &TaskView) -> Option<&'a RunView> {
    runs.iter().find(|listed| {
        listed.run.project == folder
            && listed.run.task_id == task.id
            && matches!(listed.run.status, RunStatus::Running | RunStatus::Starting)
    })
}

fn row(
    ix: usize,
    task: &TaskView,
    runs: &[RunView],
    folder: &str,
    starts_here: bool,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let active_run = run_of(runs, folder, task);
    let starting = active_run.is_some_and(|r| r.run.status == RunStatus::Starting);
    let live = active_run.is_some_and(|r| r.run.status == RunStatus::Running) || task.running;
    let preview_url = active_run.and_then(|r| r.run.preview_url.clone());
    let execution_id = active_run.map(|r| r.run.execution_id.clone());

    let dot = if live {
        div().size(px(6.)).rounded_full().bg(t.live)
    } else if starting {
        div().size(px(6.)).rounded_full().bg(t.warn)
    } else {
        div()
            .size(px(6.))
            .rounded_full()
            .border(px(1.5))
            .border_color(t.text_disabled)
    };

    let tail: AnyElement = if live {
        let port_label = preview_url
            .as_deref()
            .and_then(short_port)
            .unwrap_or_default();
        let open_btn = preview_url.map(|url| {
            IconButton::new(
                SharedString::from(format!("playbook-command-open-{ix}")),
                Icon::ExternalLink,
                t!("Open in browser"),
            )
            .small()
            .on_click(move |_, _, cx| cx.open_url(&url))
            .into_any_element()
        });
        let restart_btn = starts_here.then(|| {
            let (this, folder, task_id) = (this.clone(), folder.to_owned(), task.id.clone());
            IconButton::new(
                SharedString::from(format!("playbook-command-restart-{ix}")),
                Icon::Fetch,
                t!("Restart"),
            )
            .small()
            .on_click(move |_, _, cx| {
                let (folder, task_id) = (folder.clone(), task_id.clone());
                this.update(cx, |bench, cx| bench.start_task_in(folder, &task_id, cx));
            })
            .into_any_element()
        });
        let stop_btn = execution_id.map(|exec| {
            let this = this.clone();
            IconButton::new(
                SharedString::from(format!("playbook-command-stop-{ix}")),
                Icon::Stop,
                t!("Stop"),
            )
            .small()
            .on_click(move |_, _, cx| {
                let exec = exec.clone();
                this.update(cx, |bench, _| bench.stop_run(&exec));
            })
            .into_any_element()
        });
        div()
            .relative()
            .flex_none()
            .min_w(px(76.))
            .h(px(24.))
            .flex()
            .items_center()
            .justify_end()
            .when(!port_label.is_empty(), |tail| {
                tail.child(
                    div()
                        .font_family(theme::mono_font())
                        .text_size(theme::ui_text(TEXT_2XS_H))
                        .text_color(t.text_tertiary)
                        .group_hover(ROW, |s| s.opacity(0.))
                        .child(port_label),
                )
            })
            .child(
                div()
                    .absolute()
                    .right_0()
                    .top_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .opacity(0.)
                    .group_hover(ROW, |s| s.opacity(1.))
                    .children(open_btn)
                    .children(restart_btn)
                    .children(stop_btn),
            )
            .into_any_element()
    } else if starting {
        div()
            .flex_none()
            .text_size(theme::ui_text(TEXT_2XS_H))
            .text_color(t.text_tertiary)
            .child(t!("Starting…"))
            .into_any_element()
    } else {
        let (this_start, folder_start, task_id) =
            (this.clone(), folder.to_owned(), task.id.clone());
        let (this_edit, folder_edit, task_edit) = (this.clone(), folder.to_owned(), task.clone());
        let (this_rm, folder_rm, task_rm) = (this.clone(), folder.to_owned(), task.clone());
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(SPACE_1)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .opacity(0.)
                    .group_hover(ROW, |s| s.opacity(1.))
                    .child(
                        IconButton::new(
                            SharedString::from(format!("playbook-command-edit-{ix}")),
                            Icon::Pencil,
                            t!("Edit"),
                        )
                        .small()
                        .on_click(move |_, window, cx| {
                            let (folder, task) = (folder_edit.clone(), task_edit.clone());
                            this_edit.update(cx, |bench, cx| {
                                bench.edit_task(&folder, &task, window, cx)
                            });
                        }),
                    )
                    .child(
                        IconButton::new(
                            SharedString::from(format!("playbook-command-rm-{ix}")),
                            Icon::Trash,
                            t!("Remove"),
                        )
                        .small()
                        .on_click(move |_, _, cx| {
                            let (folder, task) = (folder_rm.clone(), task_rm.clone());
                            this_rm.update(cx, |bench, cx| bench.remove_task(&folder, &task, cx));
                        }),
                    ),
            )
            .child(
                Button::new(
                    SharedString::from(format!("playbook-command-start-{ix}")),
                    t!("Start"),
                    Variant::Ghost,
                )
                .sized(22., 8., TEXT_XS)
                .on_click(move |_, _, cx| {
                    let (folder, task_id) = (folder_start.clone(), task_id.clone());
                    this_start.update(cx, |bench, cx| bench.start_task_in(folder, &task_id, cx));
                }),
            )
            .into_any_element()
    };

    div()
        .id(SharedString::from(format!("playbook-command-{ix}")))
        .group(ROW)
        .h(px(32.))
        .px(px(10.))
        .rounded(theme::radius_2())
        .flex()
        .items_center()
        .gap(SPACE_2H)
        .hover(move |s| s.bg(t.surface_hover))
        .child(
            div()
                .w(px(116.))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .pl(px(4.))
                .child(
                    div()
                        .size(px(14.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(dot),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(theme::ui_text(TEXT_SM))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if live || starting {
                            t.text_primary
                        } else {
                            t.text_secondary
                        })
                        .child(task.label.clone()),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_family(theme::mono_font())
                .text_size(theme::ui_text(TEXT_2XS_H))
                .text_color(t.text_tertiary)
                .child(task.command.clone()),
        )
        .when(task.cwd != ".", |row| {
            row.child(
                div()
                    .flex_none()
                    .text_size(theme::ui_text(TEXT_2XS))
                    .text_color(t.text_tertiary)
                    .child(task.cwd.clone()),
            )
        })
        .child(tail)
        .into_any_element()
}

fn short_port(url: &str) -> Option<String> {
    let rest = url.split("://").nth(1).unwrap_or(url);
    let host = rest.split('/').next().unwrap_or(rest);
    let (_, port) = host.rsplit_once(':')?;
    if port.chars().all(|c| c.is_ascii_digit()) && !port.is_empty() {
        Some(format!(":{port}"))
    } else {
        None
    }
}
