use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, px, AnyElement, App, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled,
};
use sikemux_calls::agent_view::{AgentViewKind, AgentViewParams};
use sikemux_calls::call;
use sikemux_view::device::RecentInfo;
use sikemux_view::prefs::TabRailPage;
use sikemux_wire::protocol::SessionId;

use crate::agents::limits::limits;
use crate::agents::rows::AgentRow;
use crate::agents::terminal_pages::terminals_page;
use crate::hosts::Place;
use crate::icons::Icon;
use crate::rail::{Rail, RailWidth};
use crate::theme::{Tokens, SPACE_0, SPACE_1, SPACE_2, SPACE_2H, SPACE_3};
use crate::ui::{self, Field, Group, Row};
use crate::workbench::actions::{self, CommandId};
use crate::workbench::Workbench;

pub const TAB_RAIL: RailWidth = RailWidth {
    min: 240.,
    max: 560.,
    initial: 288.,
};

pub type RailSeen = crate::motion::ListMemory<AgentRow>;

mod agent_row;
pub mod card;
mod chrome;
mod derive;
pub(crate) mod limits;
pub(crate) mod marble;
pub mod menu;
pub(crate) mod numbers;
pub mod palette;
mod picker;
mod recent_row;
pub(crate) mod retitle;
pub mod review;
pub mod rows;
pub(crate) mod searched;
pub mod settled;
pub mod setup;
pub(crate) mod tags;
pub(crate) mod terminal_pages;
pub(crate) mod tree;

pub(crate) use agent_row::project_agents_list;
pub(crate) use chrome::{faded, page_header, page_header_with, rail_empty, EDGE_FADE};
pub(crate) use derive::{project_agents, DerivedAgents, ProjectAgents};

use agent_row::{agent_row, team_rows, RowDraw, RowSurface};
use chrome::{files_header, header, other_host, out_of_sight, pages, scope_switch};
use derive::{derive_agents, tree_key, Fold};
use recent_row::{older_when_seen, other_hosts_line, recent_row};

const PINNED: &str = "pinned";
const BATONS: &str = "batons";
const RECENT: &str = "recent";
const SNOOZED: &str = "snoozed";

pub fn tab_rail(bench: &Workbench, cx: &mut Context<Workbench>) -> AnyElement {
    let frame = bench.rails.frame.clone();
    let rail = ui::panel(cx)
        .relative()
        .w(px(bench.rail_width(Rail::Agents)))
        .flex_none();
    crate::rail::keyed_rail(rail, Rail::Agents, bench, cx)
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, _, _| {
                    frame.set(
                        [
                            bounds.left(),
                            bounds.top(),
                            bounds.size.width,
                            bounds.size.height,
                        ]
                        .map(f32::from),
                    )
                },
            )
            .absolute()
            .size_full(),
        )
        .child(crate::track::rail(
            bench,
            |page, cx| page_panel(bench, page, cx),
            cx,
        ))
        .child(pages(bench, cx))
        .into_any_element()
}

/// Content frame for a sliding rail page; the rail chrome and page switcher stay fixed around it.
pub(crate) fn page_body() -> gpui_kit::Div {
    div().size_full().flex().flex_col().overflow_hidden()
}

fn page_panel(bench: &Workbench, page: TabRailPage, cx: &mut Context<Workbench>) -> AnyElement {
    match page {
        TabRailPage::Files => page_body()
            .child(files_header(bench, cx))
            .child(crate::files::page(bench, cx))
            .into_any_element(),
        TabRailPage::Terminals => terminals_page(bench, cx),
        TabRailPage::Pages => crate::pages::list::page(bench, cx),
        TabRailPage::Mods => crate::mods::list::page(bench, cx),
        TabRailPage::Agents => agents_page(bench, cx),
    }
}

