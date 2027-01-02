//! An agent as the rails and tabs show it, and which agents each place lists.

use std::collections::HashSet;

use gpui_kit::{AnyElement, App};
use sikemux_calls::call;
use sikemux_calls::workspace::PinnedParams;
use sikemux_view::device::{DeviceView, RecentInfo};
use sikemux_view::inbox::{AgentShown, RemoteAgent};
use sikemux_view::layout::{PaneKind, Tab as LayoutTab};
use sikemux_view::turn::TurnPhase;
use sikemux_view::workspace::{AgentFace, PinnedChat, ProjectInfo};
use sikemux_wire::protocol::{AgentGroup, AgentStatus};

use crate::copies::Folded;
use crate::hosts::Place;
use crate::tabs::chats;
use crate::workbench::Workbench;

#[derive(Clone, PartialEq)]
pub struct AgentRow {
    pub id: String,
    pub provider: String,
    pub title: String,
    pub name: Option<String>,
    /// Whether the chat has a title of its own, drawn with the name beside it; an untitled one
    /// shows its `@name` as the title.
    pub titled: bool,
    pub status: AgentStatus,
    pub subagents: u32,
    pub tasks: u32,
    pub project: String,
    /// The face it wears, else none and its agent's mark is drawn.
    pub face: Option<AgentFace>,
    pub group: AgentGroup,
    /// Mid-turn or waiting on an answer, so stopping it now loses work.
    pub busy: bool,
    /// It still has subagents or shells running.
    pub background: bool,
    /// When it last worked, in Unix milliseconds; 0 when the core does not know.
    pub active_at: u64,
    /// When it started, which orders the rows, in Unix milliseconds.
    pub started_at: Option<u64>,
    /// When the soonest trigger set on it sends it a prompt, in Unix milliseconds.
    pub next_trigger: Option<u64>,
    /// How many triggers it set on its own chat, which pause when it closes.
    pub triggers: u32,
    /// Where a heavy command it started stands in the host's line, while it waits.
    pub line: Option<sikemux_view::inbox::InLine>,
    /// When it was last named with `@` or messaged by another agent, in Unix milliseconds.
    pub called_at: Option<u64>,
    /// The agent it hangs under, by id: the one that spawned it, or the nearest above that.
    pub lead: Option<String>,
    /// The host it runs on.
    pub place: Place,
    /// That host answers now. One that does not leaves the row as it last said.
    pub reachable: bool,
    /// Elevated or severe host pressure summary with heaviest agent culprit.
    pub pressure_hint: Option<String>,
    /// It is out of the main list until then, in Unix milliseconds.
    pub snoozed_until: Option<u64>,
    /// When it was settled out of the main list.
    pub settled_at: Option<u64>,
    /// How its turn stands, as the core said; none before its first turn.
    pub turn: Option<sikemux_view::turn::TurnState>,
    /// It is its project's chief, @Chief.
    pub chief: bool,
    /// The person's labels for it, lower case.
    pub tags: Vec<String>,
    pub urgency: u8,
    pub activity: u64,
}

impl AgentRow {
    /// [`Self::mark`], held still whatever the agent is doing.
    pub fn still_mark(&self, size: f32, cx: &App) -> AnyElement {
        if self.chief {
            return crate::ui::chief_mark(size);
        }
        crate::ui::still_mark(&self.provider, self.face.as_ref(), self.group, size, cx)
    }

    /// Its face, or its agent's mark while it wears none, `size` across; the chief wears
    /// Sikemux's own mark.
    pub fn mark(&self, size: f32, cx: &App) -> AnyElement {
        if self.chief {
            return crate::ui::chief_mark(size);
        }
        crate::ui::agent_mark(
            &self.id,
            &self.provider,
            self.face.as_ref(),
            self.group,
            size,
            cx,
        )
    }
}

impl Workbench {
    /// Where calls about `row`'s agent go, as [`asked_place`] picks.
    pub fn asked_at(&self, row: &AgentRow) -> Place {
        let views = std::iter::once((Place::This, &self.feeds.this))
            .chain((self.feeds.hosts()).map(|(host, feed)| (Place::Account(host.clone()), feed)))
            .filter_map(|(place, feed)| Some((place, feed.view.as_deref()?)));
        let lists = |view: &DeviceView| {
            (view.inbox.remote_agents.iter()).any(|worker| worker.shown.agent_id == row.id)
        };
        asked_place(
            &row.place,
            self.view_at(&row.place).is_some(),
            views.map(|(place, view)| (place, lists(view))),
        )
    }

