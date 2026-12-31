//! Org Project Catalog, Org RBAC settings, Break-Glass Join, automatic Git repo access,
//! and background in-memory catalog sync into the local workspace.
//!
//! Calls `nodelike/sikemux-ee` `/ee/v1/orgs/:orgId/...` routes as this host, keeps tokens
//! redacted from logs/argv/URLs, and configures local checkouts with `sikemux git-credential`.

pub mod requests;
pub mod shed_auth;
pub(crate) mod sync;

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::server::parts::Parts;
use reqwest::Method;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use sikemux_calls::org_catalog::{
    GitDeliveryPath, GitDeliveryRequestPath, GitPermission, GitProvider,
    OrgCatalogBreakGlassParams, OrgCatalogBreakGlassResult, OrgCatalogCancelRequestParams,
    OrgCatalogCloneRepoParams, OrgCatalogCloneRepoResult, OrgCatalogConnectProjectParams,
    OrgCatalogConnectProjectResult, OrgCatalogGitTokenParams, OrgCatalogGitTokenResponse,
    OrgCatalogKeepPersonalParams, OrgCatalogLinkRepoCandidate, OrgCatalogLinkRepoParams,
    OrgCatalogLinkRepoResult, OrgCatalogListOrgRequestsParams, OrgCatalogListParams,
    OrgCatalogProjectParams, OrgCatalogRbacSettingsParams, OrgCatalogRepo, OrgCatalogRequestParams,
    OrgCatalogRequestsParams, OrgCatalogResponse, OrgCatalogScanAndLinkParams,
    OrgCatalogScanAndLinkResult, OrgCatalogSyncParams, OrgCatalogSyncResult, OrgDirectory,
    OrgProjectAsk, OrgProjectRequest, OrgProjectStatus, OrgRbacSettings, OrgRbacSettingsUpdated,
    ProjectRequestStatus, ScannedLinkedRepo, ScannedUncatalogedRepo, UpdateOrgRbacSettingsParams,
};
use sikemux_calls::project_roots::ScanParams;
use sikemux_git::git_command;
pub(crate) use sikemux_git::remote::normalized_remote;
use sikemux_view::org_catalog::{OrgProjectLink, OrgSyncState};
use sikemux_view::workspace::{org_kept_away, org_project_identity, AttachedRepo, ProjectInfo};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use crate::server::changed::{ChangedCore, What};
use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::WorkspaceParts;

use super::account::api::{as_host_on, host_request_on};
use super::connection::blocking;
use super::new_project::{claim_folder, folder_name, projects_folder, repo_name};
use super::{Core, CoreError, CoreResult};

const CLONE_USER_ENV: &str = "SIKEMUX_CLONE_GIT_USER";
const CLONE_PASS_ENV: &str = "SIKEMUX_CLONE_GIT_PASS";

/// Parsed `key=value` lines read from Git's credential helper stdin protocol.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitCredentialInput {
    pub protocol: Option<String>,
    pub host: Option<String>,
    pub path: Option<String>,
    pub username: Option<String>,
    pub url: Option<String>,
}

/// Org/project/repo target parsed from an EE Smart-HTTP Git Proxy path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProxyUrlTarget {
    pub org_id: String,
    pub project_id: String,
    pub repo_id: String,
}

pub(crate) fn validate_path_segment(name: &str, value: &str) -> CoreResult<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(CoreError::from(format!("{name} is required")));
    }
    if trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(CoreError::from(format!(
            "{name} contains invalid characters"
        )));
    }
    Ok(trimmed.to_owned())
}

fn contains_line_break_or_nul(value: &str) -> bool {
    value.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
}

fn validate_clone_url(url: &str) -> CoreResult<String> {
    let trimmed = url.trim();
    if contains_line_break_or_nul(trimmed) {
        return Err(CoreError::from(
            "repository clone URL contains control characters",
        ));
    }
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return Err(CoreError::from(
            "org catalog clone URL must use http:// or https://",
        ));
    }
    Ok(trimmed.to_owned())
}

pub(crate) fn resolve_org_server_typed(
    core: &Core,
    org_id: &sikemux_accounts::CanonicalOrgId,
) -> CoreResult<(
    Arc<crate::server::registry::ServerContext>,
    sikemux_accounts::RawOrgId,
    sikemux_accounts::CanonicalOrgId,
)> {
    let Some((server, raw)) = core.servers().for_org(org_id) else {
        return Err(CoreError::from(
            "no connected server owns that organization",
        ));
    };
    let canonical = server.canonical_org(&raw);
    Ok((server, raw, canonical))
}

pub(crate) fn resolve_org_server(
    core: &Core,
    org_id: &str,
) -> CoreResult<(
    Arc<crate::server::registry::ServerContext>,
    sikemux_accounts::RawOrgId,
    sikemux_accounts::CanonicalOrgId,
)> {
    let trimmed = org_id.trim();
    if trimmed.is_empty() {
        return Err(CoreError::from("orgId is required"));
    }
    let parsed = sikemux_accounts::CanonicalOrgId::parse(trimmed)
        .ok_or_else(|| CoreError::from("invalid orgId"))?;
    resolve_org_server_typed(core, &parsed)
}

async fn as_host_for_org<T: DeserializeOwned>(
    core: &Core,
    org_id: &str,
    method: Method,
    suffix: &str,
    body: Option<Value>,
) -> CoreResult<T> {
    let (server, raw_org, _) = resolve_org_server(core, org_id)?;
    let path = format!("/ee/v1/orgs/{raw_org}{suffix}");
    as_host_on(core, &server, method, &path, body).await
}

async fn as_host_json_for_org(
    core: &Core,
    org_id: &str,
    method: Method,
    suffix: &str,
    body: Option<Value>,
) -> CoreResult<Value> {
    let (server, raw_org, _) = resolve_org_server(core, org_id)?;
    let path = format!("/ee/v1/orgs/{raw_org}{suffix}");
    let response = host_request_on(core, &server, method, &path, body).await?;
    let status = response.status();
    let text = response.text().await.map_err(|error| {
        CoreError::from(format!("could not read response from {path}: {error}"))
    })?;
    if !status.is_success() {
        let trimmed = text.trim();
        return Err(CoreError::from(if trimmed.is_empty() {
            format!("the accounts server answered {status} for {path}")
        } else {
            format!("the accounts server answered {status} for {path}: {trimmed}")
        }));
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(json!({ "ok": true }));
    }
    serde_json::from_str::<Value>(trimmed).map_err(|error| {
        CoreError::from(format!(
            "the accounts server sent unreadable JSON for {path}: {error}"
        ))
    })
}

/// Parses Git credential helper stdin (`key=value` lines ending at EOF or a blank line).
pub fn parse_credential_input(stdin: &str) -> GitCredentialInput {
    let mut input = GitCredentialInput::default();
    for raw_line in stdin.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            break;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.to_owned();
        match key {
            "protocol" => input.protocol = Some(value),
            "host" => input.host = Some(value),
            "path" => input.path = Some(value),
            "username" => input.username = Some(value),
            "url" => input.url = Some(value),
            _ => {}
        }
    }
    input
}

/// Extracts `(org_id, project_id, repo_id)` from an EE Smart-HTTP Git Proxy path or URL:
/// `/ee/v1/git-proxy/<orgId>/<projectId>/<repoId>[.git][/...]`
pub fn parse_proxy_url_target(input: &GitCredentialInput) -> Option<ProxyUrlTarget> {
    if let Some(path) = input.path.as_deref() {
        if let Some(target) = parse_proxy_path(path) {
            return Some(target);
        }
    }
    if let Some(raw_url) = input.url.as_deref() {
        if let Ok(parsed) = url::Url::parse(raw_url) {
            return parse_proxy_path(parsed.path());
        }
    }
    None
}

fn parse_proxy_path(path: &str) -> Option<ProxyUrlTarget> {
    let trimmed = path.trim_start_matches('/');
    let rest = trimmed.strip_prefix("ee/v1/git-proxy/")?;
    let mut parts = rest.split('/');
    let org_id = parts.next()?.trim();
    let project_id = parts.next()?.trim();
    let repo_raw = parts.next()?.trim();
    let repo_id = repo_raw.strip_suffix(".git").unwrap_or(repo_raw);
    if org_id.is_empty() || project_id.is_empty() || repo_id.is_empty() {
        return None;
    }
    Some(ProxyUrlTarget {
        org_id: org_id.to_owned(),
        project_id: project_id.to_owned(),
        repo_id: repo_id.to_owned(),
    })
}

/// Converts an RFC 3339 timestamp string into whole Unix epoch seconds.
pub fn parse_rfc3339_epoch_secs(iso: &str) -> Option<i64> {
    OffsetDateTime::parse(iso.trim(), &Rfc3339)
        .ok()
        .map(OffsetDateTime::unix_timestamp)
}

/// Formats a Git credential helper `get` response (`username=...`, `password=...`,
/// optional `password_expiry_utc=...`) while rejecting protocol-injection characters.
pub fn format_credential_output(
    username: &str,
    password: &str,
    expires_at: Option<&str>,
) -> Result<String, String> {
    if username.is_empty() || password.is_empty() {
        return Err("git credential response is missing username or password".into());
    }
    if contains_line_break_or_nul(username) || contains_line_break_or_nul(password) {
        return Err("git credential value contains forbidden control characters".into());
    }
    let mut out = format!("username={username}\npassword={password}\n");
    if let Some(secs) = expires_at
        .and_then(parse_rfc3339_epoch_secs)
        .filter(|secs| *secs > 0)
    {
        out.push_str(&format!("password_expiry_utc={secs}\n"));
    }
    out.push('\n');
    Ok(out)
}

fn posix_single_quote(value: &str) -> String {
    let escaped = value.replace('\'', "'\\''");
    format!("'{escaped}'")
}

/// Formats a Git `credential.<url>.helper` command string invoking `sikemux git-credential`.
pub fn format_credential_helper_command(
    sikemux_bin: &str,
    org_id: &str,
    project_id: &str,
    repo_alias: Option<&str>,
    repo_id: Option<&str>,
    delivery_path: GitDeliveryRequestPath,
) -> Result<String, String> {
    if sikemux_bin.trim().is_empty() || contains_line_break_or_nul(sikemux_bin) {
        return Err("invalid sikemux executable path for git credential helper".into());
    }
    if org_id.trim().is_empty()
        || project_id.trim().is_empty()
        || contains_line_break_or_nul(org_id)
        || contains_line_break_or_nul(project_id)
    {
        return Err("invalid org or project id for git credential helper".into());
    }

    let mut parts = vec![
        posix_single_quote(sikemux_bin),
        posix_single_quote("git-credential"),
        posix_single_quote("--org"),
        posix_single_quote(org_id),
        posix_single_quote("--project"),
        posix_single_quote(project_id),
    ];
    if let Some(alias) = repo_alias.filter(|s| !s.trim().is_empty()) {
        if contains_line_break_or_nul(alias) {
            return Err("invalid repo alias for git credential helper".into());
        }
        parts.push(posix_single_quote("--repo"));
        parts.push(posix_single_quote(alias));
    } else if let Some(id) = repo_id.filter(|s| !s.trim().is_empty()) {
        if contains_line_break_or_nul(id) {
            return Err("invalid repo id for git credential helper".into());
        }
        parts.push(posix_single_quote("--repo-id"));
        parts.push(posix_single_quote(id));
    }
    parts.push(posix_single_quote("--delivery-path"));
    parts.push(posix_single_quote(delivery_path.as_str()));

    Ok(format!("!{}", parts.join(" ")))
}

/// Conditional fetch result for `GET /ee/v1/orgs/:orgId/catalog` using weak `ETag` / `If-None-Match`.
pub(crate) enum CatalogFetch {
    NotModified,
    Modified {
        catalog: OrgCatalogResponse,
        etag: Option<String>,
    },
    /// The server answered that this organization keeps no catalog.
    Missing(CoreError),
    /// The server will not show this person the organization's catalog.
    Forbidden(CoreError),
}

/// Fetches `GET /ee/v1/orgs/:orgId/catalog` with optional `If-None-Match`, honoring `304 Not Modified`.
pub(crate) async fn fetch_catalog_if_modified(
    core: &Core,
    org_id: &str,
    etag: Option<&str>,
) -> CoreResult<CatalogFetch> {
    let (server, raw_org, canonical_org) = resolve_org_server(core, org_id)?;
    let path = format!("/ee/v1/orgs/{raw_org}/catalog");
    let (base, authorization, _) =
        super::account::api::sign_host_request_on(&server, "GET", &path, &[])?;
    let mut request = server
        .http_client()?
        .request(Method::GET, format!("{base}{path}"))
        .header("authorization", authorization);
    if let Some(tag) = etag.map(str::trim).filter(|t| !t.is_empty()) {
        request = request.header(reqwest::header::IF_NONE_MATCH, tag);
    }
    let response = request.send().await.map_err(|error| {
        CoreError::unreachable(
            &format!("the accounts server did not answer {path}"),
            &error,
        )
    })?;
    let status = response.status();
    if status == reqwest::StatusCode::NOT_MODIFIED {
        return Ok(CatalogFetch::NotModified);
    }
    let next_etag = response
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let body = response
        .text()
        .await
        .map_err(|error| CoreError::from(format!("could not read catalog response: {error}")))?;
    if !status.is_success() {
        let trimmed = body.trim();
        let error = CoreError::from(if trimmed.is_empty() {
            format!("the accounts server answered {status}")
        } else {
            format!("the accounts server answered {status}: {trimmed}")
        });
        return match status {
            reqwest::StatusCode::FORBIDDEN => Ok(CatalogFetch::Forbidden(error)),
            reqwest::StatusCode::PAYMENT_REQUIRED | reqwest::StatusCode::NOT_FOUND => {
                Ok(CatalogFetch::Missing(error))
            }
            _ => Err(error),
        };
    }
    let mut catalog: OrgCatalogResponse = sikemux_base::json::from_str(&body).map_err(|error| {
        CoreError::from(format!(
            "the accounts server sent an unreadable catalog: {error}"
        ))
    })?;
    catalog.normalize();
    core.peer()
        .a2a
        .set_min_revocation_epoch(canonical_org.as_str(), catalog.revocation_epoch);
    Ok(CatalogFetch::Modified {
        catalog,
        etag: next_etag,
    })
}

