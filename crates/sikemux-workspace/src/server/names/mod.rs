//! What each agent is called: a word the core gives it from a built-in list
//! when it starts. No two open agents of a project share one. A chat is one
//! agent for life: closed, it keeps its id and name in its closed record, and
//! opened again it comes back as that agent. A closed chat's name goes to a
//! new agent only once the list has no word left, the longest-closed first,
//! and never one the person chose. Kept in `agent-names.json` in the data
//! folder, so names outlive a window reload, a restart and an update.

pub mod merging;
mod words;

use crate::server::changed::ChangedCore;
use crate::server::changed::What;
use crate::server::workspace_state::WorkspaceCore;
use crate::server::workspace_state::WorkspaceParts;
pub use merging::NamesBefore;
pub use sikemux_calls::names::{AgentName, ClosedAgent, ClosedAgentsParams, RenameAgentParams};
pub use sikemux_calls::names::{NameTheme, NameThemeParams};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

use super::connection::blocking;
use super::kept::Kept;
use super::{Core, CoreResult};
use sikemux_view::workspace::AgentBuddy;
use words::{ANIME, NATURE};

/// What every project's chief is called, which no other agent may be.
pub const CHIEF: &str = "Chief";

const FILE: &str = "agent-names.json";
/// Raised with each change to how the book is kept that its saved copy needs carried over.
const VERSION: u32 = 1;

pub fn new_agent_id() -> String {
    format!("agent-{}", uuid::Uuid::new_v4().simple())
}
/// How long a name given to an agent that has not yet been seen open is kept,
/// so one still starting keeps it.
const STARTING_MS: u64 = 10 * 60 * 1000;
const MAX_NAME_CHARS: usize = 24;
const MAX_ROLE_CHARS: usize = 200;
/// How many closed agents' sessions are kept, newest first.
const MAX_CLOSED_SESSIONS: usize = 4096;
const MAX_TITLE_CHARS: usize = 200;
const MAX_BUDDY_BYTES: usize = 512;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    agent_id: String,
    name: String,
    project: String,
    /// The agent that started this one.
    parent: Option<String>,
    /// Its turns end without its final answer going to the agent that
    /// started it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    quiet: bool,
    provider: Option<String>,
    /// The provider's own session.
    session_id: Option<String>,
    /// When it was named, in Unix milliseconds.
    at: u64,
    /// It has been open since it was named, so closing lets its name go.
    #[serde(default)]
    seen: bool,
    /// The person named it, so it keeps its name after it closes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    chosen: bool,
    /// The character the app last drew for it, which it wears again when
    /// opened again.
    #[serde(skip_serializing_if = "Option::is_none")]
    buddy: Option<AgentBuddy>,
    /// What it was last working on, as the app titled it.
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    /// The person's account it runs on, by profile id.
    #[serde(skip_serializing_if = "Option::is_none")]
    profile: Option<String>,
    /// It runs in its CLI in a terminal rather than as a chat.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    terminal: bool,
    /// The standing role it was hired for, in a line. A hired chat keeps its session for weeks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    role: Option<String>,
    /// The task title its lead started it with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    task: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    for_person: bool,
}

impl Entry {
    fn view(&self) -> AgentName {
        AgentName {
            agent_id: self.agent_id.clone(),
            name: self.name.clone(),
            project: self.project.clone(),
            parent: self.parent.clone(),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Book {
    #[serde(default)]
    version: u32,
    agents: Vec<Entry>,
    /// The lead of each closed agent that an agent still named was started
    /// under, so the chain of leads stays whole after a lead in it closes.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    closed_leads: HashMap<String, String>,
    /// Each recently closed agent, newest first, so its commits still lead
    /// back to a session that can be resumed and its chat comes back as it.
    #[serde(default, skip_serializing_if = "VecDeque::is_empty")]
    closed_sessions: VecDeque<ClosedSession>,
    /// Identity and lead lineage for closed agents without a local session
    /// (such as remote or early-closed workers) and siblings synced from a
    /// remote lead host, newest first.
    #[serde(default, skip_serializing_if = "VecDeque::is_empty")]
    closed_lineage: VecDeque<ClosedLineage>,
    /// The list new agents' names are taken from.
    #[serde(default)]
    theme: NameTheme,
    #[serde(skip)]
    finishing: HashSet<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClosedLineage {
    agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lead: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    active_elsewhere: bool,
}

/// Recorded agent identity and lead relationship, kept across close and
/// propagated to remote worker hosts so git commit attribution stays whole.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineageEntry {
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub active_elsewhere: bool,
}

pub trait NameThemeExt: Sized {
    fn words(self) -> &'static [&'static str];
}

impl NameThemeExt for NameTheme {
    fn words(self) -> &'static [&'static str] {
        match self {
            Self::Nature => NATURE,
            Self::Anime => ANIME,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClosedSession {
    agent_id: String,
    #[serde(flatten)]
    ran: RanSession,
    /// None once a new agent took it because the list ran out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lead: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    quiet: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    chosen: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    buddy: Option<AgentBuddy>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    for_person: bool,
}

/// The provider session an agent ran, and the project it ran in.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RanSession {
    pub provider: String,
    pub session_id: String,
    pub project: String,
    /// The person's account it ran on, by profile id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// It ran in its CLI in a terminal rather than as a chat.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub terminal: bool,
    /// What it was last working on, as the app titled it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// A closed agent that came back as itself.
pub struct Returned {
    /// The character it wore.
    pub buddy: Option<AgentBuddy>,
    /// It kept its name, which no open agent of the project had taken.
    pub same_name: bool,
}

/// An agent another agent starts.
#[derive(Clone)]
pub struct Worker<'a> {
    pub agent_id: &'a str,
    pub lead: &'a str,
    /// The project it opens in, when not its lead's.
    pub project: Option<String>,
    pub provider: &'a str,
    /// The saved session it reopens.
    pub session: Option<&'a str>,
    /// Its final answer goes to its lead each time its turn ends.
    pub reports: bool,
    /// The task title its lead starts it with.
    pub task: Option<&'a str>,
}

/// An agent that wants a name.
pub struct Starting<'a> {
    pub agent_id: &'a str,
    pub project: String,
    pub provider: Option<&'a str>,
    /// The provider session it takes up again, if any.
    pub resume_id: Option<&'a str>,
}

/// An agent named on a linked host: a lead there whose worker runs here, or a
/// worker here that its lead's host named.
pub struct Adopted<'a> {
    pub agent_id: &'a str,
    pub name: &'a str,
    pub project: String,
    pub parent: Option<&'a str>,
    pub provider: &'a str,
    pub reports: bool,
    pub task: Option<&'a str>,
}

pub struct Names {
    book: Mutex<Book>,
    file: Kept,
    /// Agents running on linked hosts, which keep their names while they do.
    pinned: Mutex<HashSet<String>>,
}

impl Names {
    pub fn new(data_dir: Option<&Path>) -> Self {
        let file = Kept::new(data_dir, FILE);
        let mut book: Book = file.load();
        let upgraded = book.version < VERSION;
        if book.version < 1 {
            book.theme = NameTheme::Anime;
        }
        book.version = VERSION;
        if upgraded {
            file.save(&book);
        }
        Self {
            book: Mutex::new(book),
            file,
            pinned: Mutex::new(HashSet::new()),
        }
    }

    /// The agents open here with those running on linked hosts.
    pub fn open_with(&self, mut open: HashSet<String>) -> HashSet<String> {
        open.extend(self.pinned.locked().iter().cloned());
        open
    }

    /// The agent's name, or its id for one with none.
    pub fn name_or_id(&self, agent_id: &str) -> String {
        self.name(agent_id).unwrap_or_else(|| agent_id.to_owned())
    }

    pub fn is_pinned(&self, agent_id: &str) -> bool {
        self.pinned.locked().contains(agent_id)
    }

    /// The agents on linked hosts this host knows, whose names it keeps.
    pub fn pin(&self, agent_ids: HashSet<String>) {
        *self.pinned.locked() = agent_ids;
    }

    /// Takes in an agent named on a linked host, under that name unless an
    /// open agent of its project here has it. `open` holds the agents
    /// open here.
    pub fn adopt(&self, adopted: Adopted<'_>, open: HashSet<String>) -> AgentName {
        let mut book = self.book.locked();
        let open = self.open_with(open);
        book.release(&open);
        book.remove_with(false, |entry| entry.agent_id == adopted.agent_id);
        book.closed_lineage
            .retain(|entry| entry.agent_id != adopted.agent_id);
        let taken = book.agents.iter().any(|entry| {
            entry.project == adopted.project
                && open.contains(&entry.agent_id)
                && same(&entry.name, adopted.name)
        });
        let name = match valid_name(adopted.name) {
            Ok(name) if !taken && !same(&name, CHIEF) => name,
            _ => book.fresh(&adopted.project, adopted.agent_id, &open),
        };
        book.remove(|entry| {
            entry.project == adopted.project
                && !open.contains(&entry.agent_id)
                && same(&entry.name, &name)
        });
        let entry = Entry {
            agent_id: adopted.agent_id.to_owned(),
            name,
            project: adopted.project,
            parent: adopted.parent.map(str::to_owned),
            quiet: !adopted.reports,
            provider: Some(adopted.provider.to_owned()),
            session_id: None,
            at: epoch_ms(),
            seen: false,
            chosen: false,
            buddy: None,
            title: None,
            profile: None,
            terminal: false,
            role: None,
            task: adopted.task.map(str::to_owned),
            for_person: false,
        };
        let named = entry.view();
        book.agents.push(entry);
        self.save(&book);
        named
    }

