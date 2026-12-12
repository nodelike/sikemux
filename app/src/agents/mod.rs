use crate::agents::limits::limits;
use crate::agents::terminal_pages::ssh_page;
use crate::agents::terminal_pages::terminals_page;
use crate::core::Target;
use crate::hosts::Place;
use crate::ui::Clicks;
use crate::workbench::actions;
use crate::workbench::actions::CommandId;
use sikemux_calls::agent_view::AgentViewKind;
use sikemux_calls::agent_view::AgentViewParams;
use sikemux_calls::call;
use sikemux_calls::saved_sessions::RecentChat;
use sikemux_calls::saved_sessions::RecentRenamed;
use sikemux_calls::workspace::PinChatParams;
use sikemux_wire::protocol::{AgentGroup, SessionId};
use std::collections::{HashMap, HashSet};
use std::f32::consts::FRAC_PI_2;
use std::rc::Rc;

use gpui_kit::base::Button as BaseButton;
use gpui_kit::component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    canvas, div, px, radians, relative, Anchor, AnyElement, App, Bounds, ClickEvent, Context,
    Entity, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, Pixels, SharedString,
    StatefulInteractiveElement, Styled, Transformation, Window,
};
use sikemux_agents::agent_accounts::status::AgentStatus;
use sikemux_calls::agent_updates::Updating;
use sikemux_view::device::RecentInfo;
use sikemux_view::workspace::{LauncherInfo, ProjectInfo, ProjectStanding};

use crate::agents::menu::AgentMenu;
use crate::agents::rows::AgentRow;
use crate::icons::Icon;
use crate::motion;
use crate::rail::{Rail, RailWidth};
use crate::theme::{
    self, Tokens, SPACE_0, SPACE_1, SPACE_1H, SPACE_2, SPACE_2H, SPACE_3, SPACE_4, SPACE_6,
    TEXT_2XS, TEXT_3XS, TEXT_SM, TEXT_XS,
};
use crate::ui::{self, Field, Group, IconButton, Row, Segmented};
use crate::workbench::Workbench;
use sikemux_view::inbox::RemoteAgent;
use sikemux_view::prefs::TabRailPage;

pub const TAB_RAIL: RailWidth = RailWidth {
    min: 240.,
    max: 560.,
    initial: 288.,
};

pub mod card;
pub(crate) mod limits;
pub(crate) mod marble;
pub mod menu;
pub mod palette;
pub(crate) mod retitle;
pub mod review;
pub mod rows;
pub(crate) mod searched;
pub mod settled;
pub mod setup;
pub(crate) mod tags;
mod terminal_pages;
pub(crate) mod tree;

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

/// What one of the rail's pages holds; the rail's frame and its page switch stay put while
/// the pages slide inside it.
pub(crate) fn page_body() -> gpui_kit::Div {
    div().size_full().flex().flex_col().overflow_hidden()
}

fn page_panel(bench: &Workbench, page: TabRailPage, cx: &mut Context<Workbench>) -> AnyElement {
    match (page, bench.chosen_host()) {
        (TabRailPage::Files, _) => page_body()
            .child(files_header(bench, cx))
            .child(crate::files::page(bench, cx))
            .into_any_element(),
        (TabRailPage::Terminals, _) => terminals_page(bench, cx),
        (TabRailPage::Pages, _) => crate::pages::list::page(bench, cx),
        (TabRailPage::Mods, _) => crate::mods::list::page(bench, cx),
        (TabRailPage::Agents, crate::hosts::HostChoice::Ssh(alias)) => ssh_page(bench, alias, cx),
        (TabRailPage::Agents, _) => agents_page(bench, cx),
    }
}

#[derive(PartialEq, Eq)]
struct TreeKey {
    view_rev: u64,
    all_projects: bool,
    all_harnesses: bool,
    tag: Option<String>,
    filter: String,
    launcher_choice: Option<String>,
    folded_teams_rev: u64,
    older: Option<(String, String, u64)>,
}

struct HeadSection {
    project: ProjectInfo,
    chief: Option<AgentRow>,
    fold_id: String,
    fold: Option<Fold>,
    team_needs_you: bool,
    team: Vec<tree::Placed>,
}