/// Fetches `GET /ee/v1/orgs/:orgId/catalog` for the signed-in account.
pub async fn list(core: &Core, params: OrgCatalogListParams) -> CoreResult<OrgCatalogResponse> {
    let (_, _, canonical_org) = resolve_org_server(core, &params.org_id)?;
    let mut catalog: OrgCatalogResponse =
        as_host_for_org(core, &params.org_id, Method::GET, "/catalog", None).await?;
    catalog.normalize();
    core.peer()
        .a2a
        .set_min_revocation_epoch(canonical_org.as_str(), catalog.revocation_epoch);
    Ok(catalog)
}

/// Runs an immediate in-memory catalog sync for one or all signed-in orgs.
pub async fn sync_catalog(
    core: &Arc<Core>,
    params: OrgCatalogSyncParams,
) -> CoreResult<OrgCatalogSyncResult> {
    sync::sync_all(core, params.org_id.as_deref(), false).await
}

/// Mints a short-lived repo-scoped Git credential via `POST /ee/v1/orgs/:orgId/projects/:projectId/git-token`.
pub async fn git_token(
    core: &Core,
    params: OrgCatalogGitTokenParams,
) -> CoreResult<OrgCatalogGitTokenResponse> {
    let (server, raw_org, canonical_org) = resolve_org_server(core, &params.org_id)?;
    let project_id = validate_path_segment("projectId", &params.project_id)?;

    let local_link = core.workspaces().projects().into_iter().find_map(|p| {
        let link = p.org_project?;
        ((link.org_id == canonical_org.as_str() || link.org_id == raw_org.as_str())
            && link.org_project_id == project_id)
            .then_some(link)
    });
    let mut permission = params.permission;
    if let Some(link) = local_link {
        if !link.is_active() {
            return Err(CoreError::from(
                "org project access has been revoked or archived",
            ));
        }
        if link.is_viewer() {
            permission = Some(GitPermission::Read);
        }
    }

    let path = format!("/ee/v1/orgs/{raw_org}/projects/{project_id}/git-token");

    let host_key = params.host_key.or_else(|| {
        server
            .remote
            .host_key()
            .map(|secret| secret.public().to_string())
    });
    let device_id = params.device_id.or_else(|| host_key.clone());

    let mut body = serde_json::Map::new();
    if let Some(repo_id) = params.repo_id.filter(|s| !s.trim().is_empty()) {
        body.insert("repoId".into(), Value::String(repo_id));
    }
    if let Some(repo_alias) = params.repo_alias.filter(|s| !s.trim().is_empty()) {
        body.insert("repoAlias".into(), Value::String(repo_alias));
    }
    if let Some(permission) = permission {
        body.insert("permission".into(), json!(permission));
    }
    if let Some(delivery_path) = params.delivery_path {
        body.insert("deliveryPath".into(), json!(delivery_path));
    }
    if let Some(host_key) = host_key.filter(|s| !s.trim().is_empty()) {
        body.insert("hostKey".into(), Value::String(host_key));
    }
    if let Some(device_id) = device_id.filter(|s| !s.trim().is_empty()) {
        body.insert("deviceId".into(), Value::String(device_id));
    }

    as_host_on(
        core,
        &server,
        Method::POST,
        &path,
        Some(Value::Object(body)),
    )
    .await
}

/// Performs an audited break-glass join on a restricted org project.
pub async fn break_glass(
    core: &Core,
    params: OrgCatalogBreakGlassParams,
) -> CoreResult<OrgCatalogBreakGlassResult> {
    let project_id = validate_path_segment("projectId", &params.project_id)?;
    let reason = params.reason.trim();
    if reason.len() < 5 {
        return Err(CoreError::from(
            "break-glass join requires a reason of at least 5 characters",
        ));
    }
    let suffix = format!("/projects/{project_id}/break-glass");
    let result: OrgCatalogBreakGlassResult = as_host_for_org(
        core,
        &params.org_id,
        Method::POST,
        &suffix,
        Some(json!({ "reason": reason })),
    )
    .await?;
    sync::wake(core);
    Ok(result)
}

/// Refreshes one org's catalog using conditional `ETag` (or unconditionally if not cached yet)
/// and returns the cached snapshot with org-level RBAC capabilities and sync timestamp.
pub(crate) async fn refresh_org_catalog_cached(
    core: &Arc<Core>,
    org_id: &str,
    use_etag: bool,
) -> CoreResult<sync::CachedOrgCatalog> {
    let (_, _, canonical_org) = resolve_org_server(core, org_id)?;
    let has_cache = core
        .org_catalog_sync()
        .cached(canonical_org.as_str())
        .is_some();
    sync::sync_all(core, Some(org_id), use_etag && has_cache).await?;
    if let Some(cached) = core.org_catalog_sync().cached(canonical_org.as_str()) {
        return Ok(cached);
    }
    let catalog = list(
        core,
        OrgCatalogListParams {
            org_id: org_id.to_owned(),
        },
    )
    .await?;
    let now_ms = sikemux_process::clock::epoch_ms();
    core.org_catalog_sync()
        .store_cached(canonical_org.into_inner(), catalog.clone(), None, now_ms);
    Ok(sync::CachedOrgCatalog {
        catalog,
        synced_at: now_ms,
        etag: None,
    })
}

/// Creates a new org catalog project (`POST /ee/v1/orgs/:orgId/projects`).
/// Supports 0-repo, 1-repo, and N-repo org projects.
pub(crate) async fn create_org_project(
    core: &Core,
    org_id: &str,
    body: Value,
) -> CoreResult<Value> {
    create_org_project_with_wake(core, org_id, body, true).await
}

pub(crate) async fn create_org_project_with_wake(
    core: &Core,
    org_id: &str,
    body: Value,
    should_wake: bool,
) -> CoreResult<Value> {
    let result = as_host_json_for_org(core, org_id, Method::POST, "/projects", Some(body)).await?;
    if should_wake {
        sync::wake(core);
    }
    Ok(result)
}

/// Updates an existing org catalog project (`PATCH /ee/v1/orgs/:orgId/projects/:projectId`).
pub(crate) async fn update_org_project(
    core: &Core,
    org_id: &str,
    org_project_id: &str,
    body: Value,
) -> CoreResult<Value> {
    let project_id = validate_path_segment("projectId", org_project_id)?;
    let suffix = format!("/projects/{project_id}");
    let result = as_host_json_for_org(core, org_id, Method::PATCH, &suffix, Some(body)).await?;
    sync::wake(core);
    Ok(result)
}

/// Archives an org catalog project (`DELETE /ee/v1/orgs/:orgId/projects/:projectId`).
pub(crate) async fn archive_org_project(
    core: &Core,
    org_id: &str,
    org_project_id: &str,
) -> CoreResult<Value> {
    let project_id = validate_path_segment("projectId", org_project_id)?;
    let suffix = format!("/projects/{project_id}");
    let result = as_host_json_for_org(core, org_id, Method::DELETE, &suffix, None).await?;
    sync::wake(core);
    Ok(result)
}

/// Restores an archived org catalog project (`POST /ee/v1/orgs/:orgId/projects/:projectId/restore`).
pub(crate) async fn restore_org_project(
    core: &Core,
    org_id: &str,
    org_project_id: &str,
) -> CoreResult<Value> {
    let project_id = validate_path_segment("projectId", org_project_id)?;
    let suffix = format!("/projects/{project_id}/restore");
    let result = as_host_json_for_org(core, org_id, Method::POST, &suffix, Some(json!({}))).await?;
    sync::wake(core);
    Ok(result)
}

pub(crate) async fn archive(core: &Arc<Core>, params: OrgCatalogProjectParams) -> CoreResult<()> {
    archive_org_project(core, &params.org_id, &params.org_project_id).await?;
    Ok(())
}

pub(crate) async fn restore(core: &Arc<Core>, params: OrgCatalogProjectParams) -> CoreResult<()> {
    restore_org_project(core, &params.org_id, &params.org_project_id).await?;
    Ok(())
}

/// Stops suggesting an org for a local project. Publishing it stays possible.
pub(crate) fn keep_personal(
    core: &Arc<Core>,
    params: OrgCatalogKeepPersonalParams,
) -> CoreResult<()> {
    let (_, _, org_id) = resolve_org_server(core, &params.org_id)?;
    core.workspaces().mutate_projects(|projects, _, _| {
        let project = (projects.iter_mut())
            .find(|project| project.id == params.project_id)
            .ok_or_else(|| CoreError::from("that project is not on this host"))?;
        let mut marks = vec![org_kept_away(org_id.as_str())];
        let hinted = (project.org_match_hint)
            .take_if(|hint| sync::org_ids_match(&hint.org_id, org_id.as_str()))
            .map(|hint| org_project_identity(org_id.as_str(), &hint.org_project_id));
        marks.extend(hinted);
        for mark in marks {
            if !project.kept_separate.contains(&mark) {
                project.kept_separate.push(mark);
            }
        }
        Ok(())
    })?;
    core.changed(What::View);
    Ok(())
}

/// The projects an org lets the person know about, open to them or not.
pub(crate) async fn directory(
    core: &Core,
    params: OrgCatalogListParams,
) -> CoreResult<OrgDirectory> {
    as_host_for_org(core, &params.org_id, Method::GET, "/directory", None).await
}

/// Asks an org's project managers for a new project, a place in one, or access to one.
pub(crate) async fn request(
    core: &Arc<Core>,
    params: OrgCatalogRequestParams,
) -> CoreResult<OrgProjectRequest> {
    #[derive(serde::Deserialize)]
    struct Asked {
        request: OrgProjectRequest,
    }
    let local = |id: &str| {
        (core.workspaces().project_info(id))
            .ok_or_else(|| CoreError::from("that project is not on this host"))
    };
    let mut body = match &params.ask {
        OrgProjectAsk::CreateProject { project_id } => {
            let project = local(project_id)?;
            json!({
                "kind": "create_project",
                "name": project.name,
                "slug": super::project_mgmt::slugify_name(&project.name),
                "repos": super::project_mgmt::repos_for_server(&project).await,
            })
        }
        OrgProjectAsk::NewProject { name, remotes } => {
            let name = name.trim();
            if name.is_empty() {
                return Err("a new project needs a name".into());
            }
            json!({
                "kind": "create_project",
                "name": name,
                "slug": super::project_mgmt::slugify_name(name),
                "repos": requests::with_remotes(Vec::new(), remotes)?,
            })
        }
        OrgProjectAsk::AttachRepo {
            project_id,
            target_project_id,
        } => {
            let repos = super::project_mgmt::repos_for_server(&local(project_id)?).await;
            if repos.is_empty() {
                return Err("this project has no repository with a remote to add".into());
            }
            json!({
                "kind": "attach_repo",
                "targetProjectId": target_project_id,
                "repos": repos,
            })
        }
        OrgProjectAsk::AccessProject { target_project_id } => json!({
            "kind": "access_project",
            "targetProjectId": target_project_id,
        }),
    };
    let reason = (params.reason.as_deref())
        .map(str::trim)
        .filter(|reason| !reason.is_empty());
    if let (Some(reason), Some(body)) = (reason, body.as_object_mut()) {
        body.insert("reason".into(), json!(reason));
    }
    let asked: Asked = as_host_for_org(
        core,
        &params.org_id,
        Method::POST,
        "/project-requests",
        Some(body),
    )
    .await?;
    Ok(asked.request)
}

/// The local projects the person is waiting on an org to add, each with its request.
pub(crate) async fn requests(
    core: &Arc<Core>,
    params: OrgCatalogRequestsParams,
) -> CoreResult<BTreeMap<String, String>> {
    let mine = OrgCatalogListOrgRequestsParams {
        org_id: params.org_id,
        status: Some(ProjectRequestStatus::Pending),
        kind: None,
        mine: Some(true),
    };
    let mut asked = requests::list_org_requests(core, mine).await?;
    (asked.requests).retain(|request| request.target_project_id.is_none());
    let mut waiting = BTreeMap::new();
    if asked.requests.is_empty() {
        return Ok(waiting);
    }
    for project in core.workspaces().projects() {
        if project.org_project.is_some() || project.space_home {
            continue;
        }
        let slug = super::project_mgmt::slugify_name(&project.name);
        let remotes: HashSet<String> = (super::project_mgmt::repos_for_server(&project).await)
            .iter()
            .filter_map(|repo| repo["remoteUrl"].as_str())
            .map(normalized_remote)
            .collect();
        let of_project = |request: &&OrgProjectRequest| match request.proposed_repos.as_slice() {
            [] => remotes.is_empty() && request.proposed_slug.as_deref() == Some(slug.as_str()),
            repos => (repos.iter()).any(|r| remotes.contains(&normalized_remote(&r.remote_url))),
        };
        if let Some(request) = asked.requests.iter().find(of_project) {
            waiting.insert(project.id, request.id.clone());
        }
    }
    Ok(waiting)
}

pub(crate) async fn cancel_request(
    core: &Core,
    params: OrgCatalogCancelRequestParams,
) -> CoreResult<()> {
    let request_id = validate_path_segment("requestId", &params.request_id)?;
    let suffix = format!("/project-requests/{request_id}/cancel");
    as_host_json_for_org(core, &params.org_id, Method::POST, &suffix, Some(json!({}))).await?;
    Ok(())
}