    /// Names a project's chief, @Chief, as the person would have.
    pub fn name_chief(&self, agent_id: &str, project: &str) {
        let mut book = self.book.locked();
        book.closed_lineage
            .retain(|closed| closed.agent_id != agent_id);
        if let Some(entry) = book.entry_mut(agent_id) {
            entry.name = CHIEF.to_owned();
            entry.chosen = true;
        } else {
            book.agents.push(Entry {
                agent_id: agent_id.to_owned(),
                name: CHIEF.to_owned(),
                project: project.to_owned(),
                parent: None,
                quiet: false,
                provider: None,
                session_id: None,
                at: epoch_ms(),
                seen: false,
                chosen: true,
                buddy: None,
                title: None,
                profile: None,
                terminal: false,
                role: None,
                task: None,
                for_person: false,
            });
        }
        self.save(&book);
    }

    /// Calls an agent what the host it runs on calls it.
    pub fn set_name(&self, agent_id: &str, name: &str) {
        let mut book = self.book.locked();
        if let Some(entry) = book.entry_mut(agent_id).filter(|entry| entry.name != name) {
            entry.name = name.to_owned();
            self.save(&book);
        }
    }

    pub fn fill(&self, agents: &mut [sikemux_view::workspace::WorkspaceAgent]) {
        let book = self.book.locked();
        let names: HashMap<&str, &str> = book
            .agents
            .iter()
            .map(|entry| (entry.agent_id.as_str(), entry.name.as_str()))
            .collect();
        for agent in agents {
            agent.name = names.get(agent.id.as_str()).map(|name| (*name).to_owned());
        }
    }

    /// The agent's name, also once it has closed, until a new agent takes it.
    pub fn name(&self, agent_id: &str) -> Option<String> {
        let book = self.book.locked();
        match book.agents.iter().find(|entry| entry.agent_id == agent_id) {
            Some(entry) => Some(entry.name.clone()),
            None => (book.closed_sessions.iter())
                .find(|closed| closed.agent_id == agent_id)
                .and_then(|closed| closed.name.clone())
                .or_else(|| {
                    (book.closed_lineage.iter())
                        .find(|closed| closed.agent_id == agent_id)
                        .and_then(|closed| closed.name.clone())
                }),
        }
    }

    /// Whether this host knows `agent_id` (open, closed with session, or closed/synced lineage).
    pub fn knows_agent(&self, agent_id: &str) -> bool {
        self.book.locked().knows(agent_id)
    }

    /// Whether `agent_id` was reported by a lead host as currently active on another host.
    pub fn is_active_elsewhere(&self, agent_id: &str) -> bool {
        let book = self.book.locked();
        book.closed_lineage
            .iter()
            .find(|entry| entry.agent_id == agent_id)
            .is_some_and(|entry| entry.active_elsewhere)
    }

    /// Whether `agent_id` is already recorded locally outside `lead_id`'s remote lineage scope
    /// (including `lead_id` itself, any active entry, closed session, closed lead, or closed
    /// lineage entry not already descending from `lead_id`).
    pub fn is_owned_outside_lead(&self, agent_id: &str, lead_id: &str) -> bool {
        if agent_id == lead_id {
            return true;
        }
        let book = self.book.locked();
        if book.agents.iter().any(|entry| entry.agent_id == agent_id)
            || book
                .closed_sessions
                .iter()
                .any(|closed| closed.agent_id == agent_id)
            || book.closed_leads.contains_key(agent_id)
        {
            return true;
        }
        book.closed_lineage
            .iter()
            .any(|closed| closed.agent_id == agent_id)
            && !book.leads_any(lead_id, agent_id)
    }

    /// Records remote-lead-synced lineage entries scoped strictly to descendants of `scope_lead`.
    /// Refuses to overwrite active `agents`, `closed_sessions`, `closed_leads`, or `closed_lineage`
    /// entries owned outside `scope_lead`, and refuses to reparent existing `closed_lineage` entries.
    pub fn record_lineages(&self, scope_lead: &str, entries: Vec<LineageEntry>) {
        if scope_lead.is_empty() || entries.is_empty() {
            return;
        }
        let mut book = self.book.locked();
        let mut changed = false;
        for item in entries {
            if item.agent_id.is_empty()
                || item.agent_id == scope_lead
                || item.lead.is_none()
                || item.lead.as_deref() == Some(item.agent_id.as_str())
            {
                continue;
            }
            if book
                .agents
                .iter()
                .any(|entry| entry.agent_id == item.agent_id)
                || book
                    .closed_sessions
                    .iter()
                    .any(|closed| closed.agent_id == item.agent_id)
                || book.closed_leads.contains_key(&item.agent_id)
            {
                continue;
            }
            if let Some(pos) = book
                .closed_lineage
                .iter()
                .position(|entry| entry.agent_id == item.agent_id)
            {
                let same_owner = book.leads_any(scope_lead, &item.agent_id)
                    && book
                        .closed_lineage
                        .get(pos)
                        .is_some_and(|existing| existing.lead == item.lead);
                if !same_owner {
                    continue;
                }
                let existing = book.closed_lineage.remove(pos);
                let merged = ClosedLineage {
                    agent_id: item.agent_id,
                    name: item
                        .name
                        .or_else(|| existing.as_ref().and_then(|e| e.name.clone())),
                    lead: existing.as_ref().and_then(|e| e.lead.clone()).or(item.lead),
                    project: item
                        .project
                        .or_else(|| existing.as_ref().and_then(|e| e.project.clone())),
                    active_elsewhere: item.active_elsewhere,
                };
                book.closed_lineage.push_front(merged);
                changed = true;
                continue;
            }
            book.closed_lineage.push_front(ClosedLineage {
                agent_id: item.agent_id,
                name: item.name,
                lead: item.lead,
                project: item.project,
                active_elsewhere: item.active_elsewhere,
            });
            changed = true;
        }
        if changed {
            book.closed_lineage.truncate(MAX_CLOSED_SESSIONS);
            self.save(&book);
        }
    }

    /// Marks a remote worker closed/disconnected on this host: drops any stale
    /// pinned active entry (unless locally open) and records its lineage as inactive.
    pub fn close_foreign(&self, item: LineageEntry, open: &HashSet<String>) {
        if item.agent_id.is_empty() || item.lead.as_deref() == Some(item.agent_id.as_str()) {
            return;
        }
        let mut book = self.book.locked();
        let removed = if open.contains(&item.agent_id) {
            None
        } else {
            book.agents
                .iter()
                .position(|entry| entry.agent_id == item.agent_id)
                .map(|pos| book.agents.remove(pos))
        };
        let existing = book
            .closed_lineage
            .iter()
            .position(|entry| entry.agent_id == item.agent_id)
            .and_then(|pos| book.closed_lineage.remove(pos));
        let merged = ClosedLineage {
            agent_id: item.agent_id,
            name: item
                .name
                .or_else(|| removed.as_ref().map(|e| e.name.clone()))
                .or_else(|| existing.as_ref().and_then(|e| e.name.clone())),
            lead: item
                .lead
                .or_else(|| removed.as_ref().and_then(|e| e.parent.clone()))
                .or_else(|| existing.as_ref().and_then(|e| e.lead.clone())),
            project: item
                .project
                .or_else(|| removed.as_ref().map(|e| e.project.clone()))
                .or_else(|| existing.as_ref().and_then(|e| e.project.clone())),
            active_elsewhere: false,
        };
        book.closed_lineage.push_front(merged);
        book.closed_lineage.truncate(MAX_CLOSED_SESSIONS);
        self.save(&book);
    }