    /// The worker on a linked host this host's core lists under `id`, as its row.
    pub fn worker_row(&self, id: &str) -> Option<AgentRow> {
        let workers = &self.this_view()?.inbox.remote_agents;
        worker(workers.iter().find(|worker| worker.shown.agent_id == id)?)
    }

    /// The agent in front: of the chats in the tab in front, the one last used.
    pub fn agent(&self) -> Option<AgentRow> {
        let project = self.project()?;
        self.agent_in(&project.id, self.chat_in(self.tab()?)?)
    }

    /// Every agent whose chat the tab in front shows.
    pub fn agents_on_stage(&self) -> Vec<AgentRow> {
        if self.stage_elsewhere.is_some() {
            return Vec::new();
        }
        let (Some(project), Some(tab)) = (self.project(), self.tab()) else {
            return Vec::new();
        };
        chats(tab)
            .filter_map(|id| self.agent_in(&project.id, id))
            .collect()
    }

    /// The agent of the chat or desk `tab` has in focus, else of its first chat.
    pub(crate) fn chat_in<'a>(&self, tab: &'a LayoutTab) -> Option<&'a String> {
        (self.panes.focused.as_deref())
            .and_then(|focused| crate::panes::find_view(&tab.pane, focused))
            .filter(|view| matches!(view.kind, PaneKind::Agent | PaneKind::Desk))
            .and_then(|view| chats(tab).find(|agent| *agent == view.target))
            .or_else(|| chats(tab).next())
    }

    /// The agent `id` of the project `project` on the host in front.
    pub fn agent_in(&self, project: &str, id: &str) -> Option<AgentRow> {
        self.agent_at(&self.place(), project, id)
    }

    fn remote_worker_row(&self, remote: &RemoteAgent) -> Option<AgentRow> {
        let own = self
            .remote
            .as_ref()
            .is_some_and(|local| local.core_id == remote.host_id);
        let mut row = worker(remote)?;
        if own {
            row.place = Place::This;
            row.reachable = true;
        } else if self.feeds.host(&remote.host_id).is_some() {
            row.reachable = self.feeds.reaches(&row.place);
        }
        Some(row)
    }

    pub fn agent_at(&self, place: &Place, project: &str, id: &str) -> Option<AgentRow> {
        let feed = self.feeds.at(place)?;
        let view = feed.view.as_deref()?;
        if let Some(mut row) = rows_of(view)
            .find(|row| row.agent_id == id && row.project.as_deref() == Some(project))
            .and_then(|row| agent_row(row, place))
        {
            row.reachable = self.feeds.reaches(place);
            return Some(row);
        }
        view.inbox
            .remote_agents
            .iter()
            .find(|remote| {
                remote.shown.agent_id == id && remote.shown.project.as_deref() == Some(project)
            })
            .and_then(|remote| self.remote_worker_row(remote))
    }

    /// The agent `id` as the rail shows it, on the host in front or any other this window holds.
    pub fn agent_by_id(&self, id: &str) -> Option<AgentRow> {
        let places = || {
            std::iter::once(self.place())
                .chain(std::iter::once(Place::This))
                .chain((self.feeds.hosts()).map(|(host, _)| Place::Account(host.clone())))
        };
        places()
            .find_map(|place| {
                let feed = self.feeds.at(&place)?;
                let mut row = rows_of(feed.view.as_deref()?)
                    .find(|row| row.agent_id == id)
                    .and_then(|row| agent_row(row, &place))?;
                row.reachable = self.feeds.reaches(&place);
                Some(row)
            })
            .or_else(|| {
                places().find_map(|place| {
                    let view = self.view_at(&place)?;
                    let remote = view
                        .inbox
                        .remote_agents
                        .iter()
                        .find(|remote| remote.shown.agent_id == id)?;
                    self.remote_worker_row(remote)
                })
            })
    }

    /// The core-assigned handle of agent `id` without `@` (e.g. `"Chief"` or `"Wren"`), across
    /// every view this window holds. Never returns the raw `agent_id`.
    pub fn agent_handle(&self, id: &str) -> Option<String> {
        let mut places = std::iter::once(self.place())
            .chain(std::iter::once(Place::This))
            .chain((self.feeds.hosts()).map(|(host, _)| Place::Account(host.clone())));
        places.find_map(|place| agent_handle_in_view(self.view_at(&place)?, id))
    }

    /// Agent `id`'s mark as the rail draws it, else the mark of its CLI `cli`.
    pub fn agent_mark(&self, id: &str, cli: &str, size: f32, cx: &App) -> AnyElement {
        match self.agent_by_id(id) {
            Some(row) => row.mark(size, cx),
            None => crate::ui::mark(cli, size, cx),
        }
    }

    /// The project's agents on the host in front, in the order the core lists them.
    pub fn agents_of(&self, project: &str) -> Vec<AgentRow> {
        self.agents_at(&self.place(), project)
    }

    /// The agents of the project `project` of the host at `place`, as its core orders them.
    pub fn agents_at(&self, place: &Place, project: &str) -> Vec<AgentRow> {
        let Some(feed) = self.feeds.at(place) else {
            return Vec::new();
        };
        let Some(view) = feed.view.as_deref() else {
            return Vec::new();
        };
        let reachable = self.feeds.reaches(place);
        rows_of(view)
            .filter(|row| row.project.as_deref() == Some(project))
            .filter_map(|row| {
                let mut row = agent_row(row, place)?;
                row.reachable = reachable;
                Some(row)
            })
            .collect()
    }

    /// The agents of every copy of `folded`, as one list.
    pub fn agents_of_folded(&self, folded: &Folded) -> Vec<AgentRow> {
        merged(
            (folded.copies.iter())
                .map(|copy| self.agents_at(&copy.place, &copy.project))
                .collect(),
        )
    }

    /// Every agent the rail lists on any host this window holds, with its project's name, those
    /// of `agent`'s own project first: who `agent` can name with an @.
    pub fn nameable_by(&self, agent: &str) -> Vec<(String, AgentRow)> {
        let own = self.agent_by_id(agent).map(|row| (row.place, row.project));
        let holds_own = |folded: &Folded| {
            (folded.copies.iter()).any(|copy| {
                own.as_ref() == Some(&(copy.place.clone(), copy.project.clone()))
                    || self.view_at(&copy.place).is_some_and(|view| {
                        view.inbox.remote_agents.iter().any(|remote| {
                            remote.shown.agent_id == agent
                                && remote.shown.project.as_deref() == Some(copy.project.as_str())
                        })
                    })
            })
        };
        let mut folded = self.folded_all();
        sikemux_base::sort::by_key(&mut folded, |folded| !holds_own(folded));
        let mut seen = HashSet::new();
        let mut rows = Vec::new();
        for folded in folded {
            let label = match folded.own.as_ref() {
                Some(own) if own.space_home => {
                    crate::rail::chief_of(self, &Place::This, own).0.to_string()
                }
                _ => folded.name.clone(),
            };
            for row in self.agents_of_folded(&folded) {
                if seen.insert(row.id.clone()) {
                    rows.push((label.clone(), row));
                }
            }
            for copy in &folded.copies {
                let Some(view) = self.view_at(&copy.place) else {
                    continue;
                };
                for row in remote_workers_in_project(view, &copy.project, |remote| {
                    self.remote_worker_row(remote)
                }) {
                    if seen.insert(row.id.clone()) {
                        rows.push((label.clone(), row));
                    }
                }
            }
        }
        rows
    }

    pub(crate) fn all_project_agents(&self) -> Vec<AgentRow> {
        let mut seen = HashSet::new();
        let mut rows = Vec::new();
        for folded in self.folded_all() {
            for row in self.agents_of_folded(&folded) {
                if seen.insert(row.id.clone()) {
                    rows.push(row);
                }
            }
        }
        let place = self.place();
        for project in self.projects() {
            for row in self.agents_at(&place, &project.id) {
                if seen.insert(row.id.clone()) {
                    rows.push(row);
                }
            }
        }
        rows
    }

    /// The agents `lead` spawned with something going on: the ones that need the person, then
    /// those at work, those waiting and the rest, the newest first in each.
    pub fn teammates_of(&self, lead: &str) -> Vec<AgentRow> {
        let mut seen = HashSet::new();
        let mut rows: Vec<AgentRow> = Vec::new();
        for (place, view) in self.views() {
            let reachable = self.feeds.reaches(&place);
            for shown in rows_of(view).filter(|shown| shown.lead.as_deref() == Some(lead)) {
                if let Some(mut row) = agent_row(shown, &place) {
                    row.reachable = reachable;
                    if seen.insert(row.id.clone()) {
                        rows.push(row);
                    }
                }
            }
        }
        let remote = (self.views())
            .flat_map(|(_, view)| &view.inbox.remote_agents)
            .filter(|remote| remote.shown.lead.as_deref() == Some(lead))
            .filter_map(|remote| self.remote_worker_row(remote));
        for row in remote {
            if seen.insert(row.id.clone()) {
                rows.push(row);
            }
        }
        rows.retain(AgentRow::going_on);
        sikemux_base::sort::by(&mut rows, |a, b| {
            let waits = |row: &AgentRow| {
                (row.turn.as_ref()).is_some_and(|turn| turn.state == TurnPhase::Waiting)
            };
            let newest = |row: &AgentRow| std::cmp::Reverse(row.started_at.unwrap_or(0));
            let place = |row: &AgentRow| (row.urgency, waits(row), newest(row));
            (place(a), a.id.as_str()).cmp(&(place(b), b.id.as_str()))
        });
        rows
    }

    /// The rows the agent rail lists: this project's, or every project's.
    pub fn listed_agents(&self) -> Vec<AgentRow> {
        let rows: Vec<AgentRow> = if self.rails.all_projects {
            self.all_project_agents()
        } else {
            let mut rows = match self.folded_all_in_front() {
                Some(folded) => self.agents_of_folded(&folded),
                None => self
                    .project()
                    .map(|project| self.agents_at(&self.place(), &project.id))
                    .unwrap_or_default(),
            };
            if let Some(project) = self.project().filter(|project| project.space_home) {
                let chief = super::chief_id(project);
                let roots: Vec<&str> = chief.into_iter().collect();
                collect_led_descendants(&mut rows, &roots, self.all_project_agents());
            }
            rows
        };
        let mut rows: Vec<(usize, AgentRow)> = (rows.into_iter())
            .filter_map(|row| Some((self.filter_place(Some(&row.id), None, &row.title)?, row)))
            .collect();
        sikemux_base::sort::by_key(&mut rows, |(place, _)| *place);
        let mut rows: Vec<AgentRow> = rows.into_iter().map(|(_, row)| row).collect();
        if let Some(tag) = &self.rails.tag {
            rows.retain(|row| row.tags.contains(tag));
        }
        rows
    }

    /// The project's saved chats no agent holds, which the agent list already shows.
    pub fn recent_of(&self, project: &str) -> Vec<&RecentInfo> {
        self.chats_of(project)
            .into_iter()
            .filter(|recent| recent.agent_id.is_none())
            .collect()
    }

    /// How many saved chats Recent has for the project in all, loaded or not; none while
    /// the filter narrows them.
    pub fn recent_total(&self, project: &ProjectInfo) -> Option<usize> {
        if !self.filter_text().is_empty() {
            return None;
        }
        let provider = self.launcher().map(|launcher| launcher.provider.as_str());
        let saved: usize = (project.saved_chats.iter())
            .filter(|(kind, _)| self.rails.all_harnesses || provider == Some(kind.as_str()))
            .map(|(_, count)| count)
            .sum();
        let pinned_apart = match self.rails.all_projects {
            true => 0,
            false => (self.pinned_of(&project.id).iter())
                .filter(|pin| pin.agent_id.is_none())
                .count(),
        };
        Some(saved.saturating_sub(pinned_apart))
    }

    /// The project's pinned chats, held by an agent or not, in the order the person keeps them.
    pub fn pinned_of(&self, project: &str) -> Vec<&RecentInfo> {
        let order = self.pin_order();
        let mut pins: Vec<&RecentInfo> = self
            .chats_of(project)
            .into_iter()
            .filter(|recent| recent.pinned)
            .collect();
        sikemux_base::sort::by_key(&mut pins, |pin| order.iter().position(|id| *id == pin.id));
        pins
    }

    /// Every pinned chat, as the core lists it, in the order the person keeps them.
    fn pin_order(&self) -> Vec<String> {
        self.shown().map_or_else(Vec::new, |view| {
            (view.workspace.pinned.iter())
                .map(|pin| format!("{}:{}", pin.provider, pin.session_id))
                .collect()
        })
    }

    /// Moves the pinned chat `chat` to `index` among the project's pinned chats, keeping the
    /// other projects' where they are.
    pub fn move_pin(&self, chat: &str, index: usize) {
        let Some(view) = self.shown() else { return };
        let Some(project) = self.project().map(|project| project.id.clone()) else {
            return;
        };
        let mut shown: Vec<String> = self
            .pinned_of(&project)
            .iter()
            .map(|pin| pin.id.clone())
            .collect();
        let Some(from) = shown.iter().position(|id| id == chat) else {
            return;
        };
        let moved = shown.remove(from);
        shown.insert(index.min(shown.len()), moved);
        let mut pins = view.workspace.pinned.clone();
        let id = |pin: &PinnedChat| format!("{}:{}", pin.provider, pin.session_id);
        let slots: Vec<usize> = (pins.iter().enumerate())
            .filter(|(_, pin)| shown.contains(&id(pin)))
            .map(|(at, _)| at)
            .collect();
        let kept = pins.clone();
        for (slot, chat) in slots.iter().zip(&shown) {
            if let (Some(pin), Some(place)) = (
                kept.iter().find(|pin| id(pin) == *chat),
                pins.get_mut(*slot),
            ) {
                *place = pin.clone();
            }
        }
        if pins != view.workspace.pinned {
            self.target()
                .call_typed::<call::SetPinnedChats>(PinnedParams { chats: pins });
        }
    }

    /// The saved chat the agent holds, once the core lists it.
    pub fn chat_of(&self, agent: &str) -> Option<&RecentInfo> {
        self.shown()?
            .recent
            .iter()
            .find(|recent| recent.agent_id.as_deref() == Some(agent))
    }

    pub(crate) fn chats_of(&self, project: &str) -> Vec<&RecentInfo> {
        let provider = self.launcher().map(|launcher| launcher.provider.as_str());
        let mut chats: Vec<(usize, &RecentInfo)> = (self.saved_chats(project).into_iter())
            .filter(|recent| self.rails.all_harnesses || provider == Some(recent.provider.as_str()))
            .filter_map(|recent| {
                let agent = recent.agent_id.as_deref();
                let place = self.filter_place(agent, Some(&recent.id), &recent.title)?;
                Some((place, recent))
            })
            .collect();
        sikemux_base::sort::by_key(&mut chats, |(place, _)| *place);
        chats.into_iter().map(|(_, chat)| chat).collect()
    }
}

