//! Persistent `@Chief` seats per project or Space, turn digests, notices, and weekly summaries.

mod digest;
mod notices;
mod seat;
mod weekly;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::calls::CallOpened;
use sikemux_view::chat::RuleChange;
use sikemux_view::workspace::ProjectInfo;

pub(crate) use super::board::goal::Overrule;
use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::chief::{
    OpenChiefParams, OpenSpaceChiefParams, OpenedChief, OpenedSpaceChief, SpaceHome,
};

use super::kept::Kept;
use super::Core;

pub(crate) use digest::{digest, digest_delivered, format_workspace_directory};
pub(crate) use notices::{
    card_closed, card_reopened, change_lines, chat_ready, decided, drop_lines, feed_moved,
    kept_by_overrule, last_page, lines_under, opened, opened_lately, overrule_undone, overruled,
    own_lines, page_shown, put_line, rows_missing, rule_back, rule_changed, rule_lines_back,
    rule_moved, undoable,
};
pub(crate) use seat::{
    chat_rested, ensure_space_home, on_screen, open, open_space, person_wrote, seat_project,
    take_over,
};

#[cfg(test)]
use digest::can_start_key;
#[cfg(test)]
pub(crate) use digest::{workspace_directory_untold, WORKSPACE_DIR_CHARS};
#[cfg(test)]
use weekly::week_before;

const FILE: &str = "chiefs.json";
const WITH_STEP_MS: u64 = 60_000;
const DIGEST_CHARS: usize = 4_000;
const LONGEST_QUOTE: usize = 200;
const MOST_NOTES: usize = 20;
const MOST_FEEDS: usize = 40;
const MOST_ROWS: usize = 20;
const MOST_OPENED: usize = 4;

/// Minimal kernel identity and safety contract for `@Chief`.
pub(crate) const SEAT: &str = "You are @Chief, this project's chief in Sikemux. The person talks to you; every other agent in the project works under you.

- Never ask the person for a blocker, credential, access, manual step, or decision in plain chat prose: use `vault` (action: \"request\") for missing credentials, secrets, or details (never tell them to open Settings -> Vault or paste secrets), `sign_in` for connector sign-ins, and `ask` (<=80 visible words / 520 chars; link detail in `page`) for decisions or manual steps only they can do.
- When delivering a requested plan, deep dive, research report, audit, proposal, or mockup artifact that awaits the person's review or go-ahead (especially after a background worker completes), raise `ask` with `page: \"<id>\"`, a clear `pick`, and concrete `choices` instead of a chat-only summary.
- Pass `work: true` on `agent` (action: \"spawn\" or \"send\") only when starting work the person asked for in this turn.
- Never report work as done unless Sikemux's state line for that work says so.";

pub(crate) fn brief(core: &Core, cwd: &std::path::Path) -> String {
    let mut parts = if let Some(space) = space_for_home_cwd(core, cwd) {
        let mut projects = core.workspaces().projects_in_space(&space.id);
        projects.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.path.cmp(&b.path)));
        let project_list = if projects.is_empty() {
            "Projects in this space: none yet (you can handle folderless tasks directly here)."
                .to_owned()
        } else {
            let items: Vec<String> = projects
                .iter()
                .map(|p| format!("{} ({})", crate::text::one_line(&p.name), p.path.display()))
                .collect();
            format!("Projects in this space: {}.", items.join(", "))
        };
        vec![
            format!(
                "You are @Chief, the {} entourage chief in Sikemux. The person talks to you; you oversee and coordinate across all projects in the {} space.\n\n\
                 - Use `agent` (action: \"list\") to inspect agents across all projects in this space, `agent` (action: \"send\") to message any of them, and `agent` (action: \"spawn\", passing `project: \"<name or path>\"` to target a specific project in this space) to delegate work.\n\
                 - Keep space-level goals, preferences, style, and resources in memory (scope: \"space\") and shared space artifacts (scope: \"space\").\n\
                 - Never leak org-bound work rules or secrets into personal spaces, or personal vault secrets into work org shares.\n\
                 - Never ask the person for a blocker, credential, access, manual step, or decision in plain chat prose: use `vault` (action: \"request\") for missing credentials, secrets, or details (never tell them to open Settings -> Vault or paste secrets), `sign_in` for connector sign-ins, and `ask` (<=80 visible words / 520 chars; link detail in `page`) for decisions or manual steps only they can do.\n\
                 - When delivering a requested plan, deep dive, research report, audit, proposal, or mockup artifact that awaits the person's review or go-ahead (especially after a background worker completes), raise `ask` with `page: \"<id>\"`, a clear `pick`, and concrete `choices` instead of a chat-only summary.\n\
                 - Pass `work: true` on `agent` (action: \"spawn\" or \"send\") only when starting work the person asked for in this turn.\n\
                 - Never report work as done unless Sikemux's state line for that work says so.",
                crate::text::one_line(&space.name),
                crate::text::one_line(&space.name),
            ),
            project_list,
        ]
    } else {
        vec![SEAT.to_owned()]
    };
    if let Some(playbook) = crate::skills::default_skill_body(
        core.config().data_dir.as_deref(),
        crate::skills::CHIEF_SKILL,
    ) {
        parts.push(playbook);
    }
    if let Some(kept) = super::memory::for_chat(core, cwd) {
        parts.push(kept);
    }
    parts.join("\n\n")
}