    /// Lineage entries for `lead` and everyone in `lead`'s team (open, closed
    /// with session, or closed lineage), capped at `limit`. `active` lists
    /// agents currently open locally or running on a connected remote host.
    pub fn lineage_for_lead(
        &self,
        lead: &str,
        active: &HashSet<String>,
        limit: usize,
    ) -> Vec<LineageEntry> {
        if limit == 0 {
            return Vec::new();
        }
        let book = self.book.locked();
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut push = |entry: LineageEntry| {
            if out.len() < limit && seen.insert(entry.agent_id.clone()) {
                out.push(entry);
            }
        };

        // Include lead and its own ancestor chain first so remote workers know their lead chain.
        let mut cursor = Some(lead);
        let mut chain_seen = HashSet::new();
        while let Some(id) = cursor {
            if !chain_seen.insert(id) {
                break;
            }
            if let Some(entry) = book.agents.iter().find(|e| e.agent_id == id) {
                push(LineageEntry {
                    agent_id: entry.agent_id.clone(),
                    name: Some(entry.name.clone()),
                    lead: entry.parent.clone(),
                    project: Some(entry.project.clone()),
                    active_elsewhere: active.contains(id),
                });
                cursor = entry.parent.as_deref();
            } else if let Some(closed) = book.closed_sessions.iter().find(|c| c.agent_id == id) {
                push(LineageEntry {
                    agent_id: closed.agent_id.clone(),
                    name: closed.name.clone(),
                    lead: closed.lead.clone(),
                    project: Some(closed.ran.project.clone()),
                    active_elsewhere: active.contains(id),
                });
                cursor = closed.lead.as_deref();
            } else if let Some(closed) = book.closed_lineage.iter().find(|c| c.agent_id == id) {
                push(LineageEntry {
                    agent_id: closed.agent_id.clone(),
                    name: closed.name.clone(),
                    lead: closed.lead.clone(),
                    project: closed.project.clone(),
                    active_elsewhere: active.contains(id) || closed.active_elsewhere,
                });
                cursor = closed.lead.as_deref();
            } else if let Some(parent) = book.closed_leads.get(id) {
                push(LineageEntry {
                    agent_id: id.to_owned(),
                    name: None,
                    lead: Some(parent.clone()),
                    project: None,
                    active_elsewhere: active.contains(id),
                });
                cursor = Some(parent.as_str());
            } else {
                break;
            }
        }

        for entry in &book.agents {
            if entry.agent_id != lead && book.leads_any(lead, &entry.agent_id) {
                push(LineageEntry {
                    agent_id: entry.agent_id.clone(),
                    name: Some(entry.name.clone()),
                    lead: entry.parent.clone(),
                    project: Some(entry.project.clone()),
                    active_elsewhere: active.contains(&entry.agent_id),
                });
            }
        }
        for closed in &book.closed_sessions {
            if closed.agent_id != lead && book.leads_any(lead, &closed.agent_id) {
                push(LineageEntry {
                    agent_id: closed.agent_id.clone(),
                    name: closed.name.clone(),
                    lead: closed.lead.clone(),
                    project: Some(closed.ran.project.clone()),
                    active_elsewhere: active.contains(&closed.agent_id),
                });
            }
        }
        for closed in &book.closed_lineage {
            if closed.agent_id != lead && book.leads_any(lead, &closed.agent_id) {
                push(LineageEntry {
                    agent_id: closed.agent_id.clone(),
                    name: closed.name.clone(),
                    lead: closed.lead.clone(),
                    project: closed.project.clone(),
                    active_elsewhere: active.contains(&closed.agent_id) || closed.active_elsewhere,
                });
            }
        }
        for (id, parent) in &book.closed_leads {
            if id != lead && book.leads_any(lead, id) {
                push(LineageEntry {
                    agent_id: id.clone(),
                    name: None,
                    lead: Some(parent.clone()),
                    project: None,
                    active_elsewhere: active.contains(id),
                });
            }
        }
        out
    }

    /// The id, canonical name and CLI of the agent named `name` (open or closed), preferring open
    /// agents of `near`'s project, then any open agent, then closed sessions of `near`'s project.
    pub fn named_in_project(
        &self,
        name: &str,
        near: &str,
    ) -> Option<(String, String, Option<String>)> {
        let book = self.book.locked();
        let project = (book.agents.iter())
            .find(|entry| entry.agent_id == near)
            .map(|entry| entry.project.as_str())
            .or_else(|| {
                (book.closed_sessions.iter())
                    .find(|closed| closed.agent_id == near)
                    .map(|closed| closed.ran.project.as_str())
            });
        if let Some(entry) = (book.agents.iter())
            .filter(|entry| entry.name == name)
            .max_by_key(|entry| Some(entry.project.as_str()) == project)
        {
            return Some((
                entry.agent_id.clone(),
                entry.name.clone(),
                entry.provider.clone(),
            ));
        }
        let project = project?;
        (book.closed_sessions.iter())
            .find(|closed| closed.ran.project == project && closed.name.as_deref() == Some(name))
            .map(|closed| {
                (
                    closed.agent_id.clone(),
                    name.to_owned(),
                    Some(closed.ran.provider.clone()),
                )
            })
    }

    /// The id and name of the agent `named` names by its id or its name, checking open agents
    /// first and then recently closed sessions, preferring `near`'s project.
    pub fn called(&self, named: &str, near: &str) -> Option<(String, String)> {
        let book = self.book.locked();
        let project = (book.agents.iter())
            .find(|entry| entry.agent_id == near)
            .map(|entry| entry.project.as_str())
            .or_else(|| {
                (book.closed_sessions.iter())
                    .find(|closed| closed.agent_id == near)
                    .map(|closed| closed.ran.project.as_str())
            });
        let by_id = book
            .agents
            .iter()
            .find(|entry| entry.agent_id == named || entry.session_id.as_deref() == Some(named));
        let by_name = || {
            (book.agents.iter())
                .filter(|entry| entry.name.eq_ignore_ascii_case(named))
                .max_by_key(|entry| Some(entry.project.as_str()) == project)
        };
        if let Some(entry) = by_id.or_else(by_name) {
            return Some((entry.agent_id.clone(), entry.name.clone()));
        }
        let closed_by_id = book.closed_sessions.iter().find(|closed| {
            closed.name.is_some() && (closed.agent_id == named || closed.ran.session_id == named)
        });
        let closed_by_name = || {
            let matches = |closed: &&ClosedSession| {
                closed
                    .name
                    .as_deref()
                    .is_some_and(|called| called.eq_ignore_ascii_case(named))
            };
            project
                .and_then(|project| {
                    book.closed_sessions
                        .iter()
                        .find(|closed| closed.ran.project == project && matches(closed))
                })
                .or_else(|| book.closed_sessions.iter().find(matches))
        };
        closed_by_id
            .or_else(closed_by_name)
            .and_then(|closed| Some((closed.agent_id.clone(), closed.name.clone()?)))
    }

    pub fn rename_project(
        &self,
        old_root: &Path,
        new_root: &Path,
        old_worktrees: &Path,
        new_worktrees: &Path,
    ) -> bool {
        let rebase = |text: &str| {
            sikemux_process::files::rebase_project_path(
                Path::new(text),
                old_root,
                new_root,
                old_worktrees,
                new_worktrees,
            )
            .map(|rebased| rebased.to_string_lossy().into_owned())
        };
        let mut book = self.book.locked();
        let mut changed = false;
        for entry in &mut book.agents {
            if let Some(next) = rebase(&entry.project) {
                entry.project = next;
                changed = true;
            }
        }
        for closed in &mut book.closed_sessions {
            if let Some(next) = rebase(&closed.ran.project) {
                closed.ran.project = next;
                changed = true;
            }
        }
        for closed in &mut book.closed_lineage {
            if let Some(project) = closed.project.as_deref() {
                if let Some(next) = rebase(project) {
                    closed.project = Some(next);
                    changed = true;
                }
            }
        }
        if changed {
            self.file.save(&*book);
        }
        changed
    }

    /// The id and name of the worker `lead` most lately started for the task titled `task`.
    pub fn hired(&self, lead: &str, task: &str) -> Option<(String, String)> {
        let book = self.book.locked();
        if let Some(entry) = (book.agents.iter())
            .filter(|entry| entry.parent.as_deref() == Some(lead))
            .filter(|entry| entry.task.as_deref() == Some(task))
            .max_by_key(|entry| entry.at)
        {
            return Some((entry.agent_id.clone(), entry.name.clone()));
        }
        (book.closed_sessions.iter())
            .find(|closed| {
                closed.lead.as_deref() == Some(lead)
                    && closed.ran.title.as_deref() == Some(task)
                    && closed.name.is_some()
            })
            .and_then(|closed| Some((closed.agent_id.clone(), closed.name.clone()?)))
    }

    pub fn get(&self, agent_id: &str) -> Option<AgentName> {
        self.book
            .locked()
            .agents
            .iter()
            .find(|entry| entry.agent_id == agent_id)
            .map(Entry::view)
    }

    /// The last known title or lead-assigned task title of an open agent.
    pub fn task(&self, agent_id: &str) -> Option<String> {
        self.book
            .locked()
            .agents
            .iter()
            .find(|entry| entry.agent_id == agent_id)
            .and_then(|entry| entry.title.clone().or_else(|| entry.task.clone()))
    }

    /// The names of the agents in `agent_ids`, each with the agent that
    /// started it.
    pub fn of(&self, agent_ids: &HashSet<String>) -> Vec<AgentName> {
        self.book
            .locked()
            .agents
            .iter()
            .filter(|entry| agent_ids.contains(&entry.agent_id))
            .map(Entry::view)
            .collect()
    }

    /// The agent's name, given now when it has none, and whether that changed
    /// anything. `open` holds the agents open here.
    pub fn give(&self, starting: Starting<'_>, open: HashSet<String>) -> (AgentName, bool) {
        let mut book = self.book.locked();
        let open = self.open_with(open);
        let mut changed = book.release(&open);
        let away = self.pinned.locked().clone();
        let (named, given) = book.give(starting, &open, &away);
        changed |= given;
        changed |= book.release(&open);
        if changed {
            self.save(&book);
        }
        (named, changed)
    }

