//! Org project requests RPCs (`org_catalog.list_org_requests`, `org_catalog.approve_request`,
//! `org_catalog.reject_request`) and live Asks projection for authorized approvers.

use std::collections::HashSet;
use std::sync::Arc;

use reqwest::Method;
use serde_json::{json, Value};
use sikemux_calls::org_catalog::{
    OrgCatalogApproveRequestParams, OrgCatalogApproveRequestResponse,
    OrgCatalogListOrgRequestsParams, OrgCatalogListOrgRequestsResponse, OrgCatalogListParams,
    OrgCatalogRejectRequestParams, OrgCatalogRejectRequestResponse, OrgCatalogResponse,
    OrgDirectoryProject, OrgProjectRequest, OrgProjectRequestCall, ProjectRequestKind,
    ProjectRequestStatus, ProjectRole, ProposedProjectRepo,
};
use sikemux_repo::server::person_calls::{self, OrgProjectRequestAsk, ORG_PROJECT_REQUEST};
use sikemux_view::calls::{CallResult, PersonCall};
use sikemux_view::device::OrgRole;
use sikemux_view::teammates::Teammate;
use sikemux_wire::protocol::ErrorKind;

use crate::server::remote_state::RemoteParts;
use crate::server::workspace_state::WorkspaceParts;

use super::{as_host_for_org, resolve_org_server, sync, validate_path_segment};
use crate::server::{Core, CoreError, CoreResult};

/// Lists incoming or self-submitted org project requests via
/// `GET /ee/v1/orgs/:orgId/project-requests`.
pub async fn list_org_requests(
    core: &Core,
    params: OrgCatalogListOrgRequestsParams,
) -> CoreResult<OrgCatalogListOrgRequestsResponse> {
    let mut query: Vec<(&'static str, &str)> = Vec::new();
    if let Some(status) = params.status {
        if status == ProjectRequestStatus::Unknown {
            return Err(CoreError::from("invalid project request status filter"));
        }
        query.push(("status", status.as_str()));
    }
    if let Some(kind) = params.kind {
        if kind == ProjectRequestKind::Unknown {
            return Err(CoreError::from("invalid project request kind filter"));
        }
        query.push(("kind", kind.as_str()));
    }
    if params.mine == Some(true) {
        query.push(("mine", "true"));
    }
    let suffix = if query.is_empty() {
        "/project-requests".to_owned()
    } else {
        let qs = query
            .into_iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("&");
        format!("/project-requests?{qs}")
    };
    let mut listed: OrgCatalogListOrgRequestsResponse =
        as_host_for_org(core, &params.org_id, Method::GET, &suffix, None).await?;
    let (server, ..) = resolve_org_server(core, &params.org_id)?;
    let own = server.remote.owner();
    for request in &mut listed.requests {
        let member = &request.requested_by_member_id;
        request.requester = crate::server::peer::org_member(core, &params.org_id, member);
        // The org's members may not be read yet, and the person still has to find their own.
        if request.requester.is_none() && own.as_ref() == Some(&request.requested_by_user_id) {
            request.requester = Some(Teammate {
                member: member.clone(),
                name: "You".to_owned(),
                picture: None,
                you: true,
            });
        }
    }
    Ok(listed)
}

/// Approves a pending org project request via
/// `POST /ee/v1/orgs/:orgId/project-requests/:requestId/approve`, supporting optional
/// approver-side re-routing, project metadata overrides, and repo additions.
pub async fn approve_request(
    core: &Core,
    params: OrgCatalogApproveRequestParams,
) -> CoreResult<OrgCatalogApproveRequestResponse> {
    let (_, _, canonical_org) = resolve_org_server(core, &params.org_id)?;
    let request_id = validate_path_segment("requestId", &params.request_id)?;
    let mut params = params;
    if !params.add_remotes.is_empty() {
        let kept = params.repos.take().unwrap_or_default();
        params.repos = Some(with_remotes(kept, &params.add_remotes)?);
    }
    if let (None, Some(name)) = (&params.slug, &params.name) {
        params.slug = Some(super::super::project_mgmt::slugify_name(name));
    }
    let body = build_approve_request_body(&params);
    let suffix = format!("/project-requests/{request_id}/approve");
    let response: OrgCatalogApproveRequestResponse =
        as_host_for_org(core, &params.org_id, Method::POST, &suffix, Some(body))
            .await
            .map_err(|error| {
                answered_elsewhere(core, canonical_org.as_str(), &request_id, error)
            })?;
    settle_org_project_request_ask(core, canonical_org.as_str(), &request_id, CallResult::Heard);
    sync::wake(core);
    Ok(response)
}

/// Rejects a pending org project request via
/// `POST /ee/v1/orgs/:orgId/project-requests/:requestId/reject`.
pub async fn reject_request(
    core: &Core,
    params: OrgCatalogRejectRequestParams,
) -> CoreResult<OrgCatalogRejectRequestResponse> {
    let (_, _, canonical_org) = resolve_org_server(core, &params.org_id)?;
    let request_id = validate_path_segment("requestId", &params.request_id)?;
    let mut body = serde_json::Map::new();
    if let Some(note) = params
        .decision_note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        body.insert("decisionNote".into(), Value::String(note.to_owned()));
    }
    let suffix = format!("/project-requests/{request_id}/reject");
    let response: OrgCatalogRejectRequestResponse = as_host_for_org(
        core,
        &params.org_id,
        Method::POST,
        &suffix,
        Some(Value::Object(body)),
    )
    .await
    .map_err(|error| answered_elsewhere(core, canonical_org.as_str(), &request_id, error))?;
    settle_org_project_request_ask(core, canonical_org.as_str(), &request_id, CallResult::Heard);
    sync::wake(core);
    Ok(response)
}