/// The pinned chats the rail lists, once its trees are worked out for what it shows now.
fn derived_pins(bench: &Workbench) -> Vec<&RecentInfo> {
    let pins = (bench.project())
        .filter(|_| !bench.rails.all_projects)
        .map(|project| bench.pinned_of(&project.id))
        .unwrap_or_default();
    let key = tree_key(bench);
    let needs_derive = bench
        .rails
        .derived
        .borrow()
        .as_ref()
        .is_none_or(|cached| cached.key != key);
    if needs_derive {
        let derived = derive_agents(bench, &pins, key);
        *bench.rails.derived.borrow_mut() = Some(derived);
    }
    pins
}

fn agents_page(bench: &Workbench, cx: &mut Context<Workbench>) -> AnyElement {
    let project = bench.project();
    let pins = derived_pins(bench);
    numbers::count_rows(bench);
    let (unseen, snoozed, copy, rows, pinned) = {
        let derived_guard = bench.rails.derived.borrow();
        let Some(derived) = derived_guard.as_ref() else {
            return page_body().into_any_element();
        };
        let unseen = out_of_sight(bench, &derived.agents, &derived.chief_led);
        let snoozed: Vec<AnyElement> = derived
            .snoozed
            .iter()
            .map(|placed| {
                agent_row(
                    RowDraw {
                        surface: RowSurface::Rail,
                        glided: false,
                        show_project: derived.multi_project,
                    },
                    bench,
                    &placed.row,
                    &placed.hang,
                    None,
                    cx,
                )
            })
            .collect();
        let (copy, rows) = team_rows(bench, derived, cx);
        let moving = bench.pin_move.as_ref().filter(|_| cx.has_active_drag());
        let tagged = bench.rails.tag.is_some();
        let pinned: Vec<_> = pins
            .iter()
            .enumerate()
            .filter(|(_, pin)| {
                !tagged
                    || pin
                        .agent_id
                        .as_deref()
                        .is_some_and(|id| derived.held_ids.contains(id))
            })
            .filter_map(|(index, pin)| {
                let row = match pin.agent_id.as_deref() {
                    Some(id) if derived.held_ids.contains(id) => {
                        let placed = derived.pinned_teams.get(id)?;
                        let rows = placed.iter().map(|placed| {
                            let fold = (placed.below > 0).then(|| Fold {
                                open: !bench.rails.folded_teams.contains(&placed.row.id),
                                count: placed.below,
                            });
                            agent_row(
                                RowDraw {
                                    surface: RowSurface::Rail,
                                    glided: false,
                                    show_project: derived.multi_project,
                                },
                                bench,
                                &placed.row,
                                &placed.hang,
                                fold,
                                cx,
                            )
                        });
                        div().flex().flex_col().children(rows).into_any_element()
                    }
                    _ => recent_row(bench, pin, cx),
                };
                Some(
                    crate::drag::pinned(row, &pin.id, index, moving, &cx.entity())
                        .into_any_element(),
                )
            })
            .collect();
        (unseen, snoozed, copy, rows, pinned)
    };
    let tagged = bench.rails.tag.is_some();
    let batons = if !tagged {
        crate::batons::rail_rows(bench, cx)
    } else {
        Vec::new()
    };
    let mut recent: Vec<_> = project
        .map(|project| bench.recent_of(&project.id))
        .unwrap_or_default()
        .into_iter()
        .filter(|recent| !tagged && (!recent.pinned || bench.rails.all_projects))
        .map(|recent| recent_row(bench, recent, cx))
        .collect();
    if bench.has_older() && !recent.is_empty() && !bench.rails.folded(RECENT) {
        recent.push(older_when_seen(bench, cx));
    }
    if !tagged {
        recent.extend(other_hosts_line(bench, cx));
    }
    let quiet = rows.is_empty() && snoozed.is_empty();
    let empty = (quiet && pinned.is_empty() && batons.is_empty() && recent.is_empty()).then(|| {
        let shown = (project.zip(other_host(bench)))
            .filter(|_| bench.filter_text().is_empty())
            .map(|(project, host)| match bench.rails.all_projects {
                true => t!("No chats on {host}", host = host),
                false => t!(
                    "No chats in {project} on {host}",
                    project = project.name,
                    host = host
                ),
            });
        if let Some(title) = shown {
            rail_empty(
                Icon::Agent,
                title,
                Some((actions::NewChat::ID, t!("to start one"))),
                cx,
            )
        } else if project.is_none() {
            rail_empty(
                Icon::Agent,
                t!("No project open"),
                Some((actions::OpenProject::ID, t!("to open one"))),
                cx,
            )
        } else if bench.launchers().is_empty() {
            div()
                .flex()
                .flex_col()
                .items_center()
                .child(rail_empty(Icon::Agent, t!("No agents set up"), None, cx))
                .child(
                    ui::Button::new("set-up-agent", t!("Set one up"), ui::Variant::Outline)
                        .on_click(cx.listener(|bench, _, window, cx| {
                            bench.open_settings(crate::settings::Page::Agents, window, cx)
                        })),
                )
                .into_any_element()
        } else if !bench.filter_text().is_empty() || tagged {
            rail_empty(Icon::Search, t!("No chats match"), None, cx)
        } else {
            rail_empty(
                Icon::Agent,
                t!("No agents yet"),
                Some((actions::NewChat::ID, t!("to start one"))),
                cx,
            )
        }
    });
    page_body()
        .child(header(bench, cx))
        .children(tags::pill(bench, cx))
        .children(bench.filter.as_ref().map(|filter| {
            div()
                .flex_none()
                .mt(SPACE_2H)
                .mx(SPACE_3)
                .mb(SPACE_0)
                .child(Field::new(&filter.input).icon(Icon::Search))
        }))
        .child(
            div()
                .flex_none()
                .pt(SPACE_1)
                .px(SPACE_2H)
                .child(
                    new_row(
                        "new-chat",
                        Icon::Plus,
                        t!("New chat"),
                        actions::NewChat::ID,
                        cx,
                    )
                    .children(elsewhere_chip("new-chat-copy", bench, cx))
                    .on_click(cx.listener(|bench, _, window, cx| bench.new_chat(window, cx))),
                )
                .child(
                    new_row(
                        "new-browser",
                        Icon::Globe,
                        t!("New browser"),
                        actions::NewPage::ID,
                        cx,
                    )
                    .on_click(cx.listener(|bench, _, _, cx| {
                        crate::keymap::count(actions::NewPage::ID.name(), cx);
                        bench.new_front_page(cx);
                    })),
                )
                .child(div().mt(SPACE_2).child(scope_switch(bench, cx))),
        )
        .child(
            faded(
                div()
                    .id("tab-rail-scroll")
                    .track_scroll(&bench.rails.scroll)
                    .on_scroll(cx.listener(|bench, _, _, cx| bench.hold_card(cx)))
                    .size_full()
                    .pt(px(EDGE_FADE))
                    .px(SPACE_2H)
                    .pb(px(EDGE_FADE))
                    .overflow_y_scroll()
                    .children(empty)
                    .when(!pinned.is_empty(), |scroll| {
                        scroll
                            .child(
                                folding(Group::new(t!("Pinned"), ""), PINNED, bench, cx)
                                    .first()
                                    .children(pinned),
                            )
                            .when(!quiet, |scroll| {
                                scroll.child(
                                    div()
                                        .flex_none()
                                        .h(px(1.))
                                        .mx(SPACE_2)
                                        .my(SPACE_2)
                                        .bg(Tokens::get(cx).border),
                                )
                            })
                    })
                    .child({
                        let glide = bench.rails.glide.borrow();
                        let skip = usize::from(copy.is_some());
                        div().on_children_prepainted(glide.keep_origin()).child(
                            div()
                                .relative()
                                .flex()
                                .flex_col()
                                .gap(SPACE_0)
                                .children(copy)
                                .children(rows)
                                .on_children_prepainted(glide.keep_items(skip)),
                        )
                    })
                    .when(!snoozed.is_empty(), |scroll| {
                        scroll.child(
                            folding(Group::new(t!("Snoozed"), ""), SNOOZED, bench, cx)
                                .children(snoozed),
                        )
                    })
                    .when(!batons.is_empty(), |scroll| {
                        scroll.child(
                            folding(Group::new(t!("Batons"), ""), BATONS, bench, cx)
                                .children(batons),
                        )
                    })
                    .when(!recent.is_empty(), |scroll| {
                        scroll.child(
                            folding(Group::new(t!("Recent"), ""), RECENT, bench, cx)
                                .total(project.and_then(|project| bench.recent_total(project)))
                                .children(recent),
                        )
                    }),
                cx,
            )
            .children(unseen.chip(true, cx))
            .children(unseen.chip(false, cx)),
        )
        .children(limits(bench, cx))
        .into_any_element()
}