    /// Names a worker for `worker.lead`, in the project it opens in. `open`
    /// holds the agents open here.
    pub fn hire(&self, worker: Worker<'_>, open: HashSet<String>) -> Result<AgentName, String> {
        let mut book = self.book.locked();
        let open = self.open_with(open);
        book.release(&open);
        let lead = book
            .agents
            .iter()
            .find(|entry| entry.agent_id == worker.lead)
            .cloned()
            .ok_or("Sikemux has not named you yet; try again in a moment")?;
        let project = worker.project.unwrap_or_else(|| lead.project.clone());
        let away = self.pinned.locked().clone();
        if book
            .restore(worker.agent_id, &project, &open, &away)
            .is_some()
        {
            let leads_its_lead = book.leads(worker.agent_id, worker.lead);
            let entry = book
                .entry_mut(worker.agent_id)
                .ok_or("Sikemux lost this agent's name; try again in a moment")?;
            if !leads_its_lead {
                entry.parent = Some(worker.lead.to_owned());
                entry.quiet = !worker.reports;
            }
            entry.provider = Some(worker.provider.to_owned());
            if let Some(session) = worker.session {
                entry.session_id = Some(session.to_owned());
            }
            if let Some(task) = worker.task {
                entry.task = Some(task.to_owned());
            }
            let named = entry.view();
            self.save(&book);
            return Ok(named);
        }
        let for_person = worker.session.is_some_and(|session| {
            book.agents.iter().any(|entry| {
                entry.for_person
                    && entry.provider.as_deref() == Some(worker.provider)
                    && entry.session_id.as_deref() == Some(session)
            }) || book.closed_sessions.iter().any(|closed| {
                closed.for_person
                    && closed.ran.provider == worker.provider
                    && closed.ran.session_id == session
            })
        });
        let entry = Entry {
            agent_id: worker.agent_id.to_owned(),
            name: book.fresh(&project, worker.agent_id, &open),
            project,
            parent: Some(worker.lead.to_owned()),
            quiet: !worker.reports,
            provider: Some(worker.provider.to_owned()),
            session_id: worker.session.map(str::to_owned),
            at: epoch_ms(),
            seen: false,
            chosen: false,
            buddy: None,
            title: None,
            profile: None,
            terminal: false,
            role: None,
            task: worker.task.map(str::to_owned),
            for_person,
        };
        let named = entry.view();
        book.closed_lineage
            .retain(|closed| closed.agent_id != entry.agent_id);
        book.agents.push(entry);
        self.save(&book);
        Ok(named)
    }

    /// Forgets a worker that never started, so its name is free again.
    pub fn forget(&self, agent_id: &str) {
        let mut book = self.book.locked();
        book.finishing.remove(agent_id);
        if book.remove_with(false, |entry| entry.agent_id == agent_id) {
            self.save(&book);
        }
    }

    /// The agent that hears how the agent's turns end, if any.
    pub fn reports_to(&self, agent_id: &str) -> Option<String> {
        self.book
            .locked()
            .agents
            .iter()
            .find(|entry| entry.agent_id == agent_id && !entry.quiet)
            .and_then(|entry| entry.parent.clone())
    }

    /// Whether the agent works on something the person asked for.
    pub fn for_person(&self, agent_id: &str) -> bool {
        let book = self.book.locked();
        if book.finishing.contains(agent_id) {
            return true;
        }
        if let Some(entry) = book.agents.iter().find(|entry| entry.agent_id == agent_id) {
            return entry.for_person;
        }
        book.closed_sessions
            .iter()
            .any(|closed| closed.agent_id == agent_id && closed.for_person)
    }

    pub fn mark_for_person(&self, agent_id: &str, for_person: bool) {
        let mut book = self.book.locked();
        book.finishing.remove(agent_id);
        if let Some(entry) = book.entry_mut(agent_id) {
            if entry.for_person != for_person {
                entry.for_person = for_person;
                self.save(&book);
            }
            return;
        }
        if let Some(closed) = book
            .closed_sessions
            .iter_mut()
            .find(|closed| closed.agent_id == agent_id)
        {
            if closed.for_person != for_person {
                closed.for_person = for_person;
                self.save(&book);
            }
        }
    }

    pub fn finish_for_person(&self, agent_id: &str, keep_until_reported: bool) {
        let mut book = self.book.locked();
        let mut was = book.finishing.contains(agent_id);
        if let Some(entry) = book.entry_mut(agent_id) {
            if entry.for_person {
                entry.for_person = false;
                was = true;
                self.save(&book);
            }
        } else if let Some(closed) = book
            .closed_sessions
            .iter_mut()
            .find(|closed| closed.agent_id == agent_id)
        {
            if closed.for_person {
                closed.for_person = false;
                was = true;
                self.save(&book);
            }
        }
        if keep_until_reported && was {
            book.finishing.insert(agent_id.to_owned());
        } else {
            book.finishing.remove(agent_id);
        }
    }

    pub fn clear_finishing_for_person(&self, agent_id: &str) {
        self.book.locked().finishing.remove(agent_id);
    }

    /// The agent at the top of `agent_id`'s chain of leads, the one the person
    /// started, which names its team.
    pub fn team_of(&self, agent_id: &str) -> String {
        let book = self.book.locked();
        let mut current = agent_id;
        for _ in 0..=book.agents.len() + book.closed_leads.len() {
            match book.parent(current) {
                Some(parent) => current = parent,
                None => break,
            }
        }
        current.to_owned()
    }

    /// The agents `lead` started itself, oldest first.
    pub fn workers(&self, lead: &str) -> Vec<String> {
        (self.book.locked().agents.iter())
            .filter(|entry| entry.parent.as_deref() == Some(lead))
            .map(|entry| entry.agent_id.clone())
            .collect()
    }

    /// Names of agents `lead` started itself (open or closed), excluding `@Chief`.
    pub fn worker_names(&self, lead: &str) -> Vec<String> {
        let book = self.book.locked();
        let mut names = Vec::new();
        for entry in &book.agents {
            if entry.parent.as_deref() == Some(lead)
                && entry.name != CHIEF
                && !names.contains(&entry.name)
            {
                names.push(entry.name.clone());
            }
        }
        for closed in &book.closed_sessions {
            if closed.lead.as_deref() == Some(lead) {
                if let Some(name) = &closed.name {
                    if name != CHIEF && !names.contains(name) {
                        names.push(name.clone());
                    }
                }
            }
        }
        names
    }

    /// Whether `lead` started `agent_id`, or started an agent that did.
    pub fn leads(&self, lead: &str, agent_id: &str) -> bool {
        self.book.locked().leads(lead, agent_id)
    }

    /// Direct authoritative lead of `agent_id`, open or closed.
    pub fn direct_lead(&self, agent_id: &str) -> Option<String> {
        self.book.locked().direct_lead(agent_id).map(str::to_owned)
    }

    /// The agent that started `agent_id`, open or closed, the one that started that, and so on up.
    pub fn leads_of(&self, agent_id: &str) -> Vec<String> {
        let book = self.book.locked();
        let mut leads = Vec::new();
        let mut seen = HashSet::from([agent_id]);
        let mut current = agent_id;
        while let Some(parent) = book.direct_lead(current) {
            if !seen.insert(parent) {
                break;
            }
            leads.push(parent.to_owned());
            current = parent;
        }
        leads
    }

    /// `lead` and every named agent it started, or that one of those started.
    pub fn team(&self, lead: &str) -> Vec<String> {
        let book = self.book.locked();
        let mut team = vec![lead.to_owned()];
        team.extend(
            book.agents
                .iter()
                .filter(|entry| entry.agent_id != lead && book.leads(lead, &entry.agent_id))
                .map(|entry| entry.agent_id.clone()),
        );
        team
    }

    /// `lead` and every agent it started (open or closed since), including nested workers.
    pub fn session_team(&self, lead: &str) -> Vec<String> {
        let book = self.book.locked();
        let mut seen = HashSet::new();
        let mut team = Vec::new();
        let mut add = |id: &str| {
            if seen.insert(id.to_owned()) {
                team.push(id.to_owned());
            }
        };
        add(lead);
        for entry in &book.agents {
            if entry.agent_id != lead && book.leads_any(lead, &entry.agent_id) {
                add(&entry.agent_id);
            }
        }
        for id in book.closed_leads.keys() {
            if id != lead && book.leads_any(lead, id) {
                add(id);
            }
        }
        for closed in &book.closed_sessions {
            if closed.agent_id != lead && book.leads_any(lead, &closed.agent_id) {
                add(&closed.agent_id);
            }
        }
        for closed in &book.closed_lineage {
            if closed.agent_id != lead && book.leads_any(lead, &closed.agent_id) {
                add(&closed.agent_id);
            }
        }
        team
    }

    /// Lets go of the names of agents closed since. `open` holds the agents
    /// open here.
    pub fn settle(&self, open: HashSet<String>) {
        let mut book = self.book.locked();
        let open = self.open_with(open);
        if book.release(&open) {
            self.save(&book);
        }
    }

    /// The provider session the agent runs, once it is known.
    pub fn session_of(&self, agent_id: &str) -> Option<String> {
        self.book
            .locked()
            .agents
            .iter()
            .find(|entry| entry.agent_id == agent_id)
            .and_then(|entry| entry.session_id.clone())
    }

    /// The provider and session the agent ran, whether it is open or closed
    /// since.
    pub fn ran_session(&self, agent_id: &str) -> Option<RanSession> {
        let book = self.book.locked();
        if let Some(entry) = book.agents.iter().find(|entry| entry.agent_id == agent_id) {
            return Some(RanSession {
                provider: entry.provider.clone()?,
                session_id: entry.session_id.clone()?,
                project: entry.project.clone(),
                profile: entry.profile.clone(),
                terminal: entry.terminal,
                title: entry.title.clone().or_else(|| entry.task.clone()),
            });
        }
        book.closed_sessions
            .iter()
            .find(|closed| closed.agent_id == agent_id)
            .map(|closed| closed.ran.clone())
    }

    /// The provider session the agent ran, whether it is open or closed since,
    /// for one whose provider is not known too.
    pub fn last_session(&self, agent_id: &str) -> Option<String> {
        let book = self.book.locked();
        match book.agents.iter().find(|entry| entry.agent_id == agent_id) {
            Some(entry) => entry.session_id.clone(),
            None => book
                .closed_sessions
                .iter()
                .find(|closed| closed.agent_id == agent_id)
                .map(|closed| closed.ran.session_id.clone()),
        }
    }