/// Every agent the view lists, running or kept.
pub(crate) fn rows_of(view: &DeviceView) -> impl Iterator<Item = &AgentShown> {
    view.inbox.agents.iter().chain(&view.inbox.kept)
}

/// Appends agents from `pool` whose lead chain reaches an agent in `seed` or `extra_roots`.
pub(crate) fn collect_led_descendants(
    seed: &mut Vec<AgentRow>,
    extra_roots: &[&str],
    pool: Vec<AgentRow>,
) {
    let mut seen: HashSet<String> = seed
        .iter()
        .map(|row| row.id.clone())
        .chain(extra_roots.iter().map(|id| (*id).to_owned()))
        .collect();
    loop {
        let mut added = false;
        for row in &pool {
            if !seen.contains(&row.id)
                && row.lead.as_deref().is_some_and(|lead| seen.contains(lead))
            {
                seen.insert(row.id.clone());
                seed.push(row.clone());
                added = true;
            }
        }
        if !added {
            break;
        }
    }
}

fn clean_handle(raw: &str, id: &str) -> Option<String> {
    let trimmed = raw.trim().trim_start_matches('@').trim();
    (!trimmed.is_empty() && trimmed != id).then(|| trimmed.to_owned())
}

fn shown_handle(row: &AgentShown) -> Option<String> {
    if row.chief {
        return Some(CHIEF.trim_start_matches('@').to_owned());
    }
    row.name
        .as_deref()
        .and_then(|name| clean_handle(name, &row.agent_id))
}

