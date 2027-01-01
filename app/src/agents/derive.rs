use std::collections::{HashMap, HashSet};

use sikemux_view::device::RecentInfo;
use sikemux_view::inbox::RemoteAgent;
use sikemux_view::workspace::{ProjectInfo, ProjectStanding};
use sikemux_wire::protocol::AgentGroup;

use crate::agents::rows::AgentRow;
use crate::agents::tree;
use crate::hosts::Place;
use crate::workbench::Workbench;

#[derive(PartialEq, Eq)]
pub(super) struct TreeKey {
    view_rev: u64,
    all_projects: bool,
    all_harnesses: bool,
    tag: Option<String>,
    filter: String,
    launcher_choice: Option<String>,
    folded_teams_rev: u64,
    older: Option<(String, String, u64)>,
}

#[derive(Clone)]
pub(super) struct Fold {
    pub(super) open: bool,
    pub(super) count: usize,
}

pub(super) struct HeadSection {
    pub(super) project: ProjectInfo,
    pub(super) chief: Option<AgentRow>,
    pub(super) fold_id: String,
    pub(super) fold: Option<Fold>,
    pub(super) team_needs_you: bool,
    pub(super) team: Vec<tree::Placed>,
}

pub(super) enum FeedTree {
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
    pub(super) key: TreeKey,
    pub(super) snoozed: Vec<tree::Placed>,
    pub(super) agents: Vec<AgentRow>,
    pub(super) chief_led: HashMap<String, String>,
    pub(super) trees: Vec<FeedTree>,
    pub(super) multi_project: bool,
    pub(super) pinned_teams: HashMap<String, Vec<tree::Placed>>,
    pub(super) held_ids: HashSet<String>,
}

pub(super) fn tree_key(bench: &Workbench) -> TreeKey {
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
    chief_led: HashMap<String, String>,
    trees: Vec<FeedTree>,
    multi_project: bool,
    pinned_teams: HashMap<String, Vec<tree::Placed>>,
    held_ids: HashSet<String>,
    active: Vec<AgentRow>,
}

pub(crate) struct ProjectAgents {
    pub open: Vec<AgentRow>,
    pub(super) trees: Vec<FeedTree>,
    pub(super) snoozed: Vec<tree::Placed>,
    pub(super) teams: bool,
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
        || (agent.chief && super::rows::chief_role().to_lowercase().contains(query))
}