    /// Whether the agent is among `open`, or closed with its session since taken
    /// up again by one that is, under a new id.
    pub fn still_open(&self, agent_id: &str, open: &HashSet<String>) -> bool {
        if open.contains(agent_id) {
            return true;
        }
        let Some(session) = self.last_session(agent_id) else {
            return false;
        };
        (self.book.locked().agents.iter()).any(|entry| {
            open.contains(&entry.agent_id) && entry.session_id.as_deref() == Some(&*session)
        })
    }

    /// The id and session of the newest closed agent with the id or name `wanted` that `lead`
    /// started, or started an agent that did.
    pub fn closed_worker(&self, lead: &str, wanted: &str) -> Option<(String, RanSession)> {
        let book = self.book.locked();
        book.closed_sessions
            .iter()
            .find(|closed| {
                (closed.agent_id == wanted
                    || closed
                        .name
                        .as_deref()
                        .is_some_and(|called| same(called, wanted)))
                    && closed
                        .lead
                        .as_deref()
                        .is_some_and(|by| by == lead || book.leads(lead, by))
            })
            .map(|closed| (closed.agent_id.clone(), closed.ran.clone()))
    }

    /// The name (or id) of the newest closed worker with the id or name `wanted` that `lead`
    /// started, or started an agent that did, across both saved sessions and sessionless closures.
    pub fn closed_worker_name(&self, lead: &str, wanted: &str) -> Option<String> {
        let book = self.book.locked();
        let led = |by: Option<&str>| by.is_some_and(|by| by == lead || book.leads(lead, by));
        book.closed_sessions
            .iter()
            .find(|closed| {
                (closed.agent_id == wanted
                    || closed
                        .name
                        .as_deref()
                        .is_some_and(|called| same(called, wanted)))
                    && led(closed.lead.as_deref())
            })
            .map(|closed| {
                closed
                    .name
                    .clone()
                    .unwrap_or_else(|| closed.agent_id.clone())
            })
            .or_else(|| {
                book.closed_lineage
                    .iter()
                    .find(|closed| {
                        !closed.active_elsewhere
                            && (closed.agent_id == wanted
                                || closed
                                    .name
                                    .as_deref()
                                    .is_some_and(|called| same(called, wanted)))
                            && led(closed.lead.as_deref())
                    })
                    .map(|closed| {
                        closed
                            .name
                            .clone()
                            .unwrap_or_else(|| closed.agent_id.clone())
                    })
            })
    }

    /// Whether an agent here runs or recently ran `session_id`.
    pub fn knows_session(&self, session_id: &str) -> bool {
        let book = self.book.locked();
        book.agents
            .iter()
            .any(|entry| entry.session_id.as_deref() == Some(session_id))
            || book
                .closed_sessions
                .iter()
                .any(|closed| closed.ran.session_id == session_id)
    }

    /// Keeps the account each agent of `runs` runs on, by profile id, and whether it runs in a
    /// terminal, so both are still known once the agent closes.
    pub fn note_runs(&self, runs: Vec<(String, Option<String>, bool)>) {
        let mut book = self.book.locked();
        let mut changed = false;
        for (agent_id, profile, terminal) in runs {
            if let Some(entry) = book
                .entry_mut(&agent_id)
                .filter(|entry| entry.profile != profile || entry.terminal != terminal)
            {
                entry.profile = profile;
                entry.terminal = terminal;
                changed = true;
            }
        }
        if changed {
            self.save(&book);
        }
    }

    pub fn note_session(&self, agent_id: &str, session_id: &str) {
        let mut book = self.book.locked();
        let Some(entry) = book.entry_mut(agent_id) else {
            return;
        };
        if entry.session_id.as_deref() == Some(session_id) {
            return;
        }
        entry.session_id = Some(session_id.to_owned());
        self.save(&book);
    }

    /// The person's own name for the agent, unless an open agent of the
    /// project has it.
    pub fn rename(
        &self,
        agent_id: &str,
        name: &str,
        open: HashSet<String>,
    ) -> Result<AgentName, String> {
        let name = valid_name(name)?;
        if same(&name, CHIEF) {
            return Err(format!("{name} is the name of the project's chief"));
        }
        let mut book = self.book.locked();
        let open = self.open_with(open);
        book.release(&open);
        let project = book
            .entry_mut(agent_id)
            .ok_or("Sikemux has not named that agent yet")?
            .project
            .clone();
        let holder = book.agents.iter().find(|entry| {
            entry.agent_id != agent_id && entry.project == project && same(&entry.name, &name)
        });
        if let Some(holder) = holder.filter(|holder| open.contains(&holder.agent_id)) {
            return Err(format!(
                "another agent in this project is called {}",
                holder.name
            ));
        }
        book.remove(|entry| {
            entry.agent_id != agent_id && entry.project == project && same(&entry.name, &name)
        });
        for closed in &mut book.closed_sessions {
            if closed.ran.project == project
                && closed.name.as_deref().is_some_and(|held| same(held, &name))
            {
                closed.name = None;
            }
        }
        let entry = book
            .entry_mut(agent_id)
            .ok_or("Sikemux has not named that agent yet")?;
        entry.name = name;
        entry.chosen = true;
        let named = entry.view();
        self.save(&book);
        Ok(named)
    }

    /// Hires the agent for a standing role: it is called `name` and keeps `role`, a line.
    pub fn hire_for_role(
        &self,
        agent_id: &str,
        name: &str,
        role: &str,
        open: HashSet<String>,
    ) -> Result<AgentName, String> {
        let role = role.split_whitespace().collect::<Vec<_>>().join(" ");
        if role.is_empty() || role.chars().count() > MAX_ROLE_CHARS {
            return Err(format!(
                "a role is one line of up to {MAX_ROLE_CHARS} characters"
            ));
        }
        let unchanged = self
            .name(agent_id)
            .is_some_and(|held| same(&held, name.trim()));
        if !unchanged {
            self.rename(agent_id, name, open)?;
        }
        let mut book = self.book.locked();
        let entry = book
            .entry_mut(agent_id)
            .ok_or("Sikemux has not named that agent yet")?;
        entry.role = Some(role);
        entry.chosen = true;
        let named = entry.view();
        self.save(&book);
        Ok(named)
    }

    /// The standing role the agent was hired for.
    pub fn role(&self, agent_id: &str) -> Option<String> {
        (self.book.locked().agents.iter())
            .find(|entry| entry.agent_id == agent_id)
            .and_then(|entry| entry.role.clone())
    }

    /// The agents of `project` hired for a standing role, each with its name and role.
    pub fn roles_in(&self, project: &str) -> Vec<(String, String, String)> {
        (self.book.locked().agents.iter())
            .filter(|entry| entry.project == project)
            .filter_map(|entry| {
                let role = entry.role.clone()?;
                Some((entry.agent_id.clone(), entry.name.clone(), role))
            })
            .collect()
    }

    /// The agent id a chat taken up again from `session` comes back as: the closed agent that
    /// last ran it, unless an agent here has that id now, else a new id. `open` holds the
    /// agents open here.
    pub fn returning_id(
        &self,
        provider: Option<&str>,
        session: &str,
        open: HashSet<String>,
    ) -> String {
        let mut book = self.book.locked();
        let open = self.open_with(open);
        if book.release(&open) {
            self.save(&book);
        }
        let book = &*book;
        (book.closed_sessions.iter())
            .find(|closed| {
                closed.ran.session_id == session
                    && provider.is_none_or(|provider| closed.ran.provider == provider)
            })
            .map(|closed| &closed.agent_id)
            .filter(|id| {
                !open.contains(*id) && !book.agents.iter().any(|entry| &entry.agent_id == *id)
            })
            .map_or_else(new_agent_id, String::clone)
    }

    /// Brings a closed agent back as itself when its chat opens again under its id, and the
    /// character it wore. `open` holds the agents open here.
    pub fn come_back(
        &self,
        agent_id: &str,
        project: &str,
        open: HashSet<String>,
    ) -> Option<Returned> {
        let mut book = self.book.locked();
        let open = self.open_with(open);
        book.release(&open);
        let away = self.pinned.locked().clone();
        let returned = book.restore(agent_id, project, &open, &away)?;
        self.save(&book);
        Some(returned)
    }

    /// Keeps how the app draws the agent and what it works on, for when it is
    /// opened again after closing. What the app leaves out stays as it was.
    pub fn note_look(&self, agent_id: &str, buddy: Option<AgentBuddy>, title: Option<String>) {
        let buddy = buddy.filter(|buddy| {
            serde_json::to_vec(buddy).is_ok_and(|bytes| bytes.len() <= MAX_BUDDY_BYTES)
        });
        let title = title.filter(|title| title.chars().count() <= MAX_TITLE_CHARS);
        let mut book = self.book.locked();
        let Some(entry) = book.entry_mut(agent_id) else {
            return;
        };
        let buddy = buddy.or_else(|| entry.buddy.clone());
        let title = title.or_else(|| entry.title.clone());
        if entry.buddy == buddy && entry.title == title {
            return;
        }
        entry.buddy = buddy;
        entry.title = title;
        self.save(&book);
    }

    /// The closed agents of `project` the person named, newest first.
    pub fn closed(&self, project: &str, open: HashSet<String>) -> Vec<ClosedAgent> {
        let book = self.book.locked();
        let open = self.open_with(open);
        (book.closed_sessions.iter())
            .filter(|closed| {
                closed.chosen && closed.ran.project == project && !open.contains(&closed.agent_id)
            })
            .filter_map(|closed| {
                Some(ClosedAgent {
                    agent_id: closed.agent_id.clone(),
                    name: closed.name.clone()?,
                    provider: closed.ran.provider.clone(),
                    session_id: closed.ran.session_id.clone(),
                    title: closed.ran.title.clone(),
                    buddy: closed.buddy.clone(),
                })
            })
            .collect()
    }

