use gpui_kit::component::menu::ContextMenuExt;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    div, px, relative, AnyElement, App, ClickEvent, Context, FontWeight, Hsla, InteractiveElement,
    IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled,
};

use crate::agents::derive::{DerivedAgents, FeedTree, Fold, HeadSection, ProjectAgents};
use crate::agents::menu::AgentMenu;
use crate::agents::recent_row::pin_chat;
use crate::agents::rows::{self, AgentRow};
use crate::agents::{folding, tree, SNOOZED};
use crate::core::Target;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::motion;
use crate::rail::Rail;
use crate::theme::{self, Tokens, SPACE_0, SPACE_1, SPACE_1H, SPACE_2, TEXT_2XS, TEXT_3XS};
use crate::ui::{self, Clicks, Group, IconButton, Row};
use crate::workbench::Workbench;

const INDENT: f32 = 18.;
const AGENT_ROW: &str = "agent-row";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RowSurface {
    Rail,
    Home,
}

impl RowSurface {
    fn key(self, base: String) -> String {
        match self {
            Self::Rail => base,
            Self::Home => format!("home-{base}"),
        }
    }

    fn id(self, base: String) -> SharedString {
        SharedString::from(self.key(base))
    }
}

#[derive(Clone, Copy)]
pub(super) struct RowDraw {
    pub(super) surface: RowSurface,
    pub(super) glided: bool,
    pub(super) show_project: bool,
}

struct DrawnTrees {
    rows: Vec<(String, AnyElement)>,
    shown: Vec<(String, AgentRow)>,
}

fn draw_trees(
    draw: RowDraw,
    bench: &Workbench,
    trees: &[FeedTree],
    teams: bool,
    cx: &mut Context<Workbench>,
) -> DrawnTrees {
    let folded = &bench.rails.folded_teams;
    let mut rows: Vec<(String, AnyElement)> = Vec::new();
    let mut shown: Vec<(String, AgentRow)> = Vec::new();
    let mut place = |placed: &[tree::Placed],
                     rows: &mut Vec<(String, AnyElement)>,
                     cx: &mut Context<Workbench>| {
        for placed in placed {
            let fold = (teams && placed.below > 0).then(|| Fold {
                open: !folded.contains(&placed.row.id),
                count: placed.below,
            });
            let row = agent_row(draw, bench, &placed.row, &placed.hang, fold, cx);
            rows.push((placed.row.id.clone(), row));
            shown.push((placed.row.id.clone(), placed.row.clone()));
        }
    };
    for tree in trees {
        match tree {
            FeedTree::Chief(section) => {
                let head = chief_row(draw, bench, section, cx);
                let head = match section.team.is_empty() {
                    true => head,
                    false => div()
                        .relative()
                        .child(head)
                        .children(hang_lines(
                            &tree::Hang {
                                open: true,
                                ..Default::default()
                            },
                            cx,
                        ))
                        .into_any_element(),
                };
                rows.push((section.fold_id.clone(), head));
                place(&section.team, &mut rows, cx);
            }
            FeedTree::Own(placed) => {
                place(placed, &mut rows, cx);
            }
        }
    }
    DrawnTrees { rows, shown }
}

pub(crate) fn project_agents_list(
    bench: &Workbench,
    agents: &ProjectAgents,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let draw = RowDraw {
        surface: RowSurface::Home,
        glided: false,
        show_project: false,
    };
    let drawn = draw_trees(draw, bench, &agents.trees, agents.teams, cx);
    let rows: Vec<AnyElement> = drawn.rows.into_iter().map(|(_, row)| row).collect();
    let snoozed: Vec<AnyElement> = agents
        .snoozed
        .iter()
        .map(|placed| agent_row(draw, bench, &placed.row, &placed.hang, None, cx))
        .collect();
    let has_rows = !rows.is_empty();
    div()
        .id("home-agents-list")
        .flex()
        .flex_col()
        .when(has_rows, |wrap| {
            wrap.child(div().flex().flex_col().gap(SPACE_0).children(rows))
        })
        .when(!snoozed.is_empty(), |wrap| {
            let group = folding(Group::new(t!("Snoozed"), ""), SNOOZED, bench, cx);
            let group = match has_rows {
                true => group,
                false => group.first(),
            };
            wrap.child(
                div()
                    .id("home-agents-snoozed")
                    .child(group.children(snoozed)),
            )
        })
        .into_any_element()
}

