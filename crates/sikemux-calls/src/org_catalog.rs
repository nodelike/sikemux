//! Org Project Catalog, Org RBAC settings, Break-Glass Join, and Git Credential Broker RPC types.
//!
//! Wire shapes mirror the `nodelike/sikemux-ee` `/ee/v1/orgs/:orgId/...` contracts so
//! desktop, mobile, and CLI clients share one typed contract with zero duplicated schemas.

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use sikemux_view::device::OrgRole;
pub use sikemux_view::org_catalog::{
    BitbucketLocalMode, GitPermission, GitProvider, OrgAffinity, OrgProjectRequestCall,
    OrgProjectStatus, OrgSyncState, OrgVcsBoundary, ProjectAccessSource, ProjectCreationPolicy,
    ProjectDefaultAccess, ProjectExecutionPolicy, ProjectRequestKind, ProjectRequestResolutionKind,
    ProjectRequestStatus, ProjectRole, ProposedProjectRepo,
};
use sikemux_view::workspace::ProjectInfo;

/// Caller-requested delivery path when minting a short-lived Git credential.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitDeliveryRequestPath {
    Local,
    Shed,
}

impl GitDeliveryRequestPath {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Shed => "shed",
        }
    }
}

/// Server-resolved delivery path returned by `POST /ee/v1/orgs/:orgId/projects/:projectId/git-token`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitDeliveryPath {
    Shed,
    LocalDirect,
    LocalProxy,
    LocalOauth3lo,
}

/// A Git repository attached to an org project (projects may have 0, 1, or N repos).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogRepo {
    pub id: String,
    pub alias: String,
    pub provider: GitProvider,
    pub remote_url: String,
    pub repo_slug: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_hash: Option<String>,
    #[serde(default)]
    pub is_primary: bool,
    #[serde(default)]
    pub created_at: String,
}

/// One org project visible to the signed-in member in the catalog.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogProject {
    pub id: String,
    pub org_id: String,
    pub slug: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub default_access: ProjectDefaultAccess,
    pub default_project_role: ProjectRole,
    pub execution_policy: ProjectExecutionPolicy,
    pub production_approval_quorum: u32,
    #[serde(default)]
    pub discoverable: bool,
    pub status: OrgProjectStatus,
    pub created_by: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
    #[serde(default)]
    pub repos: Vec<OrgCatalogRepo>,
    pub effective_role: ProjectRole,
    pub can_write: bool,
    pub can_manage: bool,
    pub can_approve_production: bool,
    pub git_permission: GitPermission,
    pub access_source: ProjectAccessSource,
    #[serde(default)]
    pub via_break_glass: bool,
    pub vault_epoch: u64,
}

impl OrgCatalogProject {
    /// Populate derived convenience flags after deserializing from the EE API.
    pub fn normalize(&mut self) {
        self.via_break_glass = self.access_source == ProjectAccessSource::BreakGlass;
    }
}

/// Params for `org_catalog.list`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogListParams {
    pub org_id: String,
}

/// Answer for `org_catalog.list` (`GET /ee/v1/orgs/:orgId/catalog`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogResponse {
    pub org_id: String,
    pub org_role: OrgRole,
    pub project_creation: ProjectCreationPolicy,
    #[serde(alias = "canCreateProject")]
    pub can_create_projects: bool,
    pub revocation_epoch: u64,
    pub bitbucket_local_mode: BitbucketLocalMode,
    #[serde(default)]
    pub projects: Vec<OrgCatalogProject>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub org_vcs_boundaries: Vec<OrgVcsBoundary>,
}

impl OrgCatalogResponse {
    pub fn normalize(&mut self) {
        for project in &mut self.projects {
            project.normalize();
        }
    }
}

/// Params for `org_catalog.git_token`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogGitTokenParams {
    pub org_id: String,
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission: Option<GitPermission>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_path: Option<GitDeliveryRequestPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_key: Option<String>,
}

/// Commit author attribution returned by the Git broker.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitTokenAuthor {
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub member_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
}

/// Answer for `org_catalog.git_token` (`POST /ee/v1/orgs/:orgId/projects/:projectId/git-token`).
///
/// Custom `Debug` always redacts `token` so credentials never leak into logs or stderr.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogGitTokenResponse {
    pub provider: GitProvider,
    pub repo_id: String,
    pub repo_alias: String,
    pub repo_slug: String,
    pub permission: GitPermission,
    pub delivery_path: GitDeliveryPath,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_jti: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    pub clone_url: String,
    pub remote_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub author: GitTokenAuthor,
}

impl fmt::Debug for OrgCatalogGitTokenResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OrgCatalogGitTokenResponse")
            .field("provider", &self.provider)
            .field("repo_id", &self.repo_id)
            .field("repo_alias", &self.repo_alias)
            .field("repo_slug", &self.repo_slug)
            .field("permission", &self.permission)
            .field("delivery_path", &self.delivery_path)
            .field("token", &self.token.as_ref().map(|_| "[REDACTED]"))
            .field("token_jti", &self.token_jti)
            .field("username", &self.username)
            .field("clone_url", &self.clone_url)
            .field("remote_url", &self.remote_url)
            .field("expires_at", &self.expires_at)
            .field("author", &self.author)
            .finish()
    }
}