    pub fn theme(&self) -> NameTheme {
        self.book.locked().theme
    }

    /// Names agents that start from now on from `theme`'s words. Open
    /// agents keep the names they have.
    pub fn set_theme(&self, theme: NameTheme) {
        let mut book = self.book.locked();
        if book.theme != theme {
            book.theme = theme;
            self.save(&book);
        }
    }

    fn save(&self, book: &Book) {
        self.file.save(book);
    }
}

impl Book {
    fn parent(&self, agent_id: &str) -> Option<&str> {
        match self.agents.iter().find(|entry| entry.agent_id == agent_id) {
            Some(entry) => entry.parent.as_deref(),
            None => self.closed_leads.get(agent_id).map(String::as_str),
        }
    }

    /// Authoritative direct lead of `agent_id`, open or closed.
    /// Never falls through from an existing `agents` (`parent: None`) or
    /// `closed_sessions` (`lead: None`) entry into `closed_lineage`.
    fn direct_lead(&self, agent_id: &str) -> Option<&str> {
        if let Some(entry) = self.agents.iter().find(|entry| entry.agent_id == agent_id) {
            return entry.parent.as_deref();
        }
        if let Some(parent) = self.closed_leads.get(agent_id) {
            return Some(parent.as_str());
        }
        if let Some(closed) = self
            .closed_sessions
            .iter()
            .find(|closed| closed.agent_id == agent_id)
        {
            return closed.lead.as_deref();
        }
        self.closed_lineage
            .iter()
            .find(|closed| closed.agent_id == agent_id)
            .and_then(|closed| closed.lead.as_deref())
    }

    fn leads(&self, lead: &str, agent_id: &str) -> bool {
        let mut current = agent_id;
        for _ in 0..=self.agents.len() + self.closed_leads.len() {
            match self.parent(current) {
                Some(parent) if parent == lead => return true,
                Some(parent) => current = parent,
                None => break,
            }
        }
        false
    }

    fn leads_any(&self, lead: &str, agent_id: &str) -> bool {
        let mut seen = HashSet::from([agent_id]);
        let mut current = agent_id;
        while let Some(parent) = self.direct_lead(current) {
            if parent == lead {
                return true;
            }
            if !seen.insert(parent) {
                break;
            }
            current = parent;
        }
        false
    }

    /// Takes out the entries `gone` picks, and whether there were any.
    fn remove(&mut self, gone: impl FnMut(&mut Entry) -> bool) -> bool {
        self.remove_with(true, gone)
    }

    fn remove_with(
        &mut self,
        record_closed: bool,
        mut gone: impl FnMut(&mut Entry) -> bool,
    ) -> bool {
        let mut removed = Vec::new();
        self.agents.retain_mut(|entry| {
            let keep = !gone(entry);
            if !keep {
                removed.push(entry.clone());
            }
            keep
        });
        if removed.is_empty() {
            return false;
        }
        for entry in removed {
            if record_closed {
                if let (Some(provider), Some(session_id)) = (entry.provider, entry.session_id) {
                    self.closed_sessions.retain(|closed| {
                        closed.agent_id != entry.agent_id
                            && (closed.ran.provider != provider
                                || closed.ran.session_id != session_id)
                    });
                    self.closed_sessions.push_front(ClosedSession {
                        agent_id: entry.agent_id.clone(),
                        ran: RanSession {
                            provider,
                            session_id,
                            project: entry.project.clone(),
                            profile: entry.profile.clone(),
                            terminal: entry.terminal,
                            title: entry.title.clone().or_else(|| entry.task.clone()),
                        },
                        name: Some(entry.name.clone()),
                        lead: entry.parent.clone(),
                        quiet: entry.quiet,
                        chosen: entry.chosen,
                        buddy: entry.buddy.clone(),
                        for_person: entry.for_person,
                    });
                    self.closed_sessions.truncate(MAX_CLOSED_SESSIONS);
                } else {
                    self.closed_lineage
                        .retain(|closed| closed.agent_id != entry.agent_id);
                    self.closed_lineage.push_front(ClosedLineage {
                        agent_id: entry.agent_id.clone(),
                        name: Some(entry.name.clone()),
                        lead: entry.parent.clone(),
                        project: Some(entry.project.clone()),
                        active_elsewhere: false,
                    });
                    self.closed_lineage.truncate(MAX_CLOSED_SESSIONS);
                }
                if let Some(parent) = entry.parent {
                    self.closed_leads.insert(entry.agent_id, parent);
                }
            }
        }
        self.prune_closed_leads();
        true
    }

    /// Keeps only the closed leads some named agent's chain still runs through.
    fn prune_closed_leads(&mut self) {
        let mut needed: HashSet<&str> = HashSet::new();
        for entry in &self.agents {
            let mut current = entry.parent.as_deref();
            while let Some(id) = current {
                if self.agents.iter().any(|named| named.agent_id == id) || !needed.insert(id) {
                    break;
                }
                current = self.closed_leads.get(id).map(String::as_str);
            }
        }
        let needed: HashSet<String> = needed.into_iter().map(str::to_owned).collect();
        self.closed_leads.retain(|id, _| needed.contains(id));
    }

    fn entry_mut(&mut self, agent_id: &str) -> Option<&mut Entry> {
        self.agents
            .iter_mut()
            .find(|entry| entry.agent_id == agent_id)
    }

    /// The agent's name, and whether the book changed to give it.
    fn give(
        &mut self,
        starting: Starting<'_>,
        open: &HashSet<String>,
        away: &HashSet<String>,
    ) -> (AgentName, bool) {
        let Starting {
            agent_id,
            project,
            provider,
            resume_id,
        } = starting;
        let current = self
            .agents
            .iter()
            .find(|entry| entry.agent_id == agent_id)
            .map(|entry| (entry.project != project, entry.name.clone()));
        if let Some((moved, kept)) = current {
            let name = if moved && self.taken(&project, &kept, agent_id) {
                self.fresh(&project, agent_id, open)
            } else {
                kept
            };
            if let Some(entry) = self.entry_mut(agent_id) {
                let mut changed = moved;
                if moved {
                    entry.project = project;
                    entry.name = name;
                    entry.at = epoch_ms();
                }
                if let Some(provider) = provider.filter(|p| entry.provider.as_deref() != Some(*p)) {
                    entry.provider = Some(provider.to_owned());
                    changed = true;
                }
                if let Some(session) = resume_id.filter(|s| entry.session_id.as_deref() != Some(*s))
                {
                    entry.session_id = Some(session.to_owned());
                    changed = true;
                }
                return (entry.view(), changed);
            }
        }
        let restored = self.restore(agent_id, &project, open, away).is_some();
        if let Some(entry) = self.entry_mut(agent_id).filter(|_| restored) {
            if let Some(provider) = provider {
                entry.provider = Some(provider.to_owned());
            }
            if let Some(session) = resume_id {
                entry.session_id = Some(session.to_owned());
            }
            return (entry.view(), true);
        }
        let for_person = resume_id.is_some_and(|session| {
            self.agents.iter().any(|entry| {
                entry.for_person
                    && entry.session_id.as_deref() == Some(session)
                    && provider.is_none_or(|provider| entry.provider.as_deref() == Some(provider))
            }) || self.closed_sessions.iter().any(|closed| {
                closed.for_person
                    && closed.ran.session_id == session
                    && provider.is_none_or(|provider| closed.ran.provider == provider)
            })
        });
        let name = self.fresh(&project, agent_id, open);
        let entry = Entry {
            agent_id: agent_id.to_owned(),
            name,
            project,
            parent: None,
            quiet: false,
            provider: provider.map(str::to_owned),
            session_id: resume_id.map(str::to_owned),
            at: epoch_ms(),
            seen: false,
            chosen: false,
            buddy: None,
            title: None,
            profile: None,
            terminal: false,
            role: None,
            task: None,
            for_person,
        };
        let named = entry.view();
        self.closed_lineage
            .retain(|closed| closed.agent_id != entry.agent_id);
        self.agents.push(entry);
        (named, true)
    }

    fn taken(&self, project: &str, name: &str, except: &str) -> bool {
        self.agents.iter().any(|entry| {
            entry.agent_id != except && entry.project == project && same(&entry.name, name)
        })
    }

    /// Puts the closed agent `agent_id` back in the book as it closed, in `project`, under its
    /// old name unless an agent of the project has it now. A lead running on a linked host in
    /// `away` was told it had gone, so it comes back with none.
    fn restore(
        &mut self,
        agent_id: &str,
        project: &str,
        open: &HashSet<String>,
        away: &HashSet<String>,
    ) -> Option<Returned> {
        if self.agents.iter().any(|entry| entry.agent_id == agent_id) {
            return None;
        }
        let index = (self.closed_sessions.iter()).position(|closed| closed.agent_id == agent_id)?;
        let closed = self.closed_sessions.remove(index)?;
        self.closed_sessions.retain(|other| {
            other.ran.provider != closed.ran.provider
                || other.ran.session_id != closed.ran.session_id
        });
        let kept = (closed.name).filter(|name| !self.taken(project, name, agent_id));
        let same_name = kept.is_some();
        let chosen = closed.chosen && same_name;
        let name = kept.unwrap_or_else(|| self.fresh(project, agent_id, open));
        let buddy = closed.buddy.clone();
        let lead = closed
            .lead
            .filter(|lead| !away.contains(lead) && self.knows(lead));
        self.closed_lineage
            .retain(|entry| entry.agent_id != closed.agent_id);
        self.agents.push(Entry {
            agent_id: closed.agent_id,
            name,
            project: project.to_owned(),
            parent: lead,
            quiet: closed.quiet,
            provider: Some(closed.ran.provider),
            session_id: Some(closed.ran.session_id),
            at: epoch_ms(),
            seen: false,
            chosen,
            buddy: closed.buddy,
            title: closed.ran.title,
            profile: closed.ran.profile,
            terminal: closed.ran.terminal,
            role: None,
            task: None,
            for_person: closed.for_person,
        });
        Some(Returned { buddy, same_name })
    }

