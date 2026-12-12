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
    #[serde(default)]
    pub added_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_parent: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub space_followed: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub space_unassigned: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub code_hosts: BTreeMap<String, CodeHostChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub copies: Vec<ProjectCopy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<ProjectGit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launcher: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub worktree_default: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_host: Option<ProjectCodeHost>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub saved_chats: BTreeMap<String, usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chief: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub chief_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chief_home: Option<ChiefHome>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub agents: u32,
    #[serde(default, skip_serializing_if = "ProjectStanding::at_rest")]
    pub standing: ProjectStanding,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub calls: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloning: Option<Cloning>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared: Option<crate::teammates::SharedOrg>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_profile: Option<crate::browser_profiles::ResolvedBrowserProfile>,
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

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cloning {
    pub url: String,
    pub phase: String,
    pub percent: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProjectStanding {
    NeedsYou,
    AtWork,
    #[default]
    AtRest,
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChiefHome {
    pub host: String,
    pub host_name: String,
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub away_since: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCopy {
    pub host: String,
    pub host_name: String,
    pub project: String,
    pub name: String,
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<ProjectGit>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub away: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectElsewhere {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    pub copies: Vec<ProjectCopy>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCodeHost {
    pub host: String,
    pub plugin: String,
    pub label: String,
    pub repo: String,
    pub ci_name: String,
    pub sections: Vec<String>,
    #[serde(default)]
    pub pulls: PullAbilities,
    #[serde(default)]
    pub ci: CiAbilities,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CiAbilities {
    pub attempts: bool,
    pub approvals: bool,
    pub dispatch: bool,
    pub annotations: bool,
    pub summaries: bool,
    pub artifacts: bool,
    pub billing: bool,
    pub workflow_file: bool,
    pub rerun_failed: bool,
    pub rerun_job: bool,
    pub debug_logs: bool,
    pub delete_runs: bool,
    pub delete_logs: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullAbilities {
    pub merge_methods: Vec<String>,
    pub request_changes: bool,
    pub reopen: bool,
    pub mergeability: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPull {
    pub number: u64,
    pub title: String,
    pub draft: bool,
    pub url: String,
    pub checks: Option<PullChecks>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PullChecks {
    Pending,
    Passing,
    Failing,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectGit {
    pub branch: String,
    pub ahead: u32,
    pub behind: u32,
    pub dirty: bool,
    #[serde(default)]
    pub files: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull: Option<ProjectPull>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_pull: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeHostChoice {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpaceInfo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chief: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlap_spaces: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PinnedChat {
    pub provider: String,
    pub session_id: String,
    pub title: String,
    pub project: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LauncherInfo {
    pub id: String,
    pub provider: String,
    pub label: String,
    pub permission_mode: PermissionMode,
    pub config_options: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ConfigPicker>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<ConfigPicker>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_models: Vec<RecentModel>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentModel {
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigPicker {
    pub id: String,
    pub current: String,
    pub choices: Vec<ConfigChoice>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigChoice {
    pub value: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_default: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub superseded: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maker: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Workspace {
    pub projects: Vec<ProjectInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub elsewhere: Vec<ProjectElsewhere>,
    #[serde(default)]
    pub spaces: Vec<SpaceInfo>,
    #[serde(default)]
    pub agents: Vec<WorkspaceAgent>,
    #[serde(default)]
    pub pinned: Vec<PinnedChat>,
    #[serde(default)]
    pub permission_mode: PermissionMode,
    #[serde(default)]
    pub disabled_plugins: Vec<String>,
    pub launchers: Vec<LauncherInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terminal_launchers: Vec<LauncherInfo>,
    pub palette: BTreeMap<String, String>,
    pub backdrop: Backdrop,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Backdrop {
    pub texture: bool,
    pub image: Option<String>,
    #[serde(default)]
    pub look: Option<BackdropLook>,
}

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
        picture: Option<String>,
        person_at_window: Option<u64>,
    },
    Refused {
        reason: String,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackdropLook {
    pub strength: f64,
    pub inks: Vec<Option<String>>,
    pub own_colours: bool,
    pub pattern: PanePattern,
    pub dot_size: f64,
    pub contrast: f64,
    pub brightness: f64,
    pub glow: f64,
    pub glow_size: f64,
    pub coverage: PaneCoverage,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentWorktree {
    pub repo: PathBuf,
    pub path: PathBuf,
    pub branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    pub start_sha: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_port: Option<u16>,
}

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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceAgent {
    pub id: String,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub project: String,
    pub cwd: PathBuf,
    pub title: String,
    #[serde(default)]
    pub renamed: bool,
    #[serde(default)]
    pub titled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side_of: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_id: Option<String>,
    pub permission_mode: PermissionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default)]
    pub keep_alive: bool,
    #[serde(default)]
    pub asleep: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<AgentWorktree>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buddy: Option<AgentBuddy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face: Option<AgentFace>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pty_id: Option<SessionId>,
    #[serde(default)]
    pub terminal: bool,
    #[serde(default)]
    pub created_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentFace {
    pub pack: String,
    pub shape: String,
    pub color: u32,
    #[serde(rename = "box")]
    pub view_box: String,
}
