//! The app's projects, spaces and agents, and what the core knows of each.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use sikemux_wire::protocol::{PermissionMode, SessionId};

use crate::prefs::{PaneCoverage, PanePattern};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectInfo {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    #[serde(default)]
    pub pinned: bool,
    /// When it was added to this host, in Unix milliseconds.
    #[serde(default)]
    pub added_at: u64,
    /// The space it is in, by id: as the core keeps it, the one the person put it in; as
    /// clients see it, its nearest ancestor's where it has none of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
    /// The project above it, by id, whose space it takes while it has none of its own. The
    /// core fills it in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_parent: Option<String>,
    /// Its space is its parent's. The core fills it in.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub space_followed: bool,
    /// The person explicitly put this project in No Workspace, overriding any ancestor.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub space_unassigned: bool,
    /// What the person picked by hand for it on each code host, by the
    /// host's plugin id, over what its remote and the host's accounts say.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub code_hosts: BTreeMap<String, CodeHostChoice>,
    /// What the project is known by on every host (ADR 0023): its remote,
    /// normalised, else its repository's first commit, then its folder within
    /// the repository when it is not the top. A folder outside git has none.
    /// The core keeps it; clients only read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    /// The copies the account's other hosts hold of the same repository, as
    /// each last said. The core fills it in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub copies: Vec<ProjectCopy>,
    /// Where its repository stands, while the folder is one. The core fills
    /// it in; clients only read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<ProjectGit>,
    /// The launcher a new agent here starts with: that of the agent last
    /// started here, else one of the kind of agent last started anywhere, else
    /// the first offered. The core fills it in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launcher: Option<String>,
    /// A new chat here starts in a worktree of its own, as the person chose for
    /// the project. The core fills it in from its preferences.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub worktree_default: bool,
    /// Where its repository is on a code host, while its origin is on one.
    /// The core fills it in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_host: Option<ProjectCodeHost>,
    /// How many saved chats it has that no agent holds, by the agent that saved
    /// them. The core fills it in.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub saved_chats: BTreeMap<String, usize>,
    /// Its chief, @Chief, by agent id. The core keeps it; clients only read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chief: Option<String>,
    /// Raised each time the project gets a new chief, so when two hosts each hold one, both
    /// follow the one with the higher count. The core keeps it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub chief_count: u32,
    /// Where its chief lives when that is another host of the account, because this
    /// copy has none of its own or its own was outranked. The core fills it in; clients open
    /// that chief.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chief_home: Option<ChiefHome>,
    /// How many agents are open in it, the chief's whole team. The core fills it in.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub agents: u32,
    /// How it stands for the person, which clients order projects by. The core fills it in.
    #[serde(default, skip_serializing_if = "ProjectStanding::at_rest")]
    pub standing: ProjectStanding,
    /// How many calls of its wait on the person. The core fills it in.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub calls: u32,
    /// How far its repository has come down, while the core clones it. The core fills it in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloning: Option<Cloning>,
    /// The org its board is shared with. The core fills it in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared: Option<crate::teammates::SharedOrg>,
    /// The project's resolved browser profile (Playbook pin -> Space default -> Global default).
    /// The core fills it in; clients only read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_profile: Option<crate::browser_profiles::ResolvedBrowserProfile>,
    /// True for a core-managed Space entourage home (`data_dir/spaces/<space_id>`), which backs
    /// a Space's top-level @Chief and Playbook without appearing as a user project folder.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub space_home: bool,
}

pub const WORKSPACE_IDENTITY_PREFIX: &str = "ws:";
pub const SPACE_HOME_PROJECT_PREFIX: &str = "space-home:";

pub fn is_workspace_identity(identity: &str) -> bool {
    identity.starts_with(WORKSPACE_IDENTITY_PREFIX)
}

pub fn new_workspace_identity(uuid: &str) -> String {
    format!("{WORKSPACE_IDENTITY_PREFIX}{uuid}")
}

pub fn space_home_identity(space_id: &str) -> String {
    format!("{WORKSPACE_IDENTITY_PREFIX}space:{space_id}")
}

pub fn space_home_project_id(space_id: &str) -> String {
    format!("{SPACE_HOME_PROJECT_PREFIX}{space_id}")
}