    /// Whether the agent is named here, or closed here with its record still kept.
    fn knows(&self, agent_id: &str) -> bool {
        self.agents.iter().any(|entry| entry.agent_id == agent_id)
            || self.closed_leads.contains_key(agent_id)
            || (self.closed_sessions.iter()).any(|closed| closed.agent_id == agent_id)
            || (self.closed_lineage.iter()).any(|closed| closed.agent_id == agent_id)
    }

    /// A word no open or closed agent of the project has, starting differently from the open
    /// ones' so they are told apart at a glance. With none left, the name of the project's
    /// longest-closed agent the person did not name.
    fn fresh(&mut self, project: &str, agent_id: &str, open: &HashSet<String>) -> String {
        let others: Vec<&Entry> = self
            .agents
            .iter()
            .filter(|entry| entry.project == project && entry.agent_id != agent_id)
            .collect();
        let closed_names = (self.closed_sessions.iter())
            .filter(|closed| closed.ran.project == project && closed.agent_id != agent_id)
            .filter_map(|closed| closed.name.as_deref());
        let used: HashSet<String> = (others.iter().map(|entry| entry.name.as_str()))
            .chain(closed_names)
            .map(str::to_lowercase)
            .collect();
        let open_starts: HashSet<String> = others
            .iter()
            .filter(|entry| open.contains(&entry.agent_id))
            .map(|entry| start(&entry.name))
            .collect();
        let words = self.theme.words();
        let unused: Vec<&str> = words
            .iter()
            .copied()
            .filter(|word| !used.contains(&word.to_lowercase()))
            .collect();
        let distinct: Vec<&str> = unused
            .iter()
            .copied()
            .filter(|word| !open_starts.contains(&start(word)))
            .collect();
        if let Some(word) = pick(&distinct).or_else(|| pick(&unused)) {
            return word.to_owned();
        }
        let taken_by = |name: &str| others.iter().any(|entry| same(&entry.name, name));
        let longest_closed = (self.closed_sessions.iter_mut().rev()).find(|closed| {
            closed.ran.project == project
                && closed.agent_id != agent_id
                && !closed.chosen
                && closed.name.as_deref().is_some_and(|name| !taken_by(name))
        });
        if let Some(name) = longest_closed.and_then(|closed| closed.name.take()) {
            return name;
        }
        let word = pick(words).unwrap_or("Agent");
        (2..)
            .map(|number| format!("{word}{number}"))
            .find(|name| !used.contains(&name.to_lowercase()))
            .unwrap_or_else(|| word.to_owned())
    }

    /// Lets go of the names of agents no longer open, and whether the book
    /// changed.
    fn release(&mut self, open: &HashSet<String>) -> bool {
        let now = epoch_ms();
        let mut seen = false;
        let removed = self.remove(|entry| {
            if open.contains(&entry.agent_id) {
                seen |= !entry.seen;
                entry.seen = true;
                return false;
            }
            entry.seen || now.saturating_sub(entry.at) >= STARTING_MS
        });
        removed || seen
    }
}

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn start(name: &str) -> String {
    name.chars().take(2).collect::<String>().to_lowercase()
}

fn pick<'a>(words: &[&'a str]) -> Option<&'a str> {
    if words.is_empty() {
        return None;
    }
    let roll = uuid::Uuid::new_v4().as_u128();
    words.get((roll % words.len() as u128) as usize).copied()
}

fn valid_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    let mut chars = name.chars();
    let fits = chars.next().is_some_and(char::is_alphabetic)
        && chars.all(char::is_alphanumeric)
        && name.chars().count() <= MAX_NAME_CHARS;
    if fits {
        Ok(name.to_owned())
    } else {
        Err(format!(
            "a name is one word of up to {MAX_NAME_CHARS} letters and digits, starting with a letter"
        ))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NameAgentParams {
    agent_id: String,
    cwd: PathBuf,
    provider: Option<String>,
    resume_id: Option<String>,
    /// How the app draws it, kept for when it is opened again.
    buddy: Option<AgentBuddy>,
    title: Option<String>,
}

/// An agent's name, with the character it wore before it closed when it
/// opens again under a name the person chose.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NamedAgent {
    #[serde(flatten)]
    named: AgentName,
    #[serde(skip_serializing_if = "Option::is_none")]
    buddy: Option<AgentBuddy>,
}

/// The name the core gave an agent the app starts or opens again, given now
/// when it has none.
pub async fn name_agent(core: &Arc<Core>, params: NameAgentParams) -> CoreResult<NamedAgent> {
    if !crate::cli::protocol::is_tool_agent_id(&params.agent_id) {
        return Err("that is not an agent id".into());
    }
    if !params.cwd.is_absolute() {
        return Err("an agent's folder must be an absolute path".into());
    }
    let core = core.clone();
    blocking(move || {
        let (named, kept) = core.name_agent(
            &params.agent_id,
            &params.cwd,
            params.provider.as_deref(),
            params.resume_id.as_deref(),
        );
        let buddy = match kept.and_then(|back| back.buddy) {
            Some(buddy) => Some(buddy),
            None => {
                core.names()
                    .note_look(&params.agent_id, params.buddy, params.title);
                None
            }
        };
        Ok(NamedAgent { named, buddy })
    })
    .await
}

pub async fn rename_agent(core: &Arc<Core>, params: RenameAgentParams) -> CoreResult<AgentName> {
    if core.workspaces().is_chief(&params.agent_id) {
        return Err("@Chief keeps its name".into());
    }
    let core = core.clone();
    blocking(move || {
        let named = core
            .names()
            .rename(&params.agent_id, &params.name, core.open_agents())?;
        core.changed(What::View);
        Ok(named)
    })
    .await
}

/// The names of the agents running here and of the workers they started on
/// linked hosts, each with the agent that started it, so a device can list
/// workers after their lead.
pub async fn agent_names(core: &Arc<Core>) -> CoreResult<Vec<AgentName>> {
    let core = core.clone();
    blocking(move || {
        let mut agents = core.running_agents();
        agents.extend((core.workspace_above().foreign_agents)(&core));
        Ok(core.names().of(&agents))
    })
    .await
}

/// The closed agents of the project at `cwd` that keep the names the person
/// gave them, newest first.
pub async fn closed_agents(
    core: &Arc<Core>,
    params: ClosedAgentsParams,
) -> CoreResult<Vec<ClosedAgent>> {
    let core = core.clone();
    blocking(move || {
        let project = core.workspaces().project_of(&params.cwd);
        Ok(core.names().closed(&project, core.open_agents()))
    })
    .await
}

pub fn name_theme(core: &Core) -> NameThemeParams {
    NameThemeParams {
        theme: core.names().theme(),
    }
}

pub fn set_name_theme(core: &Core, params: NameThemeParams) -> NameThemeParams {
    core.names().set_theme(params.theme);
    params
}

/// An agent's name as models read it: prefixed with `@` so agents keep the `@` that draws a pill.
/// An agent id or empty string stays as it is.
pub fn at_name(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.starts_with('@') || trimmed.starts_with("agent-") {
        trimmed.to_owned()
    } else {
        format!("@{trimmed}")
    }
}

/// [`at_name`] for an agent by its id, under the name it has now.
pub fn at_name_now(core: &crate::server::Core, agent_id: &str) -> String {
    match core.names().name(agent_id) {
        Some(name) => at_name(&name),
        None => agent_id.to_owned(),
    }
}

/// An agent as a note to another agent names it: its `@name` with its id beside
/// it, since a name can pass to another agent once it closes.
pub fn called(name: &str, agent_id: &str) -> String {
    if name == agent_id {
        agent_id.to_owned()
    } else {
        format!("{} ({agent_id})", at_name(name))
    }
}