pub(crate) fn folding(
    group: Group,
    key: &'static str,
    bench: &Workbench,
    cx: &mut Context<Workbench>,
) -> Group {
    group.folds(
        bench.rails.folded(key),
        cx.listener(move |bench, _, _, cx| bench.fold_group(key, cx)),
    )
}

pub(crate) fn elsewhere_chip(
    id: &'static str,
    bench: &Workbench,
    cx: &Context<Workbench>,
) -> Option<AnyElement> {
    if bench.place() == Place::This {
        return None;
    }
    let folded = bench.folded_in_front()?;
    crate::copies::copy_chip(id, bench, &folded, cx)
        .map(|chip| div().pr(SPACE_1).child(chip).into_any_element())
}

pub(crate) fn new_row(
    id: &'static str,
    glyph: Icon,
    label: &'static str,
    command: impl Into<Option<CommandId>>,
    cx: &App,
) -> Row {
    let t = Tokens::get(cx).clone();
    Row::new(id, label)
        .mark(
            22.,
            ui::icon(glyph, 15.)
                .text_color(t.text_secondary)
                .group_hover(ui::ROW, move |style| style.text_color(t.text_primary)),
        )
        .quiet()
        .children(
            (command.into())
                .and_then(|command| crate::keymap::hint(command, cx))
                .map(|keys| ui::kbd(keys, cx)),
        )
}