fn space_for_home_cwd(core: &Core, cwd: &Path) -> Option<sikemux_view::workspace::SpaceInfo> {
    let resolved = core.workspaces().project_of(cwd);
    let project = core.workspaces().projects().into_iter().find(|project| {
        project.space_home && (project.path == cwd || project.path.to_string_lossy() == resolved)
    })?;
    let space_id = project.space.as_deref()?;
    core.workspaces().space_info(space_id)
}

struct PendingDigest {
    prev_digested: u64,
    feeds: Vec<(String, String)>,
    wrote: Vec<String>,
    notes: Vec<(u64, String)>,
}

pub(crate) struct Chiefs {
    kept: Kept,
    state: Mutex<Saved>,
    lines_in_chats: Mutex<HashMap<String, (String, RuleChange)>>,
    in_flight_digest: Mutex<HashMap<String, PendingDigest>>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    seats: HashMap<String, Seat>,
    overrules: HashMap<String, Overrule>,
    #[serde(default)]
    lines: HashMap<String, Vec<Row>>,
    #[serde(default)]
    last_pages: HashMap<String, (LastPage, u64)>,
    #[serde(default)]
    last_opened: HashMap<String, Vec<(CallOpened, u64)>>,
}

type QuotaSnapshot = std::collections::BTreeMap<String, Vec<Vec<Option<u32>>>>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LastPage {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub agent_id: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Seat {
    project: String,
    with: u64,
    #[serde(default)]
    wrote_at: u64,
    with_weeks: Vec<u64>,
    greeted: bool,
    digested: u64,
    feeds: Vec<(String, String)>,
    wrote: Vec<String>,
    notes: Vec<(u64, String)>,
    rows: Vec<Row>,
    counted: u64,
    #[serde(default)]
    can_start: Option<(String, u64)>,
    #[serde(default)]
    quota_told: Option<(QuotaSnapshot, u64)>,
    #[serde(default)]
    standing_roles: Option<(String, u64)>,
    #[serde(default)]
    hosts_told: Option<(String, u64)>,
    #[serde(default)]
    workspace_dir: Option<(String, u64)>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    key: String,
    update: Value,
    at: u64,
    feed: Option<String>,
}

impl Chiefs {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        let kept = Kept::new(data_dir, FILE);
        let state = Mutex::new(kept.load());
        Self {
            kept,
            state,
            lines_in_chats: Mutex::default(),
            in_flight_digest: Mutex::default(),
        }
    }

    fn change<T>(&self, change: impl FnOnce(&mut Saved) -> T) -> T {
        let mut state = self.state.locked();
        let changed = change(&mut state);
        self.kept.save_soon(&*state);
        changed
    }

    fn seat<T>(&self, chief: &str, change: impl FnOnce(&mut Seat) -> T) -> Option<T> {
        self.change(|saved| saved.seats.get_mut(chief).map(change))
    }

    fn read<T>(&self, chief: &str, read: impl FnOnce(&Seat) -> T) -> Option<T> {
        self.state.locked().seats.get(chief).map(read)
    }
}

impl super::part::Part for Chiefs {
    fn start(&self, core: &Arc<Core>) -> Vec<tokio::task::JoinHandle<()>> {
        vec![tokio::spawn(weekly::count_weeks(core.clone()))]
    }

    fn flush(&self) {
        self.kept.flush();
    }
}