/// Attaches a repository to an org catalog project (`POST /ee/v1/orgs/:orgId/projects/:projectId/repos`).
pub(crate) async fn attach_org_repo(
    core: &Core,
    org_id: &str,
    org_project_id: &str,
    body: Value,
) -> CoreResult<Value> {
    let project_id = validate_path_segment("projectId", org_project_id)?;
    let suffix = format!("/projects/{project_id}/repos");
    let result = as_host_json_for_org(core, org_id, Method::POST, &suffix, Some(body)).await?;
    sync::wake(core);
    Ok(result)
}

/// Detaches a repository from an org catalog project (`DELETE /ee/v1/orgs/:orgId/projects/:projectId/repos/:repoId`).
pub(crate) async fn detach_org_repo(
    core: &Core,
    org_id: &str,
    org_project_id: &str,
    repo_id: &str,
) -> CoreResult<Value> {
    let project_id = validate_path_segment("projectId", org_project_id)?;
    let repo_id = validate_path_segment("repoId", repo_id)?;
    let suffix = format!("/projects/{project_id}/repos/{repo_id}");
    let result = as_host_json_for_org(core, org_id, Method::DELETE, &suffix, None).await?;
    sync::wake(core);
    Ok(result)
}

/// Reads org-level RBAC settings via `GET /ee/v1/orgs/:orgId/catalog`.
pub async fn rbac_settings(
    core: &Core,
    params: OrgCatalogRbacSettingsParams,
) -> CoreResult<OrgRbacSettings> {
    let catalog = list(
        core,
        OrgCatalogListParams {
            org_id: params.org_id,
        },
    )
    .await?;
    Ok(OrgRbacSettings {
        org_id: catalog.org_id,
        org_role: catalog.org_role,
        project_creation: catalog.project_creation,
        can_create_projects: catalog.can_create_projects,
        revocation_epoch: catalog.revocation_epoch,
        bitbucket_local_mode: catalog.bitbucket_local_mode,
    })
}

/// Updates org-level RBAC settings via `PATCH /ee/v1/orgs/:orgId/rbac/settings`.
pub async fn update_rbac_settings(
    core: &Core,
    params: UpdateOrgRbacSettingsParams,
) -> CoreResult<OrgRbacSettingsUpdated> {
    let mut body = serde_json::Map::new();
    if let Some(policy) = params.project_creation {
        body.insert("projectCreation".into(), json!(policy));
    }
    if let Some(mode) = params.bitbucket_local_mode {
        body.insert("bitbucketLocalMode".into(), json!(mode));
    }
    if body.is_empty() {
        return Err(CoreError::from(
            "at least one RBAC setting (projectCreation or bitbucketLocalMode) is required",
        ));
    }
    as_host_for_org(
        core,
        &params.org_id,
        Method::PATCH,
        "/rbac/settings",
        Some(Value::Object(body)),
    )
    .await
}

/// Best-effort async display-name sync back to `PATCH /ee/v1/orgs/:orgId/projects/:projectId`.
pub(crate) fn sync_project_name(
    core: Arc<Core>,
    org_id: String,
    org_project_id: String,
    name: String,
) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    runtime.spawn(async move {
        let Ok((server, raw_org, _)) = resolve_org_server(&core, &org_id) else {
            return;
        };
        let Ok(project_id) = validate_path_segment("projectId", &org_project_id) else {
            return;
        };
        let path = format!("/ee/v1/orgs/{raw_org}/projects/{project_id}");
        if let Err(error) = host_request_on(
            &core,
            &server,
            Method::PATCH,
            &path,
            Some(json!({ "name": name })),
        )
        .await
        {
            eprintln!("sikemux core: could not sync org project rename for {project_id}: {error}");
        }
    });
}

/// Mints a short-lived local Git credential for a catalog repo, clones it cleanly without
/// exposing tokens on argv/URLs/logs, persists `credential.<url>.helper` and commit author
/// identity in repo-local `.git/config`, and attaches the checkout to the target org project
/// (never spawning a duplicate top-level standalone project).
pub async fn clone_repo(
    core: &Arc<Core>,
    params: OrgCatalogCloneRepoParams,
) -> CoreResult<OrgCatalogCloneRepoResult> {
    let (server, raw_org, canonical_org) = resolve_org_server(core, &params.org_id)?;
    let org_project_id = validate_path_segment("projectId", &params.project_id)?;

    let minted = git_token(
        core,
        OrgCatalogGitTokenParams {
            org_id: params.org_id.clone(),
            project_id: org_project_id.clone(),
            repo_id: params.repo_id.clone(),
            repo_alias: params.repo_alias.clone(),
            permission: None,
            delivery_path: Some(GitDeliveryRequestPath::Local),
            device_id: None,
            host_key: None,
        },
    )
    .await?;

    let clone_url = validate_clone_url(&minted.clone_url)?;
    let repo_label = if !minted.repo_alias.trim().is_empty() {
        minted.repo_alias.trim().to_owned()
    } else {
        repo_name(&minted.remote_url).unwrap_or_else(|| folder_name(&minted.repo_slug))
    };

    let dir = resolve_clone_dir(core, params.target_dir.as_deref(), &repo_label).await?;
    let sikemux_bin = resolve_sikemux_binary();
    let persistent_helper = if minted.delivery_path == GitDeliveryPath::LocalOauth3lo {
        None
    } else {
        Some(
            format_credential_helper_command(
                &sikemux_bin,
                raw_org.as_str(),
                &org_project_id,
                Some(&minted.repo_alias),
                Some(&minted.repo_id),
                GitDeliveryRequestPath::Local,
            )
            .map_err(CoreError::from)?,
        )
    };

    let account = server.account.shown();
    let author_name = minted
        .author
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !contains_line_break_or_nul(s))
        .map(str::to_owned)
        .or_else(|| {
            account
                .as_ref()
                .and_then(|info| info.name.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty() && !contains_line_break_or_nul(s))
                .map(str::to_owned)
        });
    let author_email = minted
        .author
        .email
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !contains_line_break_or_nul(s))
        .map(str::to_owned)
        .or_else(|| {
            account
                .as_ref()
                .and_then(|info| info.email.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty() && !contains_line_break_or_nul(s))
                .map(str::to_owned)
        });

    let clone_dir = dir.clone();
    let clone_url_for_git = clone_url.clone();
    let oneshot_user = minted.username.clone();
    let oneshot_token = minted.token.clone();
    let helper_for_config = persistent_helper.clone();
    let clone_result = blocking(move || {
        run_git_clone_and_configure(
            &clone_dir,
            &clone_url_for_git,
            oneshot_user.as_deref(),
            oneshot_token.as_deref(),
            helper_for_config.as_deref(),
            author_name.as_deref(),
            author_email.as_deref(),
        )
    })
    .await;

    if let Err(error) = clone_result {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(error);
    }

    let _run_guard = core.org_catalog_sync().lock_run().await;
    let norm_identity = normalized_remote(&minted.remote_url);
    let org_space_id = params.space.clone().or_else(|| {
        core.workspaces()
            .spaces()
            .into_iter()
            .find(|space| {
                space
                    .org_id
                    .as_deref()
                    .is_some_and(|oid| super::shares::orgs_equal(core, oid, canonical_org.as_str()))
            })
            .map(|space| space.id)
    });
    let cached_project = core
        .org_catalog_sync()
        .cached_projects(canonical_org.as_str())
        .into_iter()
        .find(|p| p.id == org_project_id);
    let now_ms = sikemux_process::clock::epoch_ms();
    let mut cloned_link = cached_project
        .as_ref()
        .map(|cproj| sync::build_org_link(canonical_org.as_str(), cproj, now_ms))
        .unwrap_or_else(|| OrgProjectLink {
            org_id: canonical_org.as_str().to_owned(),
            org_name: None,
            org_logo: None,
            org_project_id: org_project_id.clone(),
            slug: repo_label.to_ascii_lowercase(),
            role: if minted.permission == GitPermission::Write {
                sikemux_calls::org_catalog::ProjectRole::Contributor
            } else {
                sikemux_calls::org_catalog::ProjectRole::Viewer
            },
            can_write: minted.permission == GitPermission::Write,
            can_manage: false,
            can_approve_production: false,
            git_permission: minted.permission,
            org_sync_state: OrgSyncState::Active,
            execution_policy: None,
            access_source: None,
            via_break_glass: false,
            vault_epoch: None,
            last_synced_at: Some(now_ms),
            discoverable: false,
            paused: false,
            pending_server_move: None,
        });
    if let Some(org) = super::shares::known_org(core, canonical_org.as_str()) {
        super::shares::name_link(&mut cloned_link, &org);
    }

    let attached = core.workspaces().mutate_projects(|projects, _, _| {
        let target_idx = params
            .local_project_id
            .as_deref()
            .and_then(|local_id| projects.iter().position(|p| p.id == local_id))
            .or_else(|| {
                projects.iter().position(|p| {
                    p.org_project.as_ref().is_some_and(|link| {
                        sync::org_ids_match(&link.org_id, canonical_org.as_str())
                            && link.org_project_id == org_project_id
                    })
                })
            });

        let project = if let Some(idx) = target_idx {
            let existing = projects
                .get_mut(idx)
                .ok_or_else(|| CoreError::from("target project vanished during clone"))?;
            if existing.org_project.is_none() {
                existing.org_project = Some(cloned_link.clone());
                existing.identity = Some(org_project_identity(
                    canonical_org.as_str(),
                    &org_project_id,
                ));
            }
            if let Some(space_id) = org_space_id.as_ref() {
                existing.space = Some(space_id.clone());
            }
            existing
        } else {
            let new_id = uuid::Uuid::new_v4().to_string();
            let managed_path = core.workspaces().project_dir(&new_id);
            let _ = std::fs::create_dir_all(&managed_path);
            projects.push(ProjectInfo {
                id: new_id,
                path: managed_path,
                name: cached_project
                    .as_ref()
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| repo_label.clone()),
                space: org_space_id.clone(),
                identity: Some(org_project_identity(
                    canonical_org.as_str(),
                    &org_project_id,
                )),
                org_project: Some(cloned_link.clone()),
                ..ProjectInfo::default()
            });
            projects
                .last_mut()
                .ok_or_else(|| CoreError::from("failed to append managed project"))?
        };

        let existing = project.repos.iter_mut().find(|repo| {
            repo.org_repo_id.as_deref() == Some(minted.repo_id.as_str())
                || repo
                    .identity
                    .as_deref()
                    .is_some_and(|id| id.eq_ignore_ascii_case(&norm_identity))
                || (!minted.repo_alias.is_empty()
                    && repo.name.eq_ignore_ascii_case(&minted.repo_alias))
        });
        if let Some(repo) = existing {
            repo.path = Some(dir.clone());
            repo.identity = Some(norm_identity.clone());
            repo.org_repo_id = Some(minted.repo_id.clone());
            repo.remote_url = Some(minted.remote_url.clone());
            repo.repo_slug = Some(minted.repo_slug.clone());
            repo.provider = Some(minted.provider);
        } else {
            let primary = project.repos.is_empty();
            project.repos.push(AttachedRepo {
                id: format!("org-repo-{}", minted.repo_id),
                name: repo_label.clone(),
                path: Some(dir.clone()),
                primary,
                identity: Some(norm_identity.clone()),
                git: None,
                code_host: None,
                org_repo_id: Some(minted.repo_id.clone()),
                remote_url: Some(minted.remote_url.clone()),
                repo_slug: Some(minted.repo_slug.clone()),
                provider: Some(minted.provider),
                default_branch: None,
                suggested_local_path: None,
                existing_project: None,
            });
        }
        Ok(project.clone())
    });

    let project = match attached {
        Ok(project) => project,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(error);
        }
    };

    super::git::follow_projects(core);
    core.changed(What::View);
    if project.org_project.is_none() {
        sync::wake(core);
    }

    Ok(OrgCatalogCloneRepoResult {
        project,
        org_id: canonical_org.into_inner(),
        org_project_id,
        repo_id: minted.repo_id,
        repo_alias: minted.repo_alias,
        clone_url,
        remote_url: minted.remote_url,
        delivery_path: minted.delivery_path,
        permission: minted.permission,
    })
}