pub(super) fn team_rows(
    bench: &Workbench,
    derived: &DerivedAgents,
    cx: &mut Context<Workbench>,
) -> (Option<AnyElement>, Vec<AnyElement>) {
    let chosen = bench.agent().map(|agent| agent.id);
    let glided = bench
        .rails
        .glide
        .borrow_mut()
        .choose(chosen, cx.reduce_motion());
    let teams = bench.filter_text().is_empty();
    let multi_project = derived.multi_project;
    let DrawnTrees { rows: drawn, shown } = draw_trees(
        RowDraw {
            surface: RowSurface::Rail,
            glided,
            show_project: multi_project,
        },
        bench,
        &derived.trees,
        teams,
        cx,
    );
    let view = format!(
        "{}:{}:{}",
        bench.rails.all_projects,
        bench.project().map_or("", |project| project.id.as_str()),
        bench.filter_text()
    );
    let lasting = crate::motion::ROW_DEPARTURE
        .close
        .duration
        .max(crate::motion::ARRIVE_SLIDE.duration);
    let mut seen = bench.rails.seen.borrow_mut();
    let (arriving, left) = seen.update(view, shown, usize::MAX, lasting);
    let mut order: Vec<String> = drawn.iter().map(|(id, _)| id.clone()).collect();
    let mut rows: Vec<AnyElement> = drawn
        .into_iter()
        .map(|(id, row)| match arriving.contains(&id) {
            true => {
                let key = SharedString::from(format!("arrive:{id}"));
                crate::motion::arriving(key, crate::motion::ROW_ARRIVAL, row).into_any_element()
            }
            false => row,
        })
        .collect();
    for gone in left {
        let row = agent_row(
            RowDraw {
                surface: RowSurface::Rail,
                glided: false,
                show_project: multi_project,
            },
            bench,
            &gone.item,
            &tree::Hang::default(),
            None,
            cx,
        );
        let key = SharedString::from(format!("depart:{}", gone.id));
        let row = crate::motion::departing(key, gone.since, crate::motion::ROW_DEPARTURE, row);
        rows.insert(gone.at.min(rows.len()), row.into_any_element());
        order.insert(gone.at.min(order.len()), gone.id.clone());
    }
    let mut glide = bench.rails.glide.borrow_mut();
    glide.set_order(order);
    let chosen = Tokens::get(cx).surface_chosen;
    let copy = glide.copy(move |copy| copy.rounded(theme::radius_2()).bg(chosen));
    (copy, rows)
}

fn hang_lines(hang: &tree::Hang, cx: &App) -> Vec<AnyElement> {
    let t = Tokens::get(cx).clone();
    let at = |level: usize| px(14. + INDENT * level as f32);
    let spine = |level: usize| div().absolute().left(at(level)).w(px(1.)).bg(t.tree_spine);
    let mut lines: Vec<AnyElement> = Vec::new();
    for (level, line) in hang.lines.iter().enumerate() {
        match line {
            tree::Line::Blank => {}
            tree::Line::Through => {
                lines.push(spine(level).top(px(-2.)).bottom(px(-2.)).into_any_element())
            }
            tree::Line::Tick => {
                lines.push(spine(level).top(px(-2.)).bottom(px(-2.)).into_any_element());
                lines.push(
                    div()
                        .absolute()
                        .top(px(14.))
                        .left(at(level))
                        .w(px(7.))
                        .h(px(1.))
                        .bg(t.tree_tick)
                        .into_any_element(),
                );
            }
            tree::Line::Corner => lines.push(
                div()
                    .absolute()
                    .top(px(-2.))
                    .left(at(level))
                    .w(px(8.))
                    .h(px(17.))
                    .border_l(crate::theme::border())
                    .border_b(crate::theme::border())
                    .border_color(t.tree_spine)
                    .rounded_bl(px(4.))
                    .into_any_element(),
            ),
        }
    }
    if hang.open {
        lines.push(
            spine(hang.depth)
                .top(px(26.))
                .bottom(px(-2.))
                .into_any_element(),
        );
    }
    lines
}