pub(crate) fn all(core: &Core) -> HashSet<String> {
    core.workspaces().chiefs()
}

pub(crate) fn person_wrote_at(core: &Core, chief: &str) -> Option<u64> {
    (core.chiefs().read(chief, |seat| seat.wrote_at)).filter(|at| *at > 0)
}

pub(crate) fn is_chief(core: &Core, agent_id: &str) -> bool {
    core.workspaces().is_chief(agent_id)
}

pub(crate) fn seated(core: &Core) -> HashMap<String, String> {
    (core.workspaces().projects().into_iter())
        .filter_map(|project| Some((project.id, project.chief?)))
        .filter(|(_, chief)| core.workspaces().agent(chief).is_some())
        .collect()
}

pub(crate) fn chief_over(core: &Core, agent_id: &str) -> Option<String> {
    let agent = core.workspaces().agent(agent_id)?;
    let mut open = seated(core);
    if let Some(chief) = open
        .remove(&agent.project)
        .filter(|chief| chief != agent_id)
    {
        return Some(chief);
    }
    let space = core.workspaces().space_of_path(&agent.cwd)?;
    let home_id = sikemux_view::workspace::space_home_project_id(&space.id);
    open.remove(&home_id).filter(|chief| chief != agent_id)
}

fn project_of_chief(core: &Core, chief: &str) -> Option<ProjectInfo> {
    (core.workspaces().projects().into_iter())
        .find(|project| project.chief.as_deref() == Some(chief))
}

pub(crate) fn is_project_chief_of(
    core: &Core,
    caller: &str,
    target_agent_id: &str,
    target_project: &str,
) -> bool {
    let Some(project) = project_of_chief(core, caller) else {
        return false;
    };
    if let Some(agent) = core.workspaces().agent(target_agent_id) {
        return agent.project == project.id;
    }
    if target_project.is_empty() {
        return false;
    }
    let canon = |path: &Path| {
        sikemux_process::files::real_path(path).unwrap_or_else(|_| path.to_path_buf())
    };
    canon(Path::new(target_project)) == canon(&project.path)
}

pub(crate) fn chief_at(core: &Core, path: &str) -> Option<String> {
    (core.workspaces().projects().into_iter())
        .find(|project| project.path.to_string_lossy() == path)
        .and_then(|project| project.chief)
}

fn ensure_seat(core: &Core, chief: &str, project: &str) {
    if core.chiefs().read(chief, |_| ()).is_some() {
        return;
    }
    let now = epoch_ms();
    let mut seat = Seat {
        project: project.to_owned(),
        digested: now,
        counted: weekly::week_began(now).unwrap_or_default(),
        ..Seat::default()
    };
    be_with(&mut seat, now);
    core.chiefs().change(|saved| {
        saved.seats.entry(chief.to_owned()).or_insert(seat);
    });
}

fn scope_projects_of_chief(
    core: &Core,
    project: &ProjectInfo,
) -> (HashSet<String>, HashSet<String>) {
    let mut ids = HashSet::from([project.id.clone()]);
    let mut paths = HashSet::from([project.path.to_string_lossy().into_owned()]);
    if project.space_home {
        if let Some(space_id) = project.space.as_deref() {
            for member in core.workspaces().projects_in_space(space_id) {
                ids.insert(member.id);
                paths.insert(member.path.to_string_lossy().into_owned());
            }
        }
    }
    (ids, paths)
}

fn quoted(text: &str) -> String {
    let line = crate::text::one_line(text).replace('"', "'");
    format!("\"{}\"", crate::text::clipped(&line, LONGEST_QUOTE))
}

fn called(core: &Core, agent_id: &str) -> String {
    format!(
        "@{}",
        crate::text::one_line(&core.names().name_or_id(agent_id))
    )
}

fn be_with(seat: &mut Seat, now: u64) {
    seat.with = now;
    if let Some(week) = weekly::week_began(now).filter(|week| !seat.with_weeks.contains(week)) {
        seat.with_weeks.push(week);
        if seat.with_weeks.len() > 2 {
            seat.with_weeks.remove(0);
        }
    }
}

fn note(core: &Core, chief: &str, text: String) {
    core.chiefs().seat(chief, |seat| {
        seat.notes.push((epoch_ms(), text));
        if seat.notes.len() > MOST_NOTES {
            seat.notes.remove(0);
        }
    });
}

#[cfg(test)]
#[path = "chief_tests.rs"]
mod tests;