pub(crate) fn agent_handle_in_view(view: &DeviceView, id: &str) -> Option<String> {
    if id.is_empty() {
        return None;
    }
    if let Some(handle) = rows_of(view)
        .find(|row| row.agent_id == id)
        .and_then(shown_handle)
    {
        return Some(handle);
    }
    if let Some(handle) = view
        .inbox
        .remote_agents
        .iter()
        .find(|worker| worker.shown.agent_id == id)
        .and_then(|worker| shown_handle(&worker.shown))
    {
        return Some(handle);
    }
    if let Some(handle) = view
        .workspace
        .agents
        .iter()
        .find(|agent| agent.id == id)
        .and_then(|agent| agent.name.as_deref())
        .and_then(|name| clean_handle(name, id))
    {
        return Some(handle);
    }
    if let Some(handle) = view
        .chats
        .iter()
        .find(|chat| chat.agent_id == id)
        .and_then(|chat| chat.name.as_deref())
        .and_then(|name| clean_handle(name, id))
    {
        return Some(handle);
    }
    if let Some(handle) = view
        .sessions
        .iter()
        .find(|session| session.agent_id.as_deref() == Some(id))
        .and_then(|session| session.agent_name.as_deref())
        .and_then(|name| clean_handle(name, id))
    {
        return Some(handle);
    }
    for call in &view.calls {
        for asker in std::iter::once(&call.asker)
            .chain(call.about.iter())
            .chain(call.joined.iter())
        {
            if asker.agent_id == id {
                if asker.chief {
                    return Some(CHIEF.trim_start_matches('@').to_owned());
                }
                if let Some(handle) = clean_handle(&asker.name, id) {
                    return Some(handle);
                }
            }
        }
    }
    None
}