impl Workbench {
    pub fn fold_team(&mut self, lead: &str, cx: &mut Context<Self>) {
        if !self.rails.folded_teams.remove(lead) {
            self.rails.folded_teams.insert(lead.to_owned());
        }
        self.rails.folded_teams_rev = self.rails.folded_teams_rev.wrapping_add(1);
        self.redraw_rail(Rail::Agents, cx);
        self.parts.redraw_stage(cx);
    }
}

fn fold_mark(
    surface: RowSurface,
    id: &str,
    base: AnyElement,
    fold: Option<&Fold>,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let Some(fold) = fold else {
        return base;
    };
    let t = Tokens::get(cx).clone();
    let fold_id = id.to_owned();
    div()
        .relative()
        .size(px(20.))
        .child(
            div()
                .group_hover(ui::ROW, |mark| mark.opacity(0.))
                .child(base),
        )
        .child(
            div()
                .id(surface.id(format!("team-fold:{id}")))
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .opacity(0.)
                .group_hover(ui::ROW, |chevron| chevron.opacity(1.))
                .clicks(cx.listener(move |bench, _, _, cx| {
                    cx.stop_propagation();
                    bench.fold_team(&fold_id, cx);
                }))
                .child(motion::turn(
                    surface.key(format!("team-chevron:{id}")),
                    motion::fold_angle(fold.open),
                    motion::LANE_FOLD,
                    ui::icon(Icon::Chevron, 11.).text_color(t.text_secondary),
                )),
        )
        .into_any_element()
}

fn fold_count_pill(fold: Option<&Fold>, cx: &App) -> Option<AnyElement> {
    let fold = fold.filter(|fold| !fold.open)?;
    let t = Tokens::get(cx);
    Some(
        div()
            .flex_none()
            .px(px(5.))
            .rounded_full()
            .bg(t.surface_hover)
            .text_color(t.text_tertiary)
            .text_size(crate::theme::ui_text(TEXT_3XS))
            .line_height(crate::theme::ui_text(15.))
            .font_features(crate::theme::tabular())
            .child(format!("+{}", fold.count))
            .into_any_element(),
    )
}

/// The one thing a row says about how its agent stands, the first of these that holds: on a live
/// call, making sound, its turn, asleep until a time, then what it runs in the background. The
/// hover card says the rest.
#[derive(Default)]
struct RowState {
    live: Option<AnyElement>,
    wake: Option<AnyElement>,
    status: Option<AnyElement>,
    counts: Option<AnyElement>,
}

impl RowState {
    fn of(bench: &Workbench, agent: &AgentRow, cx: &mut Context<Workbench>) -> Self {
        if bench.is_agent_live_call(&agent.id, agent.chief, cx) {
            return Self {
                live: Some(crate::voice::call::rail_live_badge(cx)),
                ..Self::default()
            };
        }
        let sound = bench.sound_mark(format!("row-sound-{}", agent.id), &agent.id, cx);
        let status = sound.or_else(|| ui::turn_mark(&agent.id, agent.turn.as_ref()));
        if let (None, Some(until)) = (&status, agent.snoozed_until) {
            return Self {
                wake: Some(crate::agents::settled::wake_label(until, cx)),
                ..Self::default()
            };
        }
        Self {
            counts: (status.is_none())
                .then(|| counts(agent, cx))
                .flatten()
                .map(IntoElement::into_any_element),
            status,
            ..Self::default()
        }
    }
}