/// Lets go of the request's ask when `error` says someone else already answered it. Any other
/// refusal, such as a name already taken, leaves the ask open.
fn answered_elsewhere(
    core: &Core,
    canonical_org: &str,
    request_id: &str,
    error: CoreError,
) -> CoreError {
    let said = error.to_string().to_ascii_lowercase();
    let over = [
        "already approved",
        "already rejected",
        "already cancelled",
        "already decided",
        "no longer pending",
        "not pending",
    ];
    if !over.iter().any(|words| said.contains(words)) {
        return error;
    }
    settle_org_project_request_ask(core, canonical_org, request_id, CallResult::Withdrawn);
    sync::wake(core);
    CoreError::of(ErrorKind::NotPending, error.to_string())
}

/// `repos` with the repositories `links` point to after them, each under a name of its own.
pub(crate) fn with_remotes(
    mut repos: Vec<ProposedProjectRepo>,
    links: &[String],
) -> CoreResult<Vec<ProposedProjectRepo>> {
    let mut names: HashSet<String> = repos.iter().map(|repo| repo.alias.clone()).collect();
    for link in links.iter().map(|link| link.trim()) {
        let known = super::normalize_remote_with_ssh_fallback(link);
        let (slug, Some(provider)) = super::parse_remote_metadata_from_normalized(&known) else {
            return Err(format!("{link} is not a link to a repository").into());
        };
        let held = (repos.iter())
            .any(|repo| super::normalize_remote_with_ssh_fallback(&repo.remote_url) == known);
        if held {
            continue;
        }
        let remote_url = super::canonical_remote_url_for_ee(link, &known);
        let name = super::derive_repo_alias(None, None, slug.as_deref(), &remote_url);
        repos.push(ProposedProjectRepo {
            alias: super::unique_repo_alias(&name, &mut names),
            provider,
            remote_url,
            default_branch: None,
            is_primary: None,
            project_hash: None,
        });
    }
    Ok(repos)
}

fn build_approve_request_body(params: &OrgCatalogApproveRequestParams) -> Value {
    let mut body = serde_json::Map::new();
    if let Some(kind) = params.resolution_kind {
        body.insert("resolutionKind".into(), json!(kind));
    }
    if let Some(target) = params
        .target_project_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        body.insert("targetProjectId".into(), Value::String(target.to_owned()));
    }
    if let Some(name) = params
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        body.insert("name".into(), Value::String(name.to_owned()));
    }
    if let Some(slug) = params
        .slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        body.insert("slug".into(), Value::String(slug.to_owned()));
    }
    if let Some(description) = &params.description {
        body.insert("description".into(), Value::String(description.clone()));
    }
    if let Some(default_access) = params.default_access {
        body.insert("defaultAccess".into(), json!(default_access));
    }
    if let Some(discoverable) = params.discoverable {
        body.insert("discoverable".into(), Value::Bool(discoverable));
    }
    if let Some(repos) = &params.repos {
        body.insert("repos".into(), json!(repos));
    }
    if let Some(role) = params.role_override {
        body.insert("roleOverride".into(), json!(role));
    }
    if let Some(add_repo_rules) = params.add_repo_rules {
        body.insert("addRepoRules".into(), Value::Bool(add_repo_rules));
    }
    if let Some(note) = params
        .decision_note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        body.insert("decisionNote".into(), Value::String(note.to_owned()));
    }
    Value::Object(body)
}