/// Binds a local repository checkout to an org repo on a project, or runs an explicit
/// on-demand `project_roots` scan to locate matching local checkouts.
pub async fn link_repo(
    core: &Arc<Core>,
    params: OrgCatalogLinkRepoParams,
) -> CoreResult<OrgCatalogLinkRepoResult> {
    let project = core
        .workspaces()
        .project_info(&params.project_id)
        .ok_or_else(|| CoreError::from(format!("project {} not found", params.project_id)))?;
    let target_repo = project
        .repos
        .iter()
        .find(|repo| {
            repo.org_repo_id.as_deref() == Some(params.org_repo_id.as_str())
                || repo.id == params.org_repo_id
        })
        .cloned()
        .ok_or_else(|| {
            CoreError::from(format!(
                "repo {} not found on project {}",
                params.org_repo_id, params.project_id
            ))
        })?;

    if let Some(raw_path) = params.path {
        let canonical = blocking(move || {
            let resolved = sikemux_process::files::real_path(&raw_path).unwrap_or(raw_path);
            if !resolved.is_dir() {
                return Err(CoreError::from(format!(
                    "{} is not a directory",
                    resolved.display()
                )));
            }
            if !crate::git::is_git_repo(&resolved) {
                return Err(CoreError::from(format!(
                    "{} is not a git repository",
                    resolved.display()
                )));
            }
            let identity = crate::git::remote::project_identity(&resolved.to_string_lossy());
            Ok((resolved, identity))
        })
        .await?;
        let (path, detected_identity) = canonical;
        let updated = core.workspaces().mutate_projects(|projects, _, _| {
            let Some(project) = projects.iter_mut().find(|p| p.id == params.project_id) else {
                return Err(CoreError::from(format!(
                    "project {} not found",
                    params.project_id
                )));
            };
            let Some(repo) = project.repos.iter_mut().find(|repo| {
                repo.org_repo_id.as_deref() == Some(params.org_repo_id.as_str())
                    || repo.id == params.org_repo_id
            }) else {
                return Err(CoreError::from(format!(
                    "repo {} not found on project {}",
                    params.org_repo_id, params.project_id
                )));
            };
            repo.path = Some(path.clone());
            if repo.identity.is_none() {
                repo.identity = detected_identity.clone();
            }
            Ok(project.clone())
        })?;
        super::git::follow_projects(core);
        core.changed(What::View);
        return Ok(OrgCatalogLinkRepoResult {
            project: updated,
            linked: true,
            candidates: Vec::new(),
        });
    }

    if !params.scan {
        return Ok(OrgCatalogLinkRepoResult {
            project,
            linked: false,
            candidates: Vec::new(),
        });
    }

    let wanted_identity = target_repo
        .identity
        .clone()
        .or_else(|| target_repo.remote_url.as_deref().map(normalized_remote));
    let roots = core.preferences().get().project_roots;
    let candidates = blocking(move || {
        let entries = super::project_roots::scan(ScanParams { roots }).map_err(CoreError::from)?;
        let mut matched = Vec::new();
        for entry in entries {
            let identity = crate::git::remote::project_identity(&entry.path);
            let is_match = match (&wanted_identity, &identity) {
                (Some(wanted), Some(found)) => wanted.eq_ignore_ascii_case(found),
                (None, _) => true,
                _ => false,
            };
            if is_match {
                matched.push(OrgCatalogLinkRepoCandidate {
                    path: PathBuf::from(entry.path),
                    name: entry.name,
                    identity,
                });
            }
        }
        Ok(matched)
    })
    .await?;

    Ok(OrgCatalogLinkRepoResult {
        project,
        linked: false,
        candidates,
    })
}

/// Explicitly scans a user-chosen root folder (e.g. `~/proj`) for existing git checkouts,
/// normalizes their `.git/config` remotes (including SSH host aliases and SCP syntax), links
/// matching checkouts to cached org catalog repos without re-cloning, and reports uncataloged
/// checkouts matching an org's advertised `orgVcsBoundaries`.
pub async fn scan_and_link(
    core: &Arc<Core>,
    params: OrgCatalogScanAndLinkParams,
) -> CoreResult<OrgCatalogScanAndLinkResult> {
    let raw_root = params.root_dir.to_string_lossy().trim().to_owned();
    if raw_root.is_empty() {
        return Err(CoreError::from("rootDir is required"));
    }
    let expanded_root = sikemux_process::paths::expand_home(&raw_root);
    let max_depth = params.max_depth.unwrap_or(3).min(6) as usize;
    let only = match params.project_id.as_deref() {
        Some(id) => Some(
            (core.workspaces().project_by_path_or_id(id))
                .map(|project| project.id)
                .ok_or_else(|| CoreError::from("that project is no longer on this host"))?,
        ),
        None => None,
    };
    let org_filter = match params
        .org_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(org_id) => Some(resolve_org_server(core, org_id)?.2.into_inner()),
        None => None,
    };

    let (canonical_root, discovered) = blocking(move || {
        let root = sikemux_process::files::real_path(&expanded_root).unwrap_or(expanded_root);
        if !root.is_dir() {
            return Err(CoreError::from(format!(
                "{} is not a directory",
                root.display()
            )));
        }
        let repos = scan_git_repos_under(&root, max_depth);
        Ok((root, repos))
    })
    .await?;

    let _run_guard = core.org_catalog_sync().lock_run().await;
    let all_catalogs: Vec<(String, OrgCatalogResponse)> = core
        .org_catalog_sync()
        .cached_orgs_snapshot()
        .into_iter()
        .filter(|(org_id, _)| {
            org_filter
                .as_deref()
                .is_none_or(|want| sync::org_ids_match(org_id, want))
        })
        .collect();

    // Build lookup: normalized remote identity -> list of matching (org_id, org_project_id, org_repo_id, repo_alias)
    let mut catalog_repo_by_identity: std::collections::HashMap<
        String,
        Vec<(String, String, String, String)>,
    > = std::collections::HashMap::new();
    for (org_id, catalog) in &all_catalogs {
        for cproj in &catalog.projects {
            if cproj.status != OrgProjectStatus::Active {
                continue;
            }
            for crepo in &cproj.repos {
                let norm = normalize_remote_with_ssh_fallback(&crepo.remote_url);
                if norm.is_empty() {
                    continue;
                }
                let alias = if !crepo.alias.trim().is_empty() {
                    crepo.alias.trim().to_owned()
                } else {
                    crepo
                        .repo_slug
                        .rsplit('/')
                        .next()
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&crepo.id)
                        .to_owned()
                };
                catalog_repo_by_identity.entry(norm).or_default().push((
                    org_id.clone(),
                    cproj.id.clone(),
                    crepo.id.clone(),
                    alias,
                ));
            }
        }
    }

    let scanned_repos = discovered.len();
    let mut linked = Vec::new();
    let mut uncataloged = Vec::new();
    let mut mutated = false;

    let workspaces = core.workspaces();
    let org_meta = |org_id: &str| {
        super::shares::known_org(core, org_id)
            .map(|org| (Some(org.name), org.logo))
            .unwrap_or((None, None))
    };

    workspaces.mutate_projects(|projects, _, _| {
        for repo in &discovered {
            let mut matched_any_catalog = false;
            for (_raw_url, norm_id) in &repo.remotes {
                let Some(targets) = catalog_repo_by_identity.get(norm_id) else {
                    continue;
                };
                for (org_id, org_project_id, org_repo_id, repo_alias) in targets {
                    let Some(local_project) = projects.iter_mut().find(|p| {
                        only.as_ref().is_none_or(|only| *only == p.id)
                            && p.org_project.as_ref().is_some_and(|link| {
                                link.is_active()
                                    && sync::org_ids_match(&link.org_id, org_id)
                                    && link.org_project_id == *org_project_id
                            })
                    }) else {
                        continue;
                    };
                    let Some(attached) = local_project.repos.iter_mut().find(|r| {
                        r.org_repo_id.as_deref() == Some(org_repo_id.as_str())
                            || r.identity
                                .as_deref()
                                .is_some_and(|id| id.eq_ignore_ascii_case(norm_id))
                            || r.remote_url.as_deref().is_some_and(|u| {
                                normalize_remote_with_ssh_fallback(u).eq_ignore_ascii_case(norm_id)
                            })
                    }) else {
                        continue;
                    };
                    matched_any_catalog = true;
                    let already_linked = attached.path.is_some();
                    if !already_linked && !params.dry_run {
                        attached.path = Some(repo.path.clone());
                        if attached.identity.is_none() {
                            attached.identity = Some(norm_id.clone());
                        }
                        mutated = true;
                    }
                    linked.push(ScannedLinkedRepo {
                        project_id: local_project.id.clone(),
                        project_name: local_project.name.clone(),
                        org_id: org_id.clone(),
                        org_project_id: org_project_id.clone(),
                        org_repo_id: org_repo_id.clone(),
                        repo_alias: repo_alias.clone(),
                        path: attached.path.clone().unwrap_or_else(|| repo.path.clone()),
                        remote_identity: norm_id.clone(),
                        already_linked,
                    });
                }
            }

            if !matched_any_catalog {
                for (raw_url, norm_id) in &repo.remotes {
                    let mut matched_affinity = None;
                    for (org_id, catalog) in &all_catalogs {
                        if let Some(boundary) =
                            sync::match_vcs_boundary(norm_id, &catalog.org_vcs_boundaries)
                        {
                            let (org_name, org_logo) = org_meta(org_id);
                            matched_affinity = Some(sikemux_view::org_catalog::OrgAffinity {
                                org_id: org_id.clone(),
                                org_name,
                                org_logo,
                                matched_boundary: sync::format_vcs_boundary(boundary),
                                matched_remote: Some(norm_id.clone()),
                                can_create_projects: catalog.can_create_projects,
                            });
                            break;
                        }
                    }
                    if let Some(affinity) = matched_affinity {
                        let name = repo
                            .path
                            .file_name()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_else(|| repo.path.to_string_lossy().into_owned());
                        uncataloged.push(ScannedUncatalogedRepo {
                            path: repo.path.clone(),
                            name,
                            remote_url: raw_url.clone(),
                            remote_identity: norm_id.clone(),
                            org_affinity: Some(affinity),
                        });
                        break;
                    }
                }
            }
        }
        Ok(())
    })?;

    if mutated {
        super::git::follow_projects(core);
        core.changed(What::View);
    }

    Ok(OrgCatalogScanAndLinkResult {
        root_dir: canonical_root,
        scanned_repos,
        linked,
        uncataloged,
    })
}

struct ScannedGitRepo {
    path: PathBuf,
    remotes: Vec<(String, String)>,
}

/// Folders one scan looks into before it stops, so choosing a home folder still ends quickly.
const SCAN_FOLDER_LIMIT: usize = 20_000;

/// Finds git checkouts under `root`, nearest first, without following links. A linked worktree
/// counts as one, after the main checkouts, so it is linked only when nothing better matches.
fn scan_git_repos_under(root: &Path, max_depth: usize) -> Vec<ScannedGitRepo> {
    let home =
        std::env::home_dir().map(|home| sikemux_process::files::real_path(&home).unwrap_or(home));
    let mut found = Vec::new();
    let mut waiting = std::collections::VecDeque::from([(root.to_path_buf(), 0)]);
    let mut looked = 0;
    while let Some((dir, depth)) = waiting.pop_front() {
        looked += 1;
        if looked > SCAN_FOLDER_LIMIT {
            break;
        }
        if let Ok(git) = std::fs::symlink_metadata(dir.join(".git")) {
            found.push((
                git.is_file(),
                ScannedGitRepo {
                    remotes: collect_repo_normalized_remotes(&dir),
                    path: dir,
                },
            ));
            continue;
        }
        if depth >= max_depth {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let at_home = home.as_ref() == Some(&dir);
        waiting.extend(
            (entries.filter_map(Result::ok))
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .filter(|entry| {
                    !should_skip_scan_dir(&entry.file_name().to_string_lossy(), at_home)
                })
                .map(|entry| (entry.path(), depth + 1)),
        );
    }
    sikemux_base::sort::by(&mut found, |a, b| (a.0, &a.1.path).cmp(&(b.0, &b.1.path)));
    found.into_iter().map(|(_, repo)| repo).collect()
}

/// `at_home` also skips the home folders macOS asks the person about before an app may read them.
fn should_skip_scan_dir(name: &str, at_home: bool) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "Library"
                | "node_modules"
                | "target"
                | "dist"
                | "build"
                | "vendor"
                | "Pods"
                | "__pycache__"
        )
        || name.ends_with(".worktrees")
        || (at_home
            && matches!(
                name,
                "Applications" | "Movies" | "Music" | "Pictures" | "Public"
            ))
}

/// The folder holding a checkout's git config, which a linked worktree shares with its main one.
fn git_config_dir(repo_path: &Path) -> Option<PathBuf> {
    let git = repo_path.join(".git");
    if git.is_dir() {
        return Some(git);
    }
    let pointer = std::fs::read_to_string(&git).ok()?;
    let own = repo_path.join(pointer.trim().strip_prefix("gitdir:")?.trim());
    match std::fs::read_to_string(own.join("commondir")) {
        Ok(common) => Some(own.join(common.trim())),
        Err(_) => Some(own),
    }
}

fn collect_repo_normalized_remotes(repo_path: &Path) -> Vec<(String, String)> {
    let Some(contents) =
        git_config_dir(repo_path).and_then(|dir| std::fs::read_to_string(dir.join("config")).ok())
    else {
        return Vec::new();
    };
    let mut section: Option<String> = None;
    let mut current_remote: Option<String> = None;
    let mut is_bare = false;
    let mut remotes: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();

    for raw_line in contents.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if let Some(after_open) = trimmed.strip_prefix('[') {
            section = None;
            current_remote = None;
            if let Some((raw_header, _)) = after_open.split_once(']') {
                let header = raw_header.trim();
                if header.eq_ignore_ascii_case("core") {
                    section = Some("core".to_owned());
                } else if let Some(rest) = header
                    .strip_prefix("remote ")
                    .or_else(|| header.strip_prefix("REMOTE "))
                {
                    let name = rest.trim().trim_matches('"').trim();
                    if !name.is_empty() {
                        current_remote = Some(name.to_owned());
                    }
                }
            }
            continue;
        }
        let Some((key, val)) = trimmed.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let val = val
            .split(['#', ';'])
            .next()
            .unwrap_or("")
            .trim()
            .trim_matches('"');
        if section.as_deref() == Some("core")
            && key.eq_ignore_ascii_case("bare")
            && val.eq_ignore_ascii_case("true")
        {
            is_bare = true;
        } else if let Some(ref remote_name) = current_remote {
            if key.eq_ignore_ascii_case("url") && !val.is_empty() {
                remotes
                    .entry(remote_name.clone())
                    .or_default()
                    .push(val.to_owned());
            }
        }
    }

    // A worktree of a bare repository still holds its code.
    if is_bare && !repo_path.join(".git").is_file() {
        return Vec::new();
    }

    let mut ordered_names: Vec<String> = Vec::new();
    for preferred in ["origin", "upstream"] {
        if remotes.contains_key(preferred) {
            ordered_names.push(preferred.to_owned());
        }
    }
    let mut extras: Vec<String> = remotes
        .keys()
        .filter(|name| !ordered_names.iter().any(|existing| existing == *name))
        .cloned()
        .collect();
    extras.sort();
    ordered_names.extend(extras);

    let mut seen_norm = HashSet::new();
    let mut out = Vec::new();
    for name in ordered_names {
        let Some(urls) = remotes.get(&name) else {
            continue;
        };
        for url in urls {
            let norm = normalize_remote_with_ssh_fallback(url);
            if !norm.is_empty() && seen_norm.insert(norm.clone()) {
                out.push((url.clone(), norm));
            }
        }
    }
    out
}

