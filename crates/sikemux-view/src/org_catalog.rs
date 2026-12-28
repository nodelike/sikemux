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

/// View-only hint populated when a project's previous server access is `Revoked` while the user is
/// signed into another dedicated server with no organization membership yet (org server move).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingOrgServerMove {
    pub server_name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending_approval: bool,
}

/// Link tying a local `ProjectInfo` to an authoritative org catalog project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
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
    pub can_write: bool,
    pub can_manage: bool,
    pub can_approve_production: bool,
    pub git_permission: GitPermission,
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
    /// Transient view hint set by Core when `org_sync_state` is `Revoked` and the user is signed
    /// into a dedicated server without an organization yet. Always `None` on disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_server_move: Option<PendingOrgServerMove>,
}

impl<'de> Deserialize<'de> for OrgProjectLink {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        fn deserialize_present_opt_bool<'de, D>(
            deserializer: D,
        ) -> Result<Option<Option<bool>>, D::Error>
        where
            D: serde::Deserializer<'de>,
        {
            Ok(Some(Option::<bool>::deserialize(deserializer)?))
        }

        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Raw {
            org_id: String,
            #[serde(default)]
            org_name: Option<String>,
            #[serde(default)]
            org_logo: Option<String>,
            org_project_id: String,
            slug: String,
            role: ProjectRole,
            #[serde(default, deserialize_with = "deserialize_present_opt_bool")]
            can_write: Option<Option<bool>>,
            #[serde(default)]
            can_manage: bool,
            #[serde(default)]
            can_approve_production: bool,
            #[serde(default = "default_git_permission")]
            git_permission: GitPermission,
            #[serde(default)]
            org_sync_state: OrgSyncState,
            #[serde(default)]
            execution_policy: Option<ProjectExecutionPolicy>,
            #[serde(default)]
            access_source: Option<ProjectAccessSource>,
            #[serde(default)]
            via_break_glass: bool,
            #[serde(default)]
            vault_epoch: Option<u64>,
            #[serde(default)]
            last_synced_at: Option<u64>,
            #[serde(default)]
            discoverable: bool,
            #[serde(default)]
            paused: bool,
            #[serde(default)]
            pending_server_move: Option<PendingOrgServerMove>,
        }

        let raw = Raw::deserialize(deserializer)?;
        let is_active = raw.org_sync_state == OrgSyncState::Active;
        // Legacy persisted links predating `can_write` omit the key; infer write
        // access only for active non-viewer links, and fail closed on explicit `null`,
        // `Viewer`, or inactive links even if `canWrite: true` was present.
        let can_write = match raw.can_write {
            Some(Some(explicit)) => is_active && explicit && raw.role != ProjectRole::Viewer,
            Some(None) => false,
            None => is_active && raw.role != ProjectRole::Viewer,
        };
        Ok(Self {
            org_id: raw.org_id,
            org_name: raw.org_name,
            org_logo: raw.org_logo,
            org_project_id: raw.org_project_id,
            slug: raw.slug,
            role: raw.role,
            can_write,
            can_manage: raw.can_manage,
            can_approve_production: raw.can_approve_production,
            git_permission: raw.git_permission,
            org_sync_state: raw.org_sync_state,
            execution_policy: raw.execution_policy,
            access_source: raw.access_source,
            via_break_glass: raw.via_break_glass,
            vault_epoch: raw.vault_epoch,
            last_synced_at: raw.last_synced_at,
            discoverable: raw.discoverable,
            paused: raw.paused,
            pending_server_move: raw.pending_server_move,
        })
    }
}

impl OrgProjectLink {
    pub fn is_active(&self) -> bool {
        self.org_sync_state == OrgSyncState::Active
    }

    pub fn is_viewer(&self) -> bool {
        self.role == ProjectRole::Viewer || !self.can_write
    }

    pub fn is_pending_server_move(&self) -> bool {
        self.org_sync_state == OrgSyncState::Revoked && self.pending_server_move.is_some()
    }

    pub fn is_explicit(&self) -> bool {
        self.access_source
            .is_some_and(ProjectAccessSource::is_explicit)
    }
}