/// Each host's ranked rows as one list: a lead keeps its workers after it, and the lists are
/// taken by whose next team stands highest in urgency and recency.
fn merged(lists: Vec<Vec<AgentRow>>) -> Vec<AgentRow> {
    let mut teams: Vec<std::collections::VecDeque<Vec<AgentRow>>> = (lists.into_iter())
        .map(|list| {
            let mut teams: std::collections::VecDeque<Vec<AgentRow>> = Default::default();
            for row in list {
                let lead = row.lead.as_deref();
                match teams.back_mut() {
                    Some(team) if team.iter().any(|mate| Some(mate.id.as_str()) == lead) => {
                        team.push(row)
                    }
                    _ => teams.push_back(vec![row]),
                }
            }
            teams
        })
        .collect();
    let mut rows = Vec::new();
    loop {
        let next = (teams.iter().enumerate())
            .filter_map(|(at, list)| {
                let team = list.front()?;
                let urgency = team.iter().map(|row| row.urgency).min().unwrap_or(3);
                let activity = team.iter().map(|row| row.activity).max().unwrap_or(0);
                Some((at, urgency, activity))
            })
            .min_by_key(|&(at, urgency, activity)| (std::cmp::Reverse(activity), urgency, at))
            .map(|(at, _, _)| at);
        let Some(at) = next else {
            return rows;
        };
        rows.extend(
            teams
                .get_mut(at)
                .and_then(|team| team.pop_front())
                .unwrap_or_default(),
        );
    }
}