pub(super) fn agent_row(
    draw: RowDraw,
    bench: &Workbench,
    agent: &AgentRow,
    hang: &tree::Hang,
    fold: Option<Fold>,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let RowDraw {
        surface,
        glided,
        show_project,
    } = draw;
    let in_rail = surface == RowSurface::Rail;
    let elsewhere = agent.place != bench.place();
    let project = (in_rail && bench.rails.all_projects)
        .then(|| {
            bench
                .project_on(&agent.place, &agent.project)
                .or_else(|| bench.project_on(&Place::This, &agent.project))
        })
        .flatten()
        .map(|project| {
            crate::rail::chief_of(bench, &agent.place, project)
                .0
                .to_string()
        });
    let chosen = in_rail && bench.agent().is_some_and(|front| front.id == agent.id);
    let id = agent.id.clone();
    let mark = fold_mark(surface, &agent.id, agent.mark(20., cx), fold.as_ref(), cx);
    let worker = !agent.chief
        && (bench.project_on(&agent.place, &agent.project))
            .is_some_and(|project| project.chief.is_some());
    let number = in_rail
        .then(|| bench.rails.numbers.badge(&agent.id, cx))
        .flatten();
    let numbered = number.is_some();
    let away = agent.snoozed_until.is_some() || agent.settled_at.is_some();
    let mark = match away {
        true => div().opacity(0.55).child(mark).into_any_element(),
        false => mark,
    };
    let RowState {
        live,
        wake,
        status,
        counts,
    } = RowState::of(bench, agent, cx);
    let fades = status.is_none();
    let pin = (bench.chat_of(&agent.id))
        .filter(|_| !elsewhere)
        .map(|chat| (chat.pinned, pin_chat(&cx.entity(), chat).1));
    let editing = in_rail
        .then(|| {
            bench
                .overlays
                .retitling
                .as_ref()
                .filter(|retitling| retitling.agent == agent.id && retitling.in_rail)
                .map(|retitling| crate::home::retitle_field(retitling, 13., cx).w_full())
        })
        .flatten();
    let said = in_rail
        .then(|| (bench.chat_of(&agent.id)).and_then(|chat| bench.said_in(&chat.id)))
        .flatten();
    let place_name = (show_project && hang.depth == 0)
        .then(|| project.clone())
        .flatten();
    let host_tip = host_tip(bench, agent);
    let lead_apart = (hang.lead_apart.as_deref())
        .and_then(|lead| bench.agent_by_id(lead))
        .and_then(|lead| lead.name)
        .map(|lead| ui::meta(format!("@{lead} ›"), cx).pl(SPACE_2));
    let first = place_name.is_none() && lead_apart.is_none();
    let host = match &agent.place {
        Place::Account(key) if elsewhere => Some(bench.host_name(key)),
        _ => None,
    };
    let name = match (agent.handle(), host) {
        (Some(name), Some(host)) => Some(t!("@{name} on {host}", name = name, host = host)),
        (Some(name), None) => Some(format!("@{name}")),
        (None, Some(host)) => Some(t!("on {host}", host = host)),
        (None, None) => None,
    }
    .filter(|_| !numbered)
    .map(|name| ui::meta(name, cx).when(first, |name| name.pl(SPACE_2)));
    let shut_fold = fold.as_ref().filter(|fold| !fold.open);
    // Hover buttons cover name and counts, which fade in place so nothing shifts horizontally.
    let covered = fades
        && !numbered
        && (place_name.is_some() || name.is_some() || counts.is_some())
        && shut_fold.is_none()
        && wake.is_none();
    let (place, name, counts) = match covered {
        true => {
            let tail = div()
                .flex()
                .items_center()
                .justify_end()
                .gap(SPACE_2)
                .min_w(px(if pin.is_some() { 40. } else { 20. }))
                .pr(SPACE_1)
                .children(place_name.map(|name| project_place(name, cx).pl(SPACE_2)))
                .children(name)
                .children(counts);
            (
                None,
                Some(ui::gives_way(AGENT_ROW, tail).into_any_element()),
                None,
            )
        }
        false => (
            place_name.map(|name| {
                let badge = project_place(name, cx).pl(SPACE_2);
                match fades {
                    true => ui::gives_way(AGENT_ROW, badge).into_any_element(),
                    false => badge.into_any_element(),
                }
            }),
            name.map(|name| {
                let name = name.pr(SPACE_1);
                match fades {
                    true => ui::gives_way(AGENT_ROW, name).into_any_element(),
                    false => name.into_any_element(),
                }
            }),
            counts.map(|counts| match fades {
                true => ui::gives_way(AGENT_ROW, counts).into_any_element(),
                false => counts.into_any_element(),
            }),
        ),
    };
    let in_window = (bench.window_showing(&agent.id, cx)).map(|_| {
        crate::fronts::in_another_window(surface.id(format!("agent-window-{}", agent.id)), cx)
    });
    let row = Row::new(
        surface.id(format!("agent-{}", agent.id)),
        agent.title.clone(),
    )
    .title_view(editing)
    .when_some(said, |row, said| {
        row.subtitle(crate::pickers::recent::said_line(said, cx))
    })
    .mark(22., mark)
    .when(!covered && !numbered, |row| {
        row.hover_padding(AGENT_ROW, if pin.is_some() { 48. } else { 28. })
    })
    .chosen(chosen)
    .glided(glided && chosen)
    .compact(bench.rail_compact())
    .status(status)
    .when(away, Row::quiet)
    .tip(host_tip)
    .on_click(cx.listener({
        let id = id.clone();
        let agent_place = agent.place.clone();
        move |bench, event: &ClickEvent, window, cx| {
            if in_rail
                && bench
                    .overlays
                    .retitling
                    .as_ref()
                    .is_some_and(|retitling| retitling.agent == id)
            {
                return;
            }
            if in_rail && event.click_count() == 2 {
                bench.retitle(&id, true, window, cx);
                return;
            }
            if worker {
                crate::keymap::counted("chat.openWorker", cx);
            }
            match in_rail {
                true => bench.open_found_agent_at(&id, agent_place.clone(), cx),
                false => bench.open_agent_at(&id, agent_place.clone(), cx),
            }
        }
    }))
    .children(live)
    .children(in_window)
    .children(place)
    .children(lead_apart)
    .children(name)
    .children(fold_count_pill(fold.as_ref(), cx))
    .children(wake)
    .children(counts)
    .children(number);
    let lines = hang_lines(hang, cx);
    let card = in_rail
        .then(|| crate::agents::card::view(bench, agent, project.as_deref(), cx))
        .flatten();
    let close = agent.id.clone();
    let actions = ui::hover_actions(AGENT_ROW)
        .top_0()
        .h(px(crate::theme::dense(if bench.rail_compact() {
            27.
        } else {
            28.
        })))
        .children(pin.map(|(pinned, pin)| {
            let label = match pinned {
                true => t!("Unpin {title}", title = agent.title),
                false => t!("Pin {title}", title = agent.title),
            };
            IconButton::new(
                surface.id(format!("pin-{}", agent.id)),
                if pinned { Icon::PinOff } else { Icon::Pin },
                label,
            )
            .small()
            .pressed(pinned)
            .on_click(move |_, window, cx| pin(window, cx))
        }))
        .child(ui::close_button(
            surface.id(format!("close-{}", agent.id)),
            t!("End {name}", name = crate::recents::called(agent)),
            cx.listener({
                let row = agent.clone();
                move |bench, _, _, cx| match elsewhere {
                    true => bench.close_elsewhere(&row, cx),
                    false => bench.close_agents(vec![close.clone()], cx),
                }
            }),
            cx,
        ));
    let chat = bench.chat_of(&agent.id);
    let dragged = crate::drag::DraggedChat {
        open: (!elsewhere).then(|| agent.id.clone()),
        agent: (agent.name.clone())
            .filter(|_| !elsewhere)
            .map(|name| (agent.id.clone(), name)),
        recent: chat.filter(|_| !elsewhere).map(|chat| chat.id.clone()),
        pinned: chat.is_some_and(|chat| chat.pinned),
        tab: None,
        label: agent.title.clone().into(),
    };
    let (menu_bench, menu_row) = (cx.weak_entity(), agent.clone());
    let wrap = div()
        .id(surface.id(format!("agent-menu-{}", agent.id)))
        .group(AGENT_ROW)
        .relative();
    let label = match &agent.name {
        Some(name) if agent.titled => format!("{}, @{name}", agent.title),
        _ => agent.title.clone(),
    };
    let keyed_id = format!("agent-{}", agent.id);
    let row = crate::drag::chat(wrap, dragged, cx.weak_entity())
        .pl(px(INDENT * hang.depth as f32))
        .when(in_rail, |wrap| {
            wrap.on_hover({
                let id = id.clone();
                cx.listener(move |bench, inside: &bool, _, cx| {
                    bench.rest_on_agent(&id, *inside, cx)
                })
            })
            .on_mouse_move(cx.listener(move |bench, _, _, cx| bench.move_on_agent(&id, cx)))
            .on_mouse_down(
                gpui_kit::MouseButton::Left,
                cx.listener(|bench, _, _, cx| bench.close_card(cx)),
            )
        })
        .child(row)
        .children(called(surface, agent, cx))
        .when(!numbered, |wrap| wrap.child(actions))
        .children(lines)
        .when(card.is_some(), |wrap| {
            wrap.child(crate::agents::card::follow_row(cx.entity()))
        })
        .children(card.map(|card| div().absolute().top_0().left_0().child(card)))
        .context_menu(ui::menu(move |popup, window, cx| {
            match menu_bench.update(cx, |bench, cx| AgentMenu::of_row(bench, &menu_row, cx)) {
                Ok(Some(menu)) => menu.build(popup, window, cx),
                _ => popup,
            }
        }));
    match in_rail {
        true => (bench.rails.keyed(Rail::Agents)).row(keyed_id, label, row, cx),
        false => row.into_any_element(),
    }
}