/// Params for `org_catalog.clone_repo`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogCloneRepoParams {
    pub org_id: String,
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_dir: Option<String>,
}

/// Answer for `org_catalog.clone_repo`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogCloneRepoResult {
    pub project: ProjectInfo,
    pub org_id: String,
    pub org_project_id: String,
    pub repo_id: String,
    pub repo_alias: String,
    pub clone_url: String,
    pub remote_url: String,
    pub delivery_path: GitDeliveryPath,
    pub permission: GitPermission,
}

/// Params for `org_catalog.break_glass`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogBreakGlassParams {
    pub org_id: String,
    pub project_id: String,
    pub reason: String,
}

/// Audit record returned by `POST /ee/v1/orgs/:orgId/projects/:projectId/break-glass`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BreakGlassAuditEntry {
    pub id: String,
    pub project_id: String,
    pub actor_user_id: String,
    pub actor_role: OrgRole,
    pub reason: String,
    pub granted_role: ProjectRole,
    pub created_at: String,
}

/// Project grant summary returned alongside a break-glass audit entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BreakGlassGrantSummary {
    pub id: String,
    pub role: ProjectRole,
    pub source: ProjectAccessSource,
    pub can_approve_production: bool,
}

/// Answer for `org_catalog.break_glass`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogBreakGlassResult {
    pub audit: BreakGlassAuditEntry,
    pub grant: BreakGlassGrantSummary,
}

/// Params for `org_catalog.rbac_settings`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogRbacSettingsParams {
    pub org_id: String,
}

/// Org-level RBAC settings summary returned by `org_catalog.rbac_settings`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgRbacSettings {
    pub org_id: String,
    pub org_role: OrgRole,
    pub project_creation: ProjectCreationPolicy,
    pub can_create_projects: bool,
    pub revocation_epoch: u64,
    pub bitbucket_local_mode: BitbucketLocalMode,
}

/// Params for `org_catalog.update_rbac_settings`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateOrgRbacSettingsParams {
    pub org_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_creation: Option<ProjectCreationPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitbucket_local_mode: Option<BitbucketLocalMode>,
}

/// Answer for `org_catalog.update_rbac_settings` (`PATCH /ee/v1/orgs/:orgId/rbac/settings`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgRbacSettingsUpdated {
    pub org_id: String,
    pub project_creation: ProjectCreationPolicy,
    pub revocation_epoch: u64,
    pub bitbucket_local_mode: BitbucketLocalMode,
}

/// Params for `org_catalog.sync`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogSyncParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
}

/// Summary returned by `org_catalog.sync`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogSyncResult {
    pub synced_orgs: usize,
    /// Organizations, and servers, whose answer could not be read.
    #[serde(default)]
    pub unread: usize,
    /// Names of the organizations that would not show this person their projects.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forbidden: Vec<String>,
    pub projects_materialized: usize,
    pub projects_updated: usize,
    pub projects_revoked: usize,
    pub repos_matched_in_memory: usize,
}

/// Params for `org_catalog.link_repo`.
/// When `path` is provided, binds that local checkout to `org_repo_id` on `project_id`.
/// When `path` is omitted and `scan` is true, scans configured `project_roots` on demand and
/// returns matching local checkout candidates without auto-mutating unless unambiguous or requested.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogLinkRepoParams {
    pub project_id: String,
    pub org_repo_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    #[serde(default)]
    pub scan: bool,
}

/// A local checkout candidate found during an explicit on-demand `project_roots` scan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogLinkRepoCandidate {
    pub path: PathBuf,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
}

/// Answer for `org_catalog.link_repo`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogLinkRepoResult {
    pub project: ProjectInfo,
    #[serde(default)]
    pub linked: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<OrgCatalogLinkRepoCandidate>,
}

/// Params for `org_catalog.connect_project`: links an existing local project to an org project
/// in place (preserving local chats, repos, and history without creating a duplicate rail entry).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogConnectProjectParams {
    pub local_project_id: String,
    pub org_id: String,
    pub org_project_id: String,
}

/// Answer for `org_catalog.connect_project`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogConnectProjectResult {
    pub project: ProjectInfo,
}

/// Parameters for `org_catalog.keep_local`: keeps a project whose org project is archived, or
/// no longer open to the person, as a project of this computer alone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogKeepLocalParams {
    pub project_id: String,
    /// Lets go of a project that is still open in its org, on this computer only.
    #[serde(default)]
    pub disconnect: bool,
}

/// Params for `org_catalog.publish`: puts a local project in an org's catalog.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogPublishParams {
    pub project_id: String,
    pub org_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub default_access: ProjectDefaultAccess,
    #[serde(default)]
    pub discoverable: bool,
}

/// Params for `org_catalog.archive` and `org_catalog.restore`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogProjectParams {
    pub org_id: String,
    pub org_project_id: String,
}

/// Params for `org_catalog.keep_personal`: stops suggesting an org for a local project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogKeepPersonalParams {
    pub project_id: String,
    pub org_id: String,
}