enum FeedTree {
    Chief(Box<HeadSection>),
    Own(Vec<tree::Placed>),
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct TreeSortKey {
    activity: std::cmp::Reverse<u64>,
    empty_chief: bool,
    urgency: u8,
    seq: usize,
}

pub(crate) struct DerivedAgents {
    key: TreeKey,
    snoozed: Vec<tree::Placed>,
    agents: Vec<AgentRow>,
    chief_led: HashSet<String>,
    trees: Vec<FeedTree>,
    multi_project: bool,
    pinned_teams: HashMap<String, Vec<tree::Placed>>,
    held_ids: HashSet<String>,
}

fn tree_key(bench: &Workbench) -> TreeKey {
    TreeKey {
        view_rev: bench.view_rev,
        all_projects: bench.rails.all_projects,
        all_harnesses: bench.rails.all_harnesses,
        tag: bench.rails.tag.clone(),
        filter: bench.filter_text().to_owned(),
        launcher_choice: bench.launcher_choice.clone(),
        folded_teams_rev: bench.rails.folded_teams_rev,
        older: bench
            .older
            .as_ref()
            .map(|older| (older.project.clone(), older.query.clone(), older.rev)),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RowSurface {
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
struct RowDraw {
    surface: RowSurface,
    glided: bool,
    show_project: bool,
}

struct DrawnTrees {
    rows: Vec<(String, AnyElement)>,
    shown: Vec<(String, AgentRow)>,
}

struct TreeInput<'a> {
    listed: Vec<AgentRow>,
    pins: &'a [&'a RecentInfo],
    projects: Vec<ProjectInfo>,
    scope_copies: Vec<(Place, String)>,
    all_projects: bool,
    teams: bool,
}

struct DerivedTree {
    snoozed: Vec<tree::Placed>,
    agents: Vec<AgentRow>,
    chief_led: HashSet<String>,
    trees: Vec<FeedTree>,
    multi_project: bool,
    pinned_teams: HashMap<String, Vec<tree::Placed>>,
    held_ids: HashSet<String>,
    active: Vec<AgentRow>,
}

pub(crate) struct ProjectAgents {
    pub open: Vec<AgentRow>,
    trees: Vec<FeedTree>,
    snoozed: Vec<tree::Placed>,
    teams: bool,
}

impl ProjectAgents {
    pub fn is_empty(&self) -> bool {
        self.open.is_empty()
    }
}

fn agent_matches_query(agent: &AgentRow, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    agent.title.to_lowercase().contains(query)
        || agent
            .name
            .as_deref()
            .is_some_and(|name| name.to_lowercase().contains(query))
        || agent.provider.to_lowercase().contains(query)
        || (agent.chief && rows::chief_role().to_lowercase().contains(query))
}

pub(crate) fn project_agents(
    bench: &Workbench,
    project: &ProjectInfo,
    query: &str,
) -> ProjectAgents {
    let place = bench.place();
    let folded = bench.folded_of(&place, &project.id);
    let scope_copies = match &folded {
        Some(folded) => (folded.copies.iter())
            .map(|copy| (copy.place.clone(), copy.project.clone()))
            .collect(),
        None => vec![(place.clone(), project.id.clone())],
    };
    let mut listed = match &folded {
        Some(folded) => bench.agents_of_folded(folded),
        None => bench.agents_at(&place, &project.id),
    };
    if !query.is_empty() {
        listed.retain(|agent| agent_matches_query(agent, query));
    }
    let teams = query.is_empty();
    let projects = if teams || listed.iter().any(|agent| agent.chief) {
        vec![project.clone()]
    } else {
        Vec::new()
    };
    let derived = derive_trees(
        bench,
        TreeInput {
            listed,
            pins: &[],
            projects,
            scope_copies,
            all_projects: false,
            teams,
        },
    );
    let mut open = derived.active;
    open.extend(derived.snoozed.iter().map(|placed| placed.row.clone()));
    ProjectAgents {
        open,
        trees: derived.trees,
        snoozed: derived.snoozed,
        teams,
    }
}

fn derive_agents(bench: &Workbench, pins: &[&RecentInfo], key: TreeKey) -> DerivedAgents {
    let projects: Vec<ProjectInfo> = match bench.rails.all_projects {
        true => ranked_projects(bench),
        false => bench.project().cloned().into_iter().collect(),
    };
    let scope_copies: Vec<(Place, String)> = (bench.folded_in_front().into_iter())
        .flat_map(|folded| folded.copies)
        .map(|copy| (copy.place, copy.project))
        .collect();
    let derived = derive_trees(
        bench,
        TreeInput {
            listed: bench.listed_agents(),
            pins,
            projects,
            scope_copies,
            all_projects: bench.rails.all_projects,
            teams: bench.filter_text().is_empty(),
        },
    );
    DerivedAgents {
        key,
        snoozed: derived.snoozed,
        agents: derived.agents,
        chief_led: derived.chief_led,
        trees: derived.trees,
        multi_project: derived.multi_project,
        pinned_teams: derived.pinned_teams,
        held_ids: derived.held_ids,
    }
}

fn derive_trees(bench: &Workbench, input: TreeInput<'_>) -> DerivedTree {
    let mut listed = input.listed;
    let chiefs: HashSet<String> = (listed.iter())
        .filter(|agent| agent.chief)
        .map(|agent| agent.id.clone())
        .collect();
    let mut chief_led = HashSet::new();
    for agent in &mut listed {
        if (agent.lead.as_ref()).is_some_and(|lead| chiefs.contains(lead)) {
            agent.lead = None;
            chief_led.insert(agent.id.clone());
        }
    }
    let (out_of_reach, listed) = by_reach(listed);
    let pinned_ids: HashSet<&str> = (input.pins.iter())
        .filter_map(|pin| pin.agent_id.as_deref())
        .collect();
    let held_ids = tree::under(&listed, &pinned_ids);
    let (held, agents): (Vec<_>, Vec<_>) =
        (listed.into_iter()).partition(|agent| held_ids.contains(&agent.id));
    let away = |agent: &AgentRow| agent.snoozed_until.is_some() || agent.settled_at.is_some();
    let working: HashSet<&str> = (agents.iter())
        .filter(|agent| !away(agent))
        .map(|agent| agent.id.as_str())
        .collect();
    let leading = tree::above(&agents, &working);
    let (gone, agents): (Vec<_>, Vec<_>) =
        (agents.into_iter()).partition(|agent| away(agent) && !leading.contains(&agent.id));
    let snoozed_rows: Vec<_> = (gone.into_iter())
        .filter(|agent| agent.settled_at.is_none())
        .collect();
    let snoozed = tree::tree(&snoozed_rows, 0, &HashSet::new());
    let homes = home_projects(bench);
    let place = bench.place();
    let mut projects = input.projects;
    for project in &mut projects {
        if let Some(home) = home_project(bench, &homes, &place, &project.id) {
            *project = home.clone();
        }
    }
    let mut seen = HashSet::new();
    projects.retain(|project| seen.insert(project.id.clone()));
    let heads: Vec<(ProjectInfo, Option<AgentRow>)> = (projects.into_iter())
        .map(|project| {
            let chief = chief_of(&project, &agents)
                .or_else(|| chief_of(&project, &out_of_reach))
                .cloned();
            (project, chief)
        })
        .collect();
    let leading_chiefs: HashSet<&str> = (heads.iter())
        .filter_map(|(_, chief)| chief.as_ref().map(|chief| chief.id.as_str()))
        .collect();
    let agents: Vec<AgentRow> = (agents.into_iter())
        .filter(|agent| {
            !agent.chief
                || (agent.place != Place::This && !leading_chiefs.contains(agent.id.as_str()))
        })
        .collect();
    let teams = input.teams;
    let mut rows: Vec<AgentRow> = agents.clone();
    let mut team_chief_led = chief_led.clone();
    match teams {
        true => {
            let workers: Vec<AgentRow> =
                (remote_workers(bench, &agents, input.all_projects, &input.scope_copies)
                    .into_iter())
                .filter_map(|worker| {
                    let mut row = (agents.iter().chain(&out_of_reach))
                        .find(|agent| agent.id == worker.shown.agent_id)
                        .cloned()
                        .or_else(|| crate::agents::rows::worker(worker))
                        .filter(|row| row.reachable)?;
                    row.lead = worker.shown.lead.clone();
                    if (row.lead.as_ref()).is_some_and(|lead| chiefs.contains(lead)) {
                        row.lead = None;
                        team_chief_led.insert(row.id.clone());
                    }
                    Some(row)
                })
                .collect();
            let worker_ids: HashSet<&str> = workers.iter().map(|w| w.id.as_str()).collect();
            rows.retain(|row| !worker_ids.contains(row.id.as_str()));
            rows.extend(workers);
        }
        false => rows.iter_mut().for_each(|row| row.lead = None),
    }
    let home: Vec<(String, bool)> = {
        let at: HashMap<&str, &AgentRow> = rows.iter().map(|row| (row.id.as_str(), row)).collect();
        (rows.iter())
            .map(|row| {
                let mut top = row;
                for _ in 0..rows.len() {
                    if let Some(lead) = top.lead.as_deref().and_then(|lead| at.get(lead)) {
                        top = lead;
                    } else {
                        break;
                    }
                }
                (
                    home_of(&homes, top).to_owned(),
                    team_chief_led.contains(&top.id),
                )
            })
            .collect()
    };
    let head_ids: HashSet<&str> = heads
        .iter()
        .map(|(project, _)| project.id.as_str())
        .collect();
    let mut distinct_projects: HashSet<String> = heads
        .iter()
        .map(|(project, _)| project.id.clone())
        .collect();
    let mut chief_teams: HashMap<String, Vec<AgentRow>> = HashMap::new();
    let mut own_rows: Vec<AgentRow> = Vec::new();
    for (row, (row_home, is_chief_led)) in rows.into_iter().zip(home) {
        if !row_home.is_empty() {
            distinct_projects.insert(row_home.clone());
        }
        if is_chief_led && head_ids.contains(row_home.as_str()) {
            chief_teams.entry(row_home).or_default().push(row);
        } else {
            own_rows.push(row);
        }
    }
    let multi_project = input.all_projects && distinct_projects.len() > 1;
    let folded = &bench.rails.folded_teams;
    let mut ranked_entries: Vec<(TreeSortKey, FeedTree, Vec<AgentRow>)> =
        Vec::with_capacity(heads.len() + own_rows.len());
    let mut seq = 0usize;
    for (project, chief) in heads {
        let team = sort_child_trees(chief_teams.remove(&project.id).unwrap_or_default());
        let urgency = chief
            .iter()
            .chain(team.iter())
            .map(AgentRow::urgency_rank)
            .min()
            .unwrap_or(3);
        let activity = chief
            .iter()
            .chain(team.iter())
            .map(AgentRow::activity_at)
            .max()
            .unwrap_or(0);
        let empty_chief = chief.is_none() && team.is_empty();
        let fold_id = format!("chief:{}", project.id);
        let shut = teams && !team.is_empty() && folded.contains(&fold_id);
        let fold = (teams && !team.is_empty()).then_some(Fold {
            open: !shut,
            count: team.len(),
        });
        let team_needs_you = shut && team.iter().any(|agent| agent.group == AgentGroup::Blocked);
        let placed_team = if shut {
            Vec::new()
        } else {
            tree::tree(&team, 1, folded)
        };
        let mut entry_rows = Vec::with_capacity(usize::from(chief.is_some()) + team.len());
        if let Some(chief_row) = &chief {
            entry_rows.push(chief_row.clone());
        }
        entry_rows.extend(team);
        let section = HeadSection {
            project,
            chief,
            fold_id,
            fold,
            team_needs_you,
            team: placed_team,
        };
        ranked_entries.push((
            TreeSortKey {
                urgency,
                activity: std::cmp::Reverse(activity),
                empty_chief,
                seq,
            },
            FeedTree::Chief(Box::new(section)),
            entry_rows,
        ));
        seq += 1;
    }
    for own_tree in split_ranked_trees(own_rows) {
        let placed_own = tree::tree(&own_tree.rows, 0, folded);
        ranked_entries.push((
            TreeSortKey {
                urgency: own_tree.urgency,
                activity: std::cmp::Reverse(own_tree.activity),
                empty_chief: false,
                seq,
            },
            FeedTree::Own(placed_own),
            own_tree.rows,
        ));
        seq += 1;
    }
    if input.all_projects {
        ranked_entries.sort_by_key(|(key, _, _)| *key);
    }
    let mut trees = Vec::with_capacity(ranked_entries.len());
    let mut active = Vec::new();
    for (_, tree, entry_rows) in ranked_entries {
        trees.push(tree);
        active.extend(entry_rows);
    }
    let mut pinned_teams = HashMap::new();
    for pin in input.pins {
        if let Some(id) = pin.agent_id.as_deref() {
            if held.iter().any(|agent| agent.id == id) {
                let mine = tree::under(&held, &HashSet::from([id]));
                let team: Vec<AgentRow> = (held.iter())
                    .filter(|agent| mine.contains(&agent.id))
                    .cloned()
                    .collect();
                let placed = tree::tree(&team, 0, folded);
                if placed.first().is_some_and(|top| top.row.id == id) {
                    pinned_teams.insert(id.to_owned(), placed);
                }
            }
        }
    }
    DerivedTree {
        snoozed,
        agents,
        chief_led,
        trees,
        multi_project,
        pinned_teams,
        held_ids,
        active,
    }
}

/// `rows` split into those on a host out of reach and the rest. No list shows the first until
/// their host answers again.
fn by_reach(rows: Vec<AgentRow>) -> (Vec<AgentRow>, Vec<AgentRow>) {
    (rows.into_iter()).partition(|row| !row.reachable)
}

struct RankedTree {
    urgency: u8,
    activity: u64,
    rows: Vec<AgentRow>,
}

fn split_ranked_trees(rows: Vec<AgentRow>) -> Vec<RankedTree> {
    order_trees(rows, true)
}

fn sort_child_trees(rows: Vec<AgentRow>) -> Vec<AgentRow> {
    order_trees(rows, false)
        .into_iter()
        .flat_map(|tree| tree.rows)
        .collect()
}

fn order_trees(rows: Vec<AgentRow>, rank_roots: bool) -> Vec<RankedTree> {
    if rows.is_empty() {
        return Vec::new();
    }
    let at: HashMap<&str, usize> = rows
        .iter()
        .enumerate()
        .map(|(ix, row)| (row.id.as_str(), ix))
        .collect();
    let lead_of: Vec<Option<usize>> = rows
        .iter()
        .enumerate()
        .map(|(ix, row)| {
            let lead = row.lead.as_deref()?;
            at.get(lead).copied().filter(|&lead| lead != ix)
        })
        .collect();
    let mut children = vec![Vec::new(); rows.len()];
    for (ix, lead) in lead_of.iter().enumerate() {
        if let Some(team) = lead.and_then(|lead| children.get_mut(lead)) {
            team.push(ix);
        }
    }
    let mut rollups: Vec<Option<(u8, u64)>> = vec![None; rows.len()];
    let mut active = vec![false; rows.len()];
    fn compute_rollup(
        ix: usize,
        rows: &[AgentRow],
        children: &[Vec<usize>],
        rollups: &mut [Option<(u8, u64)>],
        active: &mut [bool],
    ) -> (u8, u64) {
        if let Some(cached) = rollups.get(ix).copied().flatten() {
            return cached;
        }
        let Some(row) = rows.get(ix) else {
            return (3, 0);
        };
        let own = (row.urgency_rank(), row.activity_at());
        if active.get(ix) == Some(&true) {
            return own;
        }
        if let Some(flag) = active.get_mut(ix) {
            *flag = true;
        }
        let mut best = own;
        if let Some(subs) = children.get(ix) {
            for &child in subs {
                let sub = compute_rollup(child, rows, children, rollups, active);
                best.0 = best.0.min(sub.0);
                best.1 = best.1.max(sub.1);
            }
        }
        if let Some(flag) = active.get_mut(ix) {
            *flag = false;
        }
        if let Some(slot) = rollups.get_mut(ix) {
            *slot = Some(best);
        }
        best
    }
    for ix in 0..rows.len() {
        compute_rollup(ix, &rows, &children, &mut rollups, &mut active);
    }
    let sort_key = |ix: usize| {
        let (urgency, latest) = rollups.get(ix).copied().flatten().unwrap_or((3, 0));
        let (own_activity, id) = rows
            .get(ix)
            .map_or((0, ""), |row| (row.activity_at(), row.id.as_str()));
        (
            std::cmp::Reverse(latest),
            urgency,
            std::cmp::Reverse(own_activity),
            id,
        )
    };
    let child_sort_key = |ix: usize| {
        rows.get(ix).map_or((std::cmp::Reverse(0), ""), |row| {
            (
                std::cmp::Reverse(row.started_at.unwrap_or(0)),
                row.id.as_str(),
            )
        })
    };
    for team in &mut children {
        team.sort_by(|&a, &b| child_sort_key(a).cmp(&child_sort_key(b)));
    }
    let mut roots: Vec<usize> = lead_of
        .iter()
        .enumerate()
        .filter_map(|(ix, lead)| lead.is_none().then_some(ix))
        .collect();
    if rank_roots {
        roots.sort_by(|&a, &b| sort_key(a).cmp(&sort_key(b)));
    } else {
        roots.sort_by(|&a, &b| child_sort_key(a).cmp(&child_sort_key(b)));
    }
    fn gather(lead: usize, children: &[Vec<usize>], placed: &mut [bool], out: &mut Vec<usize>) {
        if let Some(seen) = placed.get_mut(lead) {
            *seen = true;
        }
        out.push(lead);
        for &child in children.get(lead).into_iter().flatten() {
            if placed.get(child) == Some(&false) {
                gather(child, children, placed, out);
            }
        }
    }
    let mut placed = vec![false; rows.len()];
    let mut groups: Vec<(u8, u64, Vec<usize>)> = Vec::with_capacity(roots.len());
    for root in roots {
        if placed.get(root) == Some(&false) {
            let mut order = Vec::new();
            gather(root, &children, &mut placed, &mut order);
            let (urgency, activity) = rollups.get(root).copied().flatten().unwrap_or((3, 0));
            groups.push((urgency, activity, order));
        }
    }
    for (ix, rollup) in rollups.iter().enumerate() {
        if placed.get(ix) == Some(&false) {
            let mut order = Vec::new();
            gather(ix, &children, &mut placed, &mut order);
            let (urgency, activity) = rollup.unwrap_or((3, 0));
            groups.push((urgency, activity, order));
        }
    }
    let mut slots: Vec<Option<AgentRow>> = rows.into_iter().map(Some).collect();
    groups
        .into_iter()
        .map(|(urgency, activity, order)| RankedTree {
            urgency,
            activity,
            rows: order
                .into_iter()
                .filter_map(|ix| slots.get_mut(ix).and_then(Option::take))
                .collect(),
        })
        .collect()
}

fn agents_page(bench: &Workbench, cx: &mut Context<Workbench>) -> AnyElement {
    let project = bench.project();
    let pins = project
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
                        "new-terminal",
                        Icon::Terminal,
                        t!("New terminal"),
                        actions::NewTerminal::ID,
                        cx,
                    )
                    .children(elsewhere_chip("new-terminal-copy", bench, cx))
                    .on_click(cx.listener(|bench, _, _, cx| bench.new_terminal(cx))),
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
                    .when(!pinned.is_empty(), |scroll| {
                        scroll.child(
                            folding(Group::new(t!("Pinned"), ""), PINNED, bench, cx)
                                .children(pinned),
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

/// The keys the agent rail's groups are kept folded under.
const PINNED: &str = "pinned";
const BATONS: &str = "batons";
const RECENT: &str = "recent";
const SNOOZED: &str = "snoozed";

/// `group` folding on a click on its heading, and staying folded under `key` across restarts.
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

fn header(bench: &Workbench, cx: &mut Context<Workbench>) -> impl IntoElement {
    header_frame(
        picker(bench, cx),
        tags::button(bench, cx).into_iter().chain([
            IconButton::new("search", Icon::Search, t!("Filter recent chats"))
                .pressed(bench.filter.is_some())
                .on_click(cx.listener(|bench, _, window, cx| {
                    bench.toggle_filter(window, cx);
                    bench.redraw_rail(Rail::Agents, cx);
                }))
                .into_any_element(),
            IconButton::new("start-agent", Icon::Plus, t!("Choose agent"))
                .on_click(|_, window, cx| {
                    crate::keymap::dispatch(actions::ChooseAgent::ID, window, cx)
                })
                .into_any_element(),
        ]),
        bench,
        cx,
    )
}

/// A rail page's head: what the page is, its own buttons, then the one that hides the rail.
fn header_frame(
    title: impl IntoElement,
    buttons: impl IntoIterator<Item = AnyElement>,
    bench: &Workbench,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let t = Tokens::get(cx).clone();
    div()
        .flex_none()
        .pt(SPACE_1H)
        .pr(SPACE_1H)
        .pb(SPACE_1H)
        .pl(SPACE_2H)
        .border_b(crate::theme::border())
        .border_color(t.line_soft)
        .child(
            div()
                .min_h(px(28.))
                .flex()
                .items_center()
                .justify_between()
                .gap(SPACE_2)
                .child(title)
                .child(
                    div().flex().gap(SPACE_0).children(buttons).child(
                        IconButton::new(
                            "hide-tab-rail",
                            Icon::PanelRight,
                            if bench.rails.tab_open {
                                t!("Hide agents rail")
                            } else {
                                t!("Keep agents rail open")
                            },
                        )
                        .on_click(
                            cx.listener(|bench, _, _, cx| bench.toggle_rail(Rail::Agents, cx)),
                        ),
                    ),
                ),
        )
}

/// Which agent the rail is for, and a menu to switch it or show every agent's chats, with an
/// update for the ones behind and an install for the ones the host lacks.
fn picker(bench: &Workbench, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let launcher = bench.launcher();
    let (mark, label) = match launcher {
        _ if bench.rails.all_harnesses => (
            Some(
                ui::icon(Icon::Inbox, 16.)
                    .text_color(t.text_secondary)
                    .into_any_element(),
            ),
            t!("All harnesses").to_owned(),
        ),
        Some(launcher) => (
            Some(ui::mark(&launcher.provider, 16., cx)),
            harness_label(bench, launcher),
        ),
        None => (None, t!("Agents").to_owned()),
    };
    let name = ui::text(label, TEXT_SM, FontWeight::SEMIBOLD)
        .letter_spacing(-0.015)
        .text_color(t.text_primary);
    let this = cx.entity();
    let menu = ui::menu_button(
        "agent-picker",
        Anchor::TopLeft,
        BaseButton::new("agent-picker-button")
            .accessibility_label(t!("Agent provider"))
            .h(px(28.))
            .px(SPACE_1H)
            .flex()
            .items_center()
            .gap(px(7.))
            .rounded(theme::radius_2())
            .hover(move |style| style.bg(t.surface_hover))
            .children(mark)
            .child(name)
            .child(
                ui::icon(Icon::Chevron, 9.)
                    .with_transformation(Transformation::rotate(radians(FRAC_PI_2)))
                    .text_color(t.text_tertiary),
            ),
        move |popup, window, cx| {
            let place = this.read(cx).place();
            if !this.read(cx).agent_setup.knows(&place) {
                let reading = this.clone();
                cx.defer(move |cx| {
                    reading.update(cx, crate::agents::setup::read);
                });
            }
            let shown = Rc::new(std::cell::RefCell::new(Harnesses::of(this.read(cx))));
            let watched = this.clone();
            cx.observe_in(&this, window, move |menu, bench, window, cx| {
                let now = Harnesses::of(bench.read(cx));
                if *shown.borrow() == now {
                    return;
                }
                *shown.borrow_mut() = now.clone();
                let bench = watched.clone();
                menu.rebuild(window, cx, move |popup, _, cx| {
                    harness_items(popup, &now, &bench, cx)
                });
            })
            .detach();
            let now = Harnesses::of(this.read(cx));
            harness_items(popup, &now, &this, cx)
        },
    );
    div().ml(px(-6.)).child(menu).into_any_element()
}

/// The agent's own name, such as "Claude", whichever account it starts on.
fn harness_label(bench: &Workbench, launcher: &LauncherInfo) -> String {
    bench.agent_name(&launcher.provider).to_owned()
}

/// Where an install or update of a harness stands, as its host's core says.
#[derive(Clone, Copy, PartialEq)]
enum Upkeep {
    Idle,
    /// A newer release is out.
    Behind,
    Running,
    Failed,
}

/// A harness the picker lists: its kind, its name, how much of its plan is used, and its
/// install or update.
#[derive(Clone, PartialEq)]
struct Harness {
    kind: String,
    label: String,
    peak: Option<u32>,
    upkeep: Upkeep,
}

/// The harnesses the host in front has, the one the rail is for, and those it can install.
#[derive(Clone, PartialEq)]
struct Harnesses {
    place: Place,
    chosen: Option<String>,
    installed: Vec<Harness>,
    missing: Vec<Harness>,
}

impl Harnesses {
    fn of(bench: &Workbench) -> Self {
        let place = bench.place();
        let found = bench.agent_setup.on(&place).unwrap_or_default();
        let found_of = |kind: &str| found.iter().find(|found| found.kind == kind);
        let mut installed: Vec<Harness> = Vec::new();
        for launcher in bench.launchers() {
            if launcher.status.as_deref() == Some("missing")
                || installed.iter().any(|each| each.kind == launcher.provider)
            {
                continue;
            }
            let current = bench
                .launcher_of_kind(&launcher.provider)
                .unwrap_or(launcher);
            let upkeep = match found_of(&launcher.provider) {
                Some(found) if found.updating_now() => Upkeep::Running,
                Some(found) if found.update_to().is_some() => Upkeep::Behind,
                _ => Upkeep::Idle,
            };
            installed.push(Harness {
                kind: launcher.provider.clone(),
                label: harness_label(bench, current),
                peak: bench
                    .usage_peak(&current.id)
                    .map(|peak| peak.round() as u32),
                upkeep,
            });
        }
        let missing = found
            .iter()
            .filter(|found| matches!(found.status, AgentStatus::Missing) && found.has_install())
            .filter(|found| installed.iter().all(|each| each.kind != found.kind))
            .filter(|found| {
                !bench
                    .reads
                    .catalog
                    .kind(&found.kind)
                    .is_some_and(|entry| entry.custom)
            })
            .map(|found| Harness {
                kind: found.kind.clone(),
                label: bench.agent_name(&found.kind).to_owned(),
                peak: None,
                upkeep: match &found.updating {
                    Some(Updating::Queued | Updating::Running { .. }) => Upkeep::Running,
                    Some(Updating::Failed { .. }) => Upkeep::Failed,
                    None => Upkeep::Idle,
                },
            })
            .collect();
        let chosen = match bench.rails.all_harnesses {
            true => None,
            false => bench.launcher().map(|launcher| launcher.provider.clone()),
        };
        Self {
            place,
            chosen,
            installed,
            missing,
        }
    }
}

/// The picker's rows: every harness, each installed one to filter the rail by, then those the
/// host lacks under a hairline, each with its install.
fn harness_items(
    mut popup: PopupMenu,
    harnesses: &Harnesses,
    bench: &Entity<Workbench>,
    cx: &App,
) -> PopupMenu {
    let t = Tokens::get(cx).clone();
    let choose = {
        let bench = bench.clone();
        Rc::new(move |choice: &Option<String>, cx: &mut App| {
            let choice = choice.clone();
            bench.update(cx, |bench, cx| {
                bench.rails.all_harnesses = choice.is_none();
                if choice.is_some() {
                    bench.launcher_choice = choice;
                }
                bench.keep_rails(cx);
                bench.redraw_rail(Rail::Agents, cx);
            });
        })
    };
    let glyph_ink = t.text_secondary;
    popup = popup.item(
        ui::marked_item(
            move |_| {
                ui::icon(Icon::Inbox, 12.)
                    .text_color(glyph_ink)
                    .into_any_element()
            },
            harnesses.chosen.is_none(),
            |_, _| {
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(t!("All harnesses"))
                    .into_any_element()
            },
        )
        .on_click({
            let choose = choose.clone();
            move |_, _, cx| choose(&None, cx)
        }),
    );
    for harness in &harnesses.installed {
        let label = harness.label.clone();
        let (kind, upkeep, peak) = (harness.kind.clone(), harness.upkeep, harness.peak);
        let ticked = harnesses.chosen.as_ref() == Some(&harness.kind);
        let update = upkeep_action(bench, &harnesses.place, &kind, |bench, place, kind, cx| {
            crate::agents::setup::update(bench, place, vec![kind], cx)
        });
        let mark_kind = kind.clone();
        popup = popup.item(
            ui::marked_item(
                move |cx| ui::mark(&mark_kind, 14., cx).into_any_element(),
                ticked,
                move |_, cx| {
                    let action = match upkeep {
                        Upkeep::Running => Some(busy(&kind, t!("Updating"), cx)),
                        Upkeep::Behind => Some(chip(&kind, t!("Update"), true, update.clone(), cx)),
                        Upkeep::Idle | Upkeep::Failed => None,
                    };
                    harness_row(&label, peak, action, cx).into_any_element()
                },
            )
            .on_click({
                let (choose, choice) = (choose.clone(), Some(harness.kind.clone()));
                move |_, _, cx| choose(&choice, cx)
            }),
        );
    }
    if harnesses.missing.is_empty() {
        return popup;
    }
    popup = popup.item(
        PopupMenuItem::element(|window, cx| {
            let t = Tokens::get(cx);
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(SPACE_1H)
                .pt(SPACE_1)
                .child(
                    div()
                        .h(px(1.))
                        .ml(-(px(8.) + ui::icon_gutter(window)))
                        .mr(px(-8.))
                        .bg(t.border),
                )
                .child(ui::caps(t!("Not installed"), cx).ml(-ui::icon_gutter(window)))
        })
        .disabled(true),
    );
    for harness in &harnesses.missing {
        let label = harness.label.clone();
        let (kind, upkeep) = (harness.kind.clone(), harness.upkeep);
        let install = upkeep_action(
            bench,
            &harnesses.place,
            &kind,
            crate::agents::setup::install,
        );
        let mark_kind = kind.clone();
        popup = popup.item(ui::marked_item(
            move |cx| ui::mark(&mark_kind, 14., cx).into_any_element(),
            false,
            move |_, cx| {
                let t = Tokens::get(cx);
                let action = match upkeep {
                    Upkeep::Running => busy(&kind, t!("Installing"), cx),
                    Upkeep::Failed => div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(SPACE_1H)
                        .child(
                            ui::text(t!("Failed"), TEXT_2XS, FontWeight::MEDIUM)
                                .text_color(t.danger),
                        )
                        .child(chip(&kind, t!("Retry"), false, install.clone(), cx))
                        .into_any_element(),
                    Upkeep::Idle | Upkeep::Behind => {
                        chip(&kind, t!("Install"), false, install.clone(), cx)
                    }
                };
                let act = install.clone();
                harness_row(&label, None, Some(action), cx)
                    .id(SharedString::from(format!("harness-missing-{kind}")))
                    .clicks(move |_, _, cx| {
                        cx.stop_propagation();
                        if upkeep != Upkeep::Running {
                            act(cx);
                        }
                    })
                    .into_any_element()
            },
        ));
    }
    popup
}

/// Runs `act` on the harness `kind` on the host at `place`, for a chip in the picker.
fn upkeep_action(
    bench: &Entity<Workbench>,
    place: &Place,
    kind: &str,
    act: impl Fn(&mut Workbench, Place, String, &mut Context<Workbench>) + 'static,
) -> Rc<dyn Fn(&mut App)> {
    let (bench, place, kind) = (bench.clone(), place.clone(), kind.to_owned());
    Rc::new(move |cx| {
        let (place, kind) = (place.clone(), kind.clone());
        bench.update(cx, |bench, cx| act(bench, place, kind, cx));
    })
}

/// A harness's name with its plan use beside it, then its install or update flush right.
fn harness_row(
    label: &str,
    peak: Option<u32>,
    action: Option<AnyElement>,
    cx: &App,
) -> gpui_kit::Div {
    let t = Tokens::get(cx);
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .gap(SPACE_2)
        .child(
            div()
                .min_w_0()
                .flex()
                .items_baseline()
                .gap(SPACE_1H)
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(t.text_primary)
                        .child(label.to_owned()),
                )
                .children(peak.map(|peak| {
                    ui::text(format!("{peak}%"), TEXT_2XS, FontWeight::MEDIUM)
                        .flex_none()
                        .font_features(theme::tabular())
                        .text_color(t.text_tertiary)
                })),
        )
        .child(div().flex_1())
        .children(action)
}

/// A small chip that acts on its harness without closing the picker; `accent` tints it in the
/// accent, for an update waiting.
fn chip(
    kind: &str,
    word: &'static str,
    accent: bool,
    act: Rc<dyn Fn(&mut App)>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx);
    let (ground, ink, hover) = match accent {
        true => (
            Hsla {
                a: 0.14,
                ..t.accent
            },
            t.accent,
            Hsla {
                a: 0.24,
                ..t.accent
            },
        ),
        false => (t.surface_hover, t.text_primary, t.surface_active),
    };
    div()
        .id(SharedString::from(format!("harness-{word}-{kind}")))
        .flex_none()
        .h(px(18.))
        .w(px(50.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(theme::radius_1())
        .bg(ground)
        .hover(move |style| style.bg(hover))
        .child(ui::text(word, TEXT_2XS, FontWeight::MEDIUM).text_color(ink))
        .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
            cx.stop_propagation()
        })
        .clicks(move |_, _, cx| {
            cx.stop_propagation();
            act(cx);
        })
        .into_any_element()
}

/// A spinner and what runs, in place of a harness's chip while its install or update runs.
fn busy(kind: &str, word: &'static str, cx: &App) -> AnyElement {
    let t = Tokens::get(cx);
    div()
        .id(SharedString::from(format!("harness-busy-{kind}")))
        .flex()
        .flex_none()
        .items_center()
        .gap(SPACE_1H)
        .child(ui::sign_in::spinner("harness-upkeep", cx))
        .child(ui::text(word, TEXT_2XS, FontWeight::MEDIUM).text_color(t.text_secondary))
        .into_any_element()
}

/// A saved chat no agent holds, to take up again: how many triggers wait for it, else how long
/// ago it ran, or a pin when it is pinned, and Pin or Unpin on a right-click. Resting on a chat
/// whose triggers wait shows them in a card.
fn recent_row(bench: &Workbench, recent: &RecentInfo, cx: &mut Context<Workbench>) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let waiting = recent.triggers.len();
    let tail = match recent.pinned {
        _ if waiting > 0 => div()
            .flex()
            .items_center()
            .gap(px(3.))
            .text_color(t.text_tertiary)
            .child(ui::icon(Icon::Timer, 11.).text_color(t.text_tertiary))
            .child(ui::mono(waiting.to_string(), TEXT_2XS, cx))
            .into_any_element(),
        true => ui::gives_way(
            RECENT_ROW,
            ui::icon(Icon::Pin, 11.).text_color(t.text_tertiary),
        )
        .into_any_element(),
        false => ui::mono(ui::time::age(recent.active_at), TEXT_2XS, cx).into_any_element(),
    };
    let elsewhere = (bench.found_host(&recent.id))
        .map(|key| SharedString::from(t!("On {host}", host = bench.host_name(key))));
    let row = Row::new(
        SharedString::from(format!("recent-{}", recent.id)),
        recent.title.clone(),
    )
    .mark(22., ui::mark(&recent.provider, 20., cx))
    .compact(bench.rail_compact())
    .when_some(bench.said_in(&recent.id), |row, said| {
        row.subtitle(crate::pickers::recent::said_line(said, cx))
    })
    .tip(elsewhere)
    .child(tail)
    .on_click(cx.listener({
        let recent = recent.clone();
        move |bench, _, _, cx| bench.take_up_chat(&recent, cx)
    }));
    if bench.found_host(&recent.id).is_some() {
        return div()
            .id(SharedString::from(format!("recent-menu-{}", recent.id)))
            .child(row)
            .into_any_element();
    }
    let pin = pin_chat(&cx.entity(), recent);
    let unpin = recent.pinned.then(|| {
        let unpin = pin.1.clone();
        ui::hover_actions(RECENT_ROW)
            .top_0()
            .h(px(crate::theme::dense(if bench.rail_compact() {
                27.
            } else {
                28.
            })))
            .child(
                IconButton::new(
                    SharedString::from(format!("unpin-{}", recent.id)),
                    Icon::PinOff,
                    t!("Unpin {title}", title = recent.title),
                )
                .small()
                .pressed(true)
                .on_click(move |_, window, cx| unpin(window, cx)),
            )
    });
    let deletable = bench
        .reads
        .catalog
        .kind(&recent.provider)
        .is_some_and(|kind| kind.deletable_chats);
    let (this, chat) = (cx.weak_entity(), recent.clone());
    let key = crate::agents::card::paused_key(&recent.id);
    let card = crate::agents::card::paused(bench, recent, cx);
    let dragged = crate::drag::DraggedChat {
        agent: None,
        recent: Some(recent.id.clone()),
        pinned: recent.pinned,
        label: recent.title.clone().into(),
    };
    let wrap = div()
        .id(SharedString::from(format!("recent-menu-{}", recent.id)))
        .group(RECENT_ROW)
        .relative();
    let (keyed_id, label) = (format!("recent-{}", recent.id), recent.title.clone());
    let row = crate::drag::chat(wrap, dragged, cx.weak_entity())
        .when(waiting > 0, |wrap| {
            let rest = key.clone();
            wrap.on_hover(cx.listener(move |bench, inside: &bool, _, cx| {
                bench.rest_on_agent(&rest, *inside, cx)
            }))
            .on_mouse_move(cx.listener(move |bench, _, _, cx| bench.move_on_agent(&key, cx)))
        })
        .child(row)
        .children(unpin)
        .when(card.is_some(), |wrap| {
            wrap.child(crate::agents::card::follow_row(cx.entity()))
        })
        .children(card.map(|card| div().absolute().top_0().left_0().child(card)))
        .context_menu(ui::menu(move |popup, _, cx| {
            let (label, pin) = pin.clone();
            let pin = PopupMenuItem::new(label)
                .icon(Icon::Pin)
                .on_click(move |_, window, cx| pin(window, cx));
            if chat.pinned {
                return popup.item(pin);
            }
            let on = |work: fn(&mut Workbench, &RecentInfo, &mut Context<Workbench>)| {
                let (this, chat) = (this.clone(), chat.clone());
                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    let _ = this.update(cx, |bench, cx| work(bench, &chat, cx));
                }
            };
            let popup = popup
                .item(
                    PopupMenuItem::new(t!("Open"))
                        .icon(Icon::Message)
                        .on_click(on(|bench, chat, cx| bench.resume_chat(chat, cx))),
                )
                .item(
                    PopupMenuItem::new(t!("Rename…"))
                        .icon(Icon::Pencil)
                        .on_click(on(rename_recent)),
                )
                .item(pin);
            if !deletable {
                return popup;
            }
            popup.separator().item(
                ui::MenuRow::new(t!("Delete…"))
                    .icon(Icon::Trash)
                    .danger(true)
                    .item(cx)
                    .on_click(on(delete_recent)),
            )
        }));
    (bench.rails.keyed(Rail::Agents)).row(keyed_id, label, row, cx)
}

/// The foot of Recent, which brings the next page of older chats once it scrolls into view.
fn older_when_seen(bench: &Workbench, cx: &mut Context<Workbench>) -> AnyElement {
    let (scroll, this) = (bench.rails.scroll.clone(), cx.weak_entity());
    canvas(
        move |bounds, _, cx| {
            if bounds.top() <= scroll.bounds().bottom() {
                cx.defer(move |cx| {
                    let _ = this.update(cx, |bench, cx| {
                        bench.look_for_older(true, crate::pickers::recent::PAGE, cx)
                    });
                });
            }
        },
        |_, _, _, _| {},
    )
    .w_full()
    .h(px(1.))
    .into_any_element()
}

/// The quiet last line of Recent while the filter searches other hosts: how many are still
/// being asked, then which did not answer, with Try again for those alone.
fn other_hosts_line(bench: &Workbench, cx: &mut Context<Workbench>) -> Option<AnyElement> {
    let older = bench
        .older
        .as_ref()
        .filter(|_| !bench.filter_text().is_empty())?;
    if !bench.searches_hosts() {
        return None;
    }
    let t = Tokens::get(cx).clone();
    let line = div()
        .flex()
        .items_center()
        .gap(SPACE_1H)
        .pt(SPACE_2)
        .pb(SPACE_1)
        .pl(px(46.))
        .pr(SPACE_4)
        .text_size(crate::theme::ui_text(TEXT_2XS))
        .text_color(t.text_tertiary);
    if !older.asking.is_empty() {
        let asking = match older.asking.len() {
            1 => SharedString::from(t!("Asking 1 more host…")),
            count => t!("Asking {count} more hosts…", count = count).into(),
        };
        return Some(
            line.child(ui::working(9., t.text_tertiary))
                .child(asking)
                .into_any_element(),
        );
    }
    if older.unanswered.is_empty() {
        return None;
    }
    let names: Vec<SharedString> = (older.unanswered.iter())
        .map(|key| bench.host_name(key))
        .collect();
    let silent = t!("{hosts} didn't answer", hosts = names.join(", "));
    let unanswered = older.unanswered.clone();
    let again = div()
        .id("search-hosts-again")
        .text_color(t.text_secondary)
        .hover(|again| again.text_color(t.text_primary))
        .child(t!("Try again"))
        .clicks(cx.listener(move |bench, _, _, cx| bench.search_hosts(unanswered.clone(), cx)));
    Some(
        line.child(silent)
            .child("·")
            .child(again)
            .into_any_element(),
    )
}

/// Asks for a recent chat's new title, and renames it in its CLI's own history.
fn rename_recent(bench: &mut Workbench, chat: &RecentInfo, cx: &mut Context<Workbench>) {
    let (recent, cwd) = (chat.id.clone(), chat.cwd.clone());
    bench.prompt(
        t!("Rename chat"),
        chat.title.clone(),
        move |bench, title, _, _| {
            if !title.trim().is_empty() {
                bench
                    .target()
                    .call_typed::<call::RenameRecent>(RecentRenamed {
                        recent: recent.clone(),
                        title: title.trim().to_owned(),
                        cwd: Some(cwd.clone()),
                    });
                bench.retitle_older(&recent, title.trim());
            }
        },
        cx,
    );
}

/// Deletes a recent chat from its CLI's own history, once the person says so.
fn delete_recent(bench: &mut Workbench, chat: &RecentInfo, cx: &mut Context<Workbench>) {
    let (recent, cwd) = (chat.id.clone(), chat.cwd.clone());
    bench.confirm(
        t!("Delete this chat?"),
        t!(
            "“{title}” will be removed from disk for good and can no longer be resumed.",
            title = chat.title
        ),
        t!("Delete"),
        true,
        move |bench, yes, _, _| {
            if yes {
                bench.target().call_typed::<call::DeleteRecent>(RecentChat {
                    recent: recent.clone(),
                    cwd: Some(cwd.clone()),
                });
                bench.forget_older(&recent);
            }
        },
        cx,
    );
}

type Click = Rc<dyn Fn(&mut Window, &mut App)>;

/// "Pin" or "Unpin" for the saved chat, and what does it.
fn pin_chat(this: &Entity<Workbench>, recent: &RecentInfo) -> (&'static str, Click) {
    let (this, id, pinned) = (this.clone(), recent.id.clone(), recent.pinned);
    let label = if pinned { t!("Unpin") } else { t!("Pin") };
    let pin = move |_: &mut Window, cx: &mut App| {
        let params = PinChatParams {
            recent: id.clone(),
            pinned: !pinned,
        };
        this.update(cx, |bench, _| {
            bench.target().call_typed::<call::PinChat>(params)
        });
    };
    (label, Rc::new(pin))
}

/// The copy switch, while the copy in front is on another host.
fn elsewhere_chip(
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

/// The agent rows the rail drew last, for telling those that have just come and gone.
pub type RailSeen = crate::motion::ListMemory<AgentRow>;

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

/// The rows, each lead's workers under it on a tree the lead folds, unless the list is
/// filtered and a team may have lost its lead. Only the agents a chief started hang under its
/// head; those the person started stand at the root below it.
fn team_rows(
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

/// The spines, ticks and corners that hang a row under its lead, level by level, and the line
/// dropping from its mark to the rows under it.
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

/// How far each level of a tree sits to the right of the one above.
const INDENT: f32 = 18.;

/// The workers started on linked hosts that the rail lists, as each lead's core lists them in
/// team order: those of the projects shown, or under a lead listed.
fn remote_workers<'a>(
    bench: &'a Workbench,
    agents: &[AgentRow],
    all_projects: bool,
    shown: &[(Place, String)],
) -> Vec<&'a RemoteAgent> {
    let mut places: Vec<&Place> = Vec::new();
    for agent in agents {
        if !places.contains(&&agent.place) {
            places.push(&agent.place);
        }
    }
    let workers: Vec<(&Place, &RemoteAgent)> = (places.into_iter())
        .filter_map(|place| Some((place, bench.view_at(place)?)))
        .flat_map(|(place, view)| {
            (view.inbox.remote_agents.iter()).map(move |worker| (place, worker))
        })
        .filter(|(_, worker)| worker.shown.lead.is_some())
        .collect();
    if all_projects {
        return workers.into_iter().map(|(_, worker)| worker).collect();
    }
    in_scope(workers, agents, shown)
}

/// Of `workers`, those of a project in `shown`, by its place and id there, or led by one of
/// `agents` or another worker kept.
fn in_scope<'a>(
    workers: Vec<(&Place, &'a RemoteAgent)>,
    agents: &[AgentRow],
    shown: &[(Place, String)],
) -> Vec<&'a RemoteAgent> {
    let mut listed: HashSet<&str> = agents.iter().map(|agent| agent.id.as_str()).collect();
    loop {
        let more: Vec<&str> = (workers.iter())
            .filter(|(_, worker)| !listed.contains(worker.shown.agent_id.as_str()))
            .filter(|(place, worker)| {
                let lead = worker.shown.lead.as_deref();
                lead.is_some_and(|lead| listed.contains(lead))
                    || (shown.iter()).any(|(at, project)| {
                        at == *place && worker.shown.project.as_ref() == Some(project)
                    })
            })
            .map(|(_, worker)| worker.shown.agent_id.as_str())
            .collect();
        if more.is_empty() {
            break;
        }
        listed.extend(more);
    }
    (workers.into_iter())
        .map(|(_, worker)| worker)
        .filter(|worker| listed.contains(worker.shown.agent_id.as_str()))
        .collect()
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

/// Whether a lead's team shows, and how many workers it has.
#[derive(Clone)]
struct Fold {
    open: bool,
    count: usize,
}

/// A row's mark that swaps on hover for the chevron folding its team.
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

/// The `+N` count shown on a row whose team is folded shut.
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

fn agent_row(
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
        .then(|| bench.project_on(&agent.place, &agent.project))
        .flatten()
        .map(|project| project.name.clone());
    let chosen = in_rail && bench.agent().is_some_and(|front| front.id == agent.id);
    let id = agent.id.clone();
    let mark = fold_mark(surface, &agent.id, agent.mark(20., cx), fold.as_ref(), cx);
    let worker = !agent.chief
        && (bench.project_on(&agent.place, &agent.project))
            .is_some_and(|project| project.chief.is_some());
    let away = agent.snoozed_until.is_some() || agent.settled_at.is_some();
    let mark = match away {
        true => div().opacity(0.55).child(mark).into_any_element(),
        false => mark,
    };
    let status = ui::turn_mark(&agent.id, agent.turn.as_ref());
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
    let name = (agent.handle())
        .map(|name| ui::meta(format!("@{name}"), cx).when(first, |name| name.pl(SPACE_2)));
    let wake = (agent.snoozed_until).map(|until| crate::agents::settled::wake_label(until, cx));
    let turn_time = ui::turn_time(&agent.id, agent.turn.as_ref());
    let counts = counts(agent, cx);
    let shut_fold = fold.as_ref().filter(|fold| !fold.open);
    // The hover buttons cover the name and counts, which fade for them, so nothing slides.
    let covered = fades
        && (place_name.is_some() || name.is_some() || counts.is_some())
        && shut_fold.is_none()
        && wake.is_none()
        && turn_time.is_none();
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
    let row = Row::new(
        surface.id(format!("agent-{}", agent.id)),
        agent.title.clone(),
    )
    .title_view(editing)
    .when_some(said, |row, said| {
        row.subtitle(crate::pickers::recent::said_line(said, cx))
    })
    .mark(22., mark)
    .when(!covered, |row| {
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
    .children(place)
    .children(lead_apart)
    .children(name)
    .children(fold_count_pill(fold.as_ref(), cx))
    .children(wake)
    .children(turn_time)
    .children(counts);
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
            t!("Close {title}", title = agent.title),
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
        agent: (agent.name.clone())
            .filter(|_| !elsewhere)
            .map(|name| (agent.id.clone(), name)),
        recent: chat.filter(|_| !elsewhere).map(|chat| chat.id.clone()),
        pinned: chat.is_some_and(|chat| chat.pinned),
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
        .child(actions)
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

/// The projects a list of every project shows, each led by its @Chief: those with a chief's chat
/// or agents, the one that most needs the person first. A project with an open call or an agent
/// that needs the person comes first, then one with work under way, then the rest, each rank in
/// the order the core lists projects.
fn ranked_projects(bench: &Workbench) -> Vec<ProjectInfo> {
    let rank = |project: &ProjectInfo| match project.standing {
        ProjectStanding::NeedsYou => 0,
        ProjectStanding::AtWork => 1,
        ProjectStanding::AtRest | ProjectStanding::Unknown => 2,
    };
    let mut projects: Vec<ProjectInfo> = (bench.projects().iter())
        .filter(|project| {
            project.chief.is_some() || project.chief_home.is_some() || project.agents > 0
        })
        .cloned()
        .collect();
    projects.sort_by_key(rank);
    projects
}

/// This host's project that each other host's copy of it folds into, keyed by that copy's host
/// and project there.
fn home_projects(bench: &Workbench) -> HashMap<(Place, String), String> {
    (bench.folded().into_iter())
        .filter_map(|folded| Some((folded.own?.id, folded.copies)))
        .flat_map(|(own, copies)| {
            (copies.into_iter())
                .filter(|copy| copy.place != Place::This)
                .map(move |copy| ((copy.place, copy.project), own.clone()))
        })
        .collect()
}

/// This host's project that the copy `project` on the host at `place` folds into, so the rail
/// heads it with the same @Chief whichever host is in front.
fn home_project<'a>(
    bench: &'a Workbench,
    homes: &HashMap<(Place, String), String>,
    place: &Place,
    project: &str,
) -> Option<&'a ProjectInfo> {
    let home = homes.get(&(place.clone(), project.to_owned()))?;
    (bench.this_view()?.workspace.projects.iter()).find(|project| project.id == *home)
}

/// The project whose @Chief leads the agent's row: this host's copy of its project.
fn home_of<'a>(homes: &'a HashMap<(Place, String), String>, agent: &'a AgentRow) -> &'a str {
    (homes.get(&(agent.place.clone(), agent.project.clone()))).map_or(&agent.project, |home| home)
}

/// The project's chief, here or on its home host, while its chat is open.
fn chief_of<'a>(project: &ProjectInfo, agents: &'a [AgentRow]) -> Option<&'a AgentRow> {
    let home = project
        .chief_home
        .as_ref()
        .map(|home| home.agent_id.as_str());
    (home.or(project.chief.as_deref())).and_then(|id| agents.iter().find(|agent| agent.id == id))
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

/// A project's @Chief row: Sikemux's mark, @Chief, "Chief of staff", the project's name where
/// projects mix, the host it lives on when that is another, and how its turn stands. Opening it
/// opens the chief's chat, made the first time on the host it lives on.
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
    let status = chief
        .and_then(|chief| ui::turn_mark(&chief.id, chief.turn.as_ref()))
        .or_else(|| {
            team_needs_you.then(|| {
                div()
                    .size(px(7.))
                    .rounded_full()
                    .bg(t.warn)
                    .into_any_element()
            })
        });
    let place = named.then(|| project_place(project.name.clone(), cx).pl(SPACE_2));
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
    let (id, project_id) = (chief.map(|chief| chief.id.clone()), project.id.clone());
    let home_project = project.chief_home.as_ref().and_then(|home| {
        let copy = (project.copies.iter()).find(|copy| copy.host == home.host)?;
        Some((home.host.clone(), copy.project.clone()))
    });
    let chief_place = chief.map(|chief| chief.place.clone());
    Row::new(
        surface.id(format!("chief-{}", project.id)),
        rows::CHIEF.to_owned(),
    )
    .mark(22., mark)
    .chosen(chosen)
    .compact(bench.rail_compact())
    .status(status)
    .detail(rows::chief_role())
    .children(fold_count_pill(fold, cx))
    .tip(home)
    .children(place)
    .children(take_over)
    .when_some(away, |row, away| row.subtitle(away))
    .on_click(
        cx.listener(move |bench, _, _, cx| match (&id, &home_project) {
            (Some(id), _) => {
                let place = chief_place
                    .clone()
                    .or_else(|| home_project.as_ref().map(|(host, _)| bench.place_of(host)))
                    .unwrap_or_else(|| bench.place());
                bench.open_agent_at(id, place, cx);
            }
            (None, Some((host, project))) => {
                let on = Target::new(&bench.asks, bench.place_of(host));
                bench.open_chief_on(on, project, cx);
            }
            (None, None) => bench.open_chief(&project_id, cx),
        }),
    )
    .into_any_element()
}