/// `row` as the rails and tabs show it, or none for one outside every project, such as an agent
/// the core only noticed running in a terminal.
fn agent_row(row: &AgentShown, place: &Place) -> Option<AgentRow> {
    Some(AgentRow {
        id: row.agent_id.clone(),
        provider: row.cli.clone(),
        title: match &row.name {
            _ if row.chief => CHIEF.to_owned(),
            Some(name) if !row.titled => format!("@{name}"),
            _ => row.title.clone(),
        },
        name: row.name.clone(),
        titled: row.titled && !row.chief,
        status: row.status,
        subagents: row.subagents,
        tasks: row.tasks,
        project: row.project.clone()?,
        face: row.face.clone(),
        group: row.group,
        busy: row.busy,
        background: row.background,
        active_at: row.active_at.unwrap_or(0),
        started_at: row.started_at,
        next_trigger: row.next_trigger,
        triggers: row.triggers,
        line: row.line.clone(),
        called_at: row.called_at,
        lead: row.lead.clone(),
        place: place.clone(),
        reachable: true,
        pressure_hint: None,
        snoozed_until: row.snoozed_until,
        settled_at: row.settled_at,
        turn: row.turn.clone(),
        chief: row.chief,
        tags: row.tags.clone(),
        urgency: row.urgency_rank(),
        activity: row.activity_at(),
    })
}

/// A worker on a linked host as its lead's host lists it, for when the feed of the host it runs
/// on does not list it here.
/// Which core a row's calls go to: the first that lists its agent as a worker of its own
/// agents, as that core keeps the row and passes calls on; else the host the agent runs on
/// while this window `holds` its view; else this host's core. `cores` says, for each core
/// this window holds a view of, whether it lists the agent as a worker.
pub fn asked_place(
    runs_on: &Place,
    holds: bool,
    cores: impl IntoIterator<Item = (Place, bool)>,
) -> Place {
    match cores.into_iter().find(|(_, lists)| *lists) {
        Some((place, _)) => place,
        None if holds => runs_on.clone(),
        None => Place::This,
    }
}

pub fn worker(worker: &RemoteAgent) -> Option<AgentRow> {
    let mut row = agent_row(&worker.shown, &Place::Account(worker.host_id.clone()))?;
    row.reachable = worker.reachable;
    row.pressure_hint = worker.pressure_hint.clone();
    Some(row)
}

fn remote_workers_in_project(
    view: &DeviceView,
    project: &str,
    to_row: impl FnMut(&RemoteAgent) -> Option<AgentRow>,
) -> Vec<AgentRow> {
    view.inbox
        .remote_agents
        .iter()
        .filter(|remote| remote.shown.project.as_deref() == Some(project))
        .filter_map(to_row)
        .collect()
}

impl AgentRow {
    /// Whether its turn has something the person may still act on or wait for: not one they have
    /// seen done, stopped on purpose or put away.
    fn going_on(&self) -> bool {
        let Some(turn) = &self.turn else {
            return false;
        };
        let over = match turn.state {
            TurnPhase::Done => turn.seen,
            TurnPhase::Stopped => {
                (turn.stopped.as_ref()).is_some_and(|stopped| stopped.by.is_some())
            }
            TurnPhase::Unknown => true,
            _ => false,
        };
        self.reachable && !over && self.snoozed_until.is_none() && self.settled_at.is_none()
    }

    /// The name drawn beside the title, which an untitled row already shows as its title.
    pub fn handle(&self) -> Option<&str> {
        self.name.as_deref().filter(|_| self.titled)
    }

