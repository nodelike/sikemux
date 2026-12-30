use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::base::Button as BaseButton;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, Styled,
};
use sikemux_calls::tasks::{RunView, Source, TaskView};
use sikemux_tasks::config::ConfigLoad;
use sikemux_view::calls::{CallState, PersonCall};
use sikemux_view::playbook::Playbook;
use sikemux_view::runs::RunStatus;
use sikemux_wire::protocol::AgentStatus;

use super::{section_head, PlaybookTab, Tab};
use crate::agents::rows::AgentRow;
use crate::agents::{self, ProjectAgents};
use crate::calls::list::{self as asks_list, AsksList};
use crate::icons::Icon;
use crate::theme::{
    self, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, SPACE_4, TEXT_2XS, TEXT_2XS_H, TEXT_SM,
    TEXT_XS, TEXT_XS_H,
};
use crate::ui::{self, Button, IconButton, Variant};
use crate::workbench::Workbench;

const PROC_ROW: &str = "home-proc-row";

pub(super) fn project_asks(
    bench: &Workbench,
    folder: &str,
    cx: &App,
) -> (Vec<PersonCall>, Vec<PersonCall>) {
    let place = bench.place();
    let cards = bench.calls.read(cx);
    let mut active = Vec::new();
    let mut snoozed = Vec::new();
    if let Some(view) = bench.view_at(&place) {
        for call in &view.calls {
            if call.state == CallState::Open
                && call.project == folder
                && !cards.is_answered_optimistically(&call.id)
            {
                if call.snoozed() {
                    snoozed.push(call.clone());
                } else {
                    active.push(call.clone());
                }
            }
        }
    }
    sikemux_base::sort::by_key(&mut active, |call| std::cmp::Reverse(call.raised_at));
    sikemux_base::sort::by_key(&mut snoozed, |call| call.snoozed_until.unwrap_or(u64::MAX));
    (active, snoozed)
}

/// How many of `calls` wait on the person, not on a new version from their agent.
pub(super) fn waiting(calls: &[PersonCall]) -> usize {
    (calls.iter()).filter(|call| !call.is_updating()).count()
}

pub(super) fn filter_asks(calls: &[PersonCall], query: &str) -> Vec<PersonCall> {
    if query.is_empty() {
        return calls.to_vec();
    }
    calls
        .iter()
        .filter(|call| {
            let title = crate::calls::plain_name(call).to_lowercase();
            title.contains(query)
                || call.asker.name.to_lowercase().contains(query)
                || call.question.to_lowercase().contains(query)
        })
        .cloned()
        .collect()
}

fn project_agents(bench: &Workbench, folder: &str, query: &str) -> Option<ProjectAgents> {
    let project = bench.project_at(folder)?;
    Some(agents::project_agents(bench, project, query))
}

