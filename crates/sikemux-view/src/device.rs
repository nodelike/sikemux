use std::path::PathBuf;

use crate::workspace::Workspace;
use serde::{Deserialize, Serialize};
use sikemux_wire::protocol::{Attention, BuildChannel, ChatInfo, DeviceAccess, SessionInfo};

use crate::layout::Layout;
use crate::updates::UpdateStatus;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceView {
    pub workspace: Workspace,
    pub sessions: Vec<SessionInfo>,
    pub chats: Vec<ChatInfo>,
    pub attentions: Vec<Attention>,
    pub recent: Vec<RecentInfo>,
    pub inbox: crate::inbox::Inbox,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<crate::calls::PersonCall>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub now: Vec<crate::now::ProjectNow>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pins: Vec<crate::pins::Pin>,
    pub layout: Box<Layout>,
    pub account: Option<Box<AccountInfo>>,
    pub face_style: Box<FaceStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load: Option<HostLoad>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alerts: Vec<HostAlerted>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updates: Option<UpdateStatus>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chief_targets: Vec<ChiefTarget>,
    #[serde(default)]
    pub host_kind: HostKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention: Option<crate::attention::AttentionSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swarm_safety: Option<crate::swarm_safety::SwarmSafetySummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shed: Option<ShedMeta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_call: Option<crate::voice::VoiceCallSnapshot>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub thoughts_need_you: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChiefTarget {
    pub project_id: String,
    pub project: String,
    pub chat_id: String,
    pub provider: String,
    pub active_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostLoad {
    pub cpu: u32,
    pub memory_used: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub overloaded: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_average: Option<u32>,
    #[serde(default)]
    pub cores: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub builds: Vec<AgentBuild>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub in_use: Vec<InUse>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InUse {
    pub id: u64,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    pub since: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub waiting: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub until_turn_ends: bool,
}

fn is_zero(count: &u32) -> bool {
    *count == 0
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentBuild {
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    pub command: String,
    pub since: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ahead: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_ms: Option<u64>,
    #[serde(rename = "final", default, skip_serializing_if = "std::ops::Not::not")]
    pub before_commit: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub joined: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub waits_for_thing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostAlerted {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    pub alert: crate::host_stats::HostAlert,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountInfo {
    pub name: Option<String>,
    pub email: Option<String>,
    pub picture_hash: Option<String>,
    #[serde(default)]
    pub staff: bool,
    #[serde(default)]
    pub flags: Vec<Flag>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub features: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub orgs: Vec<AccountOrg>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_fold_id: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending_approval: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_approval_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountOrg {
    pub id: String,
    pub name: String,
    pub role: OrgRole,
    pub active: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub preview: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
}

/// Reachability and authentication status of a single configured server plane (`ServerContext`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ServerReach {
    Connected,
    Connecting,
    Unreachable,
    AuthExpired,
    #[default]
    SignedOut,
    PendingApproval,
    Removed,
    #[serde(other)]
    Unknown,
}

/// An organization scoped to a specific server (`ServerContext`), carrying both its canonical
/// cross-server identifier (`id`, e.g. `org_1` on Cloud or `srv_<hash>/org_1` on self-hosted) and
/// its raw server-local `org_id`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerOrgView {
    pub id: String,
    pub org_id: String,
    pub name: String,
    pub role: OrgRole,
    pub active: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub preview: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    pub server_id: String,
    pub server_name: String,
    pub server_reach: ServerReach,
}

/// Public UI/mobile projection of one `ServerContext` in `ServerRegistry`.
/// Deliberately excludes PII such as email addresses.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerAccountView {
    pub server_id: String,
    pub server_name: String,
    pub server_url: String,
    pub app_origin: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_url: Option<String>,
    pub is_cloud: bool,
    pub primary: bool,
    pub auth_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_label: Option<String>,
    pub status: ServerReach,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_reason: Option<String>,
    pub signed_in: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture_hash: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending_approval: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_approval_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub orgs: Vec<ServerOrgView>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OrgRole {
    Owner,
    Admin,
    User,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Flag {
    StaffFeed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FaceStyle {
    pub on: bool,
    pub pack: String,
    pub shape: String,
    pub motion: bool,
}

impl Default for FaceStyle {
    fn default() -> Self {
        Self {
            on: true,
            pack: "glow".into(),
            shape: "mixed".into(),
            motion: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentInfo {
    pub id: String,
    pub provider: String,
    pub title: String,
    pub project: String,
    pub cwd: PathBuf,
    pub active_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub triggers: Vec<crate::chat::ChatTrigger>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundChat {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat: Option<String>,
    pub by: FoundBy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FoundBy {
    Name,
    Title,
    Said,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HostKind {
    #[default]
    Laptop,
    Server,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ShedDrainState {
    #[default]
    Active,
    Draining,
    Standby,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShedMeta {
    pub shed_id: String,
    pub org_id: String,
    pub org_name: String,
    #[serde(default)]
    pub always_on: bool,
    #[serde(default)]
    pub drain_state: ShedDrainState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_version: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostInfo {
    pub name: String,
    pub model: String,
    #[serde(default)]
    pub kind: HostKind,
    pub version: String,
    pub channel: BuildChannel,
    pub home: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<DeviceAccess>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shed: Option<ShedMeta>,
}

#[cfg(test)]
mod tests {
    use super::{AccountInfo, HostInfo, HostKind, ShedDrainState, ShedMeta};

    #[test]
    fn an_older_linked_host_account_still_reads() {
        let account: AccountInfo =
            serde_json::from_str(r#"{"name":"n","email":null,"pictureHash":null}"#).unwrap();
        assert!(!account.staff);
        assert!(account.flags.is_empty());
    }

    #[test]
    fn an_older_host_without_kind_defaults_to_laptop() {
        let info: HostInfo = serde_json::from_str(
            r#"{"name":"nexus","model":"ThinkPad","version":"0.6.4","channel":"nightly","home":"/home/u"}"#,
        )
        .unwrap();
        assert_eq!(info.kind, HostKind::Laptop);
        assert_eq!(info.shed, None);
        let wire = serde_json::to_string(&info).unwrap();
        assert!(!wire.contains("\"shed\""));

        let server: HostInfo = serde_json::from_str(
            r#"{"name":"prod","model":"vServer","kind":"server","version":"0.6.4","channel":"nightly","home":"/root"}"#,
        )
        .unwrap();
        assert_eq!(server.kind, HostKind::Server);
        assert_eq!(server.shed, None);
    }

    #[test]
    fn shed_meta_round_trips_and_unknown_drain_state_falls_back() {
        let meta = ShedMeta {
            shed_id: "shed-eu-1".to_owned(),
            org_id: "org-acme".to_owned(),
            org_name: "Acme Corp".to_owned(),
            always_on: true,
            drain_state: ShedDrainState::Draining,
            policy_version: Some(7),
        };
        let encoded = serde_json::to_string(&meta).unwrap();
        assert!(encoded.contains("\"shedId\":\"shed-eu-1\""));
        assert!(encoded.contains("\"drainState\":\"draining\""));
        let decoded: ShedMeta = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, meta);

        let future: ShedMeta = serde_json::from_str(
            r#"{"shedId":"s1","orgId":"o1","orgName":"Org","alwaysOn":true,"drainState":"quarantined"}"#,
        )
        .unwrap();
        assert_eq!(future.drain_state, ShedDrainState::Unknown);
        assert_eq!(future.policy_version, None);
    }
}
