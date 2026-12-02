use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::base::Button as BaseButton;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, AnyElement, App, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    MouseButton, ParentElement, SharedString, Styled,
};
use sikemux_agents::harness::runs::RunStatus;
use sikemux_calls::tasks::{RunView, Source, TaskView};
use sikemux_corekit::tasks::config::ConfigLoad;
use sikemux_view::calls::{CallState, PersonCall};
use sikemux_view::playbook::{DreamStatus, Playbook};
use sikemux_wire::protocol::AgentStatus;

use super::{section_head, PlaybookTab, Tab};
use crate::agents::rows::AgentRow;
use crate::calls::list::{self as asks_list, AsksList};
use crate::icons::Icon;
use crate::theme::{
    self, Tokens, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, TEXT_2XS, TEXT_2XS_H, TEXT_SM, TEXT_XS,
    TEXT_XS_H,
};
use crate::ui::{self, Button, Clicks, IconButton, Variant};
use crate::workbench::Workbench;

const PROC_ROW: &str = "home-proc-row";

pub(super) fn project_asks(bench: &Workbench, folder: &str) -> (Vec<PersonCall>, Vec<PersonCall>) {
    let place = bench.place();
    let mut active = Vec::new();
    let mut snoozed = Vec::new();
    if let Some(view) = bench.view_at(&place) {
        for call in &view.calls {
            if call.state == CallState::Open && call.project == folder {
                if call.snoozed() {
                    snoozed.push(call.clone());
                } else {
                    active.push(call.clone());
                }
            }
        }
    }
    active.sort_by_key(|call| std::cmp::Reverse(call.raised_at));
    snoozed.sort_by_key(|call| call.snoozed_until.unwrap_or(u64::MAX));
    (active, snoozed)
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

pub(super) fn project_agents(bench: &Workbench, folder: &str) -> Vec<AgentRow> {
    let Some(project) = bench.project_at(folder) else {
        return Vec::new();
    };
    let place = bench.place();
    let mut agents = bench.agents_at(&place, &project.id);
    agents.sort_by_key(|agent| {
        let rank = match agent.status {
            AgentStatus::Blocked => 0u8,
            AgentStatus::Working => 1,
            AgentStatus::Starting => 2,
            _ if agent.busy => 3,
            _ => 4,
        };
        (rank, std::cmp::Reverse(agent.active_at))
    });
    agents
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

pub(super) fn filter_count(bench: &Workbench, folder: &str, query: &str) -> usize {
    if query.is_empty() {
        return 0;
    }
    let (active, snoozed) = project_asks(bench, folder);
    let ask_hits = filter_asks(&active, query).len() + filter_asks(&snoozed, query).len();
    let agent_hits = project_agents(bench, folder)
        .into_iter()
        .filter(|a| agent_matches(a, query))
        .count();
    let task_hits = own_tasks(bench, folder)
        .into_iter()
        .filter(|t| task_matches(t, query))
        .count();
    ask_hits + agent_hits + task_hits
}

fn agent_matches(agent: &AgentRow, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    agent.title.to_lowercase().contains(query)
        || agent
            .name
            .as_deref()
            .is_some_and(|name| name.to_lowercase().contains(query))
        || agent.provider.to_lowercase().contains(query)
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
    let (all_active, all_snoozed) = project_asks(bench, folder);
    let active_asks = filter_asks(&all_active, query);
    let snoozed_asks = filter_asks(&all_snoozed, query);
    let all_agents = project_agents(bench, folder);
    let agents: Vec<AgentRow> = all_agents
        .iter()
        .filter(|a| agent_matches(a, query))
        .cloned()
        .collect();
    let all_tasks = own_tasks(bench, folder);
    let tasks: Vec<TaskView> = all_tasks
        .iter()
        .filter(|task| task_matches(task, query))
        .cloned()
        .collect();

    let mut sections: Vec<AnyElement> = Vec::new();

    if query.is_empty() {
        let hero_text = match all_active.len() {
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
        sections.push(stat_strip(
            &all_active,
            &all_snoozed,
            &all_agents,
            playbook,
            settings.wide_stats(),
            folder,
            this,
            cx,
        ));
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

        let count_str =
            (!active_asks.is_empty()).then(|| SharedString::from(active_asks.len().to_string()));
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

    let show_agents = query.is_empty() || !agents.is_empty();
    if show_agents {
        let count_str = (!agents.is_empty()).then(|| SharedString::from(agents.len().to_string()));
        let rows: AnyElement = if agents.is_empty() {
            div()
                .py(px(7.))
                .text_size(theme::ui_text(TEXT_XS))
                .text_color(t.text_tertiary)
                .child(t!("No open agents in this project."))
                .into_any_element()
        } else {
            div()
                .mx(px(-10.))
                .flex()
                .flex_col()
                .children(agents.iter().map(|agent| agent_row(bench, agent, this, cx)))
                .into_any_element()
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

    let show_procs = query.is_empty() || !tasks.is_empty();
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
        let add_row = query.is_empty().then(|| {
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
                        .children(
                            tasks
                                .iter()
                                .enumerate()
                                .map(|(ix, task)| proc_row(ix, task, &runs, folder, this, cx)),
                        )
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

#[allow(clippy::too_many_arguments)]
fn stat_strip(
    active_asks: &[PersonCall],
    snoozed_asks: &[PersonCall],
    agents: &[AgentRow],
    playbook: Option<&Playbook>,
    wide: bool,
    folder: &str,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let fill = if crate::see_through::clear(cx) {
        t.surface_hover.opacity(0.45)
    } else {
        t.surface_composer
    };

    type TileAction = Rc<dyn Fn(&mut Workbench, &mut Context<Workbench>)>;
    let tile = |id: &'static str,
                label: &str,
                icon: Icon,
                value: String,
                unit: Option<String>,
                live_dot: bool,
                micro: Option<AnyElement>,
                meta: String,
                flag: Option<String>,
                on_click: TileAction| {
        let this = this.clone();
        let hover_bg = t.surface_raised;
        let hover_border = t.border_strong;
        BaseButton::new(id)
            .flex_1()
            .min_w_0()
            .h(px(84.))
            .px(px(14.))
            .py(px(11.))
            .flex()
            .flex_col()
            .rounded(theme::radius_3())
            .bg(fill)
            .border(theme::border())
            .border_color(t.border)
            .hover(move |s| s.bg(hover_bg).border_color(hover_border))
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
                    .h(px(14.))
                    .child(ui::caps(label, cx))
                    .child(ui::icon(icon, 13.).text_color(t.icon_quiet)),
            )
            .child(
                div()
                    .mt(px(5.))
                    .flex()
                    .items_baseline()
                    .gap(SPACE_1H)
                    .whitespace_nowrap()
                    .child(
                        div()
                            .text_size(theme::ui_text(24.))
                            .line_height(theme::ui_text(28.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .font_features(theme::tabular())
                            .text_color(t.text_primary)
                            .child(value),
                    )
                    .children(unit.map(|u| {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .text_size(theme::ui_text(TEXT_XS))
                            .text_color(t.text_tertiary)
                            .when(live_dot, |row| {
                                row.child(div().size(px(6.)).rounded_full().bg(t.live))
                            })
                            .child(u)
                    })),
            )
            .child(
                div()
                    .mt_auto()
                    .w_full()
                    .h(px(14.))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .text_size(theme::ui_text(TEXT_2XS_H))
                    .font_features(theme::tabular())
                    .text_color(t.text_tertiary)
                    .whitespace_nowrap()
                    .children(micro)
                    .child(div().flex_1().min_w_0().truncate().child(meta))
                    .children(flag.map(|f| div().flex_none().text_color(t.warn).child(f))),
            )
            .into_any_element()
    };

    let oldest_meta = if let Some(oldest) = active_asks.iter().min_by_key(|c| c.raised_at) {
        t!("Oldest {age}", age = ui::time::ago(oldest.raised_at))
    } else if !snoozed_asks.is_empty() {
        t!("{n} snoozed", n = snoozed_asks.len())
    } else {
        t!("All answered").to_owned()
    };
    let asks_pips = (!active_asks.is_empty() || !snoozed_asks.is_empty()).then(|| {
        div()
            .flex()
            .flex_none()
            .gap(px(3.))
            .children(
                (0..active_asks.len().min(5))
                    .map(|_| div().w(px(12.)).h(px(3.)).rounded(px(2.)).bg(t.warn)),
            )
            .children((0..snoozed_asks.len().min(3)).map(|_| {
                div()
                    .w(px(12.))
                    .h(px(3.))
                    .rounded(px(2.))
                    .bg(t.border_strong)
            }))
            .into_any_element()
    });
    let first_ask = active_asks
        .first()
        .map(|c| (c.id.clone(), c.desk().to_owned()));
    let tile_asks = tile(
        "home-stat-asks",
        t!("Needs you"),
        Icon::Inbox,
        active_asks.len().to_string(),
        Some(if active_asks.len() == 1 {
            t!("ask").to_owned()
        } else {
            t!("asks").to_owned()
        }),
        false,
        asks_pips,
        oldest_meta,
        None,
        Rc::new(move |bench, cx| {
            if let Some((id, desk)) = &first_ask {
                bench.open_in_asks(id, desk, cx);
            }
        }),
    );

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
    let tile_agents = tile(
        "home-stat-agents",
        t!("Agents"),
        Icon::Agent,
        working.len().to_string(),
        Some(t!("working").to_owned()),
        !working.is_empty(),
        None,
        agents_meta,
        None,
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
    let agents_decisions = standing_decisions.saturating_sub(yours_decisions);
    let dec_split = (standing_decisions > 0).then(|| {
        let total = standing_decisions as f32;
        let you_w = (44. * (yours_decisions as f32 / total)).clamp(3., 41.);
        let ag_w = (44. - you_w - 2.).max(0.);
        div()
            .flex()
            .flex_none()
            .gap(px(2.))
            .w(px(44.))
            .h(px(3.))
            .when(yours_decisions > 0, |row| {
                row.child(
                    div()
                        .w(px(you_w))
                        .h_full()
                        .rounded(px(2.))
                        .bg(t.text_secondary),
                )
            })
            .when(agents_decisions > 0, |row| {
                row.child(
                    div()
                        .w(px(ag_w))
                        .h_full()
                        .rounded(px(2.))
                        .bg(t.border_strong),
                )
            })
            .into_any_element()
    });
    let folder_dec = folder.to_owned();
    let tile_decisions = tile(
        "home-stat-decisions",
        t!("Decisions"),
        Icon::Clock,
        standing_decisions.to_string(),
        None,
        false,
        dec_split,
        if standing_decisions == 0 {
            t!("None yet").to_owned()
        } else {
            t!("{n} yours", n = yours_decisions)
        },
        None,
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
    let dream_meta = playbook
        .and_then(|p| p.dreaming.as_ref())
        .map(|d| {
            if d.status == DreamStatus::Running {
                t!("Dreaming…").to_owned()
            } else if let Some(last) = d.runs.first() {
                t!("Dreamed {ago}", ago = ui::time::ago(last.ran_at))
            } else {
                t!("Not dreamed yet").to_owned()
            }
        })
        .unwrap_or_else(|| t!("Memory").to_owned());
    let folder_mem = folder.to_owned();
    let tile_memory = tile(
        "home-stat-memory",
        t!("Memory"),
        Icon::Book,
        mem_entries.to_string(),
        Some(if mem_entries == 1 {
            t!("entry").to_owned()
        } else {
            t!("entries").to_owned()
        }),
        false,
        None,
        dream_meta,
        (mem_stale > 0).then(|| t!("{n} stale", n = mem_stale)),
        Rc::new(move |bench, cx| {
            bench.set_playbook_tab(&folder_mem, Tab::Memory, cx);
        }),
    );

    if wide {
        div()
            .mt(px(16.))
            .flex()
            .gap(SPACE_2H)
            .child(tile_asks)
            .child(tile_agents)
            .child(tile_decisions)
            .child(tile_memory)
            .into_any_element()
    } else {
        div()
            .mt(px(16.))
            .flex()
            .flex_col()
            .gap(SPACE_2H)
            .child(
                div()
                    .flex()
                    .gap(SPACE_2H)
                    .child(tile_asks)
                    .child(tile_agents),
            )
            .child(
                div()
                    .flex()
                    .gap(SPACE_2H)
                    .child(tile_decisions)
                    .child(tile_memory),
            )
            .into_any_element()
    }
}

fn agent_row(
    bench: &Workbench,
    agent: &AgentRow,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let name = agent.name.as_deref().unwrap_or(&agent.provider);
    let mark = ui::mark(&agent.provider, 12., cx);
    let target = bench.target();
    let bench_weak = this.downgrade();
    let pill = match bench.agent_by_id(&agent.id) {
        Some(known) => crate::chat::agent_pill(&known, 11.5, &bench_weak, cx).into_any_element(),
        None => {
            crate::chat::unknown_agent_pill(&agent.id, name, mark, 11.5, target, &bench_weak, cx)
        }
    };
    let title = if agent.title.is_empty() {
        format!("@{name}")
    } else {
        agent.title.clone()
    };
    let status_text = match agent.status {
        AgentStatus::Working => Some(t!("Working")),
        AgentStatus::Blocked => Some(t!("Waiting on you")),
        AgentStatus::Starting => Some(t!("Starting")),
        AgentStatus::Stopped => Some(t!("Stopped")),
        _ => None,
    };
    let age = if agent.active_at > 0 {
        ui::time::ago(agent.active_at)
    } else {
        String::new()
    };
    let (this_open, id) = (this.clone(), agent.id.clone());

    div()
        .id(SharedString::from(format!("home-agent-{}", agent.id)))
        .h(px(32.))
        .px(px(10.))
        .rounded(theme::radius_2())
        .flex()
        .items_center()
        .gap(SPACE_2H)
        .cursor_pointer()
        .hover(move |s| s.bg(t.surface_hover))
        .clicks(move |_, _, cx| {
            let id = id.clone();
            this_open.update(cx, |bench, cx| bench.open_agent(&id, cx));
        })
        .child(
            div()
                .w(px(108.))
                .flex_none()
                .flex()
                .items_center()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(pill),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(theme::ui_text(TEXT_SM))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.text_primary)
                .child(title),
        )
        .children(status_text.map(|words| {
            let color = match agent.status {
                AgentStatus::Blocked => t.warn,
                AgentStatus::Working => t.live,
                _ => t.text_tertiary,
            };
            div()
                .flex_none()
                .text_size(theme::ui_text(TEXT_2XS_H))
                .text_color(color)
                .whitespace_nowrap()
                .child(words)
        }))
        .child(
            div()
                .w(px(36.))
                .flex_none()
                .flex()
                .justify_end()
                .text_size(theme::ui_text(TEXT_2XS_H))
                .font_features(theme::tabular())
                .text_color(t.text_tertiary)
                .whitespace_nowrap()
                .child(age),
        )
        .into_any_element()
}

fn proc_row(
    ix: usize,
    task: &TaskView,
    runs: &[RunView],
    folder: &str,
    this: &Entity<Workbench>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let active_run = runs.iter().find(|r| {
        r.run.project == folder
            && r.run.task_id == task.id
            && matches!(r.run.status, RunStatus::Running | RunStatus::Starting)
    });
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
        let restart_btn = {
            let (this, folder, task_id) = (this.clone(), folder.to_owned(), task.id.clone());
            IconButton::new(
                SharedString::from(format!("home-proc-restart-{ix}")),
                Icon::Rotate,
                t!("Restart"),
            )
            .small()
            .on_click(move |_, _, cx| {
                let (folder, task_id) = (folder.clone(), task_id.clone());
                this.update(cx, |bench, cx| bench.start_task_in(folder, &task_id, cx));
            })
            .into_any_element()
        };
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
                    .child(restart_btn)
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
