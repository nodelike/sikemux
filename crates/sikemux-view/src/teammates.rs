use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Teammate {
    pub member: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub you: bool,
}

fn default_true() -> bool {
    true
}

fn is_allowed(status: &RepoAllowStatus) -> bool {
    *status == RepoAllowStatus::Allowed
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RepoAllowStatus {
    #[default]
    Allowed,
    ApprovalRequired,
    ApprovalPending,
    NoRemote,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectOrgAccess {
    pub org: String,
    pub org_name: String,
    #[serde(default, skip_serializing_if = "is_allowed")]
    pub status: RepoAllowStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_repos: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedChildRepo {
    pub name: String,
    pub rel_path: String,
    pub checked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict_org: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_by: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub project_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_slug: Option<String>,
    #[serde(default, skip_serializing_if = "is_allowed")]
    pub allow_status: RepoAllowStatus,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSharing {
    pub project: String,
    #[serde(default = "default_true")]
    pub shareable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared: Option<SharedWith>,
    pub orgs: Vec<OrgChoice>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<SharedChildRepo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suggestions: Vec<ShareSuggestion>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedWith {
    pub org: String,
    pub name: String,
    pub on: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
    pub people: Vec<Teammate>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedOrg {
    pub org: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgChoice {
    pub org: String,
    pub name: String,
    pub people: u32,
    #[serde(default, skip_serializing_if = "is_allowed")]
    pub allow_status: RepoAllowStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_repos: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamOrg {
    pub org: String,
    pub name: String,
    pub role: crate::device::OrgRole,
    pub active: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub preview: bool,
    pub people: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ApprovalEntryKind {
    Rule,
    Note,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingOrgApproval {
    pub call_id: String,
    pub org: String,
    pub org_name: String,
    pub member_name: String,
    pub kind: ApprovalEntryKind,
    pub repo_name: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_kept: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum SuggestionReason {
    AdminApproved {
        git_host: String,
        git_owner: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        git_repo: Option<String>,
    },
    TeammateShared {
        teammates: Vec<String>,
    },
    SameGitOrg {
        git_host: String,
        git_owner: String,
        sibling_name: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareSuggestion {
    pub org: String,
    pub org_name: String,
    pub project: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_rel: Option<String>,
    pub project_key: String,
    pub reason: SuggestionReason,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub parent_shared: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TeammateTrustState {
    Pending,
    Allowed,
    Revoked,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkIntakeMode {
    /// Ask the person before handing incoming work requests to `@Chief`.
    #[default]
    AskFirst,
    /// Wake `@Chief` directly under untrusted taint so it can inspect, route, or raise a dynamic ask.
    AutoTriageChief,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeammateTrust {
    pub org: String,
    pub org_name: String,
    pub person: Teammate,
    pub state: TeammateTrustState,
    pub updated_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_question: Option<String>,
    #[serde(default)]
    pub ask_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_asked_at: Option<u64>,
    #[serde(default)]
    pub work_intake: WorkIntakeMode,
    #[serde(default)]
    pub org_auto_triage_allowed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectAskSummary {
    pub today_count: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub people: Vec<Teammate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_by: Option<Teammate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamProject {
    pub project: String,
    pub name: String,
    pub shareable: bool,
    pub is_polyrepo: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared: Option<SharedWith>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<SharedChildRepo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asks: Option<ProjectAskSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub org_access: Vec<ProjectOrgAccess>,
    /// What the project is where it connects with no git repository behind it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_repo: Option<NoRepo>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NoRepo {
    /// An org's own space, in a folder Sikemux made for it.
    OrgSpace,
    /// A folder the person connected as it is.
    Folder,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamSharing {
    pub orgs: Vec<TeamOrg>,
    pub approvals: Vec<PendingOrgApproval>,
    pub suggestions: Vec<ShareSuggestion>,
    pub projects: Vec<TeamProject>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub teammates: Vec<TeammateTrust>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PresenceState {
    Asking,
    Waiting,
    Active,
    Away,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresenceWork {
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeammatePresence {
    pub person: Teammate,
    pub state: PresenceState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub work: Vec<PresenceWork>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heard: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamPresence {
    pub org: String,
    pub org_name: String,
    pub people: Vec<TeammatePresence>,
}

impl TeamPresence {
    pub fn online(&self) -> usize {
        (self.people.iter())
            .filter(|teammate| teammate.state != PresenceState::Away)
            .count()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamPresenceParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgOnline {
    pub org: String,
    pub online: usize,
}