fn project_place(name: String, cx: &App) -> gpui_kit::Div {
    let t = Tokens::get(cx);
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(3.))
        .text_color(t.text_tertiary)
        .child(ui::icon(Icon::Folder, 11.))
        .child(ui::text(name, TEXT_2XS, FontWeight::MEDIUM))
}

/// Where a chief's row leads: the chief at work, or the core that would start it.
pub(super) struct ChiefLink {
    chief: Option<(String, Place)>,
    home: Option<(String, String)>,
    project: String,
}

impl ChiefLink {
    pub(super) fn of(section: &HeadSection) -> Self {
        let project = &section.project;
        Self {
            chief: (section.chief.as_ref()).map(|chief| (chief.id.clone(), chief.place.clone())),
            home: project.chief_home.as_ref().and_then(|home| {
                let copy = (project.copies.iter()).find(|copy| copy.host == home.host)?;
                Some((home.host.clone(), copy.project.clone()))
            }),
            project: project.id.clone(),
        }
    }

    pub(super) fn open(&self, bench: &mut Workbench, cx: &mut Context<Workbench>) {
        match (&self.chief, &self.home) {
            (Some((id, place)), _) => bench.open_agent_at(id, place.clone(), cx),
            (None, Some((host, project))) => {
                let on = Target::new(&bench.asks, bench.place_of(host));
                bench.open_chief_on(on, project, cx);
            }
            (None, None) => bench.open_chief(&self.project, cx),
        }
    }
}