/// Where an agent on another host runs, for its row's tooltip.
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

/// A band of light that passes once over the row each time the agent is named with `@` or
/// messaged by another agent.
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

/// The hover group of an agent's rail row, whose pin and close buttons show on hover.
const AGENT_ROW: &str = "agent-row";

/// The hover group of a saved chat's rail row, whose unpin button shows on hover.
const RECENT_ROW: &str = "recent-row";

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

fn pages(bench: &Workbench, cx: &mut Context<Workbench>) -> impl IntoElement {
    let border = Tokens::get(cx).border;
    let page = |id: &'static str,
                glyph: Icon,
                label: SharedString,
                shown: TabRailPage,
                cx: &mut Context<Workbench>| {
        IconButton::new(id, glyph, label)
            .width(32.)
            .pressed(bench.rails.page == shown)
            .on_click(cx.listener(move |bench, _, _, cx| {
                bench.show_rail_page(shown, cx);
            }))
    };
    div()
        .flex_none()
        .h(px(35.))
        .px(SPACE_2)
        .py(SPACE_1)
        .flex()
        .justify_center()
        .gap(SPACE_1)
        .border_t(crate::theme::border())
        .border_color(border)
        .child(page(
            "page-agents",
            Icon::Agent,
            t!("Agents").into(),
            TabRailPage::Agents,
            cx,
        ))
        .child(page(
            "page-terminals",
            Icon::Terminal,
            t!("Terminals").into(),
            TabRailPage::Terminals,
            cx,
        ))
        .child(page(
            "page-files",
            Icon::File,
            t!("Files").into(),
            TabRailPage::Files,
            cx,
        ))
        .child(page(
            "page-pages",
            Icon::Presentation,
            t!("Artifacts").into(),
            TabRailPage::Pages,
            cx,
        ))
        .child(page(
            "page-mods",
            Icon::Puzzle,
            t!("Mods").into(),
            TabRailPage::Mods,
            cx,
        ))
}