/// Reconciles a newly attached org repository immediately into both the cached catalog and
/// the linked local project's `repos` list.
pub(crate) fn reconcile_attached_org_repo(
    core: &Core,
    org_id: &str,
    org_project_id: &str,
    repo: sikemux_calls::org_catalog::OrgCatalogRepo,
) {
    let canonical_org = resolve_org_server(core, org_id)
        .map(|(_, _, canonical)| canonical.into_inner())
        .unwrap_or_else(|_| org_id.to_owned());
    core.org_catalog_sync()
        .upsert_cached_repo(&canonical_org, org_project_id, repo.clone());
    let known = sync::collect_in_memory_identities(core);
    let workspaces = core.workspaces();
    let _ = workspaces.mutate_projects(|projects, _, _| {
        if let Some(project) = projects.iter_mut().find(|p| {
            p.org_project.as_ref().is_some_and(|link| {
                sync::org_ids_match(&link.org_id, &canonical_org)
                    && link.org_project_id == org_project_id
            })
        }) {
            sync::merge_single_org_repo(project, &repo, &known, &|path| {
                workspaces.is_managed_project(path)
            });
        }
        Ok(())
    });
    core.changed(What::View);
}

/// Connects an existing local project to an org project in place, keeping its local chats,
/// folder, and repos intact without creating a duplicate rail entry.
pub async fn connect_project(
    core: &Arc<Core>,
    params: OrgCatalogConnectProjectParams,
) -> CoreResult<OrgCatalogConnectProjectResult> {
    let _run_guard = core.org_catalog_sync().lock_run().await;
    let (_, _, canonical_org) = resolve_org_server(core, &params.org_id)?;
    let catalog = list(
        core,
        OrgCatalogListParams {
            org_id: params.org_id.clone(),
        },
    )
    .await?;
    let mut final_project = connect_project_with_catalog(
        core,
        &params.org_id,
        canonical_org.as_str(),
        &params.local_project_id,
        &params.org_project_id,
        catalog,
    )
    .await?;
    drop(_run_guard);

    // If the caller has write access on this active org project and the local project carries
    // repos that are not yet registered in EE, reconcile them up immediately to prevent 0-repo drift.
    if final_project
        .org_project
        .as_ref()
        .is_some_and(can_reconcile_local_repos_to_ee)
        && final_project.repos.iter().any(|r| r.org_repo_id.is_none())
    {
        if let Ok(reconciled) = reconcile_local_repos_to_ee(core, &final_project.id).await {
            if !reconciled.pushed_repos.is_empty() {
                if let Some(refreshed) = core.workspaces().project_info(&final_project.id) {
                    final_project = refreshed;
                }
            }
        }
    }

    Ok(OrgCatalogConnectProjectResult {
        project: final_project,
    })
}

pub(crate) async fn connect_project_with_catalog(
    core: &Arc<Core>,
    raw_org_id: &str,
    canonical_org: &str,
    local_project_id: &str,
    org_project_id: &str,
    catalog: OrgCatalogResponse,
) -> CoreResult<ProjectInfo> {
    let cproj = catalog
        .projects
        .iter()
        .find(|project| project.id == org_project_id)
        .cloned()
        .ok_or_else(|| {
            CoreError::from(format!(
                "org project {} not found in catalog for {}",
                org_project_id, raw_org_id
            ))
        })?;

    let now_ms = sikemux_process::clock::epoch_ms();
    core.org_catalog_sync()
        .store_cached(canonical_org.to_owned(), catalog.clone(), None, now_ms);

    super::org_spaces::link(core);
    let org_space_id = core
        .workspaces()
        .spaces()
        .into_iter()
        .find(|space| {
            space
                .org_id
                .as_deref()
                .is_some_and(|oid| super::shares::orgs_equal(core, oid, canonical_org))
        })
        .map(|space| space.id);
    let known = sync::collect_in_memory_identities(core);
    let stub_inputs = sync::StubCheckInputs::collect(core);
    let stub_ctx = stub_inputs.as_context();

    let still = core.workspaces().standing_still()?;
    let before = core
        .workspaces()
        .project_info(local_project_id)
        .and_then(|project| project.identity);
    let known_org = super::shares::known_org(core, canonical_org);
    let workspaces = core.workspaces();
    let outcome = workspaces.mutate_projects(|projects, _, _| {
        let mut outcome = sync::connect_local_project_with_context(
            projects,
            &known,
            local_project_id,
            canonical_org,
            org_space_id.as_deref(),
            &cproj,
            catalog.revocation_epoch,
            &stub_ctx,
            |path| workspaces.is_managed_project(path),
        )?;
        if let Some(org) = &known_org {
            if let Some(target) = projects.iter_mut().find(|p| p.id == local_project_id) {
                if let Some(link) = target.org_project.as_mut() {
                    super::shares::name_link(link, org);
                }
                outcome.project = target.clone();
            }
        }
        Ok(outcome)
    })?;
    let mut updated = outcome.project;
    let renamed: Vec<(String, String)> = before
        .zip(updated.identity.clone())
        .filter(|(old, new)| old != new)
        .into_iter()
        .collect();
    super::board::rekey(core);
    super::memory::rekey(core, &renamed);
    drop(still);

    // Purge cached artifacts for any replaced org link (keeping `orgproj:` stores intact).
    if let Some(replaced) = outcome.replaced_org_project.as_ref() {
        sync::purge_revoked_org_project(core, replaced).await;
    }

    // Clear any leftover legacy `board.settings.shared_with` metadata cleanly on promotion.
    let _ =
        super::board::clear_legacy_share(core, updated.path.to_string_lossy().into_owned()).await;

    sync::close_absorbed_stubs(core, &outcome.absorbed_stubs);

    if let Some(replaced) = outcome.replaced_org_project.as_ref() {
        let rebound = vec![sync::ReboundOrgProject {
            project_id: updated.id.clone(),
            old_org_id: replaced.org_id.clone(),
            new_org_id: canonical_org.to_owned(),
            prev_space_id: outcome.prev_space_id.clone(),
        }];
        if sync::rebind_migrated_org_spaces(core, &rebound) {
            if let Some(refreshed) = core.workspaces().project_info(&updated.id) {
                updated = refreshed;
            }
        }
    }

    super::git::follow_projects(core);
    super::memory::shares_changed(core);
    super::triggers::cloud::enforce_org_project_revocation_epoch(
        core,
        canonical_org,
        Some(raw_org_id),
        &cproj.id,
        catalog.revocation_epoch,
        cproj.vault_epoch,
    );
    super::yolo_policy::reconcile_live_chats(core);
    Ok(updated)
}

/// Maximum length of a repository alias accepted by EE (`ALIAS_RE = /^[a-z0-9][a-z0-9._-]{0,63}$/`).
pub(crate) const REPO_ALIAS_MAX_LEN: usize = 64;

/// Metadata resolved from a local git repository for EE catalog publishing or reconciliation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ResolvedLocalRepoMeta {
    pub repo_id: String,
    pub org_repo_id: Option<String>,
    pub name: String,
    pub identity: String,
    pub remote_url: String,
    pub ee_remote_url: String,
    pub repo_slug: Option<String>,
    pub provider: Option<GitProvider>,
    pub default_branch: Option<String>,
}

/// Payload for a local repository missing from an active EE org project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MissingEeRepoPayload {
    pub local_repo_id: String,
    pub alias: String,
    pub provider: GitProvider,
    pub remote_url: String,
    pub repo_slug: Option<String>,
    pub default_branch: Option<String>,
    pub identity: String,
}

/// Outcome of lead/contributor-authorized local->EE repository reconciliation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LocalToEeRepoReconcileResult {
    pub pushed_repos: Vec<OrgCatalogRepo>,
    pub skipped_unauthorized: bool,
    pub errors: Vec<String>,
}

fn extract_raw_ssh_host(remote_url: &str) -> Option<String> {
    let url = remote_url.trim().trim_end_matches('/');
    if url.is_empty() {
        return None;
    }
    if let Some((scheme, rest)) = url.split_once("://") {
        let scheme_lower = scheme.to_ascii_lowercase();
        if !scheme_lower.contains("ssh") {
            return None;
        }
        let rest = match rest.split_once('@') {
            Some((user, after)) if !user.contains('/') => after,
            _ => rest,
        };
        let host_port = rest.split('/').next().unwrap_or(rest);
        let host = host_port.split(':').next().unwrap_or(host_port).trim();
        return (!host.is_empty()).then(|| host.to_ascii_lowercase());
    }
    let rest = match url.split_once('@') {
        Some((user, after)) if !user.contains('/') && !user.contains(':') => after,
        _ => url,
    };
    let (host, _) = rest.split_once(':')?;
    if host.is_empty() || host.contains('/') {
        return None;
    }
    Some(host.trim().to_ascii_lowercase())
}

fn is_known_canonical_git_host(host: &str) -> bool {
    matches!(
        host,
        "github.com"
            | "ssh.github.com"
            | "bitbucket.org"
            | "ssh.bitbucket.org"
            | "altssh.bitbucket.org"
            | "gitlab.com"
            | "altssh.gitlab.com"
    )
}

/// Normalizes a Git remote URL using the zero-subprocess fast path for HTTPS and known code
/// hosts, falling back to `sikemux_git::remote::normalized_remote` (`ssh -G` cached per alias)
/// whenever an SSH URL references a non-standard host that may be an `~/.ssh/config` alias.
pub(crate) fn normalize_remote_with_ssh_fallback(remote_url: &str) -> String {
    normalize_remote_with_ssh_fallback_using(remote_url, normalized_remote)
}

pub(crate) fn normalize_remote_with_ssh_fallback_using(
    remote_url: &str,
    ssh_resolve: impl Fn(&str) -> String,
) -> String {
    if extract_raw_ssh_host(remote_url).is_some_and(|host| !is_known_canonical_git_host(&host)) {
        return ssh_resolve(remote_url);
    }
    sync::fast_normalized_remote(remote_url)
}

/// Rewrites an `~/.ssh/config` host-alias remote into a canonical host URL that EE's
/// `parseGitRemoteUrl` and teammates on other hosts can parse and clone. Preserves real hosts.
pub(crate) fn canonical_remote_url_for_ee(raw_remote: &str, normalized: &str) -> String {
    let trimmed = raw_remote.trim();
    if let Some(raw_host) = extract_raw_ssh_host(trimmed) {
        if !is_known_canonical_git_host(&raw_host) {
            if let Some((resolved_host, owner, repo)) =
                sikemux_git::remote::identity_git_repo(normalized)
            {
                let resolved_bare = resolved_host.split(':').next().unwrap_or(&resolved_host);
                if raw_host != resolved_bare {
                    return if resolved_host.contains(':') {
                        format!("ssh://git@{resolved_host}/{owner}/{repo}.git")
                    } else {
                        format!("https://{resolved_host}/{owner}/{repo}.git")
                    };
                }
            }
        }
    }
    trimmed.to_owned()
}

/// Classifies a normalized repository identity into `(repoSlug, GitProvider)`.
/// Supports GitHub, Bitbucket Cloud/DC (including `/scm/` self-hosted paths), GitLab, and
/// generic/self-hosted Git servers (Gitea, Forgejo, Azure DevOps, custom domains).
pub(crate) fn parse_remote_metadata_from_normalized(
    normalized: &str,
) -> (Option<String>, Option<GitProvider>) {
    let Some((host, owner, repo)) = sikemux_git::remote::identity_git_repo(normalized) else {
        return (None, None);
    };
    let bare_host = host.split(':').next().unwrap_or(&host);
    let is_scm_path = owner == "scm" && repo.contains('/');
    let repo_slug = if is_scm_path {
        repo
    } else {
        format!("{owner}/{repo}")
    };
    let provider = match bare_host {
        "github.com" => GitProvider::Github,
        "bitbucket.org" => GitProvider::BitbucketCloud,
        "gitlab.com" => GitProvider::Gitlab,
        h if h.contains("bitbucket") => GitProvider::BitbucketDc,
        _ if is_scm_path => GitProvider::BitbucketDc,
        h if h.contains("gitlab") => GitProvider::Gitlab,
        h if h.contains("github") => GitProvider::Github,
        _ => GitProvider::Generic,
    };
    (Some(repo_slug), Some(provider))
}

/// Resolves SSH config aliases when needed and classifies a Git remote URL.
pub(crate) fn parse_remote_metadata(remote_url: &str) -> (Option<String>, Option<GitProvider>) {
    let normalized = normalize_remote_with_ssh_fallback(remote_url);
    parse_remote_metadata_from_normalized(&normalized)
}

/// Reads a local repo's primary remote URL via `git2`, falling back to `git remote get-url`
/// so linked worktree `.git` files, submodules, and `url.*.insteadOf` rewrites all resolve.
pub(crate) fn resolve_repo_remote_url(repo_path: &Path) -> Option<String> {
    if let Some(raw) = sikemux_git::remote::fast_repo_remote_url(repo_path).flatten() {
        let normalized = normalize_remote_with_ssh_fallback(&raw);
        if sikemux_git::remote::identity_git_repo(&normalized).is_some() {
            return Some(raw);
        }
        return sikemux_git::remote::identity_url(&repo_path.to_string_lossy()).or(Some(raw));
    }
    sikemux_git::remote::identity_url(&repo_path.to_string_lossy())
}

