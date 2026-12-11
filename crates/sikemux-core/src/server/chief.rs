//! Each project's chief, @Chief: one persistent chat per project that every other agent there
//! works under. It is a chat like any other, on the agent and model a new chat in the project
//! would use, with a seat: a brief from the core and a session kept small. Clients draw its row
//! for every project from the project itself; its chat is made the first time the person opens
//! that row, and its first message is asked for then.
//!
//! The core keeps, for each chief, what its next turn hears and what the person is shown in its
//! chat: never what the person typed, which is read back from the chats' own records.

pub(crate) use super::board::goal::Overrule;
use crate::server::chat_state::ChatParts;
use crate::server::device_view::DeviceViewCore;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::{WorkspaceCore, WorkspaceParts};
pub use sikemux_calls::chief::{
    OpenChiefParams, OpenSpaceChiefParams, OpenedChief, OpenedSpaceChief, SpaceHome,
};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::sessions::asked::may_hold_secret;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::calls::{CallOpened, CallState, PersonCall};
use sikemux_view::chat::{ChiefWeek, ClosedCard, DecidedLine, OverruledDecision, RuleChange};
use sikemux_view::slice::Decision;
use sikemux_view::turn::TurnPhase;
use sikemux_view::workspace::ProjectInfo;
use sikemux_wire::protocol::ChatContext;

use super::chat::feed::Feed;
use super::chat::reset::{calendar, WallClock, Zone};
use super::chat::{Chat, ChatCommand, Whose};
use super::kept::Kept;
use super::launching::{self, Launch};
use super::{Core, CoreResult};

const FILE: &str = "chiefs.json";
/// Being with the chief again this soon after the last time is not written down again.
const WITH_STEP_MS: u64 = 60_000;
/// What a turn's digest holds at most, so it stays a few hundred tokens with twenty agents.
const DIGEST_CHARS: usize = 4_000;
/// What of one agent's or the person's words a digest line quotes.
const LONGEST_QUOTE: usize = 200;
/// Sikemux's own notes kept for a chief at most, newest kept.
const MOST_NOTES: usize = 20;
/// Chats noted as their agents went to sleep, and lines kept for the chief's chat, at most.
const MOST_FEEDS: usize = 40;
const MOST_ROWS: usize = 20;
const MOST_OPENED: usize = 4;

/// Minimal kernel identity and safety contract for `@Chief`; behavioral delegation coaching lives
/// in the editable `sikemux-chief` default skill.
pub(crate) const SEAT: &str = "You are @Chief, this project's chief in Sikemux. The person talks to you; every other agent in the project works under you.

- Never ask the person for a blocker, credential, access, manual step, or decision in plain chat prose: use vault_request for missing credentials, secrets, or details (never tell them to open Settings → Vault or paste secrets), sign_in for connector sign-ins, and ask (<=80 visible words / 520 chars; link detail in page) for decisions or manual steps only they can do.
- Pass work: true on agent_spawn or agent_send only when starting work the person asked for in this turn.
- Never report work as done unless Sikemux's state line for that work says so.";