/// The Files page's head, with the copy switch while the project has more than one copy.
fn files_header(bench: &Workbench, cx: &mut Context<Workbench>) -> impl IntoElement {
    let t = Tokens::get(cx).clone();
    let title = ui::text(t!("Files"), TEXT_XS, FontWeight::MEDIUM).text_color(t.text_primary);
    let chip = (bench.folded_in_front())
        .filter(|folded| folded.copies.len() > 1)
        .and_then(|folded| crate::copies::copy_chip("files-copy", bench, &folded, cx));
    let title = div()
        .flex()
        .flex_1()
        .items_center()
        .justify_between()
        .gap(SPACE_2)
        .child(title)
        .children(chip);
    header_frame(title, [], bench, cx)
}

pub(crate) fn page_header(
    title: impl Into<SharedString>,
    bench: &Workbench,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let t = Tokens::get(cx).clone();
    let title = ui::text(title, TEXT_XS, FontWeight::MEDIUM).text_color(t.text_primary);
    header_frame(title, [], bench, cx)
}

/// The account host chosen in front, by its name; none for this host or an SSH host.
fn other_host(bench: &Workbench) -> Option<SharedString> {
    match bench.chosen_host() {
        crate::hosts::HostChoice::Account(key) => Some(bench.host_name(&key)),
        _ => None,
    }
}