/// True when the signed-in user may decide at least one kind of org project request in this org.
/// Plain non-approver members return `false` so catalog sync issues zero extra HTTP requests.
pub(crate) fn is_org_approver(catalog: &OrgCatalogResponse) -> bool {
    matches!(catalog.org_role, OrgRole::Owner | OrgRole::Admin)
        || (catalog.org_role == OrgRole::ProjectManager && catalog.can_create_projects)
        || catalog.projects.iter().any(|project| project.can_manage)
}

/// True when the signed-in user is authorized to decide `req` in `catalog`.
pub(crate) fn can_decide_request(catalog: &OrgCatalogResponse, req: &OrgProjectRequest) -> bool {
    if req.status != ProjectRequestStatus::Pending {
        return false;
    }
    if let Some(flag) = req.can_decide {
        return flag;
    }
    if matches!(catalog.org_role, OrgRole::Owner | OrgRole::Admin) {
        return true;
    }
    match req.kind {
        ProjectRequestKind::CreateProject => {
            catalog.org_role == OrgRole::ProjectManager && catalog.can_create_projects
        }
        ProjectRequestKind::AttachRepo | ProjectRequestKind::AccessProject => req
            .target_project_id
            .as_deref()
            .is_some_and(|pid| catalog.projects.iter().any(|p| p.id == pid && p.can_manage)),
        ProjectRequestKind::Unknown => false,
    }
}

pub(crate) fn org_project_request_org_prefix(canonical_org: &str) -> String {
    format!("{ORG_PROJECT_REQUEST}{canonical_org}:")
}

pub(crate) fn org_project_request_call_key(canonical_org: &str, request_id: &str) -> String {
    format!("{ORG_PROJECT_REQUEST}{canonical_org}:{request_id}")
}

/// Splits `org-project-request:<canonical_org>:<request_id>` using the last `:` so multi-server
/// canonical org IDs (`<server_id>:<org_id>`) are preserved intact.
pub(crate) fn parse_org_project_request_key(key: &str) -> Option<(&str, &str)> {
    let rest = key.strip_prefix(ORG_PROJECT_REQUEST)?;
    let (org_id, request_id) = rest.rsplit_once(':')?;
    if org_id.is_empty() || request_id.is_empty() {
        return None;
    }
    Some((org_id, request_id))
}

pub(crate) fn settle_org_project_request_ask(
    core: &Core,
    canonical_org: &str,
    request_id: &str,
    result: CallResult,
) -> bool {
    let key = org_project_request_call_key(canonical_org, request_id);
    person_calls::settle_org_project_request(core, &key, result)
}

/// Settles any open org project request asks belonging to orgs the user is no longer signed into.
pub(crate) fn settle_removed_org_project_request_asks(core: &Core, active_orgs: &HashSet<String>) {
    for (_, key) in person_calls::open_keyed_all(core, ORG_PROJECT_REQUEST) {
        if let Some((org_id, _)) = parse_org_project_request_key(&key) {
            if !active_orgs.contains(org_id) {
                person_calls::settle_org_project_request(core, &key, CallResult::Withdrawn);
            }
        }
    }
}