pub(crate) fn project_agents(
    bench: &Workbench,
    project: &ProjectInfo,
    query: &str,
) -> ProjectAgents {
    let place = bench.place();
    let folded = bench.folded_all_of(&place, &project.id);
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
    if project.space_home {
        let roots: Vec<&str> = chief_id(project).into_iter().collect();
        super::rows::collect_led_descendants(&mut listed, &roots, bench.all_project_agents());
    }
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

pub(super) fn derive_agents(
    bench: &Workbench,
    pins: &[&RecentInfo],
    key: TreeKey,
) -> DerivedAgents {
    let projects: Vec<ProjectInfo> = match bench.rails.all_projects {
        true => ranked_projects(bench),
        false => bench.project().cloned().into_iter().collect(),
    };
    let scope_copies: Vec<(Place, String)> = match bench.folded_all_in_front() {
        Some(folded) => (folded.copies.into_iter())
            .map(|copy| (copy.place, copy.project))
            .collect(),
        None => bench
            .project()
            .map(|project| (bench.place(), project.id.clone()))
            .into_iter()
            .collect(),
    };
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

    let mut listed = input.listed;
    let mut chiefs: HashMap<String, String> = (projects.iter())
        .filter_map(|project| Some((chief_id(project)?.to_owned(), project.id.clone())))
        .collect();
    for agent in listed.iter().filter(|agent| agent.chief) {
        chiefs
            .entry(agent.id.clone())
            .or_insert_with(|| home_of(&homes, agent).to_owned());
    }
    let mut chief_led: HashMap<String, String> = HashMap::new();
    for agent in &mut listed {
        if let Some(lead_project) = (agent.lead.as_ref()).and_then(|lead| chiefs.get(lead)) {
            agent.lead = None;
            chief_led.insert(agent.id.clone(), lead_project.clone());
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
    let heads: Vec<(ProjectInfo, Option<AgentRow>)> = (projects.into_iter())
        .map(|project| {
            let chief = chief_of(&project, &agents)
                .or_else(|| chief_of(&project, &out_of_reach))
                .cloned();
            (project, chief)
        })
        .collect();
    let chief_places: Vec<Place> = (heads.iter())
        .filter_map(|(_, chief)| chief.as_ref().map(|chief| chief.place.clone()))
        .chain(std::iter::once(place))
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
            let mut seen_workers = HashSet::new();
            let workers: Vec<AgentRow> = (remote_workers(
                bench,
                &agents,
                &chiefs,
                &chief_places,
                input.all_projects,
                &input.scope_copies,
            )
            .into_iter())
            .filter(|worker| seen_workers.insert(worker.shown.agent_id.as_str()))
            .filter_map(|worker| {
                let mut row = (agents.iter().chain(&out_of_reach))
                    .find(|agent| agent.id == worker.shown.agent_id)
                    .cloned()
                    .or_else(|| crate::agents::rows::worker(worker))
                    .filter(|row| row.reachable)?;
                row.lead = worker.shown.lead.clone();
                if let Some(lead_project) = (row.lead.as_ref()).and_then(|lead| chiefs.get(lead)) {
                    row.lead = None;
                    team_chief_led.insert(row.id.clone(), lead_project.clone());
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
                match team_chief_led.get(&top.id) {
                    Some(project) => (project.clone(), true),
                    None => (home_of(&homes, top).to_owned(), false),
                }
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
        let mut team = chief_teams.remove(&project.id).unwrap_or_default();
        sort_children(&mut team);
        let urgency = chief
            .iter()
            .chain(team.iter())
            .map(|row| row.urgency)
            .min()
            .unwrap_or(3);
        let activity = chief
            .iter()
            .chain(team.iter())
            .map(|row| row.activity)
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
    for own_tree in split_trees(own_rows) {
        let urgency = own_tree.iter().map(|row| row.urgency).min().unwrap_or(3);
        let activity = own_tree.iter().map(|row| row.activity).max().unwrap_or(0);
        let placed_own = tree::tree(&own_tree, 0, folded);
        ranked_entries.push((
            TreeSortKey {
                urgency,
                activity: std::cmp::Reverse(activity),
                empty_chief: false,
                seq,
            },
            FeedTree::Own(placed_own),
            own_tree,
        ));
        seq += 1;
    }
    if input.all_projects {
        sikemux_base::sort::by_key(&mut ranked_entries, |(key, _, _)| *key);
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

/// Splits out agents on unreachable hosts so lists omit them until their host answers again.
fn by_reach(rows: Vec<AgentRow>) -> (Vec<AgentRow>, Vec<AgentRow>) {
    (rows.into_iter()).partition(|row| !row.reachable)
}

fn sort_children(rows: &mut [AgentRow]) {
    sikemux_base::sort::by(rows, |a, b| {
        (std::cmp::Reverse(a.started_at.unwrap_or(0)), a.id.as_str())
            .cmp(&(std::cmp::Reverse(b.started_at.unwrap_or(0)), b.id.as_str()))
    });
}

fn split_trees(rows: Vec<AgentRow>) -> Vec<Vec<AgentRow>> {
    let mut groups: Vec<Vec<AgentRow>> = Vec::new();
    for placed in tree::tree(&rows, 0, &HashSet::new()) {
        if placed.hang.depth == 0 || groups.is_empty() {
            groups.push(vec![placed.row]);
        } else if let Some(group) = groups.last_mut() {
            group.push(placed.row);
        }
    }
    for group in &mut groups {
        if group.len() > 1 {
            sort_children(group);
        }
    }
    groups
}

fn remote_workers<'a>(
    bench: &'a Workbench,
    agents: &[AgentRow],
    chiefs: &HashMap<String, String>,
    chief_places: &[Place],
    all_projects: bool,
    shown: &[(Place, String)],
) -> Vec<&'a RemoteAgent> {
    let mut places: Vec<Place> = Vec::new();
    let mut push = |place: Place| {
        if !places.contains(&place) {
            places.push(place);
        }
    };
    for agent in agents {
        push(agent.place.clone());
    }
    for place in chief_places {
        push(place.clone());
    }
    for (place, _) in shown {
        push(place.clone());
    }
    if all_projects {
        for (place, _) in bench.views() {
            push(place);
        }
    }
    let workers: Vec<(Place, &RemoteAgent)> = (places.into_iter())
        .filter_map(|place| {
            let view = bench.view_at(&place)?;
            Some((place, view))
        })
        .flat_map(|(place, view)| {
            (view.inbox.remote_agents.iter()).map(move |worker| (place.clone(), worker))
        })
        .filter(|(_, worker)| worker.shown.lead.is_some())
        .collect();
    if all_projects {
        return workers.into_iter().map(|(_, worker)| worker).collect();
    }
    in_scope(workers, agents, chiefs, shown)
}

fn in_scope<'a>(
    workers: Vec<(Place, &'a RemoteAgent)>,
    agents: &[AgentRow],
    chiefs: &HashMap<String, String>,
    shown: &[(Place, String)],
) -> Vec<&'a RemoteAgent> {
    let mut listed: HashSet<&str> = agents
        .iter()
        .map(|agent| agent.id.as_str())
        .chain(chiefs.keys().map(String::as_str))
        .collect();
    loop {
        let more: Vec<&str> = (workers.iter())
            .filter(|(_, worker)| !listed.contains(worker.shown.agent_id.as_str()))
            .filter(|(place, worker)| {
                let lead = worker.shown.lead.as_deref();
                lead.is_some_and(|lead| listed.contains(lead))
                    || (shown.iter()).any(|(at, project)| {
                        at == place && worker.shown.project.as_ref() == Some(project)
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
    sikemux_base::sort::by_key(&mut projects, rank);
    projects
}

fn home_projects(bench: &Workbench) -> HashMap<(Place, String), String> {
    (bench.folded_all().into_iter())
        .filter_map(|folded| Some((folded.own?.id, folded.copies)))
        .flat_map(|(own, copies)| {
            (copies.into_iter())
                .filter(|copy| copy.place != Place::This)
                .map(move |copy| ((copy.place, copy.project), own.clone()))
        })
        .collect()
}

fn home_project<'a>(
    bench: &'a Workbench,
    homes: &HashMap<(Place, String), String>,
    place: &Place,
    project: &str,
) -> Option<&'a ProjectInfo> {
    let home = homes.get(&(place.clone(), project.to_owned()))?;
    (bench.this_view()?.workspace.projects.iter()).find(|project| project.id == *home)
}

fn home_of<'a>(homes: &'a HashMap<(Place, String), String>, agent: &'a AgentRow) -> &'a str {
    (homes.get(&(agent.place.clone(), agent.project.clone()))).map_or(&agent.project, |home| home)
}

/// The id of `project`'s chief, on whichever host it lives.
pub(crate) fn chief_id(project: &ProjectInfo) -> Option<&str> {
    let home = (project.chief_home.as_ref()).map(|home| home.agent_id.as_str());
    home.or(project.chief.as_deref())
}

fn chief_of<'a>(project: &ProjectInfo, agents: &'a [AgentRow]) -> Option<&'a AgentRow> {
    chief_id(project).and_then(|id| agents.iter().find(|agent| agent.id == id))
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
        let other = "/Users/nodelike/proj/acme/shop-web";
        let (temple, nexus) = (worker("temple", sikemux), worker("nexus", sikemux));
        let workers = || vec![(Place::This, &temple), (Place::This, &nexus)];
        let rail = |project: &str| {
            in_scope(
                workers(),
                &[],
                &HashMap::new(),
                &[(Place::This, project.to_owned())],
            )
            .into_iter()
            .map(|worker| worker.shown.agent_id.clone())
            .collect::<Vec<_>>()
        };
        assert!(rail(other).is_empty());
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
            urgency: match group {
                AgentGroup::Blocked => 0,
                AgentGroup::Working => 1,
                AgentGroup::Done => 2,
                AgentGroup::Idle => 3,
            },
            activity: active_at.max(started_at),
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
            let (_, mut listed) = by_reach(listed);
            sort_children(&mut listed);
            tree::tree(&listed, 1, &HashSet::new())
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

    fn shown_agent(
        id: &str,
        name: &str,
        project: &str,
        lead: Option<&str>,
        chief: bool,
        started_at: u64,
    ) -> sikemux_view::inbox::AgentShown {
        serde_json::from_value(serde_json::json!({
            "agentId": id,
            "chief": chief,
            "name": name,
            "cli": "claude",
            "title": if chief { "Chief of staff" } else { name },
            "titled": true,
            "status": "working",
            "group": "working",
            "label": "Working",
            "unread": false,
            "subagents": 0,
            "tasks": 0,
            "busy": true,
            "failed": false,
            "background": false,
            "activeAt": started_at,
            "startedAt": started_at,
            "project": project,
            "lead": lead,
        }))
        .expect("shown agent")
    }

    fn remote_worker(
        id: &str,
        name: &str,
        host: &str,
        project: &str,
        lead: &str,
        started_at: u64,
    ) -> RemoteAgent {
        serde_json::from_value(serde_json::json!({
            "agentId": id,
            "name": name,
            "cli": "claude",
            "title": name,
            "titled": true,
            "status": "working",
            "group": "working",
            "label": "Working",
            "unread": false,
            "subagents": 0,
            "tasks": 0,
            "busy": true,
            "failed": false,
            "background": false,
            "activeAt": started_at,
            "startedAt": started_at,
            "project": project,
            "lead": lead,
            "host": host,
            "hostId": host,
            "reachable": true,
        }))
        .expect("remote worker")
    }

    fn space_chief_view() -> sikemux_view::device::DeviceView {
        let mut view = crate::tabs::tests::view_with_project();
        view.workspace.projects.clear();
        view.workspace.spaces.push(
            serde_json::from_value(serde_json::json!({
                "id": "nodelike",
                "name": "NODELIKE",
                "icon": "briefcase",
                "chief": "agent-space-chief",
            }))
            .expect("space"),
        );
        view.workspace.projects.push(
            serde_json::from_value(serde_json::json!({
                "id": "space-home:nodelike",
                "name": "NODELIKE",
                "path": "/tmp/.sikemux/spaces/nodelike",
                "space": "nodelike",
                "spaceHome": true,
                "identity": "ws:space:nodelike",
                "chief": "agent-space-chief",
                "agents": 2,
                "copies": [{
                    "host": "temple",
                    "hostName": "temple",
                    "project": "space-home:nodelike",
                    "name": "NODELIKE",
                    "path": "/home/me/.sikemux/spaces/nodelike",
                    "away": false,
                }],
            }))
            .expect("space home project"),
        );
        view.workspace.projects.push(
            serde_json::from_value(serde_json::json!({
                "id": "proj-sikemux",
                "name": "sikemux",
                "path": "/tmp/sikemux",
                "space": "nodelike",
                "identity": "github.com/nodelike/sikemux",
                "chief": "agent-proj-chief",
                "agents": 3,
            }))
            .expect("real project"),
        );
        view.layout.active_project = Some("space-home:nodelike".into());
        view
    }

    #[gpui::test]
    fn space_chief_teammates_appear_in_current_and_all_projects_tab_rail(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui_kit::AppContext as _;
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install(cx);
            crate::motion::keep_time_by(cx.background_executor().clone());
        });
        let (link, updates, _asked) = crate::tabs::tests::link();
        let mut made = None;
        let (_, window) = cx.add_window_view(|window, cx| {
            let bench = cx.new(|cx| Workbench::new(link, window, cx));
            made = Some(bench.clone());
            gpui_kit::base::Root::new(bench, window, cx)
        });
        let bench = made.expect("workbench made");

        let mut view = space_chief_view();
        view.inbox.agents = vec![
            shown_agent(
                "agent-space-chief",
                "Chief",
                "space-home:nodelike",
                None,
                true,
                100,
            ),
            shown_agent(
                "agent-wren",
                "Wren",
                "space-home:nodelike",
                Some("agent-space-chief"),
                false,
                200,
            ),
            shown_agent(
                "agent-baki",
                "Baki",
                "proj-sikemux",
                Some("agent-space-chief"),
                false,
                300,
            ),
            shown_agent(
                "agent-sub",
                "Sub",
                "proj-sikemux",
                Some("agent-baki"),
                false,
                350,
            ),
            shown_agent("agent-proj-chief", "Chief", "proj-sikemux", None, true, 150),
            shown_agent(
                "agent-rui",
                "Rui",
                "proj-sikemux",
                Some("agent-proj-chief"),
                false,
                250,
            ),
        ];
        view.inbox.remote_agents = vec![
            remote_worker(
                "agent-kalluto",
                "Kalluto",
                "temple",
                "space-home:nodelike",
                "agent-space-chief",
                400,
            ),
            remote_worker(
                "agent-gabi",
                "Gabi",
                "temple",
                "proj-sikemux",
                "agent-space-chief",
                450,
            ),
        ];
        updates
            .send(crate::core::Update::View(Place::This, Box::new(view)))
            .expect("view sent");
        crate::tabs::tests::settle(window);

        bench.read_with(window, |bench, _| {
            // Projects rail invariant: folded() must still exclude space_home.
            let rail_keys: Vec<String> = bench.folded().iter().map(|f| f.key()).collect();
            assert_eq!(rail_keys, vec!["proj-sikemux"]);

            // Current-project tab rail with Space @Chief active.
            assert_eq!(
                bench.project().map(|p| p.id.as_str()),
                Some("space-home:nodelike")
            );
            let derived = derive_agents(bench, &[], tree_key(bench));
            assert!(!derived.multi_project);
            assert_eq!(derived.trees.len(), 1);
            let FeedTree::Chief(section) = &derived.trees[0] else {
                panic!("expected chief section for Space @Chief");
            };
            assert_eq!(section.project.id, "space-home:nodelike");
            assert_eq!(
                section.chief.as_ref().map(|c| c.id.as_str()),
                Some("agent-space-chief")
            );
            let team_ids: Vec<&str> = section.team.iter().map(|p| p.row.id.as_str()).collect();
            assert_eq!(
                team_ids,
                vec![
                    "agent-gabi",
                    "agent-kalluto",
                    "agent-baki",
                    "agent-sub",
                    "agent-wren",
                ]
            );
            let sub = section
                .team
                .iter()
                .find(|p| p.row.id == "agent-sub")
                .expect("sub-worker present");
            assert_eq!(sub.hang.depth, 2);
            assert_eq!(
                derived.chief_led.get("agent-baki").map(String::as_str),
                Some("space-home:nodelike")
            );
            assert_eq!(
                crate::rail::chief_of(bench, &Place::This, &section.project)
                    .0
                    .as_ref(),
                "NODELIKE"
            );

            // nameable_by includes Space @Chief and its space_home teammates.
            let nameable = bench.nameable_by("agent-space-chief");
            assert!(nameable
                .iter()
                .any(|(proj, row)| proj == "NODELIKE" && row.id == "agent-wren"));
            assert!(nameable
                .iter()
                .any(|(proj, row)| proj == "NODELIKE" && row.id == "agent-kalluto"));
        });

        // All-projects tab rail: Space @Chief and its teammates appear alongside proj-sikemux,
        // without proj-sikemux stealing or duplicating cross-project teammates.
        bench.update(window, |bench, _| {
            bench.rails.all_projects = true;
        });
        bench.read_with(window, |bench, _| {
            let derived = derive_agents(bench, &[], tree_key(bench));
            assert!(derived.multi_project);
            let mut by_project: HashMap<&str, Vec<&str>> = HashMap::new();
            for tree in &derived.trees {
                let FeedTree::Chief(section) = tree else {
                    panic!("expected only chief sections in all-projects view");
                };
                by_project.insert(
                    section.project.id.as_str(),
                    section.team.iter().map(|p| p.row.id.as_str()).collect(),
                );
            }
            assert_eq!(
                by_project.get("space-home:nodelike").map(Vec::as_slice),
                Some(
                    &[
                        "agent-gabi",
                        "agent-kalluto",
                        "agent-baki",
                        "agent-sub",
                        "agent-wren",
                    ][..]
                )
            );
            assert_eq!(
                by_project.get("proj-sikemux").map(Vec::as_slice),
                Some(&["agent-rui"][..])
            );
        });

        // Target real project tab rail: proj-sikemux shows its own chief team (@Rui) and keeps
        // cross-project teammates (@Baki -> @Sub) visible with Space @Chief as lead_apart.
        bench.update(window, |bench, _| {
            bench.rails.all_projects = false;
            bench.local_front.active_project = Some("proj-sikemux".into());
        });
        bench.read_with(window, |bench, _| {
            let derived = derive_agents(bench, &[], tree_key(bench));
            let chief_team = derived.trees.iter().find_map(|tree| match tree {
                FeedTree::Chief(section) if section.project.id == "proj-sikemux" => Some(
                    section
                        .team
                        .iter()
                        .map(|p| p.row.id.as_str())
                        .collect::<Vec<_>>(),
                ),
                _ => None,
            });
            assert_eq!(chief_team, Some(vec!["agent-rui"]));
            let own = derived
                .trees
                .iter()
                .find_map(|tree| match tree {
                    FeedTree::Own(placed) => Some(placed),
                    _ => None,
                })
                .expect("cross-project teammate shown in target project rail");
            assert_eq!(
                own.iter().map(|p| p.row.id.as_str()).collect::<Vec<_>>(),
                vec!["agent-baki", "agent-sub"]
            );
            assert_eq!(own[0].hang.lead_apart.as_deref(), Some("agent-space-chief"));
        });
    }

    #[gpui::test]
    fn space_chief_with_only_remote_workers_shows_them_in_tab_rail(cx: &mut gpui::TestAppContext) {
        use gpui_kit::AppContext as _;
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install(cx);
            crate::motion::keep_time_by(cx.background_executor().clone());
        });
        let (link, updates, _asked) = crate::tabs::tests::link();
        let mut made = None;
        let (_, window) = cx.add_window_view(|window, cx| {
            let bench = cx.new(|cx| Workbench::new(link, window, cx));
            made = Some(bench.clone());
            gpui_kit::base::Root::new(bench, window, cx)
        });
        let bench = made.expect("workbench made");

        let mut view = space_chief_view();
        view.inbox.agents = vec![shown_agent(
            "agent-space-chief",
            "Chief",
            "space-home:nodelike",
            None,
            true,
            100,
        )];
        view.inbox.remote_agents = vec![remote_worker(
            "agent-kalluto",
            "Kalluto",
            "temple",
            "space-home:nodelike",
            "agent-space-chief",
            400,
        )];
        updates
            .send(crate::core::Update::View(Place::This, Box::new(view)))
            .expect("view sent");
        crate::tabs::tests::settle(window);

        bench.read_with(window, |bench, _| {
            let derived = derive_agents(bench, &[], tree_key(bench));
            assert_eq!(derived.trees.len(), 1);
            let FeedTree::Chief(section) = &derived.trees[0] else {
                panic!("expected chief section for Space @Chief");
            };
            let team_ids: Vec<&str> = section.team.iter().map(|p| p.row.id.as_str()).collect();
            assert_eq!(team_ids, vec!["agent-kalluto"]);
        });
    }
}