/// A rail page with nothing to list: a faint mark, what is missing, and the key that fills it.
pub(crate) fn rail_empty(
    glyph: Icon,
    title: impl Into<SharedString>,
    press: Option<(CommandId, &'static str)>,
    cx: &App,
) -> AnyElement {
    let t = Tokens::get(cx).clone();
    let press = press.and_then(|(command, doing)| {
        let keys = crate::keymap::hint(command, cx)?;
        Some(
            div()
                .flex()
                .items_center()
                .gap(SPACE_1)
                .text_size(crate::theme::ui_text(TEXT_XS))
                .text_color(t.text_tertiary)
                .child(t!("Press"))
                .child(ui::kbd(keys, cx))
                .child(doing),
        )
    });
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(SPACE_2)
        .pt(px(40.))
        .pb(SPACE_6)
        .child(ui::icon(glyph, 20.).text_color(t.text_tertiary))
        .child(ui::text(title, TEXT_SM, FontWeight::MEDIUM).text_color(t.text_secondary))
        .children(press)
        .into_any_element()
}

/// The rows that need the person but are scrolled out of the rail, where each was drawn last,
/// with the fold key to open when the needing agent is hidden inside a folded team.
#[derive(Default)]
struct OutOfSight {
    above: Vec<(Bounds<Pixels>, Option<String>)>,
    below: Vec<(Bounds<Pixels>, Option<String>)>,
}

/// Reads where the rows were drawn last, so it comes before the rows are laid out again.
fn out_of_sight(bench: &Workbench, agents: &[AgentRow], chief_led: &HashSet<String>) -> OutOfSight {
    let view = bench.rails.scroll.bounds();
    let mut unseen = OutOfSight::default();
    if view.size.height <= px(0.) {
        return unseen;
    }
    let lead_of: HashMap<&str, &str> = (agents.iter())
        .filter_map(|agent| Some((agent.id.as_str(), agent.lead.as_deref()?)))
        .collect();
    let glide = bench.rails.glide.borrow();
    for agent in agents
        .iter()
        .filter(|agent| agent.group == AgentGroup::Blocked)
    {
        let id = match agent.chief {
            true => format!("chief:{}", agent.project),
            false => agent.id.clone(),
        };
        let (row, unfold) = match glide.drawn_at(&id) {
            Some(row) => (row, None),
            None => {
                let mut at = agent.id.as_str();
                let mut found = None;
                for _ in 0..agents.len() {
                    let Some(&lead) = lead_of.get(at) else {
                        break;
                    };
                    if let Some(row) = glide.drawn_at(lead) {
                        found = Some((row, Some(lead.to_owned())));
                        break;
                    }
                    at = lead;
                }
                let found = found.or_else(|| {
                    chief_led.contains(at).then(|| {
                        let key = format!("chief:{}", agent.project);
                        glide.drawn_at(&key).map(|row| (row, Some(key)))
                    })?
                });
                let Some(found) = found else {
                    continue;
                };
                found
            }
        };
        if row.bottom() <= view.top() + px(EDGE_FADE) {
            unseen.above.push((row, unfold));
        } else if row.top() >= view.bottom() - px(EDGE_FADE) {
            unseen.below.push((row, unfold));
        }
    }
    unseen
}

impl OutOfSight {
    /// A chip at the rail's top edge, or its bottom one, counting the rows past it that need
    /// the person, which scrolls the nearest of them into sight.
    fn chip(&self, above: bool, cx: &mut Context<Workbench>) -> Option<AnyElement> {
        let (rows, glyph) = match above {
            true => (&self.above, Icon::ArrowUp),
            false => (&self.below, Icon::ArrowDown),
        };
        let (nearest, unfold) = match above {
            true => rows
                .iter()
                .max_by(|a, b| f32::from(a.0.top()).total_cmp(&f32::from(b.0.top()))),
            false => rows
                .iter()
                .min_by(|a, b| f32::from(a.0.top()).total_cmp(&f32::from(b.0.top()))),
        }
        .cloned()?;
        let t = Tokens::get(cx).clone();
        let pill = div()
            .id(match above {
                true => "needs-you-above",
                false => "needs-you-below",
            })
            .rounded(px(10.))
            .bg(crate::see_through::overlay(t.surface, &t))
            .shadow(theme::shadow_small())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(SPACE_1)
                    .h(px(20.))
                    .px(SPACE_2)
                    .rounded(px(10.))
                    .bg(t.warn.opacity(0.2))
                    .text_color(t.warn)
                    .child(ui::icon(glyph, 11.).text_color(t.warn))
                    .child(ui::text(t!("Needs you"), TEXT_3XS, FontWeight::MEDIUM))
                    .when(rows.len() > 1, |pill| {
                        pill.child(
                            ui::text(rows.len().to_string(), TEXT_3XS, FontWeight::MEDIUM)
                                .font_features(theme::tabular()),
                        )
                    }),
            )
            .clicks(cx.listener(move |bench, _, _, cx| {
                if let Some(key) = &unfold {
                    if bench.rails.folded_teams.remove(key) {
                        bench.rails.folded_teams_rev = bench.rails.folded_teams_rev.wrapping_add(1);
                    }
                }
                let scroll = &bench.rails.scroll;
                let view = scroll.bounds();
                let by = match above {
                    true => view.top() + px(EDGE_FADE) - nearest.top(),
                    false => view.bottom() - px(EDGE_FADE) - nearest.bottom(),
                };
                let offset = scroll.offset();
                scroll.set_offset(gpui_kit::point(offset.x, offset.y + by));
                bench.redraw_rail(Rail::Agents, cx);
            }));
        let at = div().absolute().left_0().right_0().flex().justify_center();
        Some(
            match above {
                true => at.top(px(4.)),
                false => at.bottom(px(4.)),
            }
            .child(pill)
            .into_any_element(),
        )
    }
}