/// Fetches pending org project requests for an approver and reconciles them into Core's Asks feed.
/// Issues zero HTTP requests when the signed-in user is not an approver for `canonical_org`.
pub(crate) async fn sync_org_project_request_asks(
    core: &Core,
    canonical_org: &str,
    catalog: &OrgCatalogResponse,
) {
    if !is_org_approver(catalog) {
        let prefix = org_project_request_org_prefix(canonical_org);
        for (_, key) in person_calls::open_keyed_all(core, &prefix) {
            person_calls::settle_org_project_request(core, &key, CallResult::Withdrawn);
        }
        return;
    }

    let response = match list_org_requests(
        core,
        OrgCatalogListOrgRequestsParams {
            org_id: canonical_org.to_owned(),
            status: Some(ProjectRequestStatus::Pending),
            kind: None,
            mine: None,
        },
    )
    .await
    {
        Ok(response) => response,
        Err(error) => {
            let text = error.to_string();
            if !text.contains("404") && !text.contains("403") {
                eprintln!(
                    "sikemux core: could not refresh pending org project requests for {canonical_org}: {text}"
                );
            }
            return;
        }
    };

    let requests = response.requests;
    // An approver's own catalog leaves out the projects they are not on.
    let unnamed = requests.iter().any(|request| {
        (request.target_project_id.as_deref())
            .is_some_and(|id| !catalog.projects.iter().any(|project| project.id == id))
    });
    let known = match unnamed {
        true => {
            let org_id = canonical_org.to_owned();
            super::directory(core, OrgCatalogListParams { org_id })
                .await
                .map(|directory| directory.projects)
                .unwrap_or_default()
        }
        false => Vec::new(),
    };
    reconcile_org_project_request_asks(core, canonical_org, catalog, &known, &requests);
}

/// Pure reconciliation of pending org project requests into Core's `person_calls` Asks feed:
/// raises asks for every decidable pending request and immediately withdraws stale/decided ones.
pub(crate) fn reconcile_org_project_request_asks(
    core: &Core,
    canonical_org: &str,
    catalog: &OrgCatalogResponse,
    known: &[OrgDirectoryProject],
    requests: &[OrgProjectRequest],
) {
    let prefix = org_project_request_org_prefix(canonical_org);
    if !is_org_approver(catalog) {
        for (_, key) in person_calls::open_keyed_all(core, &prefix) {
            person_calls::settle_org_project_request(core, &key, CallResult::Withdrawn);
        }
        return;
    }

    let shown = (core.servers().shown_orgs().into_iter())
        .find(|org| super::sync::org_ids_match(&org.id, canonical_org));
    let org_id = (shown.as_ref()).map_or_else(|| canonical_org.to_owned(), |org| org.id.clone());
    let org_name = shown.map(|org| org.name);
    let can_add_repo_rules = matches!(catalog.org_role, OrgRole::Owner | OrgRole::Admin);
    let local_projects = core.workspaces().projects();

    let mut active_keys: HashSet<String> = HashSet::new();
    for req in requests {
        if !can_decide_request(catalog, req) {
            continue;
        }
        let key = org_project_request_call_key(canonical_org, &req.id);
        active_keys.insert(key.clone());

        let from_person =
            crate::server::peer::member_teammate(core, canonical_org, &req.requested_by_member_id);
        let requester = from_person.as_ref().map(|person| person.name.clone());
        let target_project_name = req.target_project_id.as_deref().and_then(|pid| {
            let on_it = catalog.projects.iter().map(|on| (&on.id, &on.name));
            let known = known.iter().map(|known| (&known.id, &known.name));
            (on_it.chain(known))
                .find(|(id, _)| *id == pid)
                .map(|(_, name)| name.clone())
        });
        let local_project_path = resolve_local_project_path(
            &local_projects,
            canonical_org,
            req.target_project_id.as_deref(),
        );
        let (title, headline, question) = format_request_ask_copy(
            req,
            org_name.as_deref(),
            requester.as_deref(),
            target_project_name.as_deref(),
        );
        let from_person = from_person.unwrap_or_else(|| Teammate {
            member: req.requested_by_member_id.clone(),
            name: "A teammate".to_owned(),
            picture: None,
            you: false,
        });
        let context = req
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let metadata = OrgProjectRequestCall {
            org_id: org_id.clone(),
            org_name: org_name.clone(),
            request_id: req.id.clone(),
            kind: req.kind,
            proposed_name: req.proposed_name.clone(),
            proposed_slug: req.proposed_slug.clone(),
            proposed_description: req.proposed_description.clone(),
            proposed_default_access: req.proposed_default_access,
            proposed_discoverable: req.proposed_discoverable,
            target_project_id: req.target_project_id.clone(),
            target_project_name,
            proposed_repos: req.proposed_repos.clone(),
            requested_role: req.requested_role,
            requester,
            requested_by_user_id: req.requested_by_user_id.clone(),
            requested_by_member_id: req.requested_by_member_id.clone(),
            reason: req.reason.clone(),
            can_add_repo_rules,
            created_at: Some(req.created_at.clone()),
        };

        person_calls::raise_org_project_request(
            core,
            OrgProjectRequestAsk {
                project: local_project_path,
                key,
                title,
                headline,
                question,
                context,
                asker_name: from_person.name.clone(),
                from_person: Some(from_person),
                metadata,
            },
        );
    }

    for (_, key) in person_calls::open_keyed_all(core, &prefix) {
        if !active_keys.contains(&key) {
            person_calls::settle_org_project_request(core, &key, CallResult::Withdrawn);
        }
    }
}