/// Discovery-oriented remote URL lookup: distinguishes "not a git repo" (`None`) from
/// "valid git repo with no remote" (`Some(None)`) and "valid git repo with remote" (`Some(Some)`).
pub(crate) fn resolve_repo_remote_url_for_discovery(repo_path: &Path) -> Option<Option<String>> {
    match sikemux_git::remote::fast_repo_remote_url(repo_path) {
        Some(Some(raw)) => {
            let normalized = normalize_remote_with_ssh_fallback(&raw);
            if sikemux_git::remote::identity_git_repo(&normalized).is_some() {
                Some(Some(raw))
            } else {
                Some(sikemux_git::remote::identity_url(&repo_path.to_string_lossy()).or(Some(raw)))
            }
        }
        Some(None) => Some(sikemux_git::remote::identity_url(
            &repo_path.to_string_lossy(),
        )),
        None => {
            if let Some(url) = sikemux_git::remote::identity_url(&repo_path.to_string_lossy()) {
                Some(Some(url))
            } else if sikemux_git::is_git_repo(repo_path) {
                Some(None)
            } else {
                None
            }
        }
    }
}

/// Reads a local repo's default branch via `git2`, falling back to `git symbolic-ref`.
pub(crate) fn resolve_repo_default_branch(repo_path: &Path) -> Option<String> {
    sikemux_git::remote::fast_repo_default_branch(repo_path).or_else(|| {
        sikemux_git::git_ok(
            &repo_path.to_string_lossy(),
            &["symbolic-ref", "--short", "HEAD"],
        )
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    })
}

/// Sanitizes an arbitrary repository name/alias into a valid EE repo alias matching
/// `ALIAS_RE = /^[a-z0-9][a-z0-9._-]{0,63}$/`.
pub(crate) fn sanitize_repo_alias(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len().min(REPO_ALIAS_MAX_LEN));
    let mut last_was_dash = false;
    for ch in raw.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            out.push(lower);
            last_was_dash = false;
        } else if matches!(lower, '.' | '_' | '-') {
            if !out.is_empty() {
                if lower == '-' {
                    if !last_was_dash {
                        out.push('-');
                        last_was_dash = true;
                    }
                } else {
                    out.push(lower);
                    last_was_dash = false;
                }
            }
        } else if !out.is_empty() && !last_was_dash {
            out.push('-');
            last_was_dash = true;
        }
    }
    let trimmed = out.trim_end_matches(['-', '.', '_']);
    if trimmed.is_empty() {
        return None;
    }
    let capped = if trimmed.len() > REPO_ALIAS_MAX_LEN {
        let slice = trimmed.get(..REPO_ALIAS_MAX_LEN).unwrap_or(trimmed);
        let cleaned = slice.trim_end_matches(['-', '.', '_']);
        if cleaned.is_empty() {
            slice
        } else {
            cleaned
        }
    } else {
        trimmed
    };
    Some(capped.to_owned())
}

/// Derives a sanitized EE-compliant repository alias from explicit alias, repo name, repo slug,
/// or normalized remote URL, falling back to `"repo"`.
pub(crate) fn derive_repo_alias(
    explicit_alias: Option<&str>,
    repo_name: Option<&str>,
    repo_slug: Option<&str>,
    remote_url: &str,
) -> String {
    if let Some(a) = explicit_alias.and_then(sanitize_repo_alias) {
        return a;
    }
    if let Some(n) = repo_name.and_then(sanitize_repo_alias) {
        return n;
    }
    if let Some(leaf) = repo_slug
        .and_then(|s| s.trim().trim_end_matches('/').rsplit('/').next())
        .and_then(sanitize_repo_alias)
    {
        return leaf;
    }
    let normalized = normalize_remote_with_ssh_fallback(remote_url);
    if let Some(leaf) = normalized
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .and_then(sanitize_repo_alias)
    {
        return leaf;
    }
    "repo".to_owned()
}

/// Deduplicates a sanitized repository alias deterministically while preserving EE's 64-char limit.
pub(crate) fn unique_repo_alias(base: &str, used: &mut HashSet<String>) -> String {
    let clean = sanitize_repo_alias(base).unwrap_or_else(|| "repo".to_owned());
    if used.insert(clean.clone()) {
        return clean;
    }
    for n in 2usize.. {
        let suffix = format!("-{n}");
        let max_prefix = REPO_ALIAS_MAX_LEN.saturating_sub(suffix.len()).max(1);
        let prefix = if clean.len() > max_prefix {
            let cut = clean.get(..max_prefix).unwrap_or(&clean);
            let trimmed = cut.trim_end_matches(['-', '.', '_']);
            if trimmed.is_empty() {
                cut
            } else {
                trimmed
            }
        } else {
            clean.as_str()
        };
        let candidate = format!("{prefix}{suffix}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
    }
    clean
}

/// Inspects a list of local `AttachedRepo`s, resolving worktree `.git` files, SSH config aliases,
/// self-hosted/generic providers, and canonical EE remote URLs.
pub(crate) fn inspect_local_repos(repos: Vec<AttachedRepo>) -> Vec<ResolvedLocalRepoMeta> {
    inspect_local_repos_with(repos, normalized_remote)
}

pub(crate) fn inspect_local_repos_with(
    repos: Vec<AttachedRepo>,
    ssh_resolve: impl Fn(&str) -> String,
) -> Vec<ResolvedLocalRepoMeta> {
    let mut out = Vec::with_capacity(repos.len());
    for repo in repos {
        let remote_url = repo
            .remote_url
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| repo.path.as_deref().and_then(resolve_repo_remote_url));
        let Some(remote_url) = remote_url else {
            continue;
        };
        let normalized = normalize_remote_with_ssh_fallback_using(&remote_url, &ssh_resolve);
        let ee_remote_url = canonical_remote_url_for_ee(&remote_url, &normalized);
        let (parsed_slug, parsed_provider) = parse_remote_metadata_from_normalized(&normalized);
        let provider = repo.provider.or(parsed_provider);
        let repo_slug = repo
            .repo_slug
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or(parsed_slug);
        let default_branch = repo
            .default_branch
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| repo.path.as_deref().and_then(resolve_repo_default_branch));
        out.push(ResolvedLocalRepoMeta {
            repo_id: repo.id,
            org_repo_id: repo.org_repo_id,
            name: repo.name,
            identity: normalized,
            remote_url,
            ee_remote_url,
            repo_slug,
            provider,
            default_branch,
        });
    }
    out
}

/// Returns true when a local project's org link authorizes pushing missing locally-attached repos
/// up to `POST /ee/v1/orgs/:orgId/projects/:projectId/repos`.
pub(crate) fn can_reconcile_local_repos_to_ee(link: &OrgProjectLink) -> bool {
    link.is_active() && (link.can_write || link.can_manage)
}

/// Computes the exact list of missing local repositories to push to EE without duplicating
/// existing catalog remotes or colliding with existing EE repo aliases.
pub(crate) fn plan_missing_ee_repos(
    local_repos: &[ResolvedLocalRepoMeta],
    catalog_repos: &[OrgCatalogRepo],
) -> Vec<MissingEeRepoPayload> {
    let existing_repo_ids: HashSet<&str> = catalog_repos.iter().map(|r| r.id.as_str()).collect();
    let mut seen_identities: HashSet<String> = HashSet::new();
    let mut used_aliases: HashSet<String> = HashSet::new();

    for crepo in catalog_repos {
        let norm = normalize_remote_with_ssh_fallback(&crepo.remote_url);
        if !norm.is_empty() {
            seen_identities.insert(norm);
        }
        let lower_url = crepo.remote_url.trim().to_ascii_lowercase();
        if !lower_url.is_empty() {
            seen_identities.insert(lower_url);
        }
        let alias_key = crepo.alias.trim().to_ascii_lowercase();
        if !alias_key.is_empty() {
            used_aliases.insert(alias_key);
        }
    }

    let mut missing = Vec::new();
    for meta in local_repos {
        if meta
            .org_repo_id
            .as_deref()
            .is_some_and(|id| existing_repo_ids.contains(id))
        {
            continue;
        }
        let Some(provider) = meta.provider else {
            continue;
        };
        let dedup_key = if meta.identity.is_empty() {
            meta.ee_remote_url.to_ascii_lowercase()
        } else {
            meta.identity.clone()
        };
        if !seen_identities.insert(dedup_key) {
            continue;
        }
        let base_alias = derive_repo_alias(
            None,
            Some(meta.name.as_str()),
            meta.repo_slug.as_deref(),
            &meta.ee_remote_url,
        );
        let alias = unique_repo_alias(&base_alias, &mut used_aliases);
        missing.push(MissingEeRepoPayload {
            local_repo_id: meta.repo_id.clone(),
            alias,
            provider,
            remote_url: meta.ee_remote_url.clone(),
            repo_slug: meta.repo_slug.clone(),
            default_branch: meta.default_branch.clone(),
            identity: meta.identity.clone(),
        });
    }
    missing
}

/// Reconciles locally-attached repos missing from the active EE org project up to
/// `POST /ee/v1/orgs/:orgId/projects/:projectId/repos` when the caller has lead/contributor
/// write permission (`can_write` / `can_manage`).
pub(crate) async fn reconcile_local_repos_to_ee(
    core: &Arc<Core>,
    local_project_id: &str,
) -> CoreResult<LocalToEeRepoReconcileResult> {
    let Some(project) = core.workspaces().project_info(local_project_id) else {
        return Ok(LocalToEeRepoReconcileResult::default());
    };
    let Some(link) = project.org_project.clone() else {
        return Ok(LocalToEeRepoReconcileResult {
            skipped_unauthorized: true,
            ..Default::default()
        });
    };
    if !can_reconcile_local_repos_to_ee(&link) {
        return Ok(LocalToEeRepoReconcileResult {
            skipped_unauthorized: true,
            ..Default::default()
        });
    }

    let canonical_org = resolve_org_server(core, &link.org_id)
        .map(|(_, _, canonical)| canonical.into_inner())
        .unwrap_or_else(|_| link.org_id.clone());
    let catalog = match core.org_catalog_sync().cached(&canonical_org) {
        Some(cached) => cached.catalog,
        None => {
            list(
                core,
                OrgCatalogListParams {
                    org_id: link.org_id.clone(),
                },
            )
            .await?
        }
    };
    let Some(cproj) = catalog
        .projects
        .iter()
        .find(|p| p.id == link.org_project_id)
    else {
        return Ok(LocalToEeRepoReconcileResult::default());
    };
    if cproj.status != OrgProjectStatus::Active || !(cproj.can_write || cproj.can_manage) {
        return Ok(LocalToEeRepoReconcileResult {
            skipped_unauthorized: true,
            ..Default::default()
        });
    }

    let local_repos = project.repos.clone();
    let resolved = blocking(move || Ok(inspect_local_repos(local_repos))).await?;
    let missing = plan_missing_ee_repos(&resolved, &cproj.repos);
    if missing.is_empty() {
        return Ok(LocalToEeRepoReconcileResult::default());
    }

    let mut result = LocalToEeRepoReconcileResult::default();
    for payload in missing {
        let mut body = serde_json::Map::new();
        body.insert("alias".into(), Value::String(payload.alias.clone()));
        body.insert("provider".into(), json!(payload.provider));
        body.insert(
            "remoteUrl".into(),
            Value::String(payload.remote_url.clone()),
        );
        if let Some(slug) = payload.repo_slug.as_deref().filter(|s| !s.is_empty()) {
            body.insert("repoSlug".into(), Value::String(slug.to_owned()));
        }
        if let Some(branch) = payload.default_branch.as_deref().filter(|s| !s.is_empty()) {
            body.insert("defaultBranch".into(), Value::String(branch.to_owned()));
        }

        match attach_org_repo(
            core,
            &link.org_id,
            &link.org_project_id,
            Value::Object(body),
        )
        .await
        {
            Ok(attached) => {
                let repo_val = attached.get("repo").unwrap_or(&attached);
                match serde_json::from_value::<OrgCatalogRepo>(repo_val.clone()) {
                    Ok(parsed) => {
                        reconcile_attached_org_repo(
                            core,
                            &link.org_id,
                            &link.org_project_id,
                            parsed.clone(),
                        );
                        result.pushed_repos.push(parsed);
                    }
                    Err(err) => {
                        result.errors.push(format!(
                            "attached repo `{}` response parse failed: {err}",
                            payload.alias
                        ));
                    }
                }
            }
            Err(err) => {
                result.errors.push(format!(
                    "failed to push repo `{}` ({}): {err}",
                    payload.alias, payload.remote_url
                ));
            }
        }
    }

    Ok(result)
}

/// Keeps a project its org archived, or closed to the person, as a project of this computer.
pub async fn keep_local(core: &Arc<Core>, project_id: &str) -> CoreResult<ProjectInfo> {
    keep_local_inner(core, project_id, false).await
}

/// Phone/legacy `UnshareProject` delegate: detaches an org project locally (even while active)
/// and runs the same atomic revocation purge and identity restoration as `keep_local`.
pub(crate) async fn detach_local(core: &Arc<Core>, project_id: &str) -> CoreResult<ProjectInfo> {
    keep_local_inner(core, project_id, true).await
}