pub fn space_id_of_home_project(project_id: &str) -> Option<&str> {
    project_id.strip_prefix(SPACE_HOME_PROJECT_PREFIX)
}

/// A clone the core is making of a project's repository, as git last said.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cloning {
    /// Where it comes from, as the person gave it.
    pub url: String,
    /// What git is doing, such as `Receiving objects`.
    pub phase: String,
    /// How far along the whole clone is, out of 100.
    pub percent: u8,
    /// Why it stopped; the folder holds nothing to work on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<String>,
}

/// How a project stands for the person: needs them first, then at work, then the rest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProjectStanding {
    /// An open call, or an agent of it the person has not snoozed that needs them.
    NeedsYou,
    /// An agent of it working or waiting on something.
    AtWork,
    #[default]
    AtRest,
    /// A value a newer core sends.
    #[serde(other)]
    Unknown,
}

impl ProjectStanding {
    fn at_rest(&self) -> bool {
        *self == Self::AtRest
    }
}

fn is_zero(count: &u32) -> bool {
    *count == 0
}

/// The host a project's chief lives on, and the chief there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChiefHome {
    /// The host's key.
    pub host: String,
    /// What the person named the host.
    pub host_name: String,
    /// The chief, by its agent id there.
    pub agent_id: String,
    /// When this host lost reach of it, in Unix milliseconds, while it is out of reach.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub away_since: Option<u64>,
}

/// A project's copy on another host of the account (ADR 0023), as that host
/// last said.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCopy {
    /// The host's key.
    pub host: String,
    /// What the person named the host.
    pub host_name: String,
    /// The project's id on that host.
    pub project: String,
    pub name: String,
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<ProjectGit>,
    /// This host cannot reach that one now, so the copy is as it last said.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub away: bool,
}

/// A project only the account's other hosts hold, each with its copy there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectElsewhere {
    pub name: String,
    /// Its identity, as [`ProjectInfo::identity`]; none for a folder outside
    /// git, which has one copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    pub copies: Vec<ProjectCopy>,
}

/// A project's repository on a code host, and what Sikemux shows of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCodeHost {
    /// The code host, such as `github`.
    pub host: String,
    /// The plugin that speaks for the host, such as `sikemux.github`.
    pub plugin: String,
    /// What people call the host, such as GitHub.
    pub label: String,
    /// `owner/name`.
    pub repo: String,
    /// What the host calls its CI, such as Actions or Pipelines.
    pub ci_name: String,
    /// The sections clients list for it: `pulls`, `actions`, `issues` and
    /// `releases`, in order.
    pub sections: Vec<String>,
    /// What the host lets a pull request do, which clients offer accordingly.
    #[serde(default)]
    pub pulls: PullAbilities,
    /// What the host's CI shows and lets a person do.
    #[serde(default)]
    pub ci: CiAbilities,
}

/// What a code host's CI shows of a run and lets a person do to it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CiAbilities {
    /// A run keeps its earlier attempts.
    pub attempts: bool,
    /// A run can wait on someone approving a deployment.
    pub approvals: bool,
    /// A workflow can be started by hand.
    pub dispatch: bool,
    pub annotations: bool,
    /// Jobs write summaries of their own.
    pub summaries: bool,
    pub artifacts: bool,
    /// It says how many minutes a run was billed.
    pub billing: bool,
    pub workflow_file: bool,
    pub rerun_failed: bool,
    pub rerun_job: bool,
    /// A job can run again with its runner's debug logging on.
    pub debug_logs: bool,
    pub delete_runs: bool,
    /// A run's logs can go while the run stays.
    pub delete_logs: bool,
}

/// What a code host lets a pull request do.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullAbilities {
    /// The ways it merges, `squash`, `merge` or `rebase`, in the order offered.
    pub merge_methods: Vec<String>,
    /// A review can ask for changes.
    pub request_changes: bool,
    /// A closed one can be opened again.
    pub reopen: bool,
    /// It says whether one can merge cleanly.
    pub mergeability: bool,
}

/// The open pull request a project's branch is the head of.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPull {
    pub number: u64,
    pub title: String,
    pub draft: bool,
    pub url: String,
    /// How the checks on its latest commit stand; none before any ran.
    pub checks: Option<PullChecks>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PullChecks {
    Pending,
    Passing,
    Failing,
}