/// [`called`] for an agent by its id, under the name it has now.
pub fn called_now(core: &crate::server::Core, agent_id: &str) -> String {
    called(&core.names().name_or_id(agent_id), agent_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worker_reopened_from_its_session_comes_back_as_the_same_agent() {
        let names = Names::new(None);
        let lead = Starting {
            agent_id: "agent-lead",
            project: "/p".into(),
            provider: Some("claude"),
            resume_id: None,
        };
        names.give(lead, HashSet::from(["agent-lead".to_owned()]));
        let worker = |agent_id| Worker {
            agent_id,
            lead: "agent-lead",
            project: None,
            provider: "claude",
            session: Some("ses-1"),
            reports: true,
            task: None,
        };
        let open = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect();
        let first = names
            .hire(worker("agent-w"), open(&["agent-lead"]))
            .ok()
            .unwrap();
        names.settle(open(&["agent-lead", "agent-w"]));
        names.settle(open(&["agent-lead"]));
        let back = names.returning_id(Some("claude"), "ses-1", open(&["agent-lead"]));
        assert_eq!(back, "agent-w");
        let again = names
            .hire(worker(&back), open(&["agent-lead"]))
            .ok()
            .unwrap();
        assert_eq!(again, first);
    }

    #[test]
    fn a_chat_the_person_opens_again_comes_back_as_the_same_agent() {
        let names = Names::new(None);
        let starting = |agent_id| Starting {
            agent_id,
            project: "/p".into(),
            provider: Some("claude"),
            resume_id: Some("ses-1"),
        };
        let open = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect();
        let (first, _) = names.give(starting("agent-a"), open(&["agent-a"]));
        names.settle(open(&[]));
        let other = Starting {
            resume_id: Some("ses-2"),
            ..starting("agent-b")
        };
        let (other, _) = names.give(other, open(&["agent-b"]));
        assert_ne!(other.name, first.name);
        let back = names.returning_id(Some("claude"), "ses-1", open(&["agent-b"]));
        assert_eq!(back, "agent-a");
        let returned = names.come_back(&back, "/p", open(&["agent-b"])).unwrap();
        assert!(returned.same_name);
        let (again, _) = names.give(starting(&back), open(&["agent-a", "agent-b"]));
        assert_eq!(again, first);
    }

    #[test]
    fn called_and_hired_find_recently_closed_workers() {
        let names = Names::new(None);
        let open = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect();
        names.give(
            Starting {
                agent_id: "agent-lead",
                project: "/p".into(),
                provider: Some("claude"),
                resume_id: None,
            },
            open(&["agent-lead"]),
        );
        let hired = names
            .hire(
                Worker {
                    agent_id: "agent-w",
                    lead: "agent-lead",
                    project: None,
                    provider: "claude",
                    session: Some("ses-w"),
                    reports: true,
                    task: Some("Fix pills"),
                },
                open(&["agent-lead"]),
            )
            .unwrap();
        names.settle(open(&["agent-lead", "agent-w"]));
        names.settle(open(&["agent-lead"]));

        assert_eq!(
            names.called("agent-w", "agent-lead"),
            Some(("agent-w".into(), hired.name.clone()))
        );
        assert_eq!(
            names.called(&hired.name, "agent-lead"),
            Some(("agent-w".into(), hired.name.clone()))
        );
        assert_eq!(
            names.called("ses-w", "agent-lead"),
            Some(("agent-w".into(), hired.name))
        );
    }

    #[test]
    fn closed_worker_without_session_preserves_name_and_lead_across_settle() {
        let dir = tempfile::tempdir().unwrap();
        let open = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect();
        let worker_name = {
            let names = Names::new(Some(dir.path()));
            names.give(
                Starting {
                    agent_id: "agent-chief",
                    project: "/studio".into(),
                    provider: Some("antigravity"),
                    resume_id: None,
                },
                open(&["agent-chief"]),
            );
            let yugi = names
                .hire(
                    Worker {
                        agent_id: "agent-yugi",
                        lead: "agent-chief",
                        project: None,
                        provider: "claude",
                        session: None,
                        reports: true,
                        task: Some("Email header storyboard"),
                    },
                    open(&["agent-chief"]),
                )
                .unwrap();
            // Simulate remote worker lifecycle: pinned while running, then unpinned and settled.
            names.pin(open(&["agent-yugi"]));
            names.settle(open(&["agent-chief"]));
            names.pin(HashSet::new());
            names.settle(open(&["agent-chief"]));
            assert!(names.get("agent-yugi").is_none());
            assert!(names.knows_agent("agent-yugi"));
            assert_eq!(names.name("agent-yugi"), Some(yugi.name.clone()));
            assert_eq!(names.leads_of("agent-yugi"), vec!["agent-chief".to_owned()]);
            assert!(names
                .session_team("agent-chief")
                .contains(&"agent-yugi".to_owned()));
            yugi.name
        };

        // Reload from disk to verify persistence across core restart.
        let reloaded = Names::new(Some(dir.path()));
        assert!(reloaded.knows_agent("agent-yugi"));
        assert_eq!(reloaded.name("agent-yugi"), Some(worker_name));
        assert_eq!(
            reloaded.leads_of("agent-yugi"),
            vec!["agent-chief".to_owned()]
        );
    }

    #[test]
    fn forget_does_not_record_closed_lineage_and_record_lineages_tracks_active_elsewhere() {
        let names = Names::new(None);
        let open = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect();
        names.give(
            Starting {
                agent_id: "agent-chief",
                project: "/studio".into(),
                provider: Some("antigravity"),
                resume_id: None,
            },
            open(&["agent-chief"]),
        );
        names
            .hire(
                Worker {
                    agent_id: "agent-never-started",
                    lead: "agent-chief",
                    project: None,
                    provider: "claude",
                    session: None,
                    reports: true,
                    task: None,
                },
                open(&["agent-chief"]),
            )
            .unwrap();
        names.forget("agent-never-started");
        assert!(!names.knows_agent("agent-never-started"));
        assert!(names.leads_of("agent-never-started").is_empty());

        names.record_lineages(
            "agent-chief",
            vec![
                LineageEntry {
                    agent_id: "agent-yugi".into(),
                    name: Some("Yugi".into()),
                    lead: Some("agent-chief".into()),
                    project: Some("/studio".into()),
                    active_elsewhere: false,
                },
                LineageEntry {
                    agent_id: "agent-kikoru".into(),
                    name: Some("Kikoru".into()),
                    lead: Some("agent-chief".into()),
                    project: Some("/studio".into()),
                    active_elsewhere: true,
                },
            ],
        );
        assert!(names.knows_agent("agent-yugi"));
        assert_eq!(names.name("agent-yugi").as_deref(), Some("Yugi"));
        assert_eq!(names.leads_of("agent-yugi"), vec!["agent-chief".to_owned()]);
        assert!(!names.is_active_elsewhere("agent-yugi"));
        assert!(names.is_active_elsewhere("agent-kikoru"));
    }

    #[test]
    fn merge_and_unmerge_projects_preserve_closed_lineage_and_name_chief_clears_stale_entry() {
        let names = Names::new(None);
        let open = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect();
        names.give(
            Starting {
                agent_id: "agent-old-chief",
                project: "/src".into(),
                provider: Some("claude"),
                resume_id: None,
            },
            open(&["agent-old-chief"]),
        );
        names.give(
            Starting {
                agent_id: "agent-new-chief",
                project: "/into".into(),
                provider: Some("claude"),
                resume_id: None,
            },
            open(&["agent-old-chief", "agent-new-chief"]),
        );
        names
            .hire(
                Worker {
                    agent_id: "agent-closed-w",
                    lead: "agent-old-chief",
                    project: Some("/src".into()),
                    provider: "claude",
                    session: None,
                    reports: true,
                    task: None,
                },
                open(&["agent-old-chief", "agent-new-chief", "agent-closed-w"]),
            )
            .unwrap();
        // Mark seen, then close without session -> lands in closed_lineage.
        names.settle(open(&[
            "agent-old-chief",
            "agent-new-chief",
            "agent-closed-w",
        ]));
        names.settle(open(&["agent-old-chief", "agent-new-chief"]));
        assert!(names.get("agent-closed-w").is_none());
        assert_eq!(
            names.leads_of("agent-closed-w"),
            vec!["agent-old-chief".to_owned()]
        );

        let sources = vec!["/src".to_owned()];
        let stood_down = open(&["agent-old-chief"]);
        let before = names.before_merge(&sources, &stood_down);
        names.merge_projects(
            &sources,
            "/into",
            &stood_down,
            Some("agent-new-chief"),
            open(&["agent-old-chief", "agent-new-chief"]),
        );
        assert_eq!(
            names.leads_of("agent-closed-w"),
            vec!["agent-new-chief".to_owned()]
        );
        assert_eq!(
            names
                .book
                .locked()
                .closed_lineage
                .iter()
                .find(|c| c.agent_id == "agent-closed-w")
                .and_then(|c| c.project.as_deref()),
            Some("/into")
        );

        names.unmerge_projects(&before, "/into");
        assert_eq!(
            names.leads_of("agent-closed-w"),
            vec!["agent-old-chief".to_owned()]
        );
        assert_eq!(
            names
                .book
                .locked()
                .closed_lineage
                .iter()
                .find(|c| c.agent_id == "agent-closed-w")
                .and_then(|c| c.project.as_deref()),
            Some("/src")
        );

        // P2-3: name_chief purges stale closed_lineage for that agent_id, and forget does not
        // record closed_leads even when another agent points at it.
        names.name_chief("agent-closed-w", "/src");
        assert!(names
            .book
            .locked()
            .closed_lineage
            .iter()
            .all(|c| c.agent_id != "agent-closed-w"));
        assert!(names.leads_of("agent-closed-w").is_empty());

        names
            .hire(
                Worker {
                    agent_id: "agent-mid-forgot",
                    lead: "agent-new-chief",
                    project: Some("/into".into()),
                    provider: "claude",
                    session: None,
                    reports: true,
                    task: None,
                },
                open(&["agent-new-chief", "agent-mid-forgot"]),
            )
            .unwrap();
        names
            .hire(
                Worker {
                    agent_id: "agent-leaf-under-forgot",
                    lead: "agent-mid-forgot",
                    project: Some("/into".into()),
                    provider: "claude",
                    session: None,
                    reports: true,
                    task: None,
                },
                open(&[
                    "agent-new-chief",
                    "agent-mid-forgot",
                    "agent-leaf-under-forgot",
                ]),
            )
            .unwrap();
        names.forget("agent-mid-forgot");
        assert!(!names
            .book
            .locked()
            .closed_leads
            .contains_key("agent-mid-forgot"));
    }
}