pub(super) fn own_tasks(bench: &Workbench, folder: &str) -> Vec<TaskView> {
    bench
        .feeds
        .in_front()
        .tasks
        .as_ref()
        .filter(|read| read.project.as_os_str() == folder)
        .map(|read| {
            read.tasks
                .iter()
                .filter(|task| !matches!(task.source, Source::Detected | Source::Rerun))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn filter_count(bench: &Workbench, folder: &str, query: &str, cx: &App) -> usize {
    if query.is_empty() {
        return 0;
    }
    let (active, snoozed) = project_asks(bench, folder, cx);
    let ask_hits = filter_asks(&active, query).len() + filter_asks(&snoozed, query).len();
    let agent_hits = project_agents(bench, folder, query).map_or(0, |agents| agents.open.len());
    let task_hits = own_tasks(bench, folder)
        .into_iter()
        .filter(|t| task_matches(t, query))
        .count();
    ask_hits + agent_hits + task_hits
}

fn task_matches(task: &TaskView, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    task.label.to_lowercase().contains(query)
        || task.command.to_lowercase().contains(query)
        || task.cwd.to_lowercase().contains(query)
}

pub(super) fn page(
    bench: &Workbench,
    settings: &PlaybookTab,
    playbook: Option<&Playbook>,
    folder: &str,
    query: &str,
    this: &Entity<Workbench>,
    cx: &mut Context<Workbench>,
) -> Vec<AnyElement> {
    let t = Tokens::get(cx).clone();
    let (all_active, all_snoozed) = project_asks(bench, folder, cx);
    let active_asks = filter_asks(&all_active, query);
    let snoozed_asks = filter_asks(&all_snoozed, query);
    let agents = project_agents(bench, folder, query);
    let all_tasks = own_tasks(bench, folder);
    let tasks: Vec<TaskView> = all_tasks
        .iter()
        .filter(|task| task_matches(task, query))
        .cloned()
        .collect();

    let mut sections: Vec<AnyElement> = Vec::new();

    if query.is_empty() {
        let hero_text = match waiting(&all_active) {
            0 => t!("Nothing needs you").to_owned(),
            1 => t!("1 thing needs you").to_owned(),
            count => t!("{count} things need you", count = count),
        };
        sections.push(
            div()
                .text_size(theme::ui_text(20.))
                .line_height(theme::ui_text(24.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(t.text_primary)
                .child(hero_text)
                .into_any_element(),
        );
        let project = bench.project_at(folder);
        sections.extend(
            project.and_then(|project| crate::org_projects::access_line(bench, project, this, cx)),
        );
        sections
            .extend(project.and_then(|project| crate::run_place::kept_line(bench, project, cx)));
        sections.extend(
            project.and_then(|project| crate::org_sharing::strip(bench, project, this, cx)),
        );
        let open_agents = agents.as_ref().map_or(&[][..], |agents| &agents.open);
        sections.push(stat_strip(
            open_agents,
            playbook,
            settings.wide_stats(),
            folder,
            this,
            cx,
        ));
        sections.extend(
            project.and_then(|project| {
                crate::merge_projects::duplicate_line(bench, project, this, cx)
            }),
        );
    }

    let show_asks = query.is_empty() || !active_asks.is_empty() || !snoozed_asks.is_empty();
    if show_asks {
        let target = bench.target();
        let bench_weak = this.downgrade();
        let calls_for_open = active_asks
            .iter()
            .chain(snoozed_asks.iter())
            .map(|call| (call.id.clone(), call.desk().to_owned()))
            .collect::<Vec<_>>();
        let on_open: asks_list::OnOpen = {
            let bench_weak = bench_weak.clone();
            Rc::new(move |id, cx| {
                let desk = calls_for_open
                    .iter()
                    .find(|(cid, _)| cid == id)
                    .map(|(_, desk)| desk.clone());
                if let Some(desk) = desk {
                    let _ = bench_weak.update(cx, |bench, cx| bench.open_in_asks(id, &desk, cx));
                }
            })
        };
        let on_toggle: asks_list::OnToggle = {
            let this = this.clone();
            let folder = folder.to_owned();
            Rc::new(move |cx| {
                this.update(cx, |bench, cx| {
                    if let Some(tab) = bench.settings_of(&folder) {
                        tab.snoozed_open = !tab.snoozed_open;
                    }
                    bench.parts.redraw_stage(cx);
                });
            })
        };

        let decisions_btn = {
            let (this, folder) = (this.clone(), folder.to_owned());
            BaseButton::new("home-asks-decisions")
                .h(px(24.))
                .px(px(7.))
                .rounded(theme::radius_2())
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(t.text_tertiary)
                .hover({
                    let hover = t.surface_hover;
                    let ink = t.text_primary;
                    move |s| s.bg(hover).text_color(ink)
                })
                .on_click(move |_, _, cx| {
                    this.update(cx, |bench, cx| {
                        bench.set_playbook_tab(&folder, Tab::Decisions, cx)
                    });
                })
                .child(t!("Decisions"))
                .into_any_element()
        };

        let asks_body: AnyElement = if active_asks.is_empty() && snoozed_asks.is_empty() {
            div()
                .flex()
                .items_center()
                .gap(SPACE_2)
                .h(px(32.))
                .text_size(theme::ui_text(TEXT_XS_H))
                .text_color(t.text_tertiary)
                .child(ui::icon(Icon::Check, 13.).text_color(t.icon_quiet))
                .child(t!("All answered."))
                .into_any_element()
        } else {
            div()
                .mx(px(-10.))
                .child(
                    AsksList::new(
                        "home-asks",
                        &active_asks,
                        &target,
                        &bench_weak,
                        bench,
                        on_open,
                        asks_list::snooze_on_bench(&bench_weak),
                    )
                    .snoozed(&snoozed_asks, settings.snoozed_open, on_toggle)
                    .render(cx),
                )
                .into_any_element()
        };

        let waits = waiting(&active_asks);
        let count_str = (waits > 0).then(|| SharedString::from(waits.to_string()));
        sections.push(
            div()
                .mt(if query.is_empty() { px(22.) } else { px(0.) })
                .flex()
                .flex_col()
                .child(section_head(
                    t!("Asks"),
                    count_str,
                    None,
                    Some(decisions_btn),
                    cx,
                ))
                .child(asks_body)
                .into_any_element(),
        );
    }

    let agent_count = agents.as_ref().map_or(0, |agents| agents.open.len());
    let show_agents = query.is_empty() || agent_count > 0;
    if show_agents {
        let count_str = (agent_count > 0).then(|| SharedString::from(agent_count.to_string()));
        let rows: AnyElement = match agents.as_ref().filter(|agents| !agents.is_empty()) {
            None => div()
                .py(px(7.))
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(t.text_tertiary)
                .child(t!("No open agents in this project."))
                .into_any_element(),
            Some(agents) => div()
                .mx(px(-4.))
                .child(agents::project_agents_list(bench, agents, cx))
                .into_any_element(),
        };
        sections.push(
            div()
                .mt(px(20.))
                .flex()
                .flex_col()
                .child(section_head(t!("Agents"), count_str, None, None, cx))
                .child(rows)
                .into_any_element(),
        );
    }

    let starts_here = bench.runs_processes();
    // What still runs stays listed, so it can be stopped.
    let tasks: Vec<_> = (tasks.iter())
        .filter(|task| starts_here || run_of(&bench.feeds.in_front().runs, folder, task).is_some())
        .collect();
    let show_procs = !tasks.is_empty() || (query.is_empty() && starts_here);
    if show_procs {
        let config_path = settings.config.as_ref().and_then(|cfg| match &cfg.load {
            ConfigLoad::Valid { path, .. } | ConfigLoad::Invalid { path, .. } => {
                Some(PathBuf::from(path))
            }
            ConfigLoad::Absent { .. } => None,
        });
        let json_link = config_path.map(|path| {
            let this = this.clone();
            BaseButton::new("home-procs-json")
                .h(px(24.))
                .px(px(7.))
                .rounded(theme::radius_2())
                .flex()
                .items_center()
                .gap(SPACE_1)
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(t.text_tertiary)
                .hover({
                    let hover = t.surface_hover;
                    let ink = t.text_primary;
                    move |s| s.bg(hover).text_color(ink)
                })
                .on_click(move |_, _, cx| {
                    let path = path.clone();
                    this.update(cx, |bench, cx| bench.open_file(&path, cx));
                })
                .child("sikemux.json")
                .child(ui::icon(Icon::ExternalLink, 11.))
                .into_any_element()
        });

        let runs = bench.feeds.in_front().runs.clone();
        let add_row = (query.is_empty() && starts_here).then(|| {
            let this = this.clone();
            BaseButton::new("home-procs-add")
                .w_full()
                .h(px(32.))
                .px(px(14.))
                .rounded(theme::radius_2())
                .flex()
                .items_center()
                .gap(SPACE_1H)
                .text_size(theme::ui_text(TEXT_XS_H))
                .text_color(t.text_tertiary)
                .hover({
                    let hover = t.surface_hover;
                    let ink = t.text_primary;
                    move |s| s.bg(hover).text_color(ink)
                })
                .on_click(move |_, window, cx| {
                    this.update(cx, |bench, cx| bench.add_task(window, cx));
                })
                .child(ui::icon(Icon::Plus, 12.))
                .child(t!("Add a process"))
                .into_any_element()
        });

        sections.push(
            div()
                .mt(px(20.))
                .flex()
                .flex_col()
                .child(section_head(t!("Processes"), None, None, json_link, cx))
                .child(
                    div()
                        .mx(px(-10.))
                        .flex()
                        .flex_col()
                        .children(tasks.iter().enumerate().map(|(ix, task)| {
                            proc_row(ix, task, &runs, folder, starts_here, this, cx)
                        }))
                        .children(add_row),
                )
                .into_any_element(),
        );
    }

    if !query.is_empty() && sections.is_empty() {
        sections.push(
            div()
                .py(px(24.))
                .text_size(theme::ui_text(TEXT_XS_H))
                .text_color(t.text_tertiary)
                .child(t!("Nothing in Overview matches “{query}”.", query = query))
                .into_any_element(),
        );
    }

    sections
}

fn stat_strip(
    agents: &[AgentRow],
    playbook: Option<&Playbook>,
    wide: bool,
    folder: &str,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();

    type CellAction = Rc<dyn Fn(&mut Workbench, &mut Context<Workbench>)>;
    let cell = |id: &'static str,
                label: &str,
                badge: Option<String>,
                value: String,
                unit: Option<String>,
                live_dot: bool,
                meta: String,
                on_click: CellAction| {
        let this = this.clone();
        let hover_bg = t.surface_hover;
        BaseButton::new(id)
            .when(wide, |btn| btn.flex_1().min_w_0())
            .when(!wide, |btn| btn.w_full())
            .px(px(16.))
            .pt(px(14.))
            .pb(px(15.))
            .flex()
            .flex_col()
            .items_start()
            .justify_start()
            .line_height(theme::ui_text(17.))
            .hover(move |s| s.bg(hover_bg))
            .on_click(move |_, _, cx| {
                let on_click = on_click.clone();
                this.update(cx, move |bench, cx| on_click(bench, cx));
            })
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(SPACE_2)
                    .child(ui::caps(label, cx).line_height(theme::ui_text(15.)))
                    .children(badge.map(|text| {
                        div()
                            .flex_none()
                            .text_size(theme::ui_text(TEXT_2XS))
                            .line_height(theme::ui_text(15.))
                            .font_weight(FontWeight::MEDIUM)
                            .font_features(theme::tabular())
                            .text_color(t.warn)
                            .whitespace_nowrap()
                            .child(text)
                    })),
            )
            .child(
                div()
                    .mt(SPACE_2)
                    .w_full()
                    .flex()
                    .items_end()
                    .gap(SPACE_1H)
                    .whitespace_nowrap()
                    .child(
                        div()
                            .text_size(theme::ui_text(22.))
                            .line_height(theme::ui_text(24.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .font_features(theme::tabular())
                            .text_color(t.text_primary)
                            .child(value),
                    )
                    .children(unit.map(|u| {
                        div()
                            .pb(px(1.))
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .text_size(theme::ui_text(TEXT_XS))
                            .line_height(theme::ui_text(16.))
                            .text_color(t.text_tertiary)
                            .whitespace_nowrap()
                            .when(live_dot, |row| {
                                row.child(div().size(px(6.)).rounded_full().bg(t.live))
                            })
                            .child(u)
                    })),
            )
            .child(
                div()
                    .mt(SPACE_2)
                    .w_full()
                    .min_w_0()
                    .text_size(theme::ui_text(TEXT_XS))
                    .line_height(theme::ui_text(17.))
                    .font_features(theme::tabular())
                    .text_color(t.text_tertiary)
                    .whitespace_nowrap()
                    .child(meta),
            )
            .into_any_element()
    };

    let working: Vec<&AgentRow> = agents
        .iter()
        .filter(|a| a.busy || matches!(a.status, AgentStatus::Working))
        .collect();
    let agents_meta = if let Some(oldest) = working
        .iter()
        .filter_map(|a| a.started_at.or((a.active_at > 0).then_some(a.active_at)))
        .min()
    {
        t!("Active {ago}", ago = ui::time::ago(oldest))
    } else if agents.is_empty() {
        t!("None open").to_owned()
    } else {
        t!("{n} open", n = agents.len())
    };
    let first_agent = working
        .first()
        .copied()
        .or_else(|| agents.first())
        .map(|a| a.id.clone());
    let cell_agents = cell(
        "home-stat-agents",
        t!("Agents"),
        None,
        working.len().to_string(),
        Some(t!("working").to_owned()),
        !working.is_empty(),
        agents_meta,
        Rc::new(move |bench, cx| {
            if let Some(id) = &first_agent {
                bench.open_agent(id, cx);
            }
        }),
    );

    let decisions = playbook.map_or(&[][..], |p| &p.decisions[..]);
    let standing_decisions = decisions.iter().filter(|d| d.retired.is_none()).count();
    let yours_decisions = decisions
        .iter()
        .filter(|d| d.retired.is_none() && d.learned.agent.is_none())
        .count();
    let folder_dec = folder.to_owned();
    let cell_decisions = cell(
        "home-stat-decisions",
        t!("Decisions"),
        None,
        standing_decisions.to_string(),
        None,
        false,
        if standing_decisions == 0 {
            t!("None yet").to_owned()
        } else {
            t!("{n} yours", n = yours_decisions)
        },
        Rc::new(move |bench, cx| {
            bench.set_playbook_tab(&folder_dec, Tab::Decisions, cx);
        }),
    );

    let mem_entries = playbook.map_or(0, |p| p.rules.len() + p.notes.len());
    let mem_stale = playbook.map_or(0, |p| {
        p.rules
            .iter()
            .chain(p.notes.iter())
            .filter(|e| e.stale)
            .count()
    });
    let folder_mem = folder.to_owned();
    let cell_memory = cell(
        "home-stat-memory",
        t!("Memory"),
        (mem_stale > 0).then(|| t!("{n} stale", n = mem_stale)),
        mem_entries.to_string(),
        Some(if mem_entries == 1 {
            t!("entry").to_owned()
        } else {
            t!("entries").to_owned()
        }),
        false,
        t!("Rules & notes").to_owned(),
        Rc::new(move |bench, cx| {
            bench.set_playbook_tab(&folder_mem, Tab::Memory, cx);
        }),
    );

    let divider = || {
        if wide {
            div().w(theme::border()).flex_none().bg(t.border)
        } else {
            div().h(theme::border()).w_full().flex_none().bg(t.border)
        }
    };

    div()
        .mt(SPACE_4)
        .w_full()
        .flex()
        .when(!wide, |bar| bar.flex_col())
        .rounded(theme::radius_3())
        .border(theme::border())
        .border_color(t.border)
        .overflow_hidden()
        .child(cell_agents)
        .child(divider())
        .child(cell_decisions)
        .child(divider())
        .child(cell_memory)
        .into_any_element()
}

/// The run of `task` going on now.
fn run_of<'a>(runs: &'a [RunView], folder: &str, task: &TaskView) -> Option<&'a RunView> {
    runs.iter().find(|listed| {
        listed.run.project == folder
            && listed.run.task_id == task.id
            && matches!(listed.run.status, RunStatus::Running | RunStatus::Starting)
    })
}

fn proc_row(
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
                SharedString::from(format!("home-proc-open-{ix}")),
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
                SharedString::from(format!("home-proc-restart-{ix}")),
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
                SharedString::from(format!("home-proc-stop-{ix}")),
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
                        .group_hover(PROC_ROW, |s| s.opacity(0.))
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
                    .group_hover(PROC_ROW, |s| s.opacity(1.))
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
                    .group_hover(PROC_ROW, |s| s.opacity(1.))
                    .child(
                        IconButton::new(
                            SharedString::from(format!("home-proc-edit-{ix}")),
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
                            SharedString::from(format!("home-proc-rm-{ix}")),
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
                    SharedString::from(format!("home-proc-start-{ix}")),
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
        .id(SharedString::from(format!("home-proc-{ix}")))
        .group(PROC_ROW)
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