/// What the chief is handed as it starts: kernel contract, editable `sikemux-chief` skill, then
/// the project's or space's rules and knowledge.
pub(crate) fn brief(core: &Core, cwd: &std::path::Path) -> String {
    let mut parts = if let Some(space) = space_for_home_cwd(core, cwd) {
        let projects = core.workspaces().projects_in_space(&space.id);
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
                 - Use agent_list to inspect agents across all projects in this space, agent_send to message any of them, and agent_spawn (passing project: \"<name or path>\" to target a specific project in this space) to delegate work.\n\
                 - Keep space-level goals, preferences, style, and resources in memory (scope: \"space\") and shared space artifacts (scope: \"space\").\n\
                 - Never leak org-bound work rules or secrets into personal spaces, or personal vault secrets into work org shares.\n\
                 - Never ask the person for a blocker, credential, access, manual step, or decision in plain chat prose: use vault_request for missing credentials, secrets, or details (never tell them to open Settings -> Vault or paste secrets), sign_in for connector sign-ins, and ask (<=80 visible words / 520 chars; link detail in page) for decisions or manual steps only they can do.\n\
                 - Pass work: true on agent_spawn or agent_send only when starting work the person asked for in this turn.\n\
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

/// What the core keeps for the project's chiefs, saved, by chief: see [`Seat`]; and each
/// Overrule the person made, by the decision it overruled.
pub(crate) struct Chiefs {
    kept: Kept,
    state: Mutex<Saved>,
    /// The rule lines put in an agent's own chat, where a project has no chief, by their key.
    lines_in_chats: Mutex<HashMap<String, (String, RuleChange)>>,
    /// Digests handed to a chief's turn that have not yet been confirmed delivered.
    in_flight_digest: Mutex<HashMap<String, PendingDigest>>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    seats: HashMap<String, Seat>,
    overrules: HashMap<String, Overrule>,
    /// Lines the core keeps in agents' own chats, by agent: each decision it recorded itself,
    /// as decided or as overruled.
    #[serde(default)]
    lines: HashMap<String, Vec<Row>>,
    /// The last page each agent showed, and when, which a call about its work links.
    #[serde(default)]
    last_pages: HashMap<String, (LastPage, u64)>,
    /// The files and diffs each agent opened lately, newest last, with when.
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

/// What the core keeps for one chief.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Seat {
    /// The project, by id.
    project: String,
    /// When the person was last with it, with their window in front.
    with: u64,
    /// When the person last wrote to it.
    #[serde(default)]
    wrote_at: u64,
    /// The weeks, by when each began, in which the person was with it, the latest two.
    with_weeks: Vec<u64>,
    /// It was asked for its first message.
    greeted: bool,
    /// When its last turn took the digest.
    digested: u64,
    /// The chats, as agent and feed, that its project's agents went to sleep on since its last
    /// digest: where to read what the person typed to them. Ids only, never words.
    feeds: Vec<(String, String)>,
    /// The agents of its project the person wrote to since its last digest: only their chats
    /// are read for it.
    wrote: Vec<String>,
    /// What Sikemux has to tell it with its next turn, and when.
    notes: Vec<(u64, String)>,
    /// Lines of its chat the core keeps until the person has seen them or they are done with,
    /// put in its chat again when it opens on another feed.
    rows: Vec<Row>,
    /// When the last week it counted began.
    counted: u64,
    /// What it was last told it can start workers on, and when.
    #[serde(default)]
    can_start: Option<(String, u64)>,
    /// Last-told plan quota readings per CLI, and when.
    #[serde(default)]
    quota_told: Option<(QuotaSnapshot, u64)>,
    /// Standing roles it was last told of, and when.
    #[serde(default)]
    standing_roles: Option<(String, u64)>,
    /// Linked hosts band summary last told, and when.
    #[serde(default)]
    hosts_told: Option<(String, u64)>,
    /// Sibling workspace directory last told, and when.
    #[serde(default)]
    workspace_dir: Option<(String, u64)>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    /// What it is about, so a later one replaces it or Undo lets it go.
    key: String,
    update: Value,
    /// When it was first put in the chat, which it keeps when it is put there again.
    at: u64,
    /// The feed it was last put on.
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
        vec![tokio::spawn(count_weeks(core.clone()))]
    }

    fn flush(&self) {
        self.kept.flush();
    }
}

/// Every project's chief, by agent id.
pub(crate) fn all(core: &Core) -> HashSet<String> {
    core.workspaces().chiefs()
}

/// When the person last wrote to the chief, if ever.
pub(crate) fn person_wrote_at(core: &Core, chief: &str) -> Option<u64> {
    (core.chiefs().read(chief, |seat| seat.wrote_at)).filter(|at| *at > 0)
}

/// Whether `agent_id` is a project's chief.
pub(crate) fn is_chief(core: &Core, agent_id: &str) -> bool {
    core.workspaces().is_chief(agent_id)
}

/// Each project's chief whose chat is open, by the project's id. A chief closed hears nothing.
pub(crate) fn seated(core: &Core) -> HashMap<String, String> {
    (core.workspaces().projects().into_iter())
        .filter_map(|project| Some((project.id, project.chief?)))
        .filter(|(_, chief)| core.workspaces().agent(chief).is_some())
        .collect()
}

/// The chief over `agent_id`, when its project (or its space entourage) has one open other than
/// the agent itself.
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

/// The chief's seat, made the first time.
fn ensure_seat(core: &Core, chief: &str, project: &str) {
    if core.chiefs().read(chief, |_| ()).is_some() {
        return;
    }
    let now = epoch_ms();
    let mut seat = Seat {
        project: project.to_owned(),
        digested: now,
        counted: week_began(now).unwrap_or_default(),
        ..Seat::default()
    };
    be_with(&mut seat, now);
    core.chiefs().change(|saved| {
        saved.seats.entry(chief.to_owned()).or_insert(seat);
    });
}

/// Opens a project's chief, as the person opening its row or writing to it does: made the
/// first time, waiting for the person, and brought back as itself after a close.
pub(crate) async fn open(core: &Arc<Core>, params: OpenChiefParams) -> CoreResult<OpenedChief> {
    static OPENING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one_at_a_time = OPENING.lock().await;
    let project = (core.workspace_view().projects.into_iter())
        .find(|project| project.id == params.project)
        .ok_or("that project is not on this host")?;
    if let Some(home) = &project.chief_home {
        return Err(format!(
            "@Chief of this project lives on {}; open it there",
            home.host_name
        )
        .into());
    }
    let agent_id = seat(core, &project).await?;
    if let Some(text) = greeting(core, &project, &agent_id) {
        let ask = ChatCommand::Prompt {
            message_id: None,
            text: String::new(),
            paths: Vec::new(),
            context: vec![crate::sessions::for_agent::sikemux_context(
                "first-message",
                "Your first message",
                &text,
            )],
            shown: true,
            whose: Whose::NOT_PERSON,
        };
        let sent = core
            .chats()
            .running(&agent_id)
            .and_then(|chat| chat.send(ask));
        if let Err(error) = sent {
            eprintln!("sikemux core: the chief was not asked for its first message: {error}");
        }
    }
    Ok(OpenedChief { agent_id })
}

/// Ensures the managed non-git entourage home directory and backing project exist for a Space.
pub(crate) fn ensure_space_home(
    core: &Core,
    params: OpenSpaceChiefParams,
) -> CoreResult<SpaceHome> {
    let home = core.workspaces().ensure_space_home(&params.space)?;
    super::memory::rekey(core, &[]);
    Ok(SpaceHome {
        project: home.id,
        path: home.path.to_string_lossy().into_owned(),
    })
}

/// Opens a Space's top-level entourage `@Chief`, creating its managed folder (`data_dir/spaces/<id>`)
/// and backing Space home if needed.
pub(crate) async fn open_space(
    core: &Arc<Core>,
    params: OpenSpaceChiefParams,
) -> CoreResult<OpenedSpaceChief> {
    let home = ensure_space_home(core, params)?;
    let opened = open(
        core,
        OpenChiefParams {
            project: home.project.clone(),
        },
    )
    .await?;
    Ok(OpenedSpaceChief {
        project: home.project,
        path: home.path,
        agent_id: opened.agent_id,
    })
}

/// Opens the project's chief here after its home host was lost, with `standing`, what its home
/// last sent of where it stood, as its first message in place of the greeting.
pub(crate) async fn take_over(
    core: &Arc<Core>,
    project: &ProjectInfo,
    standing: Vec<ChatContext>,
) -> CoreResult<String> {
    let chief = project
        .chief
        .clone()
        .ok_or("the project has no chief here")?;
    ensure_seat(core, &chief, &project.id);
    core.chiefs().seat(&chief, |seat| seat.greeted = true);
    let agent_id = seat(core, project).await?;
    let ask = ChatCommand::Prompt {
        message_id: None,
        text: String::new(),
        paths: Vec::new(),
        context: standing,
        shown: true,
        whose: Whose::NOT_PERSON,
    };
    core.chats()
        .running(&agent_id)
        .and_then(|chat| chat.send(ask))?;
    Ok(agent_id)
}

pub(crate) async fn seat_project(core: &Arc<Core>, project: &ProjectInfo) -> CoreResult<String> {
    let agent_id = seat(core, project).await?;
    ensure_seat(core, &agent_id, &project.id);
    Ok(agent_id)
}

/// The project's chief, open: itself while it is, taken up again as itself after a close,
/// else made, waiting for the person.
async fn seat(core: &Arc<Core>, project: &ProjectInfo) -> CoreResult<String> {
    match &project.chief {
        Some(chief) if core.workspaces().agent(chief).is_some() => Ok(chief.clone()),
        Some(chief) if core.names().ran_session(chief).is_some() => {
            launching::reopen_agent(core, chief.clone())
                .await
                .map(|taken| taken.agent_id)
        }
        Some(chief) => make(core, project, chief.clone()).await,
        None => {
            let chief = super::names::new_agent_id();
            let heard = (project.identity.as_deref())
                .map_or(0, |identity| core.hosts().copies.chief_count(identity));
            let count = project.chief_count.max(heard) + 1;
            core.workspaces().set_chief(&project.id, &chief, count)?;
            make(core, project, chief).await
        }
    }
}

/// Starts the chief's chat on the launcher a new chat in the project would use, waiting for
/// the person.
async fn make(core: &Arc<Core>, project: &ProjectInfo, chief: String) -> CoreResult<String> {
    let launcher = (project.launcher.clone()).ok_or("no agent here can run it")?;
    let kind = super::workspace::LauncherId::parse(&launcher)
        .kind
        .to_owned();
    let pick = core.workspaces().model_pick(&kind).unwrap_or_default();
    core.names()
        .name_chief(&chief, &core.workspaces().project_of(&project.path));
    let chosen = Launch {
        agent_id: chief,
        launcher,
        cwd: project.path.clone(),
        permission_mode: None,
        model: pick.model,
        model_provider: None,
        effort: pick.effort,
        resume_id: None,
        account: None,
        fallbacks: Vec::new(),
        program: None,
        waits_for_person: true,
    };
    let agent_id = chosen.agent_id.clone();
    launching::start(core, None, chosen).await?;
    Ok(agent_id)
}

/// Its first message, the first time the person opens a chief whose chat has had no turn.
/// Tested and marked under the lock [`open`] holds, so two opens at once greet once.
fn greeting(core: &Core, project: &ProjectInfo, chief: &str) -> Option<String> {
    ensure_seat(core, chief, &project.id);
    let fresh = core
        .chats()
        .get(chief)
        .is_some_and(|chat| !chat.has_answered() && !chat.working());
    let greet = core.chiefs().seat(chief, |seat| {
        let greet = fresh && !seat.greeted;
        seat.greeted = true;
        if greet {
            seat.with = epoch_ms();
        }
        greet
    })?;
    if !greet {
        return None;
    }
    let path = project.path.to_string_lossy().into_owned();
    let now = epoch_ms();
    let turns = super::turn_state::all(core);
    let calls = super::person_calls::shown(core);
    let (watched_ids, watched_paths): (HashSet<String>, HashSet<String>) =
        scope_projects_of_chief(core, project);
    let project_names = core.workspaces().project_names();
    let open: Vec<String> = (core.workspaces().agent_projects().into_iter())
        .filter(|(agent, id)| watched_ids.contains(id) && agent != chief)
        .map(|(agent, id)| {
            let title = core.workspaces().title(&agent).unwrap_or_default();
            let stands = turns.get(&agent).map_or_else(
                || "not started".to_owned(),
                |turn| super::chat::cap::standing(turn, now),
            );
            let asks: Vec<String> = (calls.iter())
                .filter(|call| {
                    watched_paths.contains(&call.project) && call.state == CallState::Open
                })
                .filter(|call| call.asker.agent_id == agent)
                .map(|call| format!("asks the person {}", quoted(&call.question)))
                .collect();
            let asks = match asks.is_empty() {
                true => String::new(),
                false => format!("; {}", asks.join("; ")),
            };
            let proj_tag = if project.space_home && id != project.id {
                project_names
                    .get(&id)
                    .map(|name| format!(" [{}]", crate::text::one_line(name)))
                    .unwrap_or_default()
            } else {
                String::new()
            };
            format!(
                "- {}{proj_tag}, titled {}: {}{asks}",
                called(core, &agent),
                quoted(&title),
                quoted(&stands)
            )
        })
        .collect();
    let _ = path;
    let role_label = if project.space_home {
        format!(
            "@Chief of the {} space",
            crate::text::one_line(&project.name)
        )
    } else {
        format!("@Chief of {}", crate::text::one_line(&project.name))
    };
    Some(format!(
        "The person has opened you, {role_label}, for the first time. Write them your first message: \
         say who you are, how many chats are open here and how they stand, what waits on them \
         first in the words of what was asked, then one line for each of the rest. Ask nothing you \
         could decide, close nobody's chat, and say their chats stay where they are and that they \
         can still talk to any of them. The open chats, as Sikemux has them, each chat's title and \
         state quoted as its agent wrote them:\n{}",
        if open.is_empty() {
            "- none".to_owned()
        } else {
            open.join("\n")
        }
    ))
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

/// `text` an agent or the person wrote, on one line, cut, in quotes: never a line of its own.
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

/// The person wrote to `agent_id` themselves. Written to a chief, they are with it; written to
/// another agent, its chief's next digest reads that chat.
pub(crate) fn person_wrote(core: &Core, agent_id: &str) {
    super::sign_in_asks::moved_on(core, agent_id);
    if !is_chief(core, agent_id) {
        let Some(chief) = chief_over(core, agent_id) else {
            return;
        };
        let known = core
            .chiefs()
            .read(&chief, |seat| {
                seat.wrote.iter().any(|wrote| wrote == agent_id)
            })
            .unwrap_or(true);
        if !known {
            core.chiefs()
                .seat(&chief, |seat| seat.wrote.push(agent_id.to_owned()));
        }
        return;
    }
    let now = epoch_ms();
    core.chiefs().seat(agent_id, |seat| seat.wrote_at = now);
    core.hosts().copies.wake.now();
    let moved = core.chiefs().read(agent_id, |seat| {
        now.saturating_sub(seat.with) >= WITH_STEP_MS
    });
    if moved == Some(true) {
        core.chiefs().seat(agent_id, |seat| be_with(seat, now));
    }
}

fn be_with(seat: &mut Seat, now: u64) {
    seat.with = now;
    if let Some(week) = week_began(now).filter(|week| !seat.with_weeks.contains(week)) {
        seat.with_weeks.push(week);
        if seat.with_weeks.len() > 2 {
            seat.with_weeks.remove(0);
        }
    }
}

/// A chat went to sleep: where its record is, for its chief's next digest.
pub(crate) fn chat_rested(core: &Core, agent_id: &str, feed: &str) {
    let Some(chief) = chief_over(core, agent_id) else {
        return;
    };
    let noted = (agent_id.to_owned(), feed.to_owned());
    let known = core
        .chiefs()
        .read(&chief, |seat| seat.feeds.contains(&noted))
        .unwrap_or(true);
    if !known {
        core.chiefs().seat(&chief, |seat| {
            seat.feeds.push(noted);
            if seat.feeds.len() > MOST_FEEDS {
                seat.feeds.remove(0);
            }
        });
    }
}

/// Sikemux tells the chief `text` with its next turn.
fn note(core: &Core, chief: &str, text: String) {
    core.chiefs().seat(chief, |seat| {
        seat.notes.push((epoch_ms(), text));
        if seat.notes.len() > MOST_NOTES {
            seat.notes.remove(0);
        }
    });
}

/// Puts `update` in the chief's chat, open or asleep, and keeps it, under `key`, until it is done
/// with: a chat that opens on another feed, after a restart, gets it again.
fn put_row(core: &Core, chief: &str, key: String, update: Value) {
    let feed = core.chats().heard(chief);
    let at = epoch_ms();
    let row = Row {
        key,
        update: update.clone(),
        at,
        feed: feed.as_ref().map(|feed| feed.id().to_owned()),
    };
    core.chiefs().change(|saved| {
        let Some(seat) = saved.seats.get_mut(chief) else {
            return;
        };
        seat.rows.retain(|kept| kept.key != row.key);
        seat.rows.push(row);
        while seat.rows.len() > MOST_ROWS {
            let first = |going: &dyn Fn(&Row) -> bool| seat.rows.iter().position(going);
            let gone = first(&|row| row.key == "week").unwrap_or(0);
            seat.rows.remove(gone);
        }
    });
    if let Some(feed) = feed {
        emit_row(&feed, chief, update, at);
    }
}

/// The chief's chat is ready and its saved history shown: the lines it keeps that this feed has
/// not had go at its end, each under the time it was first made.
pub(crate) fn chat_ready(core: &Core, chat: &Chat) {
    if *chat.saved_reading.borrow() {
        return;
    }
    rows_missing(core, chat.agent_id(), &chat.feed);
}

/// The lines kept for `agent` that `feed` has not had go at its end, each under the time it was
/// first made.
pub(crate) fn rows_missing(core: &Core, agent: &str, feed: &Arc<Feed>) {
    let id = feed.id().to_owned();
    let missing: Vec<(Value, u64)> = {
        let mut saved = core.chiefs().state.locked();
        let saved = &mut *saved;
        let seat_rows = (saved.seats.get_mut(agent)).map(|seat| &mut seat.rows);
        let mut lines = saved.lines.get_mut(agent);
        if let Some(lines) = lines.as_deref_mut() {
            lines.retain(|row| !row.key.starts_with("page|"));
        }
        let missing: Vec<(Value, u64)> = (seat_rows.into_iter().chain(lines))
            .flat_map(|rows| rows.iter_mut())
            .filter(|row| row.feed.as_deref() != Some(id.as_str()))
            .map(|row| {
                row.feed = Some(id.clone());
                (row.update.clone(), row.at)
            })
            .collect();
        if !missing.is_empty() {
            core.chiefs().kept.save_soon(&*saved);
        }
        missing
    };
    for (update, at) in missing {
        emit_row(feed, agent, update, at);
    }
}

/// The lines kept for `agent` that were put on feed `from` count as on `to`, which holds them.
pub(crate) fn feed_moved(core: &Core, agent: &str, from: &str, to: &str) {
    core.chiefs().change(|saved| {
        let seat_rows = (saved.seats.get_mut(agent)).map(|seat| &mut seat.rows);
        let lines = saved.lines.get_mut(agent);
        for row in (seat_rows.into_iter().chain(lines)).flat_map(|rows| rows.iter_mut()) {
            if row.feed.as_deref() == Some(from) {
                row.feed = Some(to.to_owned());
            }
        }
    });
}

fn emit_row(feed: &Arc<Feed>, agent: &str, mut update: Value, at: u64) {
    sikemux_fold::update::stamp_replayed(&mut update, Some(at), false);
    let session = (feed.start()).map_or_else(|| agent.to_owned(), |start| start.session_id);
    feed.emit(
        sikemux_fold::ChatEventKind::SessionUpdate,
        json!({ "sessionId": session, "update": update }),
    );
}

/// What the chief's turn starts with, for the agent only: what it can start workers on, when its
/// session has not been told that yet, then the facts since its last digest as one compact
/// block, left out when nothing happened. The person's words are read back from the chats'
/// records and sit apart from what agents wrote, which is always quoted and named as theirs.
/// The reading runs off the threads that serve chats.
pub(crate) async fn digest(core: &Arc<Core>, chief: &str) -> Vec<ChatContext> {
    if !is_chief(core, chief) {
        return Vec::new();
    }
    let (core, chief) = (core.clone(), chief.to_owned());
    super::connection::blocking(move || {
        let digest = digest_now(&core, &chief);
        Ok(can_start_untold(&core, &chief)
            .into_iter()
            .chain(standing_roles_untold(&core, &chief))
            .chain(hosts_untold(&core, &chief))
            .chain(workspace_directory_untold(&core, &chief))
            .chain(digest)
            .collect())
    })
    .await
    .unwrap_or_default()
}

/// Strips volatile quota freshness/room text so `can-start` dedup only fires when the actual
/// set of startable CLIs, providers, or offered models changes.
fn can_start_key(text: &str) -> String {
    text.lines()
        .map(|line| {
            let clean = line.replace(" (stale)", "");
            if let Some((before, after)) = clean.split_once("; left: ") {
                if let Some((_, rest)) = after.split_once("):") {
                    return format!("{before}):{rest}");
                }
            }
            clean
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Static model/provider catalog (deduped against `forgot_at`) plus a concise 1-line plan room
/// update only when quota crosses a threshold or shifts meaningfully.
fn can_start_untold(core: &Core, chief: &str) -> Vec<ChatContext> {
    let project = project_of_chief(core, chief).map(|project| project.path);
    let catalog = super::can_start::for_chief(core, project.as_deref().unwrap_or(Path::new("")));
    let static_text: String = catalog
        .static_contexts
        .iter()
        .map(|context| context.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let static_key = can_start_key(&static_text);
    let forgot = (core.chats().get(chief)).map_or(0, |chat| chat.meter.forgot_at());
    let now = epoch_ms();
    let outcome = core.chiefs().seat(chief, |seat| {
        let catalog_told = (seat.can_start.as_ref())
            .is_some_and(|(was, at)| can_start_key(was) == static_key && *at > forgot);
        if !catalog_told {
            seat.can_start = Some((static_key.clone(), now));
        }
        let fresh_quota = seat.quota_told.as_ref().is_none_or(|(_, at)| *at <= forgot);
        let mut told_map = match &seat.quota_told {
            Some((map, at)) if *at > forgot => map.clone(),
            _ => std::collections::BTreeMap::new(),
        };
        let mut changed = Vec::new();
        for (idx, room) in catalog.rooms.iter().enumerate() {
            let prev = told_map.get(&room.cli).map(Vec::as_slice);
            if super::can_start::quota_changed(prev, &room.accounts) {
                changed.push(idx);
                told_map.insert(room.cli.clone(), room.accounts.clone());
            }
        }
        told_map.retain(|cli, _| catalog.rooms.iter().any(|room| room.cli == *cli));
        if !changed.is_empty() || fresh_quota {
            seat.quota_told = Some((told_map, now));
        }
        (catalog_told, changed)
    });
    let (catalog_told, changed) = match outcome {
        Some(outcome) => outcome,
        None => (false, (0..catalog.rooms.len()).collect()),
    };
    let mut contexts = if catalog_told {
        Vec::new()
    } else {
        catalog.static_contexts
    };
    let changed_rooms: Vec<&super::can_start::AgentRoom> = changed
        .into_iter()
        .filter_map(|idx| catalog.rooms.get(idx))
        .collect();
    contexts.extend(super::can_start::room_context(&changed_rooms));
    contexts
}

/// The agents of the chief's project hired for a standing role, deduped against `forgot_at`.
fn standing_roles_untold(core: &Core, chief: &str) -> Option<ChatContext> {
    const STANDING_ROLES_CHARS: usize = 600;
    let project = core.names().get(chief)?.project;
    let open = core.open_agents();
    let roles: Vec<String> = (core.names().roles_in(&project).into_iter())
        .filter(|(agent, _, _)| open.contains(agent))
        .map(|(_, name, role)| format!("@{name}: {role}"))
        .collect();
    if roles.is_empty() {
        core.chiefs().seat(chief, |seat| {
            seat.standing_roles = None;
        });
        return None;
    }
    let text = crate::text::clipped(&roles.join("; "), STANDING_ROLES_CHARS);
    let forgot = (core.chats().get(chief)).map_or(0, |chat| chat.meter.forgot_at());
    let now = epoch_ms();
    let told = core.chiefs().seat(chief, |seat| {
        let told =
            (seat.standing_roles.as_ref()).is_some_and(|(was, at)| *was == text && *at > forgot);
        if !told {
            seat.standing_roles = Some((text.clone(), now));
        }
        told
    });
    (told != Some(true)).then(|| {
        crate::sessions::for_agent::sikemux_context("standing-roles", "Standing roles", &text)
    })
}

/// Band-transition-only linked hosts summary, deduped against `forgot_at` so prompt caches stay
/// stable and @Chief only hears connect/disconnect or pressure-band transitions.
fn hosts_untold(core: &Core, chief: &str) -> Option<ChatContext> {
    use super::hosts::machine::{status_here, HostStatus, PROTOCOL_GEN};
    const GIB: u64 = 1 << 30;
    const HOSTS_CHARS: usize = 900;

    let links = core.remote().links();
    if links.is_empty() {
        core.chiefs().seat(chief, |seat| {
            seat.hosts_told = None;
        });
        return None;
    }
    let band_line = |name: &str, status: &HostStatus| -> String {
        let total_gb = (status.memory_total + GIB / 2) / GIB;
        let mut parts = vec![
            format!("{}/{}", status.os, status.arch),
            format!("{}c", status.cores),
            format!("{total_gb}GB"),
        ];
        if !status.capabilities.is_empty() {
            parts.push(status.capabilities.join("/"));
        }
        let key_tools: Vec<&str> = status
            .tools
            .iter()
            .filter(|tool| {
                matches!(
                    tool.as_str(),
                    "cargo" | "node" | "docker" | "kache" | "sccache"
                )
            })
            .map(String::as_str)
            .collect();
        if !key_tools.is_empty() {
            parts.push(format!("tools:{}", key_tools.join("/")));
        }
        if !status.clis.is_empty() {
            let clis = status
                .clis
                .iter()
                .map(|entry| {
                    let band = match entry.room_pct {
                        0 => "exhausted",
                        1..=20 => "low",
                        _ => "ok",
                    };
                    format!("{}:{band}", entry.cli)
                })
                .collect::<Vec<_>>()
                .join(",");
            parts.push(format!("clis:{clis}"));
        }
        if let Some(hint) = status.pressure_hint() {
            parts.push(format!("pressure:{hint}"));
        }
        if status.protocol_gen != PROTOCOL_GEN {
            parts.push(format!("update-peer:gen{}", status.protocol_gen));
        }
        format!("{name} ({})", parts.join(", "))
    };
    let mut lines = vec![band_line("this", &status_here(core))];
    let mut sorted_links = links;
    sorted_links.sort_by(|a, b| a.name.cmp(&b.name));
    for link in sorted_links {
        if core.hosts().is_connected(&link.id) {
            if let Some(status) = core.hosts().machines.get(&link.id) {
                lines.push(band_line(&link.name, &status));
            } else if let Some(gen) = core.hosts().machines.incompatible_gen(&link.id) {
                lines.push(format!("{} (connected, update-peer:gen{gen})", link.name));
            } else {
                lines.push(format!("{} (connected, {})", link.name, link.platform));
            }
        } else {
            lines.push(format!("{} (away)", link.name));
        }
    }
    let text = crate::text::clipped(&lines.join("; "), HOSTS_CHARS);
    let forgot = (core.chats().get(chief)).map_or(0, |chat| chat.meter.forgot_at());
    let now = epoch_ms();
    let told = core.chiefs().seat(chief, |seat| {
        let told = (seat.hosts_told.as_ref()).is_some_and(|(was, at)| *was == text && *at > forgot);
        if !told {
            seat.hosts_told = Some((text.clone(), now));
        }
        told
    });
    (told != Some(true))
        .then(|| crate::sessions::for_agent::sikemux_context("hosts", "Linked hosts", &text))
}

pub(crate) const WORKSPACE_DIR_CHARS: usize = 1_200;

/// Renders the sibling project directory block injected for a `@Chief` in `space`.
/// Excludes `exclude_project` (a project's own card) and enforces strict org-space isolation.
pub(crate) fn format_workspace_directory(
    core: &Core,
    space: &sikemux_view::workspace::SpaceInfo,
    exclude_project: Option<&ProjectInfo>,
) -> Option<String> {
    let mut seen_paths: HashSet<std::path::PathBuf> = HashSet::new();
    let exclude_id = exclude_project.map(|project| {
        seen_paths.insert(project.path.clone());
        project.id.as_str()
    });
    let mut siblings: Vec<(bool, Option<String>, ProjectInfo)> = Vec::new();

    for member in core.workspaces().projects_in_space(&space.id) {
        if exclude_id == Some(member.id.as_str()) || !seen_paths.insert(member.path.clone()) {
            continue;
        }
        siblings.push((false, None, member));
    }

    if space.org_id.is_none() {
        for other_id in &space.overlap_spaces {
            if other_id == &space.id {
                continue;
            }
            let Some(other) = core.workspaces().space_info(other_id) else {
                continue;
            };
            if other.org_id.is_some() {
                continue;
            }
            for member in core.workspaces().projects_in_space(&other.id) {
                let member_path = member.path.to_string_lossy();
                if super::shares::effective_shared_org(core, &member_path).is_some() {
                    continue;
                }
                if exclude_id == Some(member.id.as_str()) || !seen_paths.insert(member.path.clone())
                {
                    continue;
                }
                siblings.push((true, Some(other.name.clone()), member));
            }
        }
    }

    if siblings.is_empty() {
        return None;
    }

    siblings.sort_by(|(a_ov, _, a), (b_ov, _, b)| {
        a_ov.cmp(b_ov)
            .then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
            .then_with(|| a.path.cmp(&b.path))
    });

    let space_name = crate::text::one_line(&space.name);
    let header = format!(
        "Workspace \"{space_name}\" sibling projects (consult read-only with agent_read(agent: \"chief:<project>\", question: \"...\") before proposing overlapping domains, brands, APIs, or shared assets):"
    );
    let mut out = header;
    let total = siblings.len();
    let mut included = 0usize;
    for (idx, (_, overlap_name, sibling)) in siblings.iter().enumerate() {
        let card = super::project_cards::card_for(core, sibling);
        let line =
            super::project_cards::format_directory_line(&card, false, overlap_name.as_deref());
        let remaining = total.saturating_sub(idx + 1);
        let suffix_reserve = if remaining > 0 {
            format!("\n+{remaining} more via agent_list(allProjects: true)")
                .chars()
                .count()
        } else {
            0
        };
        let candidate_chars = out.chars().count() + 1 + line.chars().count() + suffix_reserve;
        if candidate_chars > WORKSPACE_DIR_CHARS {
            break;
        }
        out.push('\n');
        out.push_str(&line);
        included += 1;
    }
    let omitted = total.saturating_sub(included);
    if omitted > 0 {
        let more = format!("\n+{omitted} more via agent_list(allProjects: true)");
        if out.chars().count() + more.chars().count() <= WORKSPACE_DIR_CHARS {
            out.push_str(&more);
        }
    }
    let text = if out.chars().count() > WORKSPACE_DIR_CHARS {
        crate::text::clipped(&out, WORKSPACE_DIR_CHARS)
    } else {
        out
    };
    Some(text)
}

/// Cache-stable sibling project directory for a chief's Space (plus opt-in non-org overlap
/// spaces), deduped against `forgot_at` and hard-capped at `WORKSPACE_DIR_CHARS`.
pub(crate) fn workspace_directory_untold(core: &Core, chief: &str) -> Option<ChatContext> {
    let project = project_of_chief(core, chief)?;
    let Some(space) = core.workspaces().space_of_path(&project.path) else {
        core.chiefs().seat(chief, |seat| {
            seat.workspace_dir = None;
        });
        return None;
    };
    let Some(text) = format_workspace_directory(core, &space, Some(&project)) else {
        core.chiefs().seat(chief, |seat| {
            seat.workspace_dir = None;
        });
        return None;
    };

    ensure_seat(core, chief, &project.id);
    let forgot = (core.chats().get(chief)).map_or(0, |chat| chat.meter.forgot_at());
    let now = epoch_ms();
    let told = core.chiefs().seat(chief, |seat| {
        let told =
            (seat.workspace_dir.as_ref()).is_some_and(|(was, at)| *was == text && *at > forgot);
        if !told {
            seat.workspace_dir = Some((text.clone(), now));
        }
        told
    });
    (told != Some(true)).then(|| {
        crate::sessions::for_agent::sikemux_context(
            "workspace-directory",
            "Workspace directory",
            &text,
        )
    })
}

/// Confirms or rolls back a chief's in-flight digest depending on whether the prompt was sent.
pub(crate) fn digest_delivered(core: &Core, chief: &str, ok: bool) {
    let Some(pending) = core.chiefs().in_flight_digest.locked().remove(chief) else {
        return;
    };
    if ok {
        let saved = core.chiefs().state.locked();
        core.chiefs().kept.save_soon(&*saved);
        return;
    }
    core.chiefs().seat(chief, |seat| {
        if pending.prev_digested < seat.digested {
            seat.digested = pending.prev_digested;
        }
        let mut feeds = pending.feeds;
        feeds.append(&mut seat.feeds);
        if feeds.len() > MOST_FEEDS {
            let over = feeds.len() - MOST_FEEDS;
            feeds.drain(..over);
        }
        seat.feeds = feeds;
        let mut wrote = pending.wrote;
        for agent in seat.wrote.drain(..) {
            if !wrote.contains(&agent) {
                wrote.push(agent);
            }
        }
        seat.wrote = wrote;
        let mut notes = pending.notes;
        notes.append(&mut seat.notes);
        if notes.len() > MOST_NOTES {
            let over = notes.len() - MOST_NOTES;
            notes.drain(..over);
        }
        seat.notes = notes;
    });
}

fn digest_now(core: &Core, chief: &str) -> Option<ChatContext> {
    let project = project_of_chief(core, chief)?;
    ensure_seat(core, chief, &project.id);
    if core.chiefs().in_flight_digest.locked().contains_key(chief) {
        return None;
    }
    let now = epoch_ms();
    let (since, feeds, wrote, notes) = {
        let mut saved = core.chiefs().state.locked();
        let seat = saved.seats.get_mut(chief)?;
        let since = std::mem::replace(&mut seat.digested, now);
        let feeds = std::mem::take(&mut seat.feeds);
        let wrote = std::mem::take(&mut seat.wrote);
        let notes = std::mem::take(&mut seat.notes);
        core.chiefs().in_flight_digest.locked().insert(
            chief.to_owned(),
            PendingDigest {
                prev_digested: since,
                feeds: feeds.clone(),
                wrote: wrote.clone(),
                notes: notes.clone(),
            },
        );
        (since, feeds, wrote, notes)
    };
    let (watched_ids, watched_paths) = scope_projects_of_chief(core, &project);
    let agents: Vec<String> = (core.workspaces().agent_projects().into_iter())
        .filter(|(agent, id)| watched_ids.contains(id) && agent != chief)
        .map(|(agent, _)| agent)
        .collect();
    let mut agent_lines = Vec::new();
    let turns = super::turn_state::all(core);
    for agent in &agents {
        let Some(turn) = turns.get(agent).filter(|turn| turn.since >= since) else {
            continue;
        };
        let reported =
            super::messages::reported_at(core, agent, chief).is_some_and(|at| at >= turn.since);
        if turn.state == TurnPhase::Working || reported {
            continue;
        }
        let title = core.workspaces().title(agent).unwrap_or_default();
        agent_lines.push((
            turn.since,
            format!(
                "- {} ended a turn on {}. Its state: {}",
                called(core, agent),
                quoted(&title),
                quoted(&super::chat::cap::standing(turn, now))
            ),
        ));
    }
    let mut person_lines = Vec::new();
    let mut quoted_answers: HashSet<(String, String)> = HashSet::new();
    let mut calls = Vec::new();
    for watched in &watched_paths {
        if let Some(history) = super::person_calls::history(core, watched) {
            calls.extend(history);
        }
    }
    let asked_by_chief = |call: &PersonCall| {
        call.asker.agent_id == chief || call.joined.iter().any(|joined| joined.agent_id == chief)
    };
    for call in calls.iter().filter(|call| !asked_by_chief(call)) {
        if call.raised_at >= since && call.state == CallState::Open {
            agent_lines.push((
                call.raised_at,
                format!(
                    "- {} raised a call to the person: {}",
                    called(core, &call.asker.agent_id),
                    quoted(&call.question)
                ),
            ));
        }
        if let Some(answer) = call.answer.as_ref().filter(|answer| answer.at >= since) {
            let asker = called(core, &call.asker.agent_id);
            let question = quoted(&call.question);
            let line = match (answer.option.as_ref(), answer.words.as_ref()) {
                (Some(id), _) => {
                    let picked = (call.options.iter())
                        .find(|option| &option.id == id)
                        .map(|option| format!("picked {}", quoted(&option.label)))
                        .unwrap_or_else(|| "picked an option".to_owned());
                    format!("- answered {asker}'s call {question}: {picked}")
                }
                (None, Some(words))
                    if quoted_answers.insert((call.asker.agent_id.clone(), words.clone())) =>
                {
                    format!(
                        "- answered {asker}'s call {question}: in their words {}",
                        quoted(words)
                    )
                }
                (None, Some(_)) => {
                    format!("- answered {asker}'s call {question}: in the same words")
                }
                (None, None) => format!("- answered {asker}'s call {question}"),
            };
            person_lines.push((answer.at, line));
        }
    }
    let wrote: Vec<String> = (wrote.into_iter())
        .filter(|agent| agents.contains(agent))
        .collect();
    person_lines.extend(typed_since(
        core,
        chief,
        &wrote,
        feeds,
        since,
        &quoted_answers,
    ));
    let notes: Vec<(u64, String)> = (notes.into_iter())
        .map(|(at, text)| (at, format!("- {text}")))
        .collect();
    let sections = [
        (
            "What agents of the project did, their words quoted as they wrote them:",
            agent_lines,
        ),
        ("What the person did, from Sikemux's record:", person_lines),
        ("From Sikemux:", notes),
    ];
    let text = digest_text(sections)?;
    Some(crate::sessions::for_agent::sikemux_context(
        "digest",
        "Since your last turn",
        &text,
    ))
}

/// What the person typed to `wrote`, the project's agents they wrote to since `since`, read
/// back from each chat's record: the running and resting chats, and those `feeds` noted as they
/// went to sleep. A slash command is not counted. What the record marks as typed while a call
/// whose words are never kept was open there is not passed on; nor are words the reader
/// leaves out, though the line says the person wrote.
fn typed_since(
    core: &Core,
    chief: &str,
    wrote: &[String],
    feeds: Vec<(String, String)>,
    since: u64,
    quoted_answers: &HashSet<(String, String)>,
) -> Vec<(u64, String)> {
    let mut feeds: Vec<(String, String)> = (feeds.into_iter())
        .filter(|(agent, _)| wrote.contains(agent))
        .collect();
    for agent in wrote {
        if let Some(feed) = core.chats().heard(agent) {
            feeds.push((agent.clone(), feed.id().to_owned()));
        }
    }
    feeds.sort();
    feeds.dedup();
    let places = core.workspaces().places();
    let said_at = |agent: &str| {
        (places.get(agent))
            .and_then(|(place, _)| place.said_at)
            .unwrap_or(since)
    };
    let mut lines = Vec::new();
    let mut heard: HashSet<String> = HashSet::new();
    for (agent, feed) in &feeds {
        for said in super::why::persons_said_in(core, feed) {
            let Some(at) = said.at.filter(|at| *at >= since) else {
                continue;
            };
            heard.insert(agent.clone());
            if said.command {
                continue;
            }
            let line = match said.words {
                Some(words) if quoted_answers.contains(&(agent.clone(), words.clone())) => format!(
                    "- wrote to {}, the words that answered its call",
                    called(core, agent)
                ),
                Some(words) => format!(
                    "- wrote to {}: {}{}",
                    called(core, agent),
                    quoted(&words),
                    mentioned(core, chief, &said.mentions)
                ),
                None => format!("- wrote to {}", called(core, agent)),
            };
            lines.push((at, line));
        }
    }
    for agent in wrote.iter().filter(|agent| !heard.contains(*agent)) {
        let at = said_at(agent);
        let line = match core.workspaces().in_terminal(agent) {
            true => format!(
                "- wrote to {} in its terminal; Sikemux keeps no record of a terminal's words",
                called(core, agent)
            ),
            false => format!(
                "- wrote to {}; Sikemux could not read the words back",
                called(core, agent)
            ),
        };
        lines.push((at, line));
    }
    lines
}

/// Who each `@` mention in the person's words links to, as `chief` should read it: itself, or
/// another agent, named with its project when that is not the chief's.
fn mentioned(core: &Core, chief: &str, mentions: &[(String, String)]) -> String {
    if mentions.is_empty() {
        return String::new();
    }
    let project = |agent: &str| core.workspaces().agent(agent).map(|agent| agent.project);
    let links: Vec<String> = (mentions.iter())
        .map(|(title, agent)| match agent == chief {
            true => format!("{title} is you"),
            false if project(agent) != project(chief) => {
                let elsewhere = (project(agent).and_then(|id| core.workspaces().project_info(&id)))
                    .map_or_else(|| "another project".to_owned(), |info| info.name);
                format!("{title} is {agent} of {elsewhere}, not you")
            }
            false => format!("{title} is {agent}"),
        })
        .collect();
    format!(" ({})", links.join("; "))
}

/// The digest's sections under their headings, within [`DIGEST_CHARS`]: the oldest lines go
/// first. None when every section is empty.
fn digest_text<const N: usize>(sections: [(&str, Vec<(u64, String)>); N]) -> Option<String> {
    const HEAD: &str = "What happened in the project since your last turn, as Sikemux keeps it.";
    let mut all: Vec<(u64, usize, String)> = (sections.iter().enumerate())
        .flat_map(|(section, (_, lines))| {
            lines
                .iter()
                .map(move |(at, line)| (*at, section, line.clone()))
        })
        .collect();
    if all.is_empty() {
        return None;
    }
    all.sort_by_key(|(at, _, _)| std::cmp::Reverse(*at));
    let headings: usize = (sections.iter())
        .map(|(heading, _)| heading.chars().count() + 2)
        .sum();
    let mut room = DIGEST_CHARS.saturating_sub(HEAD.chars().count() + headings + 40);
    let mut kept = Vec::new();
    let mut left_out = 0;
    for (at, section, line) in all {
        match room.checked_sub(line.chars().count() + 1) {
            Some(left) if left_out == 0 => {
                room = left;
                kept.push((at, section, line));
            }
            _ => left_out += 1,
        }
    }
    kept.sort_by_key(|(at, _, _)| *at);
    let mut text = HEAD.to_owned();
    if left_out > 0 {
        text.push_str(&format!("\n({left_out} earlier lines left out.)"));
    }
    for (index, (heading, _)) in sections.iter().enumerate() {
        let lines: Vec<&String> = (kept.iter())
            .filter(|(_, section, _)| *section == index)
            .map(|(_, _, line)| line)
            .collect();
        if lines.is_empty() {
            continue;
        }
        text.push_str(&format!("\n\n{heading}"));
        for line in lines {
            text.push('\n');
            text.push_str(line);
        }
    }
    Some(text)
}

/// A client put chats on screen: the person is with a chief brought to the front, and the lines
/// kept for its chat until seen are done with.
pub(crate) fn on_screen(core: &Core, agent_ids: &[String], focused: bool) {
    if !focused {
        return;
    }
    let now = epoch_ms();
    for chief in agent_ids.iter().filter(|agent| is_chief(core, agent)) {
        let on_screen = core.chats().heard(chief).map(|feed| feed.id().to_owned());
        let shown = |row: &Row| row.feed.is_some() && row.feed == on_screen;
        if core
            .chiefs()
            .read(chief, |seat| seat.rows.iter().any(shown))
            == Some(true)
        {
            core.chiefs()
                .seat(chief, |seat| seat.rows.retain(|row| !shown(row)));
        }
        let moved = core
            .chiefs()
            .read(chief, |seat| now.saturating_sub(seat.with) >= WITH_STEP_MS);
        if moved == Some(true) {
            core.chiefs().seat(chief, |seat| be_with(seat, now));
        }
    }
}

/// `text` an agent wrote, as Sikemux quotes it in a rule or a line: one sentence of it, on one
/// line, cut, in quotes.
fn first_sentence(text: &str) -> String {
    quoted(&sentence(text))
}

/// The first sentence of `text`, on one line, cut.
fn sentence(text: &str) -> String {
    let line = crate::text::one_line(text);
    let end = line
        .char_indices()
        .find(|(at, c)| {
            matches!(c, '.' | '?' | '!')
                && line.get(at + 1..).is_some_and(|rest| rest.starts_with(' '))
        })
        .map_or(line.len(), |(at, _)| at + 1);
    crate::text::clipped(line.get(..end).unwrap_or(&line), LONGEST_QUOTE)
}

/// The person overruled decision `decision` of `project` (a path), which `told` heard of: a
/// rule now brings decisions like it to them, the chief's chat says so on one line with Undo,
/// and the chief hears it with its next turn.
pub(crate) fn overruled(
    core: &Core,
    project: &str,
    goal: Option<u64>,
    decision: (u64, &str),
    told: Vec<String>,
) {
    let (id, text) = decision;
    let named = match goal {
        Some(goal) => format!("decision {id} of goal #{goal}"),
        None => format!("decision {id} of the project"),
    };
    let said = first_sentence(text);
    let kept = format!(
        "Decisions like the person's overruled {named} are theirs to make: raise them as a call. It read, as an agent wrote it: {said}"
    );
    let words = crate::text::one_line(&kept);
    let rule = super::memory::keep_persons_rule(core, project, kept)
        .inspect_err(|error| eprintln!("sikemux core: an Overrule kept no rule: {error}"))
        .ok();
    core.chiefs().change(|saved| {
        let overrule = Overrule { rule, words, told };
        saved
            .overrules
            .insert(overrule_key(project, goal, id), overrule);
    });
    let title = match rule {
        Some(_) => "Overruled. Decisions like this come to you from now on",
        None => "Overruled",
    };
    let (org, waiting) =
        (rule.map(|rule| super::memory::kept_for_org(core, project, rule))).unwrap_or_default();
    let shown = OverruledDecision {
        project: project.to_owned(),
        goal,
        decision: id,
        text: sentence(text),
        rule,
        org,
        waiting,
        undone: false,
        still_kept: false,
        stopped_auto: false,
    };
    let update = sikemux_fold::update::overruled_notice(title, shown);
    decided_line_moved(core, project, goal, id, &update);
    let Some(chief) = chief_at(core, project) else {
        return;
    };
    put_row(
        core,
        &chief,
        format!("overrule|{}", overrule_key(project, goal, id)),
        update,
    );
    let from_now_on = match rule {
        Some(_) => " Decisions like it are theirs from now on: raise them as a call.",
        None => "",
    };
    note(
        core,
        &chief,
        format!("The person overruled {named}, which an agent wrote as {said}.{from_now_on}"),
    );
}

/// The board closed card `card` of `project` (a path) by itself, as the project's check passed on
/// `commit`: the chief's chat says so on one line with Undo.
pub(crate) fn card_closed(core: &Core, project: &str, card: u64, title: &str, commit: &str) {
    let Some(chief) = chief_at(core, project) else {
        return;
    };
    let line = ClosedCard {
        project: project.to_owned(),
        card,
        title: title.to_owned(),
        commit: commit.to_owned(),
        reopened: false,
    };
    let update = sikemux_fold::update::closed_card_notice("Closed by itself", line);
    put_row(core, &chief, closed_key(project, card), update);
}

/// The person reopened a card the board closed by itself: its line says so and offers no Undo.
pub(crate) fn card_reopened(core: &Core, project: &str, card: u64) {
    let Some(chief) = chief_at(core, project) else {
        return;
    };
    let key = closed_key(project, card);
    let line = core.chiefs().read(&chief, |seat| {
        let row = seat.rows.iter().find(|row| row.key == key)?;
        serde_json::from_value::<ClosedCard>(row.update.get("closedCard")?.clone()).ok()
    });
    let Some(mut line) = line.flatten() else {
        return;
    };
    line.reopened = true;
    let update = sikemux_fold::update::closed_card_notice("Closed by itself, then reopened", line);
    put_row(core, &chief, key, update);
}

fn closed_key(project: &str, card: u64) -> String {
    format!("closed|{project}|{card}")
}

/// An agent recorded `decision` of `project` (a path) itself: a line under its reply in its own
/// chat says so, with Overrule, kept until the line is pushed out by later ones. A decision whose
/// words may hold a secret gets no line.
pub(crate) fn decided(core: &Core, project: &str, goal: Option<u64>, decision: &Decision) {
    let Some(agent) = decision.learned.agent.as_deref() else {
        return;
    };
    let said = std::iter::once(&decision.text).chain(&decision.why);
    if decision.holder.is_none() || said.into_iter().any(|words| may_hold_secret(words)) {
        return;
    }
    let line = DecidedLine {
        project: project.to_owned(),
        goal,
        decision: decision.id,
        text: sentence(&decision.text),
        why: decision.why.as_deref().map(sentence),
    };
    let feed = core.chats().heard(agent);
    let row = Row {
        key: decided_key(project, goal, decision.id),
        update: sikemux_fold::update::decided_notice(line),
        at: epoch_ms(),
        feed: feed.as_ref().map(|feed| feed.id().to_owned()),
    };
    core.chiefs().change(|saved| {
        let lines = saved.lines.entry(agent.to_owned()).or_default();
        lines.push(row.clone());
        if lines.len() > MOST_ROWS {
            lines.remove(0);
        }
    });
    if let Some(feed) = feed {
        emit_row(&feed, agent, row.update, row.at);
    }
}

/// The decided line of decision `id` of `project`, in the chat of the agent that recorded it,
/// says what `update` does now: overruled, or that Undo put it back.
fn decided_line_moved(core: &Core, project: &str, goal: Option<u64>, id: u64, update: &Value) {
    let key = decided_key(project, goal, id);
    let moved: Vec<(String, u64, Option<Arc<Feed>>)> = core.chiefs().change(|saved| {
        (saved.lines.iter_mut())
            .filter_map(|(agent, lines)| {
                let line = lines.iter_mut().find(|line| line.key == key)?;
                let feed = core.chats().heard(agent);
                line.update = update.clone();
                line.feed = feed.as_ref().map(|feed| feed.id().to_owned());
                Some((agent.clone(), line.at, feed))
            })
            .collect()
    });
    for (agent, at, feed) in moved {
        if let Some(feed) = feed {
            emit_row(&feed, &agent, update.clone(), at);
        }
    }
}

/// Records the latest page an agent showed so an ask about its work can link it.
pub(crate) fn page_shown(core: &Core, page: LastPage) {
    let at = epoch_ms();
    core.chiefs().change(|saved| {
        saved.last_pages.insert(page.agent_id.clone(), (page, at));
    });
}

/// `update` goes in `agent`'s chat as its line kept under `key`, in place of the one there, whose
/// time it keeps.
pub(crate) fn put_line(core: &Core, agent: &str, key: &str, update: Value) {
    let feed = core.chats().heard(agent);
    let at = core.chiefs().change(|saved| {
        let lines = saved.lines.entry(agent.to_owned()).or_default();
        let feed = feed.as_ref().map(|feed| feed.id().to_owned());
        if let Some(line) = lines.iter_mut().find(|line| line.key == key) {
            line.update = update.clone();
            line.feed = feed;
            return line.at;
        }
        let at = epoch_ms();
        lines.push(Row {
            key: key.to_owned(),
            update: update.clone(),
            at,
            feed,
        });
        if lines.len() > MOST_ROWS {
            lines.remove(0);
        }
        at
    });
    if let Some(feed) = feed {
        emit_row(&feed, agent, update, at);
    }
}

/// The lines kept in agents' chats under keys that start with `prefix`, with whose chat holds each.
pub(crate) fn lines_under(core: &Core, prefix: &str) -> Vec<(String, Value)> {
    let saved = core.chiefs().state.locked();
    (saved.lines.iter())
        .flat_map(|(agent, lines)| {
            (lines.iter())
                .filter(|line| line.key.starts_with(prefix))
                .map(|line| (agent.clone(), line.update.clone()))
        })
        .collect()
}

/// The lines kept in `agent`'s own chat under keys that start with `prefix`, with when each began.
pub(crate) fn own_lines(core: &Core, agent: &str, prefix: &str) -> Vec<(Value, u64)> {
    let saved = core.chiefs().state.locked();
    (saved.lines.get(agent).into_iter().flatten())
        .filter(|line| line.key.starts_with(prefix))
        .map(|line| (line.update.clone(), line.at))
        .collect()
}

/// No chat keeps the line under `key` any longer.
pub(crate) fn drop_lines(core: &Core, key: &str) {
    core.chiefs().change(|saved| {
        for lines in saved.lines.values_mut() {
            lines.retain(|line| line.key != key);
        }
    });
}

/// `change` gets each line kept under a key that starts with `prefix`, in every chat, and the
/// ones it answers true for go in their chats again as they are now.
pub(crate) fn change_lines(core: &Core, prefix: &str, mut change: impl FnMut(&mut Value) -> bool) {
    let moved: Vec<(String, Value, u64, Option<Arc<Feed>>)> = core.chiefs().change(|saved| {
        let mut moved = Vec::new();
        for (agent, lines) in saved.lines.iter_mut() {
            for line in lines.iter_mut().filter(|line| line.key.starts_with(prefix)) {
                if !change(&mut line.update) {
                    continue;
                }
                let feed = core.chats().heard(agent);
                line.feed = feed.as_ref().map(|feed| feed.id().to_owned());
                moved.push((agent.clone(), line.update.clone(), line.at, feed));
            }
        }
        moved
    });
    for (agent, update, at, feed) in moved {
        if let Some(feed) = feed {
            emit_row(&feed, &agent, update, at);
        }
    }
}

/// The page `agent` showed last, if it did in the last `within` ms.
pub(crate) fn last_page(core: &Core, agent: &str, within: u64) -> Option<LastPage> {
    let now = epoch_ms();
    let state = core.chiefs().state.locked();
    let (page, at) = state.last_pages.get(agent)?;
    (now.saturating_sub(*at) <= within).then(|| page.clone())
}

/// `agent` opened `opened` for the person: kept, in place of the same file or diff opened before.
pub(crate) fn opened(core: &Core, agent: &str, opened: CallOpened) {
    let at = epoch_ms();
    core.chiefs().change(|saved| {
        let kept = saved.last_opened.entry(agent.to_owned()).or_default();
        kept.retain(|(was, _)| !same_place(was, &opened));
        kept.push((opened, at));
        if kept.len() > MOST_OPENED {
            kept.remove(0);
        }
    });
}

fn same_place(a: &CallOpened, b: &CallOpened) -> bool {
    match (a, b) {
        (CallOpened::File { path: a, .. }, CallOpened::File { path: b, .. }) => a == b,
        (CallOpened::Diff { checkout: a, .. }, CallOpened::Diff { checkout: b, .. }) => a == b,
        _ => false,
    }
}

/// What `agent` opened in the last `within` ms, newest first.
pub(crate) fn opened_lately(core: &Core, agent: &str, within: u64) -> Vec<CallOpened> {
    let now = epoch_ms();
    let state = core.chiefs().state.locked();
    (state.last_opened.get(agent).into_iter().flatten().rev())
        .filter(|(_, at)| now.saturating_sub(*at) <= within)
        .map(|(opened, _)| opened.clone())
        .collect()
}

fn decided_key(project: &str, goal: Option<u64>, decision: u64) -> String {
    format!("decided|{}", overrule_key(project, goal, decision))
}

fn overrule_key(project: &str, goal: Option<u64>, decision: u64) -> String {
    format!(
        "{project}|{}|{decision}",
        goal.map_or_else(String::new, |goal| goal.to_string())
    )
}

/// Whether rule `id` of `project` (a path) is one an Overrule kept.
pub(crate) fn kept_by_overrule(core: &Core, project: &str, id: u64) -> bool {
    let prefix = format!("{project}|");
    (core.chiefs().state.locked().overrules.iter())
        .any(|(key, overrule)| key.starts_with(&prefix) && overrule.rule == Some(id))
}

/// An agent took a rule of the person's off the list or reworded it: one line with Undo says so,
/// kept in the chief's chat until seen, or in `agent`'s own chat where the project has no chief.
pub(crate) fn rule_changed(core: &Core, line: RuleChange, agent: &str) {
    let title = match (&line.commit, &line.was) {
        (Some(_), _) => "Now a check",
        (None, Some(_)) => "Rule changed",
        (None, None) => "Rule removed",
    };
    rule_line(core, line, title, agent);
}

/// A rule of the person's came back, by their Undo or an agent they asked: the line says so, in
/// the same place [`rule_changed`] puts it.
pub(crate) fn rule_back(core: &Core, line: RuleChange, agent: &str) {
    rule_line(core, line, "Rule back", agent);
}

/// The person moved a rule between their own store and the project's: one line with Undo in the
/// chief's chat says so.
pub(crate) fn rule_moved(core: &Core, line: RuleChange) {
    if let Some(chief) = chief_at(core, &line.project) {
        let key = rule_key(&line);
        put_row(
            core,
            &chief,
            key,
            sikemux_fold::update::rule_change_notice("Rule moved", line),
        );
    }
}

fn rule_line(core: &Core, line: RuleChange, title: &str, agent: &str) {
    let key = rule_key(&line);
    let chief = chief_at(core, &line.project);
    match chief {
        Some(chief) => {
            let update = sikemux_fold::update::rule_change_notice(title, line);
            put_row(core, &chief, key, update);
        }
        None => in_chat(core, key, line, title, agent),
    }
}

fn in_chat(core: &Core, key: String, line: RuleChange, title: &str, agent: &str) {
    let update = sikemux_fold::update::rule_change_notice(title, line.clone());
    (core.chiefs().lines_in_chats.locked()).insert(key, (agent.to_owned(), line));
    if let Some(feed) = core.chats().heard(agent) {
        emit_row(&feed, agent, update, epoch_ms());
    }
}

/// Marks as back each line of `project` that `back` picks and that still offers Undo, in the
/// chief's chat or the agent's that holds it: its rule came back by another way.
pub(crate) fn rule_lines_back(core: &Core, project: &str, back: impl Fn(&RuleChange) -> bool) {
    let picked = |line: &RuleChange| line.project == project && !line.restored && back(line);
    if let Some(chief) = chief_at(core, project) {
        let lines = core.chiefs().read(&chief, |seat| {
            (seat.rows.iter())
                .filter_map(|row| {
                    serde_json::from_value(row.update.get("ruleChange")?.clone()).ok()
                })
                .filter(|line| picked(line))
                .collect::<Vec<RuleChange>>()
        });
        for mut line in lines.unwrap_or_default() {
            line.restored = true;
            let key = rule_key(&line);
            put_row(core, &chief, key, rule_back_notice(line));
        }
    }
    let in_chats: Vec<(String, String, RuleChange)> =
        (core.chiefs().lines_in_chats.locked().iter())
            .filter(|(_, (_, line))| picked(line))
            .map(|(key, (agent, line))| (key.clone(), agent.clone(), line.clone()))
            .collect();
    for (key, agent, mut line) in in_chats {
        line.restored = true;
        in_chat(core, key, line, "Rule back", &agent);
    }
}

fn rule_back_notice(line: RuleChange) -> Value {
    sikemux_fold::update::rule_change_notice("Rule back", line)
}

fn rule_key(line: &RuleChange) -> String {
    let moved = if line.moved { "|moved" } else { "" };
    format!("rule|{}|{}{moved}", line.project, line.rule)
}

/// The Overrule of a decision, when the person made one that Undo can put back.
pub(crate) fn undoable(
    core: &Core,
    project: &str,
    goal: Option<u64>,
    decision: u64,
) -> Result<Overrule, String> {
    let key = overrule_key(project, goal, decision);
    (core.chiefs().state.locked().overrules.get(&key).cloned())
        .ok_or_else(|| "Only a decision you overruled can be put back".to_owned())
}

/// The person undid their Overrule and the decision stands again: the rule it kept is retired,
/// and the agents it told and the chief hear that it stands.
pub(crate) async fn overrule_undone(
    core: &Arc<Core>,
    project: &str,
    goal: Option<u64>,
    decision: (u64, &str),
    overrule: Overrule,
) {
    let (id, text) = decision;
    core.chiefs()
        .change(|saved| saved.overrules.remove(&overrule_key(project, goal, id)));
    let still_kept = overrule.rule.is_some_and(|rule| {
        super::memory::retire_persons_rule(core, project, rule, &overrule.words)
            .inspect_err(|error| {
                eprintln!("sikemux core: an undone Overrule's rule was not retired: {error}");
            })
            .is_err()
            && super::memory::still_held(core, project, rule)
    });
    let said = first_sentence(text);
    let stands = format!(
        "The person undid their overrule of this decision, which an agent wrote as {said}. It stands again: go by it."
    );
    for agent in overrule.told {
        let why = "because the person undid their overrule of a decision you heard of";
        if let Err(error) =
            super::messages::work_from_sikemux(core, agent, stands.clone(), why).await
        {
            eprintln!("sikemux core: an agent did not hear an Overrule was undone: {error}");
        }
    }
    let undone = OverruledDecision {
        project: project.to_owned(),
        goal,
        decision: id,
        text: sentence(text),
        rule: overrule.rule,
        org: None,
        waiting: false,
        undone: true,
        still_kept,
        stopped_auto: false,
    };
    let update = sikemux_fold::update::overruled_notice("Overrule undone", undone);
    decided_line_moved(core, project, goal, id, &update);
    if let Some(chief) = chief_at(core, project) {
        put_row(
            core,
            &chief,
            format!("overrule|{}", overrule_key(project, goal, id)),
            update,
        );
        let named = match goal {
            Some(goal) => format!("decision {id} of goal #{goal}"),
            None => format!("decision {id} of the project"),
        };
        note(
            core,
            &chief,
            format!(
                "The person undid their overrule of {named}, which an agent wrote as {said}. It stands again."
            ),
        );
    }
}

/// When the week holding `at` began: Monday at 09:00 on this computer's clock.
fn week_began(at: u64) -> Option<u64> {
    let day = calendar(at, Zone::Host)?;
    let back = (day.tm_wday + 6) % 7;
    let nine = WallClock {
        zone: Zone::Host,
        date: None,
        hour: 9,
        minute: 0,
    };
    let began = nine.on_day(at, -back)?;
    match began > at {
        true => nine.on_day(at, -back - 7),
        false => Some(began),
    }
}

/// When the week before the one that began at `began` began, which is not seven days earlier
/// when the clocks changed in it.
fn week_before(began: u64) -> Option<u64> {
    week_began(began.checked_sub(1)?)
}

/// At the first tick after each Monday 09:00, every chief the person was with the week before
/// shows its count of that week in its chat, when something was decided or a call answered. It
/// starts no turn: the chief hears the numbers with its next one.
async fn count_weeks(core: Arc<Core>) {
    const TICK: std::time::Duration = std::time::Duration::from_secs(60);
    let mut ticker = tokio::time::interval(TICK);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        let pruning = core.clone();
        let _ = tokio::task::spawn_blocking(move || prune(&pruning)).await;
        let Some((before, began)) =
            week_began(epoch_ms()).and_then(|began| Some((week_before(began)?, began)))
        else {
            continue;
        };
        let due: Vec<(String, String, bool)> = (core.chiefs().state.locked().seats.iter())
            .filter(|(_, seat)| seat.counted < began)
            .map(|(chief, seat)| {
                let was_with = seat.with_weeks.contains(&before);
                (chief.clone(), seat.project.clone(), was_with)
            })
            .collect();
        for (chief, project, was_with) in due {
            core.chiefs().seat(&chief, |seat| seat.counted = began);
            if was_with {
                count_week(&core, &chief, &project, before, began);
            }
        }
    }
}

fn count_week(core: &Core, chief: &str, project: &str, from: u64, began: u64) {
    let Some(project) = (core.workspaces().projects().into_iter()).find(|info| info.id == project)
    else {
        return;
    };
    let path = project.path.to_string_lossy().into_owned();
    let (decided, overruled) = super::board::goal::counted_since(core, &path, from, began);
    let answered = super::person_calls::answered_since(core, &path, from, began);
    let as_picked = answered.iter().filter(|as_picked| **as_picked).count();
    if decided == 0 && answered.is_empty() {
        return;
    }
    let week = ChiefWeek {
        from,
        to: began,
        decided: decided as u32,
        overruled: overruled as u32,
        answered: answered.len() as u32,
        as_picked: as_picked as u32,
    };
    put_row(
        core,
        chief,
        "week".to_owned(),
        sikemux_fold::update::week_notice("The week's count", week),
    );
    let ready_graduations = super::person_calls::graduation_candidates(core, &path).len();
    let graduation_note = if ready_graduations > 0 {
        format!(
            " {ready_graduations} repeated first-pick {} ready to graduate into Playbook rules in 1 tap.",
            if ready_graduations == 1 { "pattern is" } else { "patterns are" }
        )
    } else {
        String::new()
    };
    note(
        core,
        chief,
        format!(
            "The person was shown your count of last week: you decided {decided} things and they overruled {overruled}; they answered {} calls, {as_picked} as the asking agent picked.{graduation_note}",
            answered.len()
        ),
    );
}

/// Lets go of what is kept for a chief that is no longer one, of Overrules in projects gone, and of
/// the lines kept for agents the workspace no longer keeps.
fn prune(core: &Core) {
    const LAST_ACTIVITY_TTL_MS: u64 = 24 * 60 * 60 * 1000;
    const MAX_LAST_ENTRIES: usize = 256;

    let now = epoch_ms();
    let chiefs = core.workspaces().chiefs();
    let agents = core.workspaces().agent_ids();
    core.chats().forget_gone(|agent| agents.contains(agent));
    let reopened = |agent: &String| agents.contains(agent) || core.chats().shelf.holds(agent);
    let paths: HashSet<String> = (core.workspaces().projects().into_iter())
        .map(|project| project.path.to_string_lossy().into_owned())
        .collect();
    let in_project = |key: &String| {
        key.split('|')
            .next()
            .is_some_and(|path| paths.contains(path))
    };
    let fresh = |at: u64| now.saturating_sub(at) < LAST_ACTIVITY_TTL_MS;
    {
        let mut lines = core.chiefs().lines_in_chats.locked();
        lines.retain(|key, (agent, _)| in_project(key) && reopened(agent));
    }
    let stale = {
        let saved = core.chiefs().state.locked();
        saved.seats.keys().any(|chief| !chiefs.contains(chief))
            || saved.overrules.keys().any(|key| !in_project(key))
            || saved.lines.keys().any(|agent| !reopened(agent))
            || saved.last_pages.len() > MAX_LAST_ENTRIES
            || saved
                .last_pages
                .iter()
                .any(|(agent, (_, at))| !reopened(agent) || !fresh(*at))
            || saved.last_opened.len() > MAX_LAST_ENTRIES
            || saved
                .last_opened
                .iter()
                .any(|(agent, opened)| !reopened(agent) || opened.iter().any(|(_, at)| !fresh(*at)))
    };
    if stale {
        core.chiefs().change(|saved| {
            saved.seats.retain(|chief, _| chiefs.contains(chief));
            saved.overrules.retain(|key, _| in_project(key));
            saved.lines.retain(|agent, _| reopened(agent));
            saved
                .last_pages
                .retain(|agent, (_, at)| reopened(agent) && fresh(*at));
            if saved.last_pages.len() > MAX_LAST_ENTRIES {
                let mut by_age: Vec<(String, u64)> = saved
                    .last_pages
                    .iter()
                    .map(|(agent, (_, at))| (agent.clone(), *at))
                    .collect();
                by_age.sort_by_key(|(_, at)| *at);
                let drop_n = saved.last_pages.len() - MAX_LAST_ENTRIES;
                for (agent, _) in by_age.into_iter().take(drop_n) {
                    saved.last_pages.remove(&agent);
                }
            }
            saved.last_opened.retain(|agent, opened| {
                if !reopened(agent) {
                    return false;
                }
                opened.retain(|(_, at)| fresh(*at));
                !opened.is_empty()
            });
            if saved.last_opened.len() > MAX_LAST_ENTRIES {
                let mut by_age: Vec<(String, u64)> = saved
                    .last_opened
                    .iter()
                    .map(|(agent, opened)| {
                        let newest = opened.iter().map(|(_, at)| *at).max().unwrap_or(0);
                        (agent.clone(), newest)
                    })
                    .collect();
                by_age.sort_by_key(|(_, at)| *at);
                let drop_n = saved.last_opened.len() - MAX_LAST_ENTRIES;
                for (agent, _) in by_age.into_iter().take(drop_n) {
                    saved.last_opened.remove(&agent);
                }
            }
        });
    }
    super::questions::prune_agents(core, &agents);
}

#[cfg(test)]
mod tests {
    use super::{can_start_key, week_before};

    #[test]
    fn can_start_key_ignores_stale_and_volatile_room_tags_but_tracks_catalog_changes() {
        let fresh = "Model providers connected here:\n- lithosai (for opencode; paid per token): deepseek\nAgents you can start workers on here:\n- claude (plan; left: acct 1: Ultra: 7d 80%): default (Opus 5.5)\n- antigravity (plan; left: 5h 100%, 7d 90%): gemini-4-neon";
        let stale = "Model providers connected here:\n- lithosai (for opencode; paid per token): deepseek\nAgents you can start workers on here:\n- claude (plan; left: acct 1: Ultra: 7d 79% (stale)): default (Opus 5.5)\n- antigravity (plan; left: 5h 98%, 7d 88% (stale)): gemini-4-neon";
        let static_only = "Model providers connected here:\n- lithosai (for opencode; paid per token): deepseek\nAgents you can start workers on here:\n- claude (plan): default (Opus 5.5)\n- antigravity (plan): gemini-4-neon";
        assert_eq!(can_start_key(fresh), can_start_key(stale));
        assert_eq!(can_start_key(fresh), can_start_key(static_only));
        assert!(!can_start_key(stale).contains("(stale)"));
        assert!(!can_start_key(stale).contains("left:"));

        let new_model = "Model providers connected here:\n- lithosai (for opencode; paid per token): deepseek\nAgents you can start workers on here:\n- claude (plan): default (Opus 5.5)\n- antigravity (plan): gemini-4-neon, gemini-4-carbon";
        assert_ne!(can_start_key(static_only), can_start_key(new_model));

        let removed_cli = "Model providers connected here:\n- lithosai (for opencode; paid per token): deepseek\nAgents you can start workers on here:\n- antigravity (plan): gemini-4-neon";
        assert_ne!(can_start_key(static_only), can_start_key(removed_cli));
    }

    #[test]
    fn the_week_before_a_clock_change_begins_at_nine_on_its_monday() {
        const ZONE: &str = if cfg!(windows) {
            "PST8PDT"
        } else {
            "America/Los_Angeles"
        };
        const NAME: &str = "the_week_before_a_clock_change_begins_at_nine_on_its_monday";
        if std::env::var("TZ").as_deref() != Ok(ZONE) {
            let module = module_path!().split_once("::").expect("in a crate").1;
            let ran = sikemux_process::user_environment::command(
                std::env::current_exe().expect("this test"),
            )
            .args([
                &format!("{module}::{NAME}"),
                "--exact",
                "--list",
                "--format=terse",
            ])
            .output()
            .expect("the tests list");
            assert!(
                String::from_utf8_lossy(&ran.stdout).contains(NAME),
                "the test cannot find itself"
            );
            let ran = sikemux_process::user_environment::command(
                std::env::current_exe().expect("this test"),
            )
            .args([&format!("{module}::{NAME}"), "--exact"])
            .env("TZ", ZONE)
            .status()
            .expect("the test runs in Los Angeles");
            assert!(ran.success());
            return;
        }
        let monday_nine_pdt = 1_793_030_400_000;
        let next_monday_nine_pst = 1_793_638_800_000;
        assert_eq!(week_before(next_monday_nine_pst), Some(monday_nine_pdt));
    }

    #[test]
    fn page_shown_records_last_page_without_injecting_lead_transcript_rows() {
        use crate::server::parts::Parts;
        use crate::server::ServerCore;
        use sikemux_process::sync::Locked;
        let dir = tempfile::tempdir().unwrap();
        let core = super::Core::new(Default::default(), Some(dir.path())).unwrap();
        let shown = super::LastPage {
            id: "ef047e9b111122223333444455556666".into(),
            title: "Per-Project IA Review: Playbook vs Project Home".into(),
            agent_id: "agent-hannes".into(),
            name: "Hannes".into(),
        };
        super::page_shown(&core, shown.clone());

        assert_eq!(super::last_page(&core, "agent-hannes", 60_000), Some(shown));
        assert!(
            core.chiefs().state.locked().lines.is_empty(),
            "child page_show must not inject standalone lines into any lead transcript"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn workspace_directory_dedups_caps_at_1200_chars_and_isolates_org_spaces() {
        use crate::server::parts::Parts;
        use crate::server::workspace::{
            add_project, set_spaces, update_project, AddProjectParams, AddProjectParamsExt,
            SpacesParams, UpdateProjectParams,
        };
        use crate::server::workspace_state::WorkspaceParts;
        use crate::server::ServerCore;
        use sikemux_view::workspace::SpaceInfo;

        let core = super::Core::new(Default::default(), None).unwrap();
        set_spaces(
            &core,
            SpacesParams {
                spaces: vec![
                    SpaceInfo {
                        id: "space-personal".into(),
                        name: "Personal".into(),
                        icon: "user".into(),
                        browser_profile: None,
                        org_id: None,
                        chief: None,
                        overlap_spaces: vec!["space-labs".into(), "space-work".into()],
                    },
                    SpaceInfo {
                        id: "space-labs".into(),
                        name: "Labs".into(),
                        icon: "flask".into(),
                        browser_profile: None,
                        org_id: None,
                        chief: None,
                        overlap_spaces: Vec::new(),
                    },
                    SpaceInfo {
                        id: "space-work".into(),
                        name: "SwishX".into(),
                        icon: "briefcase".into(),
                        browser_profile: None,
                        org_id: Some("org-swishx".into()),
                        chief: None,
                        overlap_spaces: vec!["space-personal".into()],
                    },
                ],
            },
        )
        .unwrap();

        let root = tempfile::tempdir().unwrap();
        let make_proj = |name: &str| {
            let dir = root.path().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            dir
        };

        let benchnode_dir = make_proj("benchnode");
        let portfolio_dir = make_proj("react-portfolio");
        std::fs::write(
            portfolio_dir.join("next.config.mjs"),
            "export default { async redirects() { return [{ destination: 'https://nodelike.com', has: [{ type: 'host', value: 'kishorely.com' }] }]; } };",
        )
        .unwrap();
        let lab_dir = make_proj("toy-lab");
        std::fs::write(lab_dir.join("CNAME"), "lab.nodelike.com\n").unwrap();
        let work_dir = make_proj("marketingiq-web");
        std::fs::write(work_dir.join("CNAME"), "internal.swishx.com\n").unwrap();
        let work_sibling_dir = make_proj("swishx-api");
        std::fs::write(work_sibling_dir.join("CNAME"), "api.swishx.com\n").unwrap();

        let benchnode = add_project(&core, AddProjectParams::at(benchnode_dir))
            .await
            .unwrap();
        let portfolio = add_project(&core, AddProjectParams::at(portfolio_dir))
            .await
            .unwrap();
        let lab = add_project(&core, AddProjectParams::at(lab_dir))
            .await
            .unwrap();
        let work = add_project(&core, AddProjectParams::at(work_dir))
            .await
            .unwrap();
        let work_sib = add_project(&core, AddProjectParams::at(work_sibling_dir))
            .await
            .unwrap();

        for (proj, space_id) in [
            (&benchnode, "space-personal"),
            (&portfolio, "space-personal"),
            (&lab, "space-labs"),
            (&work, "space-work"),
            (&work_sib, "space-work"),
        ] {
            update_project(
                &core,
                UpdateProjectParams::space(proj.id.clone(), Some(space_id.into())),
            )
            .unwrap();
        }

        core.workspaces()
            .set_chief(&benchnode.id, "chief-benchnode", 1)
            .unwrap();
        core.workspaces()
            .set_chief(&work.id, "chief-work", 1)
            .unwrap();

        // Personal chief sees Personal sibling + non-org overlap sibling, NEVER SwishX org project.
        let first = super::workspace_directory_untold(&core, "chief-benchnode")
            .expect("personal chief receives directory");
        assert_eq!(first.uri, "sikemux://for-agent/workspace-directory");
        assert!(
            first.text.contains("chief:react-portfolio"),
            "{}",
            first.text
        );
        assert!(first.text.contains("nodelike.com"), "{}", first.text);
        assert!(first.text.contains("kishorely.com"), "{}", first.text);
        assert!(first.text.contains("chief:toy-lab"), "{}", first.text);
        assert!(
            !first.text.contains("marketingiq-web"),
            "org leaked: {}",
            first.text
        );
        assert!(
            !first.text.contains("swishx.com"),
            "org domain leaked: {}",
            first.text
        );
        assert!(first.text.chars().count() <= super::WORKSPACE_DIR_CHARS);

        // Cache stability: second call with no changes returns None.
        assert!(super::workspace_directory_untold(&core, "chief-benchnode").is_none());

        // Simulating compaction (forgot_at after seat timestamp) re-injects once cleanly.
        core.chiefs().seat("chief-benchnode", |seat| {
            seat.workspace_dir = Some((first.text.clone(), 0));
        });
        assert!(super::workspace_directory_untold(&core, "chief-benchnode").is_some());

        // Work org chief sees only Work org sibling, NEVER Personal or Labs projects even when overlap_spaces names Personal.
        let work_dir_ctx = super::workspace_directory_untold(&core, "chief-work")
            .expect("work chief receives work directory");
        assert!(
            work_dir_ctx.text.contains("chief:swishx-api"),
            "{}",
            work_dir_ctx.text
        );
        assert!(
            !work_dir_ctx.text.contains("react-portfolio"),
            "personal leaked: {}",
            work_dir_ctx.text
        );
        assert!(
            !work_dir_ctx.text.contains("nodelike.com"),
            "personal domain leaked: {}",
            work_dir_ctx.text
        );

        // Hard 1,200-char cap holds with 20 noisy sibling projects.
        for i in 0..20 {
            let dir = make_proj(&format!("sibling-project-number-{i:02}"));
            std::fs::write(
                dir.join("package.json"),
                format!(
                    r#"{{"name":"pkg-{i}","homepage":"https://app-{i:02}.nodelike.com","description":"Long mission description for sibling service number {i:02} doing lots of work"}}"#
                ),
            )
            .unwrap();
            let p = add_project(&core, AddProjectParams::at(dir)).await.unwrap();
            update_project(
                &core,
                UpdateProjectParams::space(p.id, Some("space-personal".into())),
            )
            .unwrap();
        }
        let capped = super::workspace_directory_untold(&core, "chief-benchnode")
            .expect("directory refreshes when siblings change");
        assert!(
            capped.text.chars().count() <= super::WORKSPACE_DIR_CHARS,
            "directory exceeded 1200 chars: {}",
            capped.text.chars().count()
        );
        assert!(
            capped.text.contains("more via agent_list"),
            "expected overflow note: {}",
            capped.text
        );
    }
}
