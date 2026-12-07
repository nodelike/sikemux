//! Work between people: a project shared with an org, and what its teammates see of it. Across
//! people only a member's name, picture and membership id travel.

use serde::{Deserialize, Serialize};

/// Someone in an org, as their teammates see them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Teammate {
    /// Their membership id in the org.
    pub member: String,
    pub name: String,
    /// The address of their account's picture, when they have one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
    /// Whether this is the person themselves.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub you: bool,
}

fn default_true() -> bool {
    true
}

fn is_allowed(status: &RepoAllowStatus) -> bool {
    *status == RepoAllowStatus::Allowed
}

/// Whether a repository can be connected directly to an org under its Allowed Repositories rules.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RepoAllowStatus {
    #[default]
    Allowed,
    ApprovalRequired,
    ApprovalPending,
    NoRemote,
}

/// Per-org allowlist access for an unconnected project.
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

/// A child repository discovered under a polyrepo project folder, with its share opt-in state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedChildRepo {
    pub name: String,
    pub rel_path: String,
    pub checked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict_org: Option<String>,
    /// Teammates who share this child repository in the org.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_by: Vec<String>,
    /// SHA-256 identity hash used to persist suggestion dismissals.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub project_key: String,
    /// Normalized repository slug (`host/owner/repo`), when the child repo has a Git remote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_slug: Option<String>,
    #[serde(default, skip_serializing_if = "is_allowed")]
    pub allow_status: RepoAllowStatus,
}

/// Who a project's board is shared with, and who it could be.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSharing {
    pub project: String,
    /// False when the folder is neither a git repository nor a container of child git repositories.
    #[serde(default = "default_true")]
    pub shareable: bool,
    /// The org its board is shared with; none while only its owner sees it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared: Option<SharedWith>,
    /// The orgs it could be shared with: those the account is in whose Team plan is paid.
    pub orgs: Vec<OrgChoice>,
    /// Discovered child repositories when the project folder is a polyrepo container.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<SharedChildRepo>,
    /// Active local suggestions for this project or its unchecked child repositories.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suggestions: Vec<ShareSuggestion>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedWith {
    pub org: String,
    pub name: String,
    /// Whether teammates read it now. Off while the org's Team plan is unpaid or sharing is paused.
    pub on: bool,
    /// True when the person explicitly paused sharing on this project.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
    /// Everyone in the org, the person included.
    pub people: Vec<Teammate>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedOrg {
    pub org: String,
    pub name: String,
    /// The org's logo, which the core's `orgLogo` call hands back as a picture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    /// The person paused sharing the project's board with the org.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgChoice {
    pub org: String,
    pub name: String,
    /// How many people are in it, the person included.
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

fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoConnectPrefix {
    pub org: String,
    pub git_host: String,
    pub git_owner: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgOnboardingOffer {
    pub org: String,
    pub org_name: String,
    pub repo_count: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repo_names: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prefixes: Vec<AutoConnectPrefix>,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub conflict_count: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectOrgReposResult {
    pub connected: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub skipped_conflicts: u32,
    pub sharing: TeamSharing,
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
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamSharing {
    pub orgs: Vec<TeamOrg>,
    pub approvals: Vec<PendingOrgApproval>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub onboarding: Vec<OrgOnboardingOffer>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auto_connect_prefixes: Vec<AutoConnectPrefix>,
    pub suggestions: Vec<ShareSuggestion>,
    pub projects: Vec<TeamProject>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub teammates: Vec<TeammateTrust>,
}

/// Where a teammate stands right now, in the order the window shows them: those who need the
/// person first, away last.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PresenceState {
    /// They asked the person something that waits on an answer.
    Asking,
    /// One of their agents waits on them.
    Waiting,
    /// Their host is reachable now.
    Active,
    Away,
}

/// An agent a teammate has at work, as their board shares it.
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
    /// What they asked, or the task their agent waits on them for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub work: Vec<PresenceWork>,
    /// When their host was last heard from, in epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heard: Option<u64>,
}

/// The people of one org and where each stands, the person left out.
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
    /// The project in front: its org's people, and none for a project no org shares.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The workspace shown, whose org's people show while no project is in front.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
}

/// How many of an org's people, the person left out, are online now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgOnline {
    pub org: String,
    pub online: usize,
}