/// A project's branch as its chip shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectGit {
    pub branch: String,
    /// Commits it has that its upstream lacks, and the other way round.
    pub ahead: u32,
    pub behind: u32,
    /// Something in it changed since its last commit.
    pub dirty: bool,
    /// Number of changed files in the working tree.
    #[serde(default)]
    pub files: u32,
    /// The open pull request the branch is the head of, as its code host
    /// last said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull: Option<ProjectPull>,
    /// The branch has no open pull request and is not one others merge into,
    /// so clients offer to open one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_pull: bool,
}

/// A repository or account picked for a project on one code host.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeHostChoice {
    /// `owner/name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
}

/// A set of projects the person shows on their own, promoted into an entourage tier.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpaceInfo {
    pub id: String,
    pub name: String,
    /// Empty when the person removed it.
    #[serde(default)]
    pub icon: String,
    /// Optional default browser profile id for projects in this space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_profile: Option<String>,
    /// Optional org id bound to this space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    /// This space's top-level entourage @Chief, by agent id. The core keeps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chief: Option<String>,
    /// Other non-org space ids this space may read context from (opt-in read-only overlap).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlap_spaces: Vec<String>,
}

/// A saved chat kept at the top of the list, open or closed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PinnedChat {
    pub provider: String,
    /// The provider's own id for the conversation, which resumes it.
    pub session_id: String,
    pub title: String,
    /// The folder it ran in.
    pub project: PathBuf,
}

/// What a device learns about a launcher: never its program or environment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LauncherInfo {
    pub id: String,
    pub provider: String,
    pub label: String,
    pub permission_mode: PermissionMode,
    /// The `configOptions` the provider's last session offered, such as its
    /// models and effort levels, or null before one has started.
    pub config_options: Value,
    /// Whether the agent is ready, signed out, missing or broken; absent when the app has not said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// The models in `config_options`, as a picker shows them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ConfigPicker>,
    /// How hard the model thinks, as a picker shows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<ConfigPicker>,
    /// The models new chats of its agent started on lately, newest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_models: Vec<RecentModel>,
}

/// A model a chat started on, and the connected provider that paid for it, if one did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentModel {
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

/// One of a session's select options, read for a picker.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigPicker {
    /// The config id to set it with.
    pub id: String,
    pub current: String,
    pub choices: Vec<ConfigChoice>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigChoice {
    pub value: String,
    pub label: String,
    /// What the agent says about it, shown under its label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The choice the agent takes when none is made, which a picker marks.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_default: bool,
    /// The agent offers a newer release of this model, so a picker folds it away.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub superseded: bool,
    /// Who made the model, such as "Anthropic", read from its name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maker: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Workspace {
    pub projects: Vec<ProjectInfo>,
    /// The projects only the account's other hosts hold, after this host's
    /// own. The core fills it in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub elsewhere: Vec<ProjectElsewhere>,
    #[serde(default)]
    pub spaces: Vec<SpaceInfo>,
    #[serde(default)]
    pub agents: Vec<WorkspaceAgent>,
    #[serde(default)]
    pub pinned: Vec<PinnedChat>,
    /// The mode agents that can bypass permissions start in.
    #[serde(default)]
    pub permission_mode: PermissionMode,
    /// The plugins the person switched off, by id.
    #[serde(default)]
    pub disabled_plugins: Vec<String>,
    pub launchers: Vec<LauncherInfo>,
    /// Agents that run only in their own terminal, such as Pi, which the app on a host starts
    /// there; phones start only chats.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terminal_launchers: Vec<LauncherInfo>,
    /// DESIGN's colour tokens for the person's theme, by name.
    pub palette: BTreeMap<String, String>,
    pub backdrop: Backdrop,
}

/// What the app draws behind its panes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Backdrop {
    /// The dithered grain that moves behind each pane.
    pub texture: bool,
    /// Names the picture shown in place of the grain; `BackdropImage` fetches it.
    pub image: Option<String>,
    #[serde(default)]
    pub look: Option<BackdropLook>,
}