pub(crate) async fn keep_local_inner(
    core: &Arc<Core>,
    project_id: &str,
    allow_active: bool,
) -> CoreResult<ProjectInfo> {
    let _run_guard = core.org_catalog_sync().lock_run().await;
    let still = core.workspaces().standing_still()?;
    let existing = core.workspaces().project_info(project_id);
    let before = existing
        .as_ref()
        .and_then(|project| project.identity.clone());
    let org_space_id = existing
        .as_ref()
        .and_then(|project| project.org_project.as_ref())
        .and_then(|link| {
            core.workspaces()
                .spaces()
                .into_iter()
                .find(|space| {
                    space
                        .org_id
                        .as_deref()
                        .is_some_and(|oid| super::shares::orgs_equal(core, oid, &link.org_id))
                })
                .map(|space| space.id)
        });
    let known = sync::collect_in_memory_identities(core);
    let workspaces = core.workspaces();
    let (project, revoked) = workspaces.mutate_projects(|projects, _, _| {
        sync::keep_project_local(
            projects,
            project_id,
            &known,
            org_space_id.as_deref(),
            allow_active,
            |path| workspaces.is_managed_project(path),
        )
    })?;
    let renamed: Vec<(String, String)> = before
        .zip(project.identity.clone())
        .filter(|(old, new)| old != new)
        .into_iter()
        .collect();
    super::board::rekey(core);
    super::memory::rekey(core, &renamed);
    drop(still);

    sync::purge_revoked_org_project(core, &revoked).await;
    let _ =
        super::board::clear_legacy_share(core, project.path.to_string_lossy().into_owned()).await;
    super::git::follow_projects(core);
    super::memory::shares_changed(core);
    super::yolo_policy::reconcile_live_chats(core);
    Ok(project)
}

fn resolve_sikemux_binary() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|path| {
            let file_name = path.file_name()?.to_string_lossy();
            if file_name.starts_with("sikemux") {
                Some(path.to_string_lossy().into_owned())
            } else {
                None
            }
        })
        .unwrap_or_else(|| "sikemux".to_owned())
}

async fn resolve_clone_dir(
    core: &Core,
    target_dir: Option<&str>,
    repo_label: &str,
) -> CoreResult<PathBuf> {
    if let Some(raw) = target_dir.map(str::trim).filter(|s| !s.is_empty()) {
        let expanded = sikemux_process::paths::expand_home(raw);
        return blocking(move || {
            if expanded.exists() {
                let mut entries = std::fs::read_dir(&expanded).map_err(|error| {
                    CoreError::from(format!("could not read {}: {error}", expanded.display()))
                })?;
                if entries.next().is_some() {
                    return Err(CoreError::from(format!(
                        "{} already exists and is not empty",
                        expanded.display()
                    )));
                }
            } else {
                std::fs::create_dir_all(&expanded).map_err(|error| {
                    CoreError::from(format!("could not create {}: {error}", expanded.display()))
                })?;
            }
            Ok(expanded)
        })
        .await;
    }

    let parent = projects_folder(core).ok_or_else(|| {
        CoreError::from("this host has no folder outside a git repository for it")
    })?;
    let folder = folder_name(repo_label);
    blocking(move || claim_folder(&parent, &folder).map_err(CoreError::from)).await
}

fn run_git_clone_and_configure(
    dir: &Path,
    clone_url: &str,
    oneshot_user: Option<&str>,
    oneshot_token: Option<&str>,
    persistent_helper: Option<&str>,
    author_name: Option<&str>,
    author_email: Option<&str>,
) -> CoreResult<()> {
    let mut command = git_command(dir);
    command.env("GIT_TERMINAL_PROMPT", "0");

    // Feed the already-minted short-lived token strictly via child-process env vars
    // so it never appears in argv, clone URLs, or on disk.
    if let (Some(user), Some(token)) = (oneshot_user, oneshot_token) {
        if contains_line_break_or_nul(user) || contains_line_break_or_nul(token) {
            return Err(CoreError::from(
                "brokered git credential contains forbidden control characters",
            ));
        }
        command.arg("-c").arg("credential.helper=");
        command.arg("-c").arg(format!(
            "credential.helper=!f() {{ if [ \"$1\" = \"get\" ]; then printf 'username=%s\\npassword=%s\\n\\n' \"${CLONE_USER_ENV}\" \"${CLONE_PASS_ENV}\"; fi; }}; f"
        ));
        command.env(CLONE_USER_ENV, user);
        command.env(CLONE_PASS_ENV, token);
    }

    command.args(["clone", "--", clone_url, "."]);
    let output = command
        .output()
        .map_err(|error| CoreError::from(format!("git clone could not start: {error}")))?;
    if !output.status.success() {
        let mut stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        if let Some(token) = oneshot_token.filter(|t| !t.is_empty()) {
            stderr = stderr.replace(token, "[REDACTED]");
        }
        let message = if stderr.is_empty() {
            "git clone failed".to_owned()
        } else {
            stderr
        };
        return Err(CoreError::from(message));
    }

    if let Some(helper) = persistent_helper {
        let key = format!("credential.{clone_url}.helper");
        run_git_config(dir, &["config", "--local", "--replace-all", &key, ""])?;
        run_git_config(dir, &["config", "--local", "--add", &key, helper])?;
    }

    if let Some(name) = author_name {
        run_git_config(dir, &["config", "--local", "user.name", name])?;
    }
    if let Some(email) = author_email {
        run_git_config(dir, &["config", "--local", "user.email", email])?;
    }

    Ok(())
}