/// One project in an org's directory, open to the person or not.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgDirectoryProject {
    pub id: String,
    pub slug: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub repo_count: u32,
    #[serde(default)]
    pub has_access: bool,
    #[serde(default)]
    pub can_manage: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_request_id: Option<String>,
}

/// Answer for `org_catalog.directory`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgDirectory {
    pub org_id: String,
    #[serde(default)]
    pub can_create_projects: bool,
    #[serde(default)]
    pub projects: Vec<OrgDirectoryProject>,
}

/// What the person asks an org's project managers for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum OrgProjectAsk {
    /// A new org project made from a local one.
    CreateProject { project_id: String },
    /// A local project's repositories added to an org project.
    AttachRepo {
        project_id: String,
        target_project_id: String,
    },
    /// Access to a project the directory shows.
    AccessProject { target_project_id: String },
}

/// Params for `org_catalog.request`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogRequestParams {
    pub org_id: String,
    pub ask: OrgProjectAsk,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Params for `org_catalog.requests`: the local projects the person is waiting on an org to add.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogRequestsParams {
    pub org_id: String,
}

/// Params for `org_catalog.cancel_request`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogCancelRequestParams {
    pub org_id: String,
    pub request_id: String,
}

/// A request waiting on an org's project managers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgProjectRequest {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposed_slug: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proposed_repos: Vec<OrgProposedRepo>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgProposedRepo {
    pub remote_url: String,
}

/// Params for `org_catalog.scan_and_link`: explicitly scans a user-chosen root folder for git
/// checkouts matching cached org catalog repos and binds them locally without re-cloning.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogScanAndLinkParams {
    pub root_dir: PathBuf,
    /// Links only this project's repositories; every project's without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_depth: Option<u8>,
    #[serde(default)]
    pub dry_run: bool,
}

/// One local checkout matched to an org catalog repo during `org_catalog.scan_and_link`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScannedLinkedRepo {
    pub project_id: String,
    pub project_name: String,
    pub org_id: String,
    pub org_project_id: String,
    pub org_repo_id: String,
    pub repo_alias: String,
    pub path: PathBuf,
    pub remote_identity: String,
    #[serde(default)]
    pub already_linked: bool,
}

/// An uncataloged local checkout matching an org's advertised VCS boundaries discovered during
/// `org_catalog.scan_and_link`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScannedUncatalogedRepo {
    pub path: PathBuf,
    pub name: String,
    pub remote_url: String,
    pub remote_identity: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org_affinity: Option<OrgAffinity>,
}

/// Answer for `org_catalog.scan_and_link`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogScanAndLinkResult {
    pub root_dir: PathBuf,
    pub scanned_repos: usize,
    #[serde(default)]
    pub linked: Vec<ScannedLinkedRepo>,
    #[serde(default)]
    pub uncataloged: Vec<ScannedUncatalogedRepo>,
}

/// One org project request returned by `GET /ee/v1/orgs/:orgId/project-requests` and
/// approve/reject mutations.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgProjectRequest {
    pub id: String,
    pub org_id: String,
    pub kind: ProjectRequestKind,
    pub status: ProjectRequestStatus,
    pub requested_by_user_id: String,
    pub requested_by_member_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposed_slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposed_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposed_description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposed_default_access: Option<ProjectDefaultAccess>,
    #[serde(default)]
    pub proposed_discoverable: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proposed_repos: Vec<ProposedProjectRepo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_role: Option<ProjectRole>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden_converted: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_project_id: Option<String>,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub can_decide: Option<bool>,
}

/// Params for `org_catalog.list_org_requests`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogListOrgRequestsParams {
    pub org_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ProjectRequestStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ProjectRequestKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mine: Option<bool>,
}

/// Answer for `org_catalog.list_org_requests` (`GET /ee/v1/orgs/:orgId/project-requests`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogListOrgRequestsResponse {
    pub org_id: String,
    #[serde(default)]
    pub requests: Vec<OrgProjectRequest>,
}

/// Params for `org_catalog.approve_request`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogApproveRequestParams {
    pub org_id: String,
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution_kind: Option<ProjectRequestResolutionKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_access: Option<ProjectDefaultAccess>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discoverable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repos: Option<Vec<ProposedProjectRepo>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_override: Option<ProjectRole>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub add_repo_rules: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_note: Option<String>,
}

/// Answer for `org_catalog.approve_request`
/// (`POST /ee/v1/orgs/:orgId/project-requests/:requestId/approve`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogApproveRequestResponse {
    pub request: OrgProjectRequest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution_kind: Option<ProjectRequestKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attached_repos: Vec<OrgCatalogRepo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant: Option<serde_json::Value>,
}

/// Params for `org_catalog.reject_request`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogRejectRequestParams {
    pub org_id: String,
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_note: Option<String>,
}

/// Answer for `org_catalog.reject_request`
/// (`POST /ee/v1/orgs/:orgId/project-requests/:requestId/reject`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgCatalogRejectRequestResponse {
    pub request: OrgProjectRequest,
}