/// A host's answer to a browser on the account asking for its look over `sikemux/look/1`: what
/// the browser draws behind its pages.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "result",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum LookReply {
    Look {
        texture: bool,
        look: BackdropLook,
        /// The picture shown in place of the grain, as a JPEG data URL.
        picture: Option<String>,
        /// When the person was last at this host's own window, in ms since the epoch; now
        /// while it is in front. The browser draws the look of the host it is most recent on.
        person_at_window: Option<u64>,
    },
    Refused {
        reason: String,
    },
}

/// How the host's panes draw the grain and dither the picture, from its preferences.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackdropLook {
    /// From 0 to 2.
    pub strength: f64,
    /// The dark, middle and light inks a dot takes by its brightness, each `#rrggbb` or a CSS
    /// colour, with the theme's already put in; none leaves the dot clear.
    pub inks: Vec<Option<String>>,
    /// Dots take the picture's own colours instead of the inks.
    pub own_colours: bool,
    pub pattern: PanePattern,
    /// In points.
    pub dot_size: f64,
    /// From -1 to 1.
    pub contrast: f64,
    /// From -1 to 1.
    pub brightness: f64,
    /// How brightly the picture's light parts glow, from 0 to 1.
    pub glow: f64,
    /// How far the glow spreads, from 0 to 1.
    pub glow_size: f64,
    pub coverage: PaneCoverage,
}

/// The checkout an agent was given, as its workspace record keeps it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentWorktree {
    /// The main checkout, which git commands about the worktree run against.
    pub repo: PathBuf,
    pub path: PathBuf,
    pub branch: String,
    /// The branch the project was on when the worktree was cut, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    pub start_sha: String,
    /// Its short name, which everything started in it is given as `SIKEMUX_CHECKOUT`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// The first of its own ten ports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_port: Option<u16>,
}

/// The character an agent wears: a pack and shape when the person picked one,
/// and a slot in the pack's palette, which the core gives out.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentBuddy {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape: Option<String>,
}

/// An agent in the workspace, kept whether or not it runs now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceAgent {
    pub id: String,
    /// The CLI it runs, such as `claude`.
    pub provider: String,
    /// What the core calls it, such as Otter, open or asleep. The core fills
    /// it in; clients only read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Its project, by id.
    pub project: String,
    pub cwd: PathBuf,
    pub title: String,
    /// The person named it, so the agent's own titles no longer replace it.
    #[serde(default)]
    pub renamed: bool,
    /// Its title is its own: the person named it, or it is neither empty, its kind nor its
    /// account's name. The core fills it in; clients only read it.
    #[serde(default)]
    pub titled: bool,
    /// The agent that started it, when one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead: Option<String>,
    /// The chat it was opened beside to ask aside, by agent id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side_of: Option<String>,
    /// The provider's session, which resumes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_id: Option<String>,
    pub permission_mode: PermissionMode,
    /// The person's account it runs on, by profile id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The model provider it runs on in place of its maker's account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// The person's labels for it, lower case, which the rail filters chats by.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Never put to sleep while idle.
    #[serde(default)]
    pub keep_alive: bool,
    /// Stopped, and woken again on its saved conversation when opened.
    #[serde(default)]
    pub asleep: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<AgentWorktree>,
    /// The character drawn for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buddy: Option<AgentBuddy>,
    /// The face it wears in place of its CLI's logo, from `buddy` and the
    /// person's face style; none while it shows the logo. The core fills it
    /// in; clients only read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face: Option<AgentFace>,
    /// The terminal session running it, for an agent in a terminal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pty_id: Option<SessionId>,
    /// It runs in its CLI in a terminal rather than as a chat, whether or not that terminal
    /// runs now. One whose terminal ended starts it again once a client shows it.
    #[serde(default)]
    pub terminal: bool,
    /// Unix milliseconds.
    #[serde(default)]
    pub created_at: u64,
}

/// The face an agent wears, drawn by each client from the same art.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentFace {
    pub pack: String,
    pub shape: String,
    /// Which of the pack's colours, in the order its palette lists them.
    pub color: u32,
    /// The part of the shape's 24-unit square its drawing fills, as an SVG
    /// viewBox.
    #[serde(rename = "box")]
    pub view_box: String,
}
