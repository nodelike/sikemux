//! Shared Org Project Catalog & RBAC enums and project-link metadata.
//!
//! Used by both `sikemux-view` (for `ProjectInfo.org_project` and `AttachedRepo`) and
//! `sikemux-calls` (for `org_catalog.*` RPC contracts) so there is one canonical schema.

use serde::{Deserialize, Serialize};

/// Who may create new projects inside an organization.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectCreationPolicy {
    EveryMember,
    ManagersAndAdmins,
    AdminsOnly,
}

/// How Bitbucket Cloud local checkouts authenticate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BitbucketLocalMode {
    Proxy,
    Oauth3lo,
}

/// Default project visibility across the organization.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectDefaultAccess {
    AllMembers,
    AssignedOnly,
}

/// Effective or assigned role within a single org project.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectRole {
    Lead,
    Contributor,
    Viewer,
}

/// Where work in an org project is allowed to execute.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectExecutionPolicy {
    Any,
    ShedPreferred,
    ShedOnly,
}

/// Lifecycle state of an org project.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrgProjectStatus {
    Active,
    Archived,
}

/// Supported Git hosting providers for repo-backed org projects.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitProvider {
    Github,
    BitbucketCloud,
    BitbucketDc,
    Gitlab,
    #[serde(other)]
    Generic,
}

/// Effective repository permission granted to the member.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitPermission {
    Read,
    Write,
}

/// How the member obtained access to an org project.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectAccessSource {
    Direct,
    Team,
    DefaultAccess,
    BreakGlass,
}

impl ProjectAccessSource {
    /// True when the member was explicitly added to the project (directly or via a team),
    /// as opposed to seeing it through org-wide default access or break-glass.
    pub fn is_explicit(self) -> bool {
        matches!(self, Self::Direct | Self::Team)
    }
}

/// Local sync state of an org-linked project.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrgSyncState {
    #[default]
    Active,
    Revoked,
    Archived,
}

fn default_git_permission() -> GitPermission {
    GitPermission::Read
}

/// Link tying a local `ProjectInfo` to an authoritative org catalog project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgProjectLink {
    pub org_id: String,
    /// Kept on the link so a project whose access ended still says whose it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_logo: Option<String>,
    pub org_project_id: String,
    pub slug: String,
    pub role: ProjectRole,
    #[serde(default)]
    pub can_write: bool,
    #[serde(default)]
    pub can_manage: bool,
    #[serde(default)]
    pub can_approve_production: bool,
    #[serde(default = "default_git_permission")]
    pub git_permission: GitPermission,
    #[serde(default)]
    pub org_sync_state: OrgSyncState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_policy: Option<ProjectExecutionPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_source: Option<ProjectAccessSource>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub via_break_glass: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_epoch: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_synced_at: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub discoverable: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
}

impl OrgProjectLink {
    pub fn is_active(&self) -> bool {
        self.org_sync_state == OrgSyncState::Active
    }

    pub fn is_viewer(&self) -> bool {
        self.role == ProjectRole::Viewer || !self.can_write
    }

    pub fn is_explicit(&self) -> bool {
        self.access_source
            .is_some_and(ProjectAccessSource::is_explicit)
    }
}

/// Hint recorded on an unlinked local project when an org catalog project appears to match it
/// by shared repository remote URL or slug, avoiding duplicate auto-materialized rail entries.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgMatchHint {
    pub org_id: String,
    pub org_project_id: String,
    pub org_project_name: String,
    pub org_project_slug: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_repo_identity: Option<String>,
}

/// A VCS host/namespace boundary advertised by an org catalog (derived from
/// `org_repo_rules` and active org git connections).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgVcsBoundary {
    pub host: String,
    pub owner: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<GitProvider>,
}

/// In-memory VCS affinity for an uncataloged local project whose Git remote matches an org's
/// advertised `orgVcsBoundaries`. Never persisted, never shadow-shared, never wears the org mark.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgAffinity {
    pub org_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_logo: Option<String>,
    pub matched_boundary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matched_remote: Option<String>,
    #[serde(default)]
    pub can_create_projects: bool,
}

/// Kind of org project request submitted by a member.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectRequestKind {
    CreateProject,
    AttachRepo,
    AccessProject,
    #[serde(other)]
    Unknown,
}

impl ProjectRequestKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CreateProject => "create_project",
            Self::AttachRepo => "attach_repo",
            Self::AccessProject => "access_project",
            Self::Unknown => "unknown",
        }
    }
}

/// Approver-side resolution override when approving a `create_project` or `attach_repo` request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectRequestResolutionKind {
    CreateProject,
    AttachRepo,
}

impl ProjectRequestResolutionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CreateProject => "create_project",
            Self::AttachRepo => "attach_repo",
        }
    }
}

/// Lifecycle state of an org project request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectRequestStatus {
    Pending,
    Approved,
    Rejected,
    Cancelled,
    #[serde(other)]
    Unknown,
}

impl ProjectRequestStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::Cancelled => "cancelled",
            Self::Unknown => "unknown",
        }
    }
}

/// A repository proposed in an org project request or approver override.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposedProjectRepo {
    pub alias: String,
    pub provider: GitProvider,
    pub remote_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_primary: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_hash: Option<String>,
}

/// Structured payload attached to an Ask (`PersonCall`) projecting a pending org project request
/// so approvers can approve/reject in one click or open Change & Approve inline.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgProjectRequestCall {
    pub org_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_name: Option<String>,
    pub request_id: String,
    pub kind: ProjectRequestKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposed_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposed_slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposed_description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposed_default_access: Option<ProjectDefaultAccess>,
    #[serde(default)]
    pub proposed_discoverable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_project_name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proposed_repos: Vec<ProposedProjectRepo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_role: Option<ProjectRole>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requester: Option<String>,
    pub requested_by_user_id: String,
    pub requested_by_member_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_add_repo_rules: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}