fn chief_row(
    draw: RowDraw,
    bench: &Workbench,
    section: &HeadSection,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let surface = draw.surface;
    let project = &section.project;
    let chief = section.chief.as_ref();
    let named = draw.show_project;
    let fold = section.fold.as_ref();
    let team_needs_you = section.team_needs_you;
    let t = Tokens::get(cx).clone();
    let chosen = surface == RowSurface::Rail
        && chief.is_some_and(|chief| bench.agent().is_some_and(|front| front.id == chief.id));
    let fold_id = format!("chief:{}", project.id);
    let mark = fold_mark(
        surface,
        &fold_id,
        ui::chief_mark(20.).into_any_element(),
        fold,
        cx,
    );
    let live_badge = bench
        .is_agent_live_call(chief.map_or("", |c| c.id.as_str()), true, cx)
        .then(|| crate::voice::call::rail_live_badge(cx));
    let status = chief
        .filter(|_| live_badge.is_none())
        .and_then(|chief| {
            bench
                .sound_mark(format!("row-sound-{}", chief.id), &chief.id, cx)
                .or_else(|| ui::turn_mark(&chief.id, chief.turn.as_ref()))
        })
        .or_else(|| {
            (team_needs_you && live_badge.is_none()).then(|| {
                div()
                    .size(px(7.))
                    .rounded_full()
                    .bg(t.warn)
                    .into_any_element()
            })
        });
    let place = named.then(|| {
        let chief_place = chief.map_or_else(|| bench.place(), |chief| chief.place.clone());
        let label = crate::rail::chief_of(bench, &chief_place, project)
            .0
            .to_string();
        project_place(label, cx).pl(SPACE_2)
    });
    let home = project.chief_home.as_ref().map(|home| {
        SharedString::from(match home.away_since {
            Some(since) => t!(
                "Runs on {host}, out of reach since {at}",
                host = home.host_name,
                at = ui::time::clock(since)
            ),
            None => t!("Runs on {host}", host = home.host_name),
        })
    });
    let take_over = project.chief_home.as_ref().map(|home| {
        let project_id = project.id.clone();
        let variant = if home.away_since.is_some() {
            ui::Variant::Outline
        } else {
            ui::Variant::Ghost
        };
        ui::Button::new(
            surface.id(format!("chief-take-over-{}", project.id)),
            t!("Take over here"),
            variant,
        )
        .sized(18., 6., TEXT_2XS)
        .on_click(cx.listener(move |bench, _, _, cx| {
            cx.stop_propagation();
            bench.take_over_chief(&project_id, cx);
        }))
    });
    let away = (project.chief_home.as_ref()).and_then(|home| {
        let since = home.away_since?;
        let said = t!(
            "{host}, out of reach since {at}",
            host = home.host_name,
            at = ui::time::clock(since)
        );
        Some(ui::text(said, TEXT_2XS, FontWeight::NORMAL).text_color(t.text_tertiary))
    });
    let link = ChiefLink::of(section);
    let number = (surface == RowSurface::Rail)
        .then(|| bench.rails.numbers.badge(&section.fold_id, cx))
        .flatten();
    Row::new(
        surface.id(format!("chief-{}", project.id)),
        rows::CHIEF.to_owned(),
    )
    .mark(22., mark)
    .chosen(chosen)
    .compact(bench.rail_compact())
    .status(status)
    .when(number.is_none(), |row| row.detail(rows::chief_role()))
    .children(live_badge)
    .children(fold_count_pill(fold, cx))
    .tip(home)
    .children(place)
    .children(take_over)
    .when_some(away, |row, away| row.subtitle(away))
    .children(number)
    .on_click(cx.listener(move |bench, _, _, cx| link.open(bench, cx)))
    .into_any_element()
}