fn resolve_local_project_path(
    projects: &[sikemux_view::workspace::ProjectInfo],
    canonical_org: &str,
    target_project_id: Option<&str>,
) -> String {
    if let Some(target_id) = target_project_id {
        if let Some(found) = projects.iter().find(|project| {
            project.org_project.as_ref().is_some_and(|link| {
                link.org_id == canonical_org && link.org_project_id == target_id
            })
        }) {
            return found.path.to_string_lossy().into_owned();
        }
    }
    projects
        .iter()
        .find(|project| {
            project
                .org_project
                .as_ref()
                .is_some_and(|link| link.org_id == canonical_org && link.is_active())
        })
        .map(|project| project.path.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn role_label(role: ProjectRole) -> &'static str {
    match role {
        ProjectRole::Lead => "Lead",
        ProjectRole::Contributor => "Contributor",
        ProjectRole::Viewer => "Viewer",
    }
}

fn format_request_ask_copy(
    req: &OrgProjectRequest,
    org_name: Option<&str>,
    requester: Option<&str>,
    target_project_name: Option<&str>,
) -> (String, String, String) {
    let who = requester.unwrap_or("A teammate");
    let in_org = org_name
        .map(|name| format!(" in {name}"))
        .unwrap_or_default();
    let repos = match req.proposed_repos.as_slice() {
        [only] => only.alias.clone(),
        many => format!("{} repositories", many.len()),
    };
    let target = target_project_name.unwrap_or("a project");

    match req.kind {
        ProjectRequestKind::CreateProject => {
            let name = (req.proposed_name.as_deref())
                .or(req.proposed_slug.as_deref())
                .unwrap_or("a project");
            let with = match req.proposed_repos.len() {
                0 => String::new(),
                _ => format!(", with {repos}"),
            };
            (
                format!("Create {name}"),
                format!("Create {name}?"),
                format!("{who} asked to create {name}{in_org}{with}."),
            )
        }
        ProjectRequestKind::AttachRepo => (
            format!("Add {repos} to {target}"),
            format!("Add {repos} to {target}?"),
            format!("{who} asked to add {repos} to {target}{in_org}."),
        ),
        ProjectRequestKind::AccessProject => {
            let role = (req.requested_role)
                .map(|role| format!(" as {}", role_label(role)))
                .unwrap_or_default();
            (
                format!("Access to {target}{role}"),
                format!("Let {who} into {target}{role}?"),
                format!("{who} asked for access to {target}{in_org}{role}."),
            )
        }
        ProjectRequestKind::Unknown => (
            "Project request".to_owned(),
            "Project request".to_owned(),
            format!("{who} sent a project request{in_org}."),
        ),
    }
}

/// Handles 1-click Approve / Reject answers delivered from `person_calls` for an org project
/// request ask. Returns `Err` on failure so `person_calls::delivery` reopens the ask cleanly.
pub(crate) async fn org_project_request_call_answered(
    core: &Arc<Core>,
    call: &PersonCall,
    key: &str,
    typed: Option<String>,
) -> CoreResult<()> {
    let (org_id, request_id) = if let Some(meta) = call.org_project_request.as_ref() {
        (meta.org_id.clone(), meta.request_id.clone())
    } else if let Some((org, req)) = parse_org_project_request_key(key) {
        (org.to_owned(), req.to_owned())
    } else {
        return Err("missing org project request metadata on ask".into());
    };

    let option = call
        .answer
        .as_ref()
        .and_then(|answer| answer.option.as_deref());

    match option {
        Some("approve") => approve_request(
            core,
            OrgCatalogApproveRequestParams {
                org_id,
                request_id,
                decision_note: typed,
                ..OrgCatalogApproveRequestParams::default()
            },
        )
        .await
        .map(drop),
        Some("reject") => reject_request(
            core,
            OrgCatalogRejectRequestParams {
                org_id,
                request_id,
                decision_note: typed,
            },
        )
        .await
        .map(drop),
        _ => Err("Pick Approve or Reject to decide this org project request.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::ServerCore;
    use sikemux_calls::org_catalog::{
        BitbucketLocalMode, GitPermission, GitProvider, OrgCatalogProject, OrgProjectStatus,
        ProjectAccessSource, ProjectCreationPolicy, ProjectDefaultAccess, ProjectExecutionPolicy,
        ProjectRequestResolutionKind, ProposedProjectRepo,
    };
    use sikemux_repo::server::repo_state::RepoParts;
    use sikemux_view::calls::CallState;

    fn sample_catalog(
        org_role: OrgRole,
        can_create_projects: bool,
        can_manage_project: bool,
    ) -> OrgCatalogResponse {
        OrgCatalogResponse {
            org_id: "org_acme".into(),
            org_role,
            project_creation: ProjectCreationPolicy::ManagersAndAdmins,
            can_create_projects,
            revocation_epoch: 1,
            bitbucket_local_mode: BitbucketLocalMode::Proxy,
            projects: vec![OrgCatalogProject {
                id: "proj_1".into(),
                org_id: "org_acme".into(),
                slug: "payments".into(),
                name: "Payments".into(),
                description: String::new(),
                default_access: ProjectDefaultAccess::AssignedOnly,
                default_project_role: ProjectRole::Contributor,
                execution_policy: ProjectExecutionPolicy::Any,
                production_approval_quorum: 1,
                discoverable: true,
                status: OrgProjectStatus::Active,
                created_by: "member_lead".into(),
                created_at: "2026-12-26T00:00:00Z".into(),
                updated_at: "2026-12-26T00:00:00Z".into(),
                archived_at: None,
                repos: Vec::new(),
                effective_role: if can_manage_project {
                    ProjectRole::Lead
                } else {
                    ProjectRole::Contributor
                },
                can_write: true,
                can_manage: can_manage_project,
                can_approve_production: can_manage_project,
                git_permission: GitPermission::Write,
                access_source: ProjectAccessSource::Direct,
                via_break_glass: false,
                vault_epoch: 1,
            }],
            org_vcs_boundaries: Vec::new(),
        }
    }

    fn sample_request(
        id: &str,
        kind: ProjectRequestKind,
        target_project_id: Option<&str>,
        can_decide: Option<bool>,
    ) -> OrgProjectRequest {
        OrgProjectRequest {
            id: id.into(),
            org_id: "org_acme".into(),
            kind,
            status: ProjectRequestStatus::Pending,
            requested_by_user_id: "user_req".into(),
            requested_by_member_id: "member_req".into(),
            target_project_id: target_project_id.map(str::to_owned),
            proposed_slug: Some("billing-api".into()),
            proposed_name: Some("Billing API".into()),
            proposed_description: Some("Core billing service".into()),
            proposed_default_access: Some(ProjectDefaultAccess::AssignedOnly),
            proposed_discoverable: true,
            proposed_repos: vec![ProposedProjectRepo {
                alias: "billing-api".into(),
                provider: GitProvider::Github,
                remote_url: "https://github.com/acme/billing-api.git".into(),
                default_branch: Some("main".into()),
                is_primary: Some(true),
                project_hash: None,
            }],
            requested_role: None,
            reason: Some("New microservice".into()),
            hidden_converted: None,
            decided_by_user_id: None,
            decision_note: None,
            created_project_id: None,
            created_at: "2026-12-27T00:00:00Z".into(),
            decided_at: None,
            can_decide,
            requester: None,
        }
    }

    #[test]
    fn approver_gate_skips_plain_members_and_allows_admins_pms_and_project_leads() {
        assert!(!is_org_approver(&sample_catalog(
            OrgRole::Member,
            false,
            false
        )));
        assert!(!is_org_approver(&sample_catalog(
            OrgRole::ProjectManager,
            false,
            false
        )));
        assert!(is_org_approver(&sample_catalog(
            OrgRole::ProjectManager,
            true,
            false
        )));
        assert!(is_org_approver(&sample_catalog(
            OrgRole::Member,
            false,
            true
        )));
        assert!(is_org_approver(&sample_catalog(
            OrgRole::Admin,
            false,
            false
        )));
        assert!(is_org_approver(&sample_catalog(
            OrgRole::Owner,
            false,
            false
        )));
    }

    #[test]
    fn key_parser_preserves_multi_server_canonical_org_ids() {
        let key = org_project_request_call_key("srv_ee:org_acme", "req_123");
        assert_eq!(
            parse_org_project_request_key(&key),
            Some(("srv_ee:org_acme", "req_123"))
        );
        let plain = org_project_request_call_key("org_acme", "req_456");
        assert_eq!(
            parse_org_project_request_key(&plain),
            Some(("org_acme", "req_456"))
        );
    }

    #[test]
    fn approve_body_serializes_all_reroute_and_repo_overrides() {
        let params = OrgCatalogApproveRequestParams {
            org_id: "org_acme".into(),
            request_id: "req_1".into(),
            resolution_kind: Some(ProjectRequestResolutionKind::AttachRepo),
            target_project_id: Some("proj_1".into()),
            name: Some("Billing".into()),
            slug: Some("billing".into()),
            description: Some("Updated".into()),
            default_access: Some(ProjectDefaultAccess::AllMembers),
            discoverable: Some(true),
            add_remotes: Vec::new(),
            repos: Some(vec![ProposedProjectRepo {
                alias: "billing-api".into(),
                provider: GitProvider::Github,
                remote_url: "https://github.com/acme/billing-api.git".into(),
                default_branch: Some("main".into()),
                is_primary: Some(true),
                project_hash: None,
            }]),
            role_override: Some(ProjectRole::Contributor),
            add_repo_rules: Some(true),
            decision_note: Some("Consolidate under Payments".into()),
        };

        let body = build_approve_request_body(&params);
        assert_eq!(body.get("resolutionKind"), Some(&json!("attach_repo")));
        assert_eq!(body.get("targetProjectId"), Some(&json!("proj_1")));
        assert_eq!(body.get("name"), Some(&json!("Billing")));
        assert_eq!(body.get("slug"), Some(&json!("billing")));
        assert_eq!(body.get("description"), Some(&json!("Updated")));
        assert_eq!(body.get("defaultAccess"), Some(&json!("all_members")));
        assert_eq!(body.get("discoverable"), Some(&json!(true)));
        assert_eq!(
            body.get("repos")
                .and_then(|v| v.as_array())
                .and_then(|arr| arr.first())
                .and_then(|item| item.get("alias")),
            Some(&json!("billing-api"))
        );
        assert_eq!(body.get("roleOverride"), Some(&json!("contributor")));
        assert_eq!(body.get("addRepoRules"), Some(&json!(true)));
        assert_eq!(
            body.get("decisionNote"),
            Some(&json!("Consolidate under Payments"))
        );
    }

    #[test]
    fn reconcile_raises_decidable_requests_and_withdraws_settled_ones() {
        let core = Core::new(Default::default(), None).unwrap();
        let pm_catalog = sample_catalog(OrgRole::ProjectManager, true, false);
        let req_create =
            sample_request("req_1", ProjectRequestKind::CreateProject, None, Some(true));
        let req_forbidden = sample_request(
            "req_2",
            ProjectRequestKind::AttachRepo,
            Some("proj_other"),
            Some(false),
        );

        reconcile_org_project_request_asks(
            &core,
            "org_acme",
            &pm_catalog,
            &[],
            &[req_create, req_forbidden],
        );

        let open = core
            .person_calls()
            .shown()
            .into_iter()
            .filter(|c| c.state == CallState::Open && c.is_org_project_request())
            .collect::<Vec<_>>();
        assert_eq!(open.len(), 1);
        let first = open.first().unwrap();
        let meta = first.org_project_request.as_ref().unwrap();
        assert_eq!(meta.org_id, "org_acme");
        assert_eq!(meta.request_id, "req_1");
        assert_eq!(meta.kind, ProjectRequestKind::CreateProject);
        assert_eq!(meta.proposed_name.as_deref(), Some("Billing API"));
        assert_eq!(meta.proposed_repos.len(), 1);
        assert!(!meta.can_add_repo_rules);
        assert!(!first.can_forward());

        // Reconciling with an empty queue withdraws the ask immediately.
        reconcile_org_project_request_asks(&core, "org_acme", &pm_catalog, &[], &[]);
        let still_open = core
            .person_calls()
            .shown()
            .into_iter()
            .filter(|c| c.state == CallState::Open && c.is_org_project_request())
            .count();
        assert_eq!(still_open, 0);
    }
}
