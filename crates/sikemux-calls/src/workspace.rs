use crate::params::given;
use serde::{Deserialize, Serialize};
use serde_json::Map;
use serde_json::Value;
use sikemux_view::device::RecentInfo;
use sikemux_view::sessions::FoundLine;
use sikemux_view::workspace::AgentBuddy;
use sikemux_view::workspace::PinnedChat;
use sikemux_view::workspace::SpaceInfo;
use sikemux_wire::protocol::PermissionMode;
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveProjectParams {
    #[serde(default)]
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub struct UpdateProjectParams {
    pub id: String,
    pub patch: Map<String, Value>,
}

impl UpdateProjectParams {
    pub fn space(id: impl Into<String>, space: Option<String>) -> Self {
        Self::one(id, "space", Value::from(space))
    }

    pub fn name(id: impl Into<String>, name: String) -> Self {
        Self::one(id, "name", Value::from(name))
    }

    /// The projects this one's repositories are also, that the person wants kept apart.
    pub fn kept_separate(id: impl Into<String>, projects: Vec<String>) -> Self {
        Self::one(id, "keptSeparate", Value::from(projects))
    }

    fn one(id: impl Into<String>, key: &str, value: Value) -> Self {
        let mut patch = Map::new();
        patch.insert(key.to_owned(), value);
        Self {
            id: id.into(),
            patch,
        }
    }
}

#[derive(Deserialize, Serialize)]
pub struct MoveProjectParams {
    pub id: String,
    pub index: usize,
}

#[derive(Deserialize, Serialize)]
pub struct SpacesParams {
    pub spaces: Vec<SpaceInfo>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DefaultsParams {
    pub permission_mode: PermissionMode,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloseAgentsParams {
    pub agent_ids: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionChoice {
    pub provider: String,
    pub session_id: String,
    pub project: PathBuf,
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    #[serde(default)]
    pub title: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub struct PinChatParams {
    pub recent: String,
    pub pinned: bool,
}

#[derive(Deserialize, Serialize)]
pub struct AddProjectParams {
    pub path: PathBuf,
    pub name: Option<String>,
    pub id: Option<String>,
    pub space: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectReposParams {
    pub project_id: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachProjectRepoParams {
    pub project_id: String,
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub primary: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DetachProjectRepoParams {
    pub project_id: String,
    pub repo_id: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetPrimaryProjectRepoParams {
    pub project_id: String,
    pub repo_id: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachProjectFolderParams {
    pub project_id: String,
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DetachProjectFolderParams {
    pub project_id: String,
    pub folder_id: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameProjectParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_path: Option<PathBuf>,
    #[serde(default)]
    pub already_moved: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameProjectResult {
    pub project: sikemux_view::workspace::ProjectInfo,
    pub old_path: PathBuf,
    pub new_path: PathBuf,
    pub worktrees_moved: usize,
    pub sessions_relocated: usize,
    pub agents_rotated: usize,
    pub tasks_stopped: usize,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateAgentParams {
    pub agent_id: String,
    pub patch: AgentPatch,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub renamed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<PermissionMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keep_alive: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    #[serde(
        default,
        deserialize_with = "given",
        skip_serializing_if = "Option::is_none"
    )]
    pub lead: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "given",
        skip_serializing_if = "Option::is_none"
    )]
    pub resume_id: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "given",
        skip_serializing_if = "Option::is_none"
    )]
    pub profile_id: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "given",
        skip_serializing_if = "Option::is_none"
    )]
    pub model: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "given",
        skip_serializing_if = "Option::is_none"
    )]
    pub model_provider: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "given",
        skip_serializing_if = "Option::is_none"
    )]
    pub effort: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "given",
        skip_serializing_if = "Option::is_none"
    )]
    pub buddy: Option<Option<AgentBuddy>>,
}

impl UpdateAgentParams {
    pub fn new(agent_id: impl Into<String>, patch: AgentPatch) -> Self {
        Self {
            agent_id: agent_id.into(),
            patch,
        }
    }
}

#[derive(Deserialize, Serialize)]
pub struct PinnedParams {
    pub chats: Vec<PinnedChat>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentChatsParams {
    pub project: Option<String>,
    pub query: Option<String>,
    pub cursor: Option<sikemux_view::sessions::RecentCursor>,
    pub limit: Option<usize>,
    #[serde(default)]
    pub quick: bool,
    #[serde(default)]
    pub elsewhere: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<String>,
}

#[derive(Default, Serialize, Deserialize)]
pub struct RecentChats {
    pub chats: Vec<RecentInfo>,
    pub next: Option<sikemux_view::sessions::RecentCursor>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub said: HashMap<String, FoundLine>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub found: Vec<sikemux_view::device::FoundChat>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unanswered: Vec<String>,
}