fn host_tip(bench: &Workbench, agent: &AgentRow) -> Option<SharedString> {
    let Place::Account(key) = &agent.place else {
        return None;
    };
    let mut said: String = t!("Runs on {host}", host = bench.host_name(key));
    if let Some(hint) = agent.pressure_hint.as_deref() {
        said.push_str(&format!(" · {hint}"));
    }
    Some(said.into())
}

fn called(surface: RowSurface, agent: &AgentRow, cx: &App) -> Option<AnyElement> {
    let called_at = agent.called_at?;
    let lit = Hsla {
        a: 0.09,
        ..Tokens::get(cx).text_primary
    };
    let clear = Hsla { a: 0., ..lit };
    Some(
        motion::replay(
            surface.key(format!("called:{}", agent.id)),
            called_at,
            motion::CALLED,
            move |through| {
                let band = |from: Hsla, to: Hsla| {
                    div()
                        .w(relative(0.5))
                        .h_full()
                        .bg(gpui_kit::linear_gradient(
                            90.,
                            gpui_kit::linear_color_stop(from, 0.),
                            gpui_kit::linear_color_stop(to, 1.),
                        ))
                };
                div()
                    .absolute()
                    .inset_0()
                    .rounded(theme::radius_2())
                    .overflow_hidden()
                    .when(through > 0. && through < 1., |light| {
                        light.child(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left(relative(through * 1.6 - 0.6))
                                .w(relative(0.6))
                                .flex()
                                .child(band(clear, lit))
                                .child(band(lit, clear)),
                        )
                    })
                    .into_any_element()
            },
        )
        .into_any_element(),
    )
}

pub fn counts(agent: &AgentRow, cx: &App) -> Option<impl IntoElement> {
    let t = Tokens::get(cx).clone();
    (agent.subagents > 0 || agent.tasks > 0).then(|| {
        let count = |glyph: Icon, size: f32, color, value: u32| {
            div()
                .flex()
                .items_center()
                .gap(px(3.))
                .child(ui::icon(glyph, size).text_color(color))
                .child(
                    ui::text(value.to_string(), TEXT_2XS, FontWeight::MEDIUM)
                        .font_features(crate::theme::tabular()),
                )
        };
        div()
            .flex()
            .gap(SPACE_1H)
            .text_color(t.text_secondary)
            .when(agent.subagents > 0, |row| {
                row.child(count(Icon::Agent, 10., t.live, agent.subagents))
            })
            .when(agent.tasks > 0, |row| {
                row.child(count(Icon::Command, 11., t.warn, agent.tasks))
            })
    })
}