/// How deep a rail list's ends fade; the list is padded as deep, so rows at rest sit clear of it.
pub(crate) const EDGE_FADE: f32 = 14.;

/// A rail list whose top and bottom fade into the panel as rows scroll under them.
pub(crate) fn faded(list: impl IntoElement, cx: &App) -> gpui_kit::Div {
    let wrap = div().relative().flex_1().min_h_0().child(list);
    if crate::see_through::clear(cx) {
        return wrap;
    }
    let surface = Tokens::get(cx).surface;
    let edge = |angle: f32| {
        div()
            .absolute()
            .left_0()
            .right_0()
            .h(px(EDGE_FADE))
            .bg(gpui_kit::linear_gradient(
                angle,
                gpui_kit::linear_color_stop(surface, 0.),
                gpui_kit::linear_color_stop(Hsla { a: 0., ..surface }, 1.),
            ))
    };
    wrap.child(edge(180.).top_0()).child(edge(0.).bottom_0())
}

/// This project's things, or every project's.
fn scope_switch(bench: &Workbench, cx: &mut Context<Workbench>) -> impl IntoElement {
    let scope = vec![
        (
            Icon::Folder,
            SharedString::from(
                bench
                    .project()
                    .map(|project| project.name.clone())
                    .unwrap_or_default(),
            ),
        ),
        (Icon::Stack, SharedString::from(t!("All projects"))),
    ];
    Segmented::new("scope", scope, usize::from(bench.rails.all_projects))
        .waiting(1, waiting_elsewhere(bench))
        .on_select(cx.listener(|bench, all: &usize, _, cx| {
            bench.rails.all_projects = *all == 1;
            bench.keep_rails(cx);
            bench.redraw_rail(Rail::Agents, cx);
        }))
}