fn run_git_config(dir: &Path, args: &[&str]) -> CoreResult<()> {
    let output = git_command(dir)
        .args(args)
        .output()
        .map_err(|error| CoreError::from(format!("git config could not start: {error}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(CoreError::from(if stderr.is_empty() {
            "git config failed".to_owned()
        } else {
            stderr
        }));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sikemux_calls::org_catalog::{
        BitbucketLocalMode, GitPermission, GitProvider, OrgProjectStatus, ProjectAccessSource,
        ProjectCreationPolicy, ProjectDefaultAccess, ProjectExecutionPolicy, ProjectRole,
    };
    use sikemux_view::device::OrgRole;

    #[test]
    fn parses_git_credential_stdin_and_proxy_path() {
        let stdin = "protocol=https\nhost=api.sikemux.com\npath=ee/v1/git-proxy/org-1/proj-2/repo-3.git/info/refs\n\nignored=1\n";
        let input = parse_credential_input(stdin);
        assert_eq!(input.protocol.as_deref(), Some("https"));
        assert_eq!(input.host.as_deref(), Some("api.sikemux.com"));
        assert_eq!(
            parse_proxy_url_target(&input),
            Some(ProxyUrlTarget {
                org_id: "org-1".into(),
                project_id: "proj-2".into(),
                repo_id: "repo-3".into(),
            })
        );
    }

    #[test]
    fn parses_proxy_target_from_full_url() {
        let input = GitCredentialInput {
            url: Some("https://ee.example.com/ee/v1/git-proxy/org_a/proj_b/repo_c.git".into()),
            ..GitCredentialInput::default()
        };
        assert_eq!(
            parse_proxy_url_target(&input),
            Some(ProxyUrlTarget {
                org_id: "org_a".into(),
                project_id: "proj_b".into(),
                repo_id: "repo_c".into(),
            })
        );
    }

    #[test]
    fn formats_credential_output_with_expiry_and_rejects_crlf() {
        let formatted = format_credential_output(
            "x-access-token",
            "ghs_short_lived_secret",
            Some("2026-12-24T12:00:00Z"),
        );
        assert_eq!(
            formatted,
            Ok(
                "username=x-access-token\npassword=ghs_short_lived_secret\npassword_expiry_utc=1798113600\n\n"
                    .into()
            )
        );

        assert!(format_credential_output("user\ninjected=1", "secret", None).is_err());
        assert!(format_credential_output("user", "secret\r\nfoo=bar", None).is_err());
    }

    #[test]
    fn formats_shell_quoted_credential_helper_command() {
        let helper = format_credential_helper_command(
            "/Applications/Sikemux.app/Contents/MacOS/sikemux",
            "org-123",
            "proj-456",
            Some("payments-api"),
            Some("repo-789"),
            GitDeliveryRequestPath::Local,
        );
        assert_eq!(
            helper,
            Ok("!'/Applications/Sikemux.app/Contents/MacOS/sikemux' 'git-credential' '--org' 'org-123' '--project' 'proj-456' '--repo' 'payments-api' '--delivery-path' 'local'".into())
        );
    }

    #[test]
    fn deserializes_catalog_response_with_zero_and_multi_repos_and_break_glass() {
        let payload = serde_json::json!({
            "orgId": "org-1",
            "orgRole": "project_manager",
            "projectCreation": "managers_and_admins",
            "canCreateProjects": true,
            "revocationEpoch": 3,
            "bitbucketLocalMode": "proxy",
            "projects": [
                {
                    "id": "proj-ops",
                    "orgId": "org-1",
                    "slug": "q1-launch",
                    "name": "Q1 Launch",
                    "description": "Zero-repo operational project",
                    "defaultAccess": "all_members",
                    "defaultProjectRole": "contributor",
                    "executionPolicy": "any",
                    "productionApprovalQuorum": 1,
                    "status": "active",
                    "createdBy": "user-1",
                    "createdAt": "2026-12-20T00:00:00Z",
                    "updatedAt": "2026-12-20T00:00:00Z",
                    "repos": [],
                    "effectiveRole": "contributor",
                    "canWrite": true,
                    "canManage": false,
                    "canApproveProduction": false,
                    "gitPermission": "write",
                    "accessSource": "default_access",
                    "vaultEpoch": 1
                },
                {
                    "id": "proj-core",
                    "orgId": "org-1",
                    "slug": "core-platform",
                    "name": "Core Platform",
                    "description": "Multi-repo platform",
                    "defaultAccess": "assigned_only",
                    "defaultProjectRole": "viewer",
                    "executionPolicy": "shed_preferred",
                    "productionApprovalQuorum": 2,
                    "status": "active",
                    "createdBy": "user-1",
                    "createdAt": "2026-12-20T00:00:00Z",
                    "updatedAt": "2026-12-21T00:00:00Z",
                    "repos": [
                        {
                            "id": "repo-1",
                            "alias": "api",
                            "provider": "github",
                            "remoteUrl": "https://github.com/acme/api",
                            "repoSlug": "acme/api",
                            "defaultBranch": "main",
                            "createdAt": "2026-12-20T00:00:00Z"
                        },
                        {
                            "id": "repo-2",
                            "alias": "ledger",
                            "provider": "bitbucket_cloud",
                            "remoteUrl": "https://bitbucket.org/acme/ledger",
                            "repoSlug": "acme/ledger",
                            "createdAt": "2026-12-20T00:00:00Z"
                        }
                    ],
                    "effectiveRole": "lead",
                    "canWrite": true,
                    "canManage": true,
                    "canApproveProduction": true,
                    "gitPermission": "write",
                    "accessSource": "break_glass",
                    "vaultEpoch": 4
                }
            ]
        });

        let mut parsed: OrgCatalogResponse = match serde_json::from_value(payload) {
            Ok(value) => value,
            Err(error) => {
                assert!(
                    error.to_string().is_empty(),
                    "failed to parse catalog: {error}"
                );
                return;
            }
        };
        parsed.normalize();

        assert_eq!(parsed.org_role, OrgRole::ProjectManager);
        assert_eq!(
            parsed.project_creation,
            ProjectCreationPolicy::ManagersAndAdmins
        );
        assert!(parsed.can_create_projects);
        assert_eq!(parsed.bitbucket_local_mode, BitbucketLocalMode::Proxy);
        assert_eq!(parsed.projects.len(), 2);

        let ops = parsed.projects.first();
        assert!(ops.is_some());
        if let Some(ops) = ops {
            assert!(ops.repos.is_empty());
            assert!(!ops.via_break_glass);
            assert_eq!(ops.default_access, ProjectDefaultAccess::AllMembers);
            assert_eq!(ops.execution_policy, ProjectExecutionPolicy::Any);
            assert_eq!(ops.status, OrgProjectStatus::Active);
        }

        let core_proj = parsed.projects.get(1);
        assert!(core_proj.is_some());
        if let Some(core_proj) = core_proj {
            assert_eq!(core_proj.repos.len(), 2);
            assert_eq!(core_proj.effective_role, ProjectRole::Lead);
            assert!(core_proj.can_approve_production);
            assert_eq!(core_proj.access_source, ProjectAccessSource::BreakGlass);
            assert!(core_proj.via_break_glass);
            assert_eq!(core_proj.git_permission, GitPermission::Write);
            assert_eq!(
                core_proj.repos.first().map(|r| r.provider),
                Some(GitProvider::Github)
            );
            assert_eq!(
                core_proj.repos.get(1).map(|r| r.provider),
                Some(GitProvider::BitbucketCloud)
            );
        }
    }

    #[test]
    fn git_token_debug_redacts_secret_token() {
        let response = OrgCatalogGitTokenResponse {
            provider: GitProvider::Github,
            repo_id: "r1".into(),
            repo_alias: "api".into(),
            repo_slug: "acme/api".into(),
            permission: GitPermission::Write,
            delivery_path: GitDeliveryPath::LocalDirect,
            token: Some("ghs_super_secret_token_12345".into()),
            token_jti: Some("jti-1".into()),
            username: Some("x-access-token".into()),
            clone_url: "https://github.com/acme/api.git".into(),
            remote_url: "https://github.com/acme/api".into(),
            expires_at: Some("2026-12-24T12:00:00Z".into()),
            author: Default::default(),
        };
        let rendered = format!("{response:?}");
        assert!(!rendered.contains("ghs_super_secret_token_12345"));
        assert!(rendered.contains("[REDACTED]"));
    }

    #[test]
    fn clone_and_configure_sets_local_helper_and_author_on_real_git_repo() {
        let temp = match tempfile::tempdir() {
            Ok(dir) => dir,
            Err(error) => {
                assert!(error.to_string().is_empty(), "tempdir failed: {error}");
                return;
            }
        };
        let bare = temp.path().join("origin.git");
        let work = temp.path().join("checkout");
        assert!(std::fs::create_dir_all(&bare).is_ok());
        assert!(std::fs::create_dir_all(&work).is_ok());

        let init = git_command(&bare).args(["init", "--bare"]).output();
        assert!(init.is_ok_and(|out| out.status.success()));

        let helper = "!'sikemux' 'git-credential' '--org' 'org-1' '--project' 'proj-1' '--repo' 'api' '--delivery-path' 'local'";
        let result = run_git_clone_and_configure(
            &work,
            &bare.to_string_lossy(),
            None,
            None,
            Some(helper),
            Some("Ada Lovelace"),
            Some("ada@example.com"),
        );
        assert!(result.is_ok(), "clone_and_configure failed: {result:?}");

        let name = git_command(&work)
            .args(["config", "--local", "--get", "user.name"])
            .output();
        assert_eq!(
            name.ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned()),
            Some("Ada Lovelace".into())
        );

        let email = git_command(&work)
            .args(["config", "--local", "--get", "user.email"])
            .output();
        assert_eq!(
            email
                .ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned()),
            Some("ada@example.com".into())
        );

        let helper_key = format!("credential.{}.helper", bare.to_string_lossy());
        let helpers = git_command(&work)
            .args(["config", "--local", "--get-all", &helper_key])
            .output();
        let helper_lines: Vec<String> = helpers
            .ok()
            .map(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(helper_lines, vec![String::new(), helper.to_owned()]);
    }

    fn matches_ee_alias_re(alias: &str) -> bool {
        let Some((&first, rest)) = alias.as_bytes().split_first() else {
            return false;
        };
        if alias.len() > REPO_ALIAS_MAX_LEN {
            return false;
        }
        if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
            return false;
        }
        rest.iter().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
    }

    fn test_attached_repo(id: &str, name: &str, remote_url: &str, primary: bool) -> AttachedRepo {
        AttachedRepo {
            id: id.into(),
            name: name.into(),
            path: None,
            primary,
            identity: None,
            git: None,
            code_host: None,
            org_repo_id: None,
            remote_url: Some(remote_url.into()),
            repo_slug: None,
            provider: None,
            default_branch: None,
            suggested_local_path: None,
            existing_project: None,
        }
    }

    #[test]
    fn git_provider_generic_serde_roundtrip_and_unknown_fallback() {
        assert_eq!(
            serde_json::to_value(GitProvider::Generic).ok(),
            Some(serde_json::json!("generic"))
        );
        assert_eq!(
            serde_json::from_value::<GitProvider>(serde_json::json!("generic")).ok(),
            Some(GitProvider::Generic)
        );
        assert_eq!(
            serde_json::from_value::<GitProvider>(serde_json::json!("forgejo")).ok(),
            Some(GitProvider::Generic)
        );
    }

    #[test]
    fn sanitize_and_dedup_repo_alias_matches_ee_alias_re() {
        let cases = [
            ("services/unopened-auth", "services-unopened-auth"),
            ("Studio Web (v2)!", "studio-web-v2"),
            ("...___---Leading_Name.git---", "leading_name.git"),
            ("API_Core.v1", "api_core.v1"),
            ("  My   Repo  ", "my-repo"),
        ];
        for (input, expected) in cases {
            let got = sanitize_repo_alias(input);
            assert_eq!(got.as_deref(), Some(expected), "input={input}");
            assert!(matches_ee_alias_re(expected), "expected={expected}");
        }
        assert_eq!(sanitize_repo_alias("///!!!..."), None);
        assert_eq!(
            derive_repo_alias(Some("!!!"), Some("///"), None, "///"),
            "repo"
        );

        let long_name = "a".repeat(80);
        let sanitized_long = sanitize_repo_alias(&long_name).unwrap_or_default();
        assert_eq!(sanitized_long.len(), REPO_ALIAS_MAX_LEN);
        assert!(matches_ee_alias_re(&sanitized_long));

        let mut used = HashSet::new();
        let first = unique_repo_alias(&long_name, &mut used);
        let second = unique_repo_alias(&long_name, &mut used);
        let third = unique_repo_alias(&long_name, &mut used);
        assert_ne!(first, second);
        assert_ne!(second, third);
        for alias in [&first, &second, &third] {
            assert!(
                matches_ee_alias_re(alias),
                "invalid dedup alias `{alias}` (len {})",
                alias.len()
            );
        }
        assert!(second.ends_with("-2"));
        assert!(third.ends_with("-3"));
    }

    #[test]
    fn ssh_alias_and_self_hosted_provider_resolution_for_ee() {
        let fake_ssh = |url: &str| -> String {
            match url {
                "git@bb-work:benplat/studio.git" => "bitbucket.org/benplat/studio".into(),
                "git@gitea-corp:team/app.git" => "git.corp.internal:2222/team/app".into(),
                other => sync::fast_normalized_remote(other),
            }
        };

        let repos = vec![
            test_attached_repo("r1", "Studio App", "git@bb-work:benplat/studio.git", true),
            test_attached_repo(
                "r2",
                "services/gitea-app",
                "git@gitea-corp:team/app.git",
                false,
            ),
            test_attached_repo("r3", "forge", "https://codeberg.org/acme/forge.git", false),
            test_attached_repo(
                "r4",
                "azure-svc",
                "https://dev.azure.com/acme/platform/_git/azure-svc",
                false,
            ),
            test_attached_repo(
                "r5",
                "dc-repo",
                "https://git.enterprise.local/scm/eng/dc-repo.git",
                false,
            ),
            test_attached_repo(
                "r6",
                "bb-canonical",
                "git@ssh.bitbucket.org:benplat/academy-mobile.git",
                false,
            ),
        ];

        let resolved = inspect_local_repos_with(repos, fake_ssh);
        assert_eq!(resolved.len(), 6);

        // SSH alias rewritten to canonical EE-parseable HTTPS URL + BitbucketCloud.
        assert_eq!(resolved[0].identity, "bitbucket.org/benplat/studio");
        assert_eq!(
            resolved[0].ee_remote_url,
            "https://bitbucket.org/benplat/studio.git"
        );
        assert_eq!(resolved[0].provider, Some(GitProvider::BitbucketCloud));
        assert_eq!(resolved[0].repo_slug.as_deref(), Some("benplat/studio"));

        // Custom-port SSH alias rewritten to ssh:// URL + Generic provider.
        assert_eq!(resolved[1].identity, "git.corp.internal:2222/team/app");
        assert_eq!(
            resolved[1].ee_remote_url,
            "ssh://git@git.corp.internal:2222/team/app.git"
        );
        assert_eq!(resolved[1].provider, Some(GitProvider::Generic));
        assert_eq!(resolved[1].repo_slug.as_deref(), Some("team/app"));

        // Codeberg & Azure DevOps resolve to Generic instead of being dropped.
        assert_eq!(resolved[2].provider, Some(GitProvider::Generic));
        assert_eq!(resolved[2].repo_slug.as_deref(), Some("acme/forge"));
        assert_eq!(resolved[3].provider, Some(GitProvider::Generic));
        assert_eq!(
            resolved[3].repo_slug.as_deref(),
            Some("acme/platform/_git/azure-svc")
        );

        // Self-hosted `/scm/` path resolves as BitbucketDc with stripped `/scm/` slug.
        assert_eq!(resolved[4].provider, Some(GitProvider::BitbucketDc));
        assert_eq!(resolved[4].repo_slug.as_deref(), Some("eng/dc-repo"));

        // Already-canonical ssh.bitbucket.org URL is preserved verbatim.
        assert_eq!(
            resolved[5].ee_remote_url,
            "git@ssh.bitbucket.org:benplat/academy-mobile.git"
        );
        assert_eq!(resolved[5].provider, Some(GitProvider::BitbucketCloud));
    }

    #[test]
    fn resolve_repo_remote_and_branch_handles_linked_worktree_git_file() {
        let temp = tempfile::tempdir().expect("tempdir");
        let main_repo = temp.path().join("main-repo");
        let linked_wt = temp.path().join("linked-wt");
        std::fs::create_dir_all(&main_repo).expect("mkdir main");

        for args in [
            vec!["init", "-b", "main"],
            vec!["config", "user.name", "Tester"],
            vec!["config", "user.email", "tester@example.com"],
            vec![
                "remote",
                "add",
                "origin",
                "https://gitea.example.org/acme/wt-service.git",
            ],
            vec!["commit", "--allow-empty", "-m", "init"],
            vec![
                "worktree",
                "add",
                "-b",
                "feat-wt",
                linked_wt.to_str().expect("utf8 path"),
            ],
        ] {
            let out = git_command(&main_repo)
                .args(args)
                .output()
                .expect("run git");
            assert!(
                out.status.success(),
                "git failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }

        assert!(linked_wt.join(".git").is_file());
        let remote = resolve_repo_remote_url(&linked_wt);
        assert_eq!(
            remote.as_deref(),
            Some("https://gitea.example.org/acme/wt-service.git")
        );
        let branch = resolve_repo_default_branch(&linked_wt);
        assert_eq!(branch.as_deref(), Some("feat-wt"));
    }

    #[test]
    fn local_to_ee_reconciliation_plans_missing_repos_and_enforces_write_access() {
        use sikemux_view::org_catalog::OrgSyncState;

        let make_link =
            |role: ProjectRole, can_write: bool, can_manage: bool, state: OrgSyncState| {
                OrgProjectLink {
                    org_id: "org_1".into(),
                    org_name: None,
                    org_logo: None,
                    org_project_id: "op_1".into(),
                    slug: "studio".into(),
                    role,
                    can_write,
                    can_manage,
                    can_approve_production: can_manage,
                    git_permission: if can_write {
                        GitPermission::Write
                    } else {
                        GitPermission::Read
                    },
                    org_sync_state: state,
                    execution_policy: None,
                    access_source: None,
                    via_break_glass: false,
                    vault_epoch: Some(1),
                    last_synced_at: None,
                    paused: false,
                    discoverable: false,
                    pending_server_move: None,
                }
            };

        assert!(can_reconcile_local_repos_to_ee(&make_link(
            ProjectRole::Lead,
            true,
            true,
            OrgSyncState::Active,
        )));
        assert!(can_reconcile_local_repos_to_ee(&make_link(
            ProjectRole::Contributor,
            true,
            false,
            OrgSyncState::Active,
        )));
        assert!(!can_reconcile_local_repos_to_ee(&make_link(
            ProjectRole::Viewer,
            false,
            false,
            OrgSyncState::Active,
        )));
        assert!(!can_reconcile_local_repos_to_ee(&make_link(
            ProjectRole::Lead,
            true,
            true,
            OrgSyncState::Archived,
        )));
        assert!(!can_reconcile_local_repos_to_ee(&make_link(
            ProjectRole::Lead,
            true,
            true,
            OrgSyncState::Revoked,
        )));

        let catalog_repos = vec![OrgCatalogRepo {
            id: "ee-repo-1".into(),
            alias: "studio-api".into(),
            provider: GitProvider::BitbucketCloud,
            repo_slug: "benplat/studio-api".into(),
            remote_url: "https://bitbucket.org/benplat/studio-api.git".into(),
            default_branch: Some("main".into()),
            is_primary: false,
            project_hash: None,
            created_at: "2026-12-26T00:00:00Z".into(),
        }];

        let local_meta = vec![
            // Already synced by remote identity -> skipped.
            ResolvedLocalRepoMeta {
                repo_id: "loc-1".into(),
                org_repo_id: None,
                name: "studio-api".into(),
                identity: "bitbucket.org/benplat/studio-api".into(),
                remote_url: "git@bitbucket.org:benplat/studio-api.git".into(),
                ee_remote_url: "git@bitbucket.org:benplat/studio-api.git".into(),
                repo_slug: Some("benplat/studio-api".into()),
                provider: Some(GitProvider::BitbucketCloud),
                default_branch: Some("main".into()),
            },
            // Missing repo whose name collides with existing `studio-api` alias -> gets `studio-api-2`.
            ResolvedLocalRepoMeta {
                repo_id: "loc-2".into(),
                org_repo_id: None,
                name: "Studio API".into(),
                identity: "git.internal.dev/benplat/studio-worker".into(),
                remote_url: "https://git.internal.dev/benplat/studio-worker.git".into(),
                ee_remote_url: "https://git.internal.dev/benplat/studio-worker.git".into(),
                repo_slug: Some("benplat/studio-worker".into()),
                provider: Some(GitProvider::Generic),
                default_branch: Some("main".into()),
            },
            // Missing repo with slash in name -> sanitized alias.
            ResolvedLocalRepoMeta {
                repo_id: "loc-3".into(),
                org_repo_id: None,
                name: "services/studio-web".into(),
                identity: "github.com/benplat/studio-web".into(),
                remote_url: "https://github.com/benplat/studio-web.git".into(),
                ee_remote_url: "https://github.com/benplat/studio-web.git".into(),
                repo_slug: Some("benplat/studio-web".into()),
                provider: Some(GitProvider::Github),
                default_branch: None,
            },
        ];

        let missing = plan_missing_ee_repos(&local_meta, &catalog_repos);
        assert_eq!(missing.len(), 2);
        assert_eq!(missing[0].local_repo_id, "loc-2");
        assert_eq!(missing[0].alias, "studio-api-2");
        assert_eq!(missing[0].provider, GitProvider::Generic);
        assert!(matches_ee_alias_re(&missing[0].alias));

        assert_eq!(missing[1].local_repo_id, "loc-3");
        assert_eq!(missing[1].alias, "services-studio-web");
        assert_eq!(missing[1].provider, GitProvider::Github);
        assert!(matches_ee_alias_re(&missing[1].alias));
    }
}