impl Workbench {
    pub fn agent_terminal(&self, agent: &str) -> Option<(Place, SessionId)> {
        let place = self.chat_target(agent).place().clone();
        self.agent_terminal_at(&place, agent)
    }

    pub fn agent_terminal_at(&self, place: &Place, agent: &str) -> Option<(Place, SessionId)> {
        let session = self.kept_agent_at(place, agent)?.pty_id?;
        Some((place.clone(), session))
    }

    pub fn in_terminal(&self, agent: &str) -> bool {
        self.kept_agent(agent)
            .is_some_and(|kept| kept.terminal || kept.pty_id.is_some())
    }

    pub fn in_terminal_at(&self, place: &Place, agent: &str) -> bool {
        self.kept_agent_at(place, agent)
            .is_some_and(|kept| kept.terminal || kept.pty_id.is_some())
    }

    pub fn terminal_asleep(&self, agent: &str) -> bool {
        self.kept_agent(agent)
            .is_some_and(|kept| kept.terminal && kept.asleep && kept.pty_id.is_none())
    }

    pub fn terminal_asleep_at(&self, place: &Place, agent: &str) -> bool {
        self.kept_agent_at(place, agent)
            .is_some_and(|kept| kept.terminal && kept.asleep && kept.pty_id.is_none())
    }

    pub(crate) fn kept_agent(
        &self,
        agent: &str,
    ) -> Option<&sikemux_view::workspace::WorkspaceAgent> {
        self.kept_agent_at(self.chat_target(agent).place(), agent)
    }

    pub(crate) fn kept_agent_at(
        &self,
        place: &Place,
        agent: &str,
    ) -> Option<&sikemux_view::workspace::WorkspaceAgent> {
        self.view_at(place)?
            .workspace
            .agents
            .iter()
            .find(|kept| kept.id == agent)
    }

    pub fn switch_view(&self, agent: &str, terminal: bool) {
        let to = if terminal {
            AgentViewKind::Terminal
        } else {
            AgentViewKind::Chat
        };
        self.chat_target(agent)
            .call_typed::<call::SwitchAgentView>(AgentViewParams {
                agent_id: agent.to_owned(),
                to,
            });
    }
}