/// How many things in other projects wait on the person.
fn waiting_elsewhere(bench: &Workbench) -> usize {
    let (Some(view), Some(here)) = (bench.shown(), bench.project()) else {
        return 0;
    };
    let path = here.path.to_string_lossy();
    (view.inbox.needs.iter())
        .filter(|(project, _)| **project != here.id && **project != path)
        .map(|(_, count)| count)
        .sum()
}

impl Workbench {
    /// The terminal an agent runs in, and the host it is on, while it runs in one rather than
    /// as a chat.
    pub fn agent_terminal(&self, agent: &str) -> Option<(Place, SessionId)> {
        let place = self.chat_target(agent).place().clone();
        self.agent_terminal_at(&place, agent)
    }

    pub fn agent_terminal_at(&self, place: &Place, agent: &str) -> Option<(Place, SessionId)> {
        let session = self.kept_agent_at(place, agent)?.pty_id?;
        Some((place.clone(), session))
    }

    /// Whether the agent runs in its CLI in a terminal, there now or starting again.
    pub fn in_terminal(&self, agent: &str) -> bool {
        self.kept_agent(agent)
            .is_some_and(|kept| kept.terminal || kept.pty_id.is_some())
    }

    pub fn in_terminal_at(&self, place: &Place, agent: &str) -> bool {
        self.kept_agent_at(place, agent)
            .is_some_and(|kept| kept.terminal || kept.pty_id.is_some())
    }