/// Broadcast org/project autonomy policy lock state for permission menus across Mac, iOS, and Android.
///
/// Carried as additive optional JSON (`permissionPolicy`) on `ChatHead` and `ProjectInfo` so
/// clients render locked rows (`Auto`, `YOLO`) and policy copy without duplicating policy rules.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionPolicyLock {
    /// Highest `PermissionMode` allowed (`"workspace-write"`, `"auto"`, or `"bypass"`).
    pub max_mode: sikemux_wire::protocol::PermissionMode,
    /// Permission modes explicitly disabled by org policy or read-only/inactive project role.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locked_modes: Vec<sikemux_wire::protocol::PermissionMode>,
    /// Human-readable reason explaining why higher modes are locked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Organization display name enforcing this policy, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_name: Option<String>,
    /// True when the org's policy could not be verified (unreachable, stale, or tampered) and
    /// Sikemux is failing closed to Safe mode.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unchecked: bool,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_org_project_link_without_can_write_preserves_write_for_active_non_viewer() {
        let active_lead: OrgProjectLink = serde_json::from_str(
            r#"{
                "orgId": "org_1",
                "orgProjectId": "op_1",
                "slug": "sikemux",
                "role": "lead"
            }"#,
        )
        .unwrap();
        assert!(active_lead.is_active());
        assert!(active_lead.can_write);
        assert!(!active_lead.is_viewer());

        let active_contrib: OrgProjectLink = serde_json::from_str(
            r#"{
                "orgId": "org_1",
                "orgProjectId": "op_2",
                "slug": "api",
                "role": "contributor",
                "orgSyncState": "active"
            }"#,
        )
        .unwrap();
        assert!(active_contrib.can_write);
        assert!(!active_contrib.is_viewer());

        let legacy_viewer: OrgProjectLink = serde_json::from_str(
            r#"{
                "orgId": "org_1",
                "orgProjectId": "op_3",
                "slug": "readonly",
                "role": "viewer",
                "orgSyncState": "active"
            }"#,
        )
        .unwrap();
        assert!(!legacy_viewer.can_write);
        assert!(legacy_viewer.is_viewer());

        let explicit_false: OrgProjectLink = serde_json::from_str(
            r#"{
                "orgId": "org_1",
                "orgProjectId": "op_4",
                "slug": "restricted",
                "role": "contributor",
                "canWrite": false,
                "orgSyncState": "active"
            }"#,
        )
        .unwrap();
        assert!(!explicit_false.can_write);
        assert!(explicit_false.is_viewer());

        let legacy_revoked: OrgProjectLink = serde_json::from_str(
            r#"{
                "orgId": "org_1",
                "orgProjectId": "op_5",
                "slug": "revoked",
                "role": "contributor",
                "orgSyncState": "revoked"
            }"#,
        )
        .unwrap();
        assert!(!legacy_revoked.is_active());
        assert!(!legacy_revoked.can_write);

        let legacy_archived: OrgProjectLink = serde_json::from_str(
            r#"{
                "orgId": "org_1",
                "orgProjectId": "op_6",
                "slug": "archived",
                "role": "lead",
                "orgSyncState": "archived"
            }"#,
        )
        .unwrap();
        assert!(!legacy_archived.is_active());
        assert!(!legacy_archived.can_write);

        // Viewer with canManage: true and omitted canWrite must stay read-only.
        let viewer_with_manage: OrgProjectLink = serde_json::from_str(
            r#"{
                "orgId": "org_1",
                "orgProjectId": "op_7",
                "slug": "viewer-manage",
                "role": "viewer",
                "canManage": true,
                "orgSyncState": "active"
            }"#,
        )
        .unwrap();
        assert!(!viewer_with_manage.can_write);
        assert!(viewer_with_manage.is_viewer());

        // Revoked link with explicit canWrite: true must still fail closed.
        let revoked_with_write: OrgProjectLink = serde_json::from_str(
            r#"{
                "orgId": "org_1",
                "orgProjectId": "op_8",
                "slug": "revoked-write",
                "role": "lead",
                "canWrite": true,
                "orgSyncState": "revoked"
            }"#,
        )
        .unwrap();
        assert!(!revoked_with_write.is_active());
        assert!(!revoked_with_write.can_write);
        assert!(revoked_with_write.is_viewer());

        // Lead with explicit `"canWrite": null` fails closed (distinct from omitted key).
        let explicit_null: OrgProjectLink = serde_json::from_str(
            r#"{
                "orgId": "org_1",
                "orgProjectId": "op_9",
                "slug": "null-write",
                "role": "lead",
                "canWrite": null,
                "orgSyncState": "active"
            }"#,
        )
        .unwrap();
        assert!(explicit_null.is_active());
        assert!(!explicit_null.can_write);
        assert!(explicit_null.is_viewer());
    }
}