    /// The quiet words after its title: the chief's role, else its `@name` when titled.
    pub fn beside(&self) -> Option<String> {
        match self.chief {
            true => Some(chief_role()),
            false => self.handle().map(|name| format!("@{name}")),
        }
    }
}

/// What every list titles a project's chief.
pub const CHIEF: &str = "@Chief";

/// The chief's role, drawn after its title.
pub fn chief_role() -> String {
    t!("Chief of staff").into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worker_row_seen_through_its_hosts_view_asks_the_core_that_lists_it() {
        let nexus = Place::Account("nexus".into());
        let cores = [(Place::This, true), (nexus.clone(), false)];
        assert_eq!(asked_place(&nexus, true, cores), Place::This);
    }

    #[test]
    fn a_worker_another_host_lists_is_asked_through_that_host() {
        let (nexus, temple) = (
            Place::Account("nexus".into()),
            Place::Account("temple".into()),
        );
        let cores = [
            (Place::This, false),
            (nexus.clone(), true),
            (temple.clone(), false),
        ];
        assert_eq!(asked_place(&temple, true, cores), nexus);
    }

    #[test]
    fn an_agent_no_core_lists_as_a_worker_is_asked_where_it_runs() {
        let nexus = Place::Account("nexus".into());
        let cores = [(Place::This, false), (nexus.clone(), false)];
        assert_eq!(asked_place(&nexus, true, cores), nexus);
        assert_eq!(
            asked_place(&nexus, false, [(Place::This, false)]),
            Place::This
        );
    }

    fn empty_view() -> DeviceView {
        DeviceView {
            workspace: Default::default(),
            sessions: Vec::new(),
            chats: Vec::new(),
            attentions: Vec::new(),
            recent: Vec::new(),
            inbox: Default::default(),
            calls: Vec::new(),
            now: Vec::new(),
            pins: Vec::new(),
            layout: Default::default(),
            account: None,
            face_style: Default::default(),
            load: None,
            alerts: Vec::new(),
            updates: None,
            chief_targets: Vec::new(),
            host_kind: Default::default(),
            attention: None,
            swarm_safety: None,
            shed: None,
            voice_call: None,
            org_creation: Default::default(),
        }
    }

    fn shown_agent(id: &str, name: Option<&str>, chief: bool) -> AgentShown {
        AgentShown {
            agent_id: id.into(),
            chief,
            name: name.map(str::to_owned),
            cli: "claude".into(),
            title: "Task".into(),
            titled: true,
            session: None,
            status: AgentStatus::Idle,
            group: AgentGroup::Idle,
            label: "Ready".into(),
            turn: None,
            unread: false,
            subagents: 0,
            tasks: 0,
            busy: false,
            failed: false,
            background: false,
            active_at: None,
            started_at: None,
            next_trigger: None,
            triggers: 0,
            line: None,
            called_at: None,
            face: None,
            lead: None,
            project: None,
            project_name: None,
            reconnecting: None,
            snoozed_until: None,
            settled_at: None,
            tags: Vec::new(),
            proof: None,
        }
    }

    #[test]
    fn agent_handle_resolves_open_kept_chief_and_call_agents_without_leaking_ids() {
        let mut view = empty_view();
        let child_id = "agent-cc728afc74c64ff38f379fc8fac5bb48";
        let chief_id = "agent-chief-1";
        let kept_id = "agent-kept-2";
        let closed_call_id = "agent-closed-3";
        let leaked_call_id = "agent-leaked-4";

        view.inbox.agents = vec![
            shown_agent(child_id, Some("Gabi"), false),
            shown_agent(chief_id, None, true),
        ];
        view.inbox.kept = vec![shown_agent(kept_id, Some("Wren"), false)];
        view.calls = vec![
            sikemux_view::calls::PersonCall {
                id: "call-1".into(),
                project: "proj".into(),
                title: None,
                asker: sikemux_view::calls::CallAsker {
                    agent_id: closed_call_id.into(),
                    name: "Halfdan".into(),
                    cli: "claude".into(),
                    chief: false,
                },
                joined: Vec::new(),
                about: None,
                from_person: None,
                from_note: None,
                forwarded: None,
                returned_by: None,
                page: None,
                more_pages: Vec::new(),
                shown_in: Vec::new(),
                link: None,
                tab: None,
                front: None,
                question: "Sign in".into(),
                headline: "Sign in".into(),
                context: None,
                assumption: None,
                options: Vec::new(),
                pick: None,
                against: None,
                evidence: Vec::new(),
                opened: Vec::new(),
                action: None,
                brief: None,
                place: None,
                can_hand_back: false,
                multi: false,
                raised_at: 0,
                state: sikemux_view::calls::CallState::Open,
                snoozed_until: None,
                answer: None,
                outcome: None,
                proof: None,
                lane: Default::default(),
                deck_release_at: None,
                outbound_hold: false,
                work: None,
                task_id: None,
                work_id: None,
                org_project_request: None,
                approval_preview: None,
                updating: None,
                replied_version: None,
                updated_at: None,
            },
            sikemux_view::calls::PersonCall {
                id: "call-2".into(),
                project: "proj".into(),
                title: None,
                asker: sikemux_view::calls::CallAsker {
                    agent_id: leaked_call_id.into(),
                    name: leaked_call_id.into(),
                    cli: "claude".into(),
                    chief: false,
                },
                joined: Vec::new(),
                about: None,
                from_person: None,
                from_note: None,
                forwarded: None,
                returned_by: None,
                page: None,
                more_pages: Vec::new(),
                shown_in: Vec::new(),
                link: None,
                tab: None,
                front: None,
                question: "Sign in".into(),
                headline: "Sign in".into(),
                context: None,
                assumption: None,
                options: Vec::new(),
                pick: None,
                against: None,
                evidence: Vec::new(),
                opened: Vec::new(),
                action: None,
                brief: None,
                place: None,
                can_hand_back: false,
                multi: false,
                raised_at: 0,
                state: sikemux_view::calls::CallState::Open,
                snoozed_until: None,
                answer: None,
                outcome: None,
                proof: None,
                lane: Default::default(),
                deck_release_at: None,
                outbound_hold: false,
                work: None,
                task_id: None,
                work_id: None,
                org_project_request: None,
                approval_preview: None,
                updating: None,
                replied_version: None,
                updated_at: None,
            },
        ];

        assert_eq!(
            agent_handle_in_view(&view, child_id).as_deref(),
            Some("Gabi")
        );
        assert_eq!(
            agent_handle_in_view(&view, chief_id).as_deref(),
            Some("Chief")
        );
        assert_eq!(
            agent_handle_in_view(&view, kept_id).as_deref(),
            Some("Wren")
        );
        assert_eq!(
            agent_handle_in_view(&view, closed_call_id).as_deref(),
            Some("Halfdan")
        );
        assert_eq!(agent_handle_in_view(&view, leaked_call_id), None);
        assert_eq!(
            agent_handle_in_view(&view, "agent-unknown-999999999999"),
            None
        );
    }

    #[test]
    fn remote_workers_in_project_exposes_remote_worker_handles_for_chips() {
        let mut view = empty_view();
        let mut kalluto = shown_agent("agent-kalluto-1", Some("Kalluto"), false);
        kalluto.project = Some("throne-sikemux".into());
        let mut other = shown_agent("agent-other-2", Some("Other"), false);
        other.project = Some("throne-other".into());
        view.inbox.remote_agents = vec![
            RemoteAgent {
                host: "temple".into(),
                host_id: "host-temple".into(),
                reachable: true,
                last_heard: None,
                pressure_hint: None,
                shown: kalluto,
            },
            RemoteAgent {
                host: "temple".into(),
                host_id: "host-temple".into(),
                reachable: true,
                last_heard: None,
                pressure_hint: None,
                shown: other,
            },
        ];

        let rows = remote_workers_in_project(&view, "throne-sikemux", worker);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "agent-kalluto-1");
        assert_eq!(rows[0].name.as_deref(), Some("Kalluto"));
        assert_eq!(rows[0].place, Place::Account("host-temple".into()));
    }

    #[test]
    fn remote_worker_row_preserves_session_title_and_buddy_face() {
        let mut view = empty_view();
        let face = AgentFace {
            pack: "glow".into(),
            shape: "mochi".into(),
            color: 2,
            view_box: "0 0 24 24".into(),
        };
        let mut lillie = shown_agent("agent-lillie-1", Some("Lillie"), false);
        lillie.cli = "claude".into();
        lillie.title = "Markdown Artifact Selection Hug And Add To Chat Tooltip".into();
        lillie.titled = true;
        lillie.project = Some("throne-sikemux".into());
        lillie.face = Some(face.clone());
        view.inbox.remote_agents = vec![RemoteAgent {
            host: "temple".into(),
            host_id: "host-temple".into(),
            reachable: true,
            last_heard: None,
            pressure_hint: None,
            shown: lillie,
        }];

        let rows = remote_workers_in_project(&view, "throne-sikemux", worker);
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].title,
            "Markdown Artifact Selection Hug And Add To Chat Tooltip"
        );
        assert!(rows[0].titled);
        assert_eq!(rows[0].handle(), Some("Lillie"));
        assert_eq!(rows[0].face, Some(face));
    }
}