    /// Whether the agent is asleep with its terminal ended, to start again on its session.
    pub fn terminal_asleep(&self, agent: &str) -> bool {
        self.kept_agent(agent)
            .is_some_and(|kept| kept.terminal && kept.asleep && kept.pty_id.is_none())
    }

    pub fn terminal_asleep_at(&self, place: &Place, agent: &str) -> bool {
        self.kept_agent_at(place, agent)
            .is_some_and(|kept| kept.terminal && kept.asleep && kept.pty_id.is_none())
    }

    /// The agent as the core of the host it runs on keeps it.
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

    /// Moves an agent between its chat and its own CLI in a terminal, carrying what was
    /// typed and not sent.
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

#[cfg(test)]
mod tests {
    use super::*;

    fn worker(name: &str, project: &str) -> RemoteAgent {
        serde_json::from_value(serde_json::json!({
            "agentId": format!("agent-{name}"), "name": name, "cli": "claude",
            "title": format!("Theme sync proof on {name}"), "status": "working",
            "group": "working", "label": "Working", "unread": false, "subagents": 0, "tasks": 0,
            "busy": true, "failed": false, "background": false, "activeAt": null,
            "project": project, "lead": "agent-rui",
            "host": name, "hostId": name, "reachable": true,
        }))
        .expect("a worker")
    }

    #[test]
    fn a_linked_hosts_worker_shows_only_in_the_rail_of_the_project_it_was_started_in() {
        let sikemux = "/Users/nodelike/proj/pers/sikemux";
        let marketingiq = "/Users/nodelike/proj/swishx/marketingiq";
        let (temple, nexus) = (worker("temple", sikemux), worker("nexus", sikemux));
        let workers = || vec![(&Place::This, &temple), (&Place::This, &nexus)];
        let rail = |project: &str| {
            in_scope(workers(), &[], &[(Place::This, project.to_owned())])
                .into_iter()
                .map(|worker| worker.shown.agent_id.clone())
                .collect::<Vec<_>>()
        };
        assert!(rail(marketingiq).is_empty());
        assert_eq!(rail(sikemux), ["agent-temple", "agent-nexus"]);
    }

    fn row(
        id: &str,
        project: &str,
        lead: Option<&str>,
        chief: bool,
        group: AgentGroup,
        started_at: u64,
        active_at: u64,
    ) -> AgentRow {
        AgentRow {
            id: id.into(),
            provider: "claude".into(),
            title: id.into(),
            name: Some(id.into()),
            titled: true,
            status: match group {
                AgentGroup::Working => sikemux_wire::protocol::AgentStatus::Working,
                AgentGroup::Blocked => sikemux_wire::protocol::AgentStatus::Blocked,
                AgentGroup::Done => sikemux_wire::protocol::AgentStatus::Done,
                AgentGroup::Idle => sikemux_wire::protocol::AgentStatus::Idle,
            },
            subagents: 0,
            tasks: 0,
            project: project.into(),
            face: None,
            group,
            busy: matches!(group, AgentGroup::Working | AgentGroup::Blocked),
            background: false,
            active_at,
            started_at: Some(started_at),
            next_trigger: None,
            triggers: 0,
            line: None,
            called_at: None,
            lead: lead.map(str::to_owned),
            place: Place::This,
            reachable: true,
            pressure_hint: None,
            snoozed_until: None,
            settled_at: None,
            turn: None,
            chief,
            tags: Vec::new(),
        }
    }

    #[test]
    fn a_host_out_of_reach_takes_its_agents_off_the_rail_until_it_is_back() {
        use tree::Line::{Corner, Through, Tick};
        let team_drawn = |temple_reached: bool| -> Vec<(String, Vec<tree::Line>)> {
            let on_temple = |mut row: AgentRow| {
                row.place = Place::Account("temple".into());
                row.reachable = temple_reached;
                row
            };
            let idle = AgentGroup::Idle;
            let listed = vec![
                row("suzi", "sike", None, false, idle, 400, 0),
                on_temple(row("hinawa", "sike", None, false, idle, 300, 0)),
                on_temple(row("iggy", "sike", Some("hinawa"), false, idle, 500, 0)),
                row("wren", "sike", None, false, idle, 200, 0),
                on_temple(row("kaya", "sike", None, false, idle, 100, 0)),
            ];
            let (_, listed) = by_reach(listed);
            tree::tree(&sort_child_trees(listed), 1, &HashSet::new())
                .into_iter()
                .map(|placed| (placed.row.id, placed.hang.lines))
                .collect()
        };
        let drawn = |rows: &[(&str, &[tree::Line])]| -> Vec<(String, Vec<tree::Line>)> {
            (rows.iter())
                .map(|(id, lines)| ((*id).to_owned(), lines.to_vec()))
                .collect()
        };
        let reached = drawn(&[
            ("suzi", &[Tick]),
            ("hinawa", &[Tick]),
            ("iggy", &[Through, Corner]),
            ("wren", &[Tick]),
            ("kaya", &[Corner]),
        ]);
        assert_eq!(team_drawn(true), reached);
        assert_eq!(
            team_drawn(false),
            drawn(&[("suzi", &[Tick]), ("wren", &[Corner])])
        );
        assert_eq!(team_drawn(true), reached);
    }

    #[test]
    fn all_projects_chief_blocks_rank_by_discrete_boundary_and_keep_children_stable() {
        let rank_blocks =
            |blocks: Vec<(&str, Option<AgentRow>, Vec<AgentRow>)>| -> Vec<(String, Vec<String>)> {
                let mut ranked: Vec<(TreeSortKey, String, Vec<String>)> = blocks
                    .into_iter()
                    .enumerate()
                    .map(|(seq, (name, chief, team))| {
                        let team = sort_child_trees(team);
                        let urgency = chief
                            .iter()
                            .chain(team.iter())
                            .map(AgentRow::urgency_rank)
                            .min()
                            .unwrap_or(3);
                        let activity = chief
                            .iter()
                            .chain(team.iter())
                            .map(AgentRow::activity_at)
                            .max()
                            .unwrap_or(0);
                        let empty_chief = chief.is_none() && team.is_empty();
                        let child_ids = team.into_iter().map(|child| child.id).collect();
                        (
                            TreeSortKey {
                                activity: std::cmp::Reverse(activity),
                                empty_chief,
                                urgency,
                                seq,
                            },
                            name.to_owned(),
                            child_ids,
                        )
                    })
                    .collect();
                ranked.sort_by_key(|(key, _, _)| *key);
                ranked
                    .into_iter()
                    .map(|(_, name, children)| (name, children))
                    .collect()
            };

        let blocks = vec![
            (
                "marketingiq",
                Some(row(
                    "c-miq",
                    "miq",
                    None,
                    true,
                    AgentGroup::Idle,
                    100,
                    1_000,
                )),
                vec![
                    row("w-suguha", "miq", None, false, AgentGroup::Idle, 200, 1_000),
                    row(
                        "w-koshi",
                        "miq",
                        None,
                        false,
                        AgentGroup::Working,
                        300,
                        1_500,
                    ),
                ],
            ),
            (
                "sikemux",
                Some(row(
                    "c-sike",
                    "sike",
                    None,
                    true,
                    AgentGroup::Working,
                    100,
                    2_000,
                )),
                vec![
                    row(
                        "w-thorfinn",
                        "sike",
                        None,
                        false,
                        AgentGroup::Working,
                        250,
                        2_100,
                    ),
                    row(
                        "w-bambietta",
                        "sike",
                        None,
                        false,
                        AgentGroup::Working,
                        350,
                        2_050,
                    ),
                ],
            ),
            (
                "benchnode",
                Some(row(
                    "c-bench",
                    "bench",
                    None,
                    true,
                    AgentGroup::Idle,
                    100,
                    1_200,
                )),
                vec![
                    row(
                        "w-suika",
                        "bench",
                        None,
                        false,
                        AgentGroup::Working,
                        400,
                        3_000,
                    ),
                    row(
                        "w-burter",
                        "bench",
                        None,
                        false,
                        AgentGroup::Working,
                        500,
                        2_900,
                    ),
                ],
            ),
        ];

        assert_eq!(
            rank_blocks(blocks),
            vec![
                (
                    "benchnode".into(),
                    vec!["w-burter".into(), "w-suika".into()]
                ),
                (
                    "sikemux".into(),
                    vec!["w-bambietta".into(), "w-thorfinn".into()]
                ),
                (
                    "marketingiq".into(),
                    vec!["w-koshi".into(), "w-suguha".into()]
                ),
            ]
        );

        // Equal discrete boundary timestamps break ties deterministically by seq.
        let tied = vec![
            (
                "marketingiq",
                Some(row(
                    "c-miq",
                    "miq",
                    None,
                    true,
                    AgentGroup::Working,
                    100,
                    5_000,
                )),
                Vec::new(),
            ),
            (
                "sikemux",
                Some(row(
                    "c-sike",
                    "sike",
                    None,
                    true,
                    AgentGroup::Working,
                    100,
                    5_000,
                )),
                Vec::new(),
            ),
            (
                "benchnode",
                Some(row(
                    "c-bench",
                    "bench",
                    None,
                    true,
                    AgentGroup::Working,
                    100,
                    5_000,
                )),
                Vec::new(),
            ),
        ];
        assert_eq!(
            rank_blocks(tied)
                .into_iter()
                .map(|(name, _)| name)
                .collect::<Vec<_>>(),
            vec!["marketingiq", "sikemux", "benchnode"]
        );
    }
}
