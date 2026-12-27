//! Folded `org` MCP tool (Org Space `@Chief`) and lazy `org_project_access` slice (org-linked
//! Project `@Chief`) for org governance: Groups, Grants, Requests, People, Audit Log,
//! Fleet/Sheds/Leases/Devices, Policies/Repo Rules/Git Connections/Federations, and safe
//! `plan` / `apply` mutations with TOCTOU `stateRevision`, taint guards, `ExactCallAuthGate`,
//! and dual-actor `SikemuxHost` audit headers.

mod http;
mod plan;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use sikemux_base::cli::protocol::HarnessRequest;
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_remote::server::account::api::AgentAuditHeaders;
use sikemux_view::org_catalog::OrgProjectLink;
use sikemux_view::workspace::{ProjectInfo, SpaceInfo};

use crate::server::approvals;
use crate::server::parts::Parts;
use crate::server::plugins;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

use http::{mask_email, OrgHttp};
use plan::{
    evaluate_plan, execute_ops, fetch_snapshot, is_org_admin_role, scope_for_ops, PlanTier,
    PlannedOp, RawOrgOp, SnapshotScope,
};

const PLAN_TTL_MS: u64 = 10 * 60 * 1000;
const MAX_STORED_PLANS: usize = 64;

#[derive(Default)]
pub(crate) struct OrgOps {
    plans: Mutex<HashMap<String, StoredOrgPlan>>,
}

impl super::part::Part for OrgOps {}

#[derive(Clone)]
struct StoredOrgPlan {
    plan_id: String,
    caller_agent_id: String,
    org_id: String,
    scoped_project_id: Option<String>,
    summary: String,
    tier: PlanTier,
    state_revision: String,
    seat_delta: i64,
    ops: Vec<PlannedOp>,
    diff: Vec<String>,
    warnings: Vec<String>,
    scope: SnapshotScope,
    created_at_ms: u64,
}

impl OrgOps {
    fn store_plan(&self, plan: StoredOrgPlan) {
        let now = epoch_ms();
        let mut guard = self.plans.locked();
        guard.retain(|_, p| now.saturating_sub(p.created_at_ms) < PLAN_TTL_MS);
        while guard.len() >= MAX_STORED_PLANS {
            let Some(oldest) = guard
                .iter()
                .min_by_key(|(_, p)| p.created_at_ms)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            guard.remove(&oldest);
        }
        guard.insert(plan.plan_id.clone(), plan);
    }

    fn peek_plan(&self, plan_id: &str) -> Option<StoredOrgPlan> {
        let now = epoch_ms();
        let mut guard = self.plans.locked();
        guard.retain(|_, p| now.saturating_sub(p.created_at_ms) < PLAN_TTL_MS);
        guard.get(plan_id).cloned()
    }

    fn take_plan(&self, plan_id: &str) -> Option<StoredOrgPlan> {
        let now = epoch_ms();
        let mut guard = self.plans.locked();
        guard.retain(|_, p| now.saturating_sub(p.created_at_ms) < PLAN_TTL_MS);
        guard.remove(plan_id)
    }
}

struct OrgSpaceChiefCtx {
    agent_id: String,
    space: SpaceInfo,
    org_id: String,
}

struct OrgProjectChiefCtx {
    agent_id: String,
    project: ProjectInfo,
    org_id: String,
    org_project_id: String,
}

fn project_of_chief(core: &Core, agent_id: &str) -> Option<ProjectInfo> {
    core.workspaces()
        .projects()
        .into_iter()
        .find(|project| project.chief.as_deref() == Some(agent_id))
}

fn org_space_chief_for(core: &Core, agent_id: &str) -> Option<OrgSpaceChiefCtx> {
    let space = core.workspaces().space_of_chief(agent_id)?;
    let org_id = space
        .org_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())?
        .to_owned();
    Some(OrgSpaceChiefCtx {
        agent_id: agent_id.to_owned(),
        space,
        org_id,
    })
}

fn org_project_chief_for(core: &Core, agent_id: &str) -> Option<OrgProjectChiefCtx> {
    if org_space_chief_for(core, agent_id).is_some() {
        return None;
    }
    let project = project_of_chief(core, agent_id)?;
    if project.space_home {
        return None;
    }
    let link = project
        .org_project
        .clone()
        .filter(OrgProjectLink::is_active)?;
    Some(OrgProjectChiefCtx {
        agent_id: agent_id.to_owned(),
        project,
        org_id: link.org_id,
        org_project_id: link.org_project_id,
    })
}

/// Plumbing check called by `sikemux-host` (`org.offered`) to decide whether `org` (Org Space
/// `@Chief`) or lazy `org_project_access` (org-linked Project `@Chief`) is offered.
pub(crate) fn tool_offered(core: &Core, request: &HarnessRequest) -> Result<Value, String> {
    let Some(agent_id) = request
        .agent_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    else {
        return Ok(json!({ "orgSpaceChief": false, "orgProjectChief": false }));
    };
    let org_space_chief = org_space_chief_for(core, agent_id).is_some();
    let org_project_chief = !org_space_chief && org_project_chief_for(core, agent_id).is_some();
    Ok(json!({
        "orgSpaceChief": org_space_chief,
        "orgProjectChief": org_project_chief,
    }))
}

fn require_agent_id(request: &HarnessRequest) -> Result<String, String> {
    request
        .agent_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "this tool needs the calling agent's id".to_owned())
}

fn require_org_space_chief(
    core: &Core,
    request: &HarnessRequest,
) -> Result<OrgSpaceChiefCtx, String> {
    let agent_id = require_agent_id(request)?;
    org_space_chief_for(core, &agent_id).ok_or_else(|| {
        "The `org` tool is only available to an Org Space @Chief; personal spaces, project @Chiefs, and workers cannot call it.".to_owned()
    })
}

fn require_org_project_chief(
    core: &Core,
    request: &HarnessRequest,
) -> Result<OrgProjectChiefCtx, String> {
    let agent_id = require_agent_id(request)?;
    org_project_chief_for(core, &agent_id).ok_or_else(|| {
        "`org_project_access` is only available to an org-linked Project @Chief.".to_owned()
    })
}

fn check_taint_clean(
    taint: &crate::server::space::taint::TaintState,
    action: &str,
) -> Result<(), String> {
    if taint.read_untrusted {
        return Err(format!(
            "Blocked by untrusted-taint guard: this session read untrusted content and cannot run `{action}`."
        ));
    }
    Ok(())
}

fn require_clean_taint(core: &Core, agent_id: &str, action: &str) -> Result<(), String> {
    let taint = core.space().taint().state(agent_id);
    check_taint_clean(&taint, action)
}

fn audit_headers(
    core: &Core,
    agent_id: &str,
    role: &str,
    plan_id: Option<&str>,
) -> AgentAuditHeaders {
    let name = core.names().name_or_id(agent_id);
    AgentAuditHeaders {
        agent_id: agent_id.to_owned(),
        agent_name: Some(name),
        agent_role: Some(role.to_owned()),
        plan_id: plan_id.map(str::to_owned),
    }
}

fn trigger_catalog_refresh(core: &Core) {
    crate::server::org_catalog::sync::wake(core);
}

pub(crate) async fn tool_roster(core: &Core, request: &HarnessRequest) -> Result<Value, String> {
    let ctx = require_org_space_chief(core, request)?;
    let http = OrgHttp::new(
        core,
        &ctx.org_id,
        audit_headers(core, &ctx.agent_id, "org_space_chief", None),
    )?;
    let orgs_path = http.v1_orgs_path();
    let catalog_path = http.ee_org_path("/catalog");
    let teams_path = http.v1_org_path("/teams");
    let members_path = http.v1_org_path("/members");
    let proj_req_path = http.ee_org_path("/project-requests?status=pending");
    let repo_req_path = http.v1_org_path("/repo-requests");

    let (orgs_res, catalog_res, teams_res, members_res, proj_req_res, repo_req_res) = tokio::join!(
        http.get(&orgs_path),
        http.get(&catalog_path),
        http.get(&teams_path),
        http.get(&members_path),
        http.get(&proj_req_path),
        http.get(&repo_req_path),
    );
    let orgs_json = orgs_res?;
    let catalog_json = catalog_res?;
    let teams_json = teams_res?;
    let members_json = members_res?;
    let proj_reqs = proj_req_res.unwrap_or_else(|_| json!({ "requests": [] }));
    let repo_reqs = repo_req_res.unwrap_or_else(|_| json!({ "requests": [] }));

    let org_entry = orgs_json
        .get("orgs")
        .and_then(Value::as_array)
        .and_then(|orgs| {
            orgs.iter()
                .find(|o| o.get("id").and_then(Value::as_str) == Some(http.raw_org()))
        })
        .cloned()
        .unwrap_or_else(|| json!({ "id": http.raw_org(), "name": ctx.space.name }));

    let org_role = org_entry
        .get("role")
        .and_then(Value::as_str)
        .or_else(|| catalog_json.get("orgRole").and_then(Value::as_str))
        .unwrap_or("member");
    let is_admin = is_org_admin_role(org_role);
    let projects = catalog_json
        .get("projects")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let managed_projects = projects
        .iter()
        .filter(|p| p.get("canManage").and_then(Value::as_bool) == Some(true))
        .count();
    let groups_count = teams_json
        .get("teams")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    let members_count = members_json
        .get("members")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    let pending_project_requests = proj_reqs
        .get("requests")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    let pending_repo_requests = repo_reqs
        .get("requests")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|r| r.get("status").and_then(Value::as_str) == Some("pending"))
                .count()
        })
        .unwrap_or(0);

    let compact_projects: Vec<Value> = projects
        .iter()
        .map(|p| {
            json!({
                "id": p.get("id"),
                "slug": p.get("slug"),
                "name": p.get("name"),
                "status": p.get("status"),
                "effectiveRole": p.get("effectiveRole"),
                "canManage": p.get("canManage"),
                "canApproveProduction": p.get("canApproveProduction"),
            })
        })
        .collect();

    Ok(json!({
        "orgId": http.canonical_org(),
        "name": org_entry.get("name").and_then(Value::as_str).unwrap_or(&ctx.space.name),
        "role": org_role,
        "seats": org_entry.get("seats").cloned().unwrap_or(Value::Null),
        "counts": {
            "projects": compact_projects.len(),
            "groups": groups_count,
            "members": members_count,
            "pendingProjectRequests": pending_project_requests,
            "pendingRepoRequests": pending_repo_requests,
        },
        "capabilities": {
            "isOrgAdmin": is_admin,
            "canManageGroups": is_admin,
            "canInvite": is_admin,
            "canCreateProjects": catalog_json.get("canCreateProjects").and_then(Value::as_bool).unwrap_or(false),
            "managedProjectCount": managed_projects,
        },
        "projects": compact_projects,
    }))
}

pub(crate) async fn tool_groups(core: &Core, request: &HarnessRequest) -> Result<Value, String> {
    let ctx = require_org_space_chief(core, request)?;
    let http = OrgHttp::new(
        core,
        &ctx.org_id,
        audit_headers(core, &ctx.agent_id, "org_space_chief", None),
    )?;
    if let Some(group_id) = request
        .params
        .get("groupId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let seg = OrgHttp::segment("groupId", group_id)?;
        let path = http.v1_org_path(&format!("/teams/{seg}"));
        let group = http.get(&path).await?;
        return Ok(json!({
            "orgId": http.canonical_org(),
            "group": group,
        }));
    }
    let path = http.v1_org_path("/teams");
    let resp = http.get(&path).await?;
    Ok(json!({
        "orgId": http.canonical_org(),
        "groups": resp.get("teams").cloned().unwrap_or_else(|| json!([])),
    }))
}

pub(crate) async fn tool_members(core: &Core, request: &HarnessRequest) -> Result<Value, String> {
    let ctx = require_org_space_chief(core, request)?;
    let http = OrgHttp::new(
        core,
        &ctx.org_id,
        audit_headers(core, &ctx.agent_id, "org_space_chief", None),
    )?;
    let include_invites = request
        .params
        .get("includeInvites")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let members_path = http.v1_org_path("/members");
    let members_json = http.get(&members_path).await?;
    let members: Vec<Value> = members_json
        .get("members")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(sanitize_member_value)
        .collect();
    let mut out = serde_json::Map::new();
    out.insert("orgId".to_owned(), json!(http.canonical_org()));
    out.insert("members".to_owned(), Value::Array(members));
    if include_invites {
        let invites_path = http.v1_org_path("/invites");
        match http.get(&invites_path).await {
            Ok(inv_json) => {
                let sanitized: Vec<Value> = inv_json
                    .get("invites")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(sanitize_invite_value)
                    .collect();
                out.insert("invites".to_owned(), Value::Array(sanitized));
            }
            Err(err) => {
                out.insert("invitesError".to_owned(), json!(err));
            }
        }
    }
    Ok(Value::Object(out))
}

fn sanitize_member_value(member: &Value) -> Value {
    let mut obj = member.as_object().cloned().unwrap_or_default();
    if let Some(email) = obj
        .remove("email")
        .and_then(|v| v.as_str().map(str::to_owned))
        .filter(|s| !s.trim().is_empty())
    {
        obj.insert("emailMasked".into(), json!(mask_email(&email)));
    }
    Value::Object(obj)
}

fn sanitize_invite_value(invite: &Value) -> Value {
    let mut obj = invite.as_object().cloned().unwrap_or_default();
    if let Some(email) = obj
        .remove("email")
        .and_then(|v| v.as_str().map(str::to_owned))
        .filter(|s| !s.trim().is_empty())
    {
        obj.insert("emailMasked".into(), json!(mask_email(&email)));
        obj.insert("hasEmail".into(), json!(true));
    } else {
        obj.insert("hasEmail".into(), json!(false));
    }
    Value::Object(obj)
}

pub(crate) async fn tool_grants(core: &Core, request: &HarnessRequest) -> Result<Value, String> {
    let ctx = require_org_space_chief(core, request)?;
    let http = OrgHttp::new(
        core,
        &ctx.org_id,
        audit_headers(core, &ctx.agent_id, "org_space_chief", None),
    )?;
    let project_id = request
        .params
        .get("projectId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let group_id = request
        .params
        .get("groupId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let member_id = request
        .params
        .get("memberId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(pid) = project_id {
        let seg = OrgHttp::segment("projectId", pid)?;
        let path = http.ee_org_path(&format!("/projects/{seg}/grants"));
        return http.get(&path).await;
    }
    if let Some(gid) = group_id {
        let seg = OrgHttp::segment("groupId", gid)?;
        let path = http.ee_org_path(&format!("/teams/{seg}/grants"));
        return http.get(&path).await;
    }
    if let Some(mid) = member_id {
        let seg = OrgHttp::segment("memberId", mid)?;
        let path = http.ee_org_path(&format!("/members/{seg}/grants"));
        return http.get(&path).await;
    }
    Err("Specify one of `projectId`, `groupId`, or `memberId` to inspect grants.".to_owned())
}

pub(crate) async fn tool_requests(core: &Core, request: &HarnessRequest) -> Result<Value, String> {
    let ctx = require_org_space_chief(core, request)?;
    let http = OrgHttp::new(
        core,
        &ctx.org_id,
        audit_headers(core, &ctx.agent_id, "org_space_chief", None),
    )?;
    let status = request
        .params
        .get("status")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "all");
    let kind = request
        .params
        .get("kind")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "all");
    let mine = request.params.get("mine").and_then(Value::as_bool);

    let want_project = !matches!(kind, Some("repo"));
    let want_repo = matches!(kind, None | Some("repo"));

    let mut project_requests = Value::Array(Vec::new());
    if want_project {
        let mut query = Vec::new();
        if let Some(st) =
            status.filter(|s| matches!(*s, "pending" | "approved" | "rejected" | "cancelled"))
        {
            query.push(format!("status={st}"));
        }
        if let Some(k) =
            kind.filter(|k| matches!(*k, "create_project" | "attach_repo" | "access_project"))
        {
            query.push(format!("kind={k}"));
        }
        if mine == Some(true) {
            query.push("mine=true".to_owned());
        }
        let suffix = if query.is_empty() {
            "/project-requests".to_owned()
        } else {
            format!("/project-requests?{}", query.join("&"))
        };
        let path = http.ee_org_path(&suffix);
        let resp = http.get(&path).await?;
        project_requests = resp
            .get("requests")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
    }

    let mut repo_requests = Value::Array(Vec::new());
    if want_repo {
        let path = http.v1_org_path("/repo-requests");
        let resp = http.get(&path).await?;
        let filtered: Vec<Value> = resp
            .get("requests")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|r| match status {
                Some(st) => r.get("status").and_then(Value::as_str) == Some(st),
                None => true,
            })
            .cloned()
            .collect();
        repo_requests = Value::Array(filtered);
    }

    Ok(json!({
        "orgId": http.canonical_org(),
        "projectRequests": project_requests,
        "repoRequests": repo_requests,
    }))
}

fn validate_audit_cursor(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err("`cursor` must be 1..=128 characters.".to_owned());
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'-' | b'_' | b'.'))
    {
        return Err("`cursor` contains unsupported characters.".to_owned());
    }
    Ok(trimmed.to_owned())
}

fn sanitize_json_emails(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                if k.eq_ignore_ascii_case("email") {
                    if let Some(email) = v.as_str().filter(|s| !s.trim().is_empty()) {
                        out.insert("emailMasked".to_owned(), json!(mask_email(email)));
                        continue;
                    }
                }
                out.insert(k.clone(), sanitize_json_emails(v));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(sanitize_json_emails).collect()),
        other => other.clone(),
    }
}

pub(crate) async fn tool_audit(core: &Core, request: &HarnessRequest) -> Result<Value, String> {
    let ctx = require_org_space_chief(core, request)?;
    let http = OrgHttp::new(
        core,
        &ctx.org_id,
        audit_headers(core, &ctx.agent_id, "org_space_chief", None),
    )?;
    let cursor = request
        .params
        .get("cursor")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(validate_audit_cursor)
        .transpose()?;
    let limit = match request.params.get("limit").and_then(Value::as_u64) {
        Some(n) if (1..=50).contains(&n) => Some(n as usize),
        Some(_) => return Err("`limit` must be an integer between 1 and 50.".to_owned()),
        None => None,
    };

    let suffix = match cursor.as_deref() {
        Some(c) => {
            let encoded: String = url::form_urlencoded::byte_serialize(c.as_bytes()).collect();
            format!("/audit?cursor={encoded}")
        }
        None => "/audit".to_owned(),
    };
    let path = http.v1_org_path(&suffix);
    let resp = http.get(&path).await?;
    let raw_entries = resp
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let server_page_count = raw_entries.len();
    let server_next = resp.get("next").cloned().unwrap_or(Value::Null);
    let truncated = limit.is_some_and(|cap| cap < server_page_count);
    let entries: Vec<Value> = match limit {
        Some(cap) => raw_entries
            .into_iter()
            .take(cap)
            .map(|e| sanitize_json_emails(&e))
            .collect(),
        None => raw_entries
            .into_iter()
            .map(|e| sanitize_json_emails(&e))
            .collect(),
    };
    let returned = entries.len();
    let next = if truncated {
        Value::Null
    } else {
        server_next.clone()
    };
    let has_more = truncated || server_next.is_string();

    Ok(json!({
        "orgId": http.canonical_org(),
        "entries": entries,
        "next": next,
        "hasMore": has_more,
        "returned": returned,
        "serverPageCount": server_page_count,
    }))
}

fn lease_matches_project(lease: &Value, project_id: &str) -> bool {
    let identity = lease
        .get("projectIdentity")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if identity == project_id {
        return true;
    }
    identity
        .rsplit(':')
        .next()
        .is_some_and(|tail| tail == project_id)
}

pub(crate) async fn tool_fleet(core: &Core, request: &HarnessRequest) -> Result<Value, String> {
    let ctx = require_org_space_chief(core, request)?;
    let http = OrgHttp::new(
        core,
        &ctx.org_id,
        audit_headers(core, &ctx.agent_id, "org_space_chief", None),
    )?;
    let section = request
        .params
        .get("section")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("all");
    if !matches!(section, "all" | "sheds" | "leases" | "devices") {
        return Err(format!(
            "Invalid `section` `{section}`. Use one of: all, sheds, leases, devices."
        ));
    }
    let project_filter = request
        .params
        .get("projectId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let want_sheds = matches!(section, "all" | "sheds");
    let want_leases = matches!(section, "all" | "leases");
    let want_devices = matches!(section, "all" | "devices");

    let sheds_path = http.ee_org_path("/sheds");
    let leases_path = http.ee_org_path("/leases");
    let devices_path = http.ee_org_path("/devices/pending");

    let (sheds_res, leases_res, devices_res) = tokio::join!(
        async {
            if want_sheds {
                Some(http.get(&sheds_path).await)
            } else {
                None
            }
        },
        async {
            if want_leases {
                Some(http.get(&leases_path).await)
            } else {
                None
            }
        },
        async {
            if want_devices {
                Some(http.get(&devices_path).await)
            } else {
                None
            }
        },
    );

    let mut out = serde_json::Map::new();
    let mut errors = serde_json::Map::new();
    let mut summary = serde_json::Map::new();
    out.insert("orgId".to_owned(), json!(http.canonical_org()));
    out.insert("section".to_owned(), json!(section));

    if let Some(res) = sheds_res {
        match res {
            Ok(val) => {
                let sheds = val
                    .get("sheds")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let mut active_sheds = 0usize;
                let mut revoked_sheds = 0usize;
                let mut total_active_runs = 0u64;
                for shed in &sheds {
                    let status = shed
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if status == "revoked" {
                        revoked_sheds += 1;
                    } else {
                        active_sheds += 1;
                    }
                    total_active_runs = total_active_runs.saturating_add(
                        shed.get("activeRuns").and_then(Value::as_u64).unwrap_or(0),
                    );
                }
                summary.insert("shedCount".to_owned(), json!(sheds.len()));
                summary.insert("activeShedCount".to_owned(), json!(active_sheds));
                summary.insert("revokedShedCount".to_owned(), json!(revoked_sheds));
                summary.insert("totalActiveRuns".to_owned(), json!(total_active_runs));
                out.insert("sheds".to_owned(), Value::Array(sheds));
            }
            Err(err) if section != "all" => return Err(err),
            Err(err) => {
                out.insert("sheds".to_owned(), json!([]));
                errors.insert("sheds".to_owned(), json!(err));
            }
        }
    }

    if let Some(res) = leases_res {
        match res {
            Ok(val) => {
                let leases: Vec<Value> = val
                    .get("leases")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter(|lease| match project_filter {
                        Some(pid) => lease_matches_project(lease, pid),
                        None => true,
                    })
                    .cloned()
                    .collect();
                summary.insert("leaseCount".to_owned(), json!(leases.len()));
                out.insert("leases".to_owned(), Value::Array(leases));
            }
            Err(err) if section != "all" => return Err(err),
            Err(err) => {
                out.insert("leases".to_owned(), json!([]));
                errors.insert("leases".to_owned(), json!(err));
            }
        }
    }

    if let Some(res) = devices_res {
        match res {
            Ok(val) => {
                let devices: Vec<Value> = val
                    .get("devices")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(sanitize_json_emails)
                    .collect();
                summary.insert("pendingDeviceCount".to_owned(), json!(devices.len()));
                out.insert("pendingDevices".to_owned(), Value::Array(devices));
            }
            Err(err) if section != "all" => return Err(err),
            Err(err) => {
                out.insert("pendingDevices".to_owned(), json!([]));
                errors.insert("devices".to_owned(), json!(err));
            }
        }
    }

    out.insert("summary".to_owned(), Value::Object(summary));
    if !errors.is_empty() {
        out.insert("errors".to_owned(), Value::Object(errors));
    }
    Ok(Value::Object(out))
}

pub(crate) async fn tool_policies(core: &Core, request: &HarnessRequest) -> Result<Value, String> {
    let ctx = require_org_space_chief(core, request)?;
    let http = OrgHttp::new(
        core,
        &ctx.org_id,
        audit_headers(core, &ctx.agent_id, "org_space_chief", None),
    )?;
    let section = request
        .params
        .get("section")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("all");
    if !matches!(
        section,
        "all" | "policy" | "rbac" | "autonomy" | "oidc" | "repos" | "git" | "federations"
    ) {
        return Err(format!(
            "Invalid `section` `{section}`. Use one of: all, policy, rbac, autonomy, oidc, repos, git, federations."
        ));
    }

    let want = |name: &str| section == "all" || section == name;

    let policy_path = http.v1_org_path("/policy");
    let rbac_path = http.ee_org_path("/rbac/settings");
    let autonomy_path = http.ee_org_path("/policies/autonomy");
    let oidc_path = http.ee_org_path("/oidc/group-mappings");
    let repos_path = http.v1_org_path("/repos");
    let git_path = http.ee_org_path("/git-connections");
    let fed_path = http.ee_org_path("/federations");

    let (policy_res, rbac_res, autonomy_res, oidc_res, repos_res, git_res, fed_res) = tokio::join!(
        async {
            if want("policy") {
                Some(http.get(&policy_path).await)
            } else {
                None
            }
        },
        async {
            if want("rbac") {
                Some(http.get(&rbac_path).await)
            } else {
                None
            }
        },
        async {
            if want("autonomy") {
                Some(http.get(&autonomy_path).await)
            } else {
                None
            }
        },
        async {
            if want("oidc") {
                Some(http.get(&oidc_path).await)
            } else {
                None
            }
        },
        async {
            if want("repos") {
                Some(http.get(&repos_path).await)
            } else {
                None
            }
        },
        async {
            if want("git") {
                Some(http.get(&git_path).await)
            } else {
                None
            }
        },
        async {
            if want("federations") {
                Some(http.get(&fed_path).await)
            } else {
                None
            }
        },
    );

    let mut out = serde_json::Map::new();
    let mut errors = serde_json::Map::new();
    out.insert("orgId".to_owned(), json!(http.canonical_org()));
    out.insert("section".to_owned(), json!(section));

    let mut record = |key: &str,
                      err_key: &str,
                      res: Option<Result<Value, String>>,
                      extract: Option<&str>|
     -> Result<(), String> {
        let Some(r) = res else { return Ok(()) };
        match r {
            Ok(val) => {
                let value = match extract {
                    Some(field) => val.get(field).cloned().unwrap_or(val),
                    None => val,
                };
                out.insert(key.to_owned(), sanitize_json_emails(&value));
                Ok(())
            }
            Err(err) if section != "all" => Err(err),
            Err(err) => {
                errors.insert(err_key.to_owned(), json!(err));
                Ok(())
            }
        }
    };

    record("orgPolicy", "policy", policy_res, None)?;
    record("rbacSettings", "rbac", rbac_res, None)?;
    record("autonomyPolicy", "autonomy", autonomy_res, None)?;
    record("oidcGroupMappings", "oidc", oidc_res, None)?;
    record("repoRules", "repos", repos_res, Some("rules"))?;
    record("gitConnections", "git", git_res, Some("connections"))?;
    record("federations", "federations", fed_res, Some("federations"))?;

    if !errors.is_empty() {
        out.insert("errors".to_owned(), Value::Object(errors));
    }
    Ok(Value::Object(out))
}

pub(crate) async fn tool_plan(core: &Core, request: &HarnessRequest) -> Result<Value, String> {
    let ctx = require_org_space_chief(core, request)?;
    let http = OrgHttp::new(
        core,
        &ctx.org_id,
        audit_headers(core, &ctx.agent_id, "org_space_chief", None),
    )?;
    build_and_store_plan(
        core,
        &http,
        &ctx.agent_id,
        &ctx.org_id,
        None,
        &request.params,
    )
    .await
}

async fn build_and_store_plan(
    core: &Core,
    http: &OrgHttp,
    agent_id: &str,
    org_id: &str,
    scoped_project_id: Option<&str>,
    params: &Value,
) -> Result<Value, String> {
    let raw_ops_value = params
        .get("ops")
        .ok_or_else(|| "`ops` array is required to plan org changes.".to_owned())?;
    let raw_ops: Vec<RawOrgOp> = serde_json::from_value(raw_ops_value.clone())
        .map_err(|e| format!("Invalid `ops` entry: {e}"))?;
    let summary = params
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("Org plan ({} op(s))", raw_ops.len()));

    let scope = scope_for_ops(&raw_ops, scoped_project_id);
    let snap = fetch_snapshot(http, &scope).await?;
    let eval = evaluate_plan(raw_ops, &snap, scope, scoped_project_id);

    if !eval.refusals.is_empty() {
        return Ok(json!({
            "planId": Value::Null,
            "stateRevision": eval.state_revision,
            "tier": eval.tier.as_str(),
            "summary": summary,
            "seatDelta": eval.seat_delta,
            "diff": eval.diff,
            "warnings": eval.warnings,
            "refusals": eval.refusals,
            "applicable": false,
        }));
    }

    let plan_id = format!("orgplan_{}", uuid::Uuid::new_v4().simple());
    let stored = StoredOrgPlan {
        plan_id: plan_id.clone(),
        caller_agent_id: agent_id.to_owned(),
        org_id: org_id.to_owned(),
        scoped_project_id: scoped_project_id.map(str::to_owned),
        summary: summary.clone(),
        tier: eval.tier,
        state_revision: eval.state_revision.clone(),
        seat_delta: eval.seat_delta,
        ops: eval.ops,
        diff: eval.diff.clone(),
        warnings: eval.warnings.clone(),
        scope: eval.scope,
        created_at_ms: epoch_ms(),
    };
    core.org_ops().store_plan(stored);

    Ok(json!({
        "planId": plan_id,
        "stateRevision": eval.state_revision,
        "tier": eval.tier.as_str(),
        "summary": summary,
        "seatDelta": eval.seat_delta,
        "diff": eval.diff,
        "warnings": eval.warnings,
        "refusals": [],
        "applicable": true,
    }))
}

pub(crate) async fn tool_apply(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    let ctx = require_org_space_chief(core, request)?;
    require_clean_taint(core, &ctx.agent_id, "org.apply")?;

    let plan_id = request
        .params
        .get("planId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "`planId` is required.".to_owned())?
        .to_owned();
    let expected_revision = request
        .params
        .get("stateRevision")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "`stateRevision` is required for TOCTOU verification.".to_owned())?
        .to_owned();

    let plan = load_verified_plan(
        core,
        &plan_id,
        &ctx.agent_id,
        &ctx.org_id,
        None,
        &expected_revision,
        false,
    )?;

    let check_http = OrgHttp::new(
        core,
        &ctx.org_id,
        audit_headers(core, &ctx.agent_id, "org_space_chief", Some(&plan_id)),
    )?;
    verify_live_toctou(&check_http, &plan).await?;

    if plan.tier == PlanTier::B {
        let approval_args = json!({
            "planId": plan.plan_id,
            "stateRevision": plan.state_revision,
            "orgId": ctx.org_id,
        });
        let scope_badge = format!("Org Space · {}", ctx.space.name);
        return approvals::propose_org_apply(
            core,
            request,
            "org.apply",
            "org_apply",
            &scope_badge,
            &plan.summary,
            plan.seat_delta,
            &plan.diff,
            &plan.warnings,
            approval_args,
            plugins::caller_of(core, request),
        );
    }

    let consumed = load_verified_plan(
        core,
        &plan_id,
        &ctx.agent_id,
        &ctx.org_id,
        None,
        &expected_revision,
        true,
    )?;
    let results = execute_ops(&check_http, &consumed.ops).await?;
    trigger_catalog_refresh(core);
    Ok(json!({
        "applied": true,
        "planId": consumed.plan_id,
        "tier": "A",
        "stateRevision": consumed.state_revision,
        "results": results,
    }))
}

/// Executes an approved Tier B `org.apply` plan after `ExactCallAuthGate` confirmation.
pub(crate) async fn execute_approved_apply(
    core: &Arc<Core>,
    agent_id: &str,
    arguments: &Value,
) -> Result<Value, String> {
    let ctx = org_space_chief_for(core, agent_id).ok_or_else(|| {
        "Calling agent is no longer an Org Space @Chief; refusing approved org plan.".to_owned()
    })?;
    require_clean_taint(core, agent_id, "org.apply")?;

    let plan_id = arguments
        .get("planId")
        .and_then(Value::as_str)
        .ok_or_else(|| "Approved org call is missing `planId`.".to_owned())?;
    let expected_revision = arguments
        .get("stateRevision")
        .and_then(Value::as_str)
        .ok_or_else(|| "Approved org call is missing `stateRevision`.".to_owned())?;

    let plan = load_verified_plan(
        core,
        plan_id,
        agent_id,
        &ctx.org_id,
        None,
        expected_revision,
        false,
    )?;
    let http = OrgHttp::new(
        core,
        &ctx.org_id,
        audit_headers(core, agent_id, "org_space_chief", Some(plan_id)),
    )?;
    verify_live_toctou(&http, &plan).await?;

    let consumed = load_verified_plan(
        core,
        plan_id,
        agent_id,
        &ctx.org_id,
        None,
        expected_revision,
        true,
    )?;
    let results = execute_ops(&http, &consumed.ops).await?;
    trigger_catalog_refresh(core);
    Ok(json!({
        "applied": true,
        "planId": consumed.plan_id,
        "tier": "B",
        "stateRevision": consumed.state_revision,
        "results": results,
    }))
}

/// Lazy `gatewayOnly` slice for org-linked Project `@Chief`: read-only org directory lookup,
/// own project's grants/requests/sheds, filing access/repo requests, and proposing own-project
/// grants when the human has `canManage`.
pub(crate) async fn tool_project_access(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    let ctx = require_org_project_chief(core, request)?;
    let op = request
        .params
        .get("op")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();

    let http = OrgHttp::new(
        core,
        &ctx.org_id,
        audit_headers(core, &ctx.agent_id, "org_project_chief", None),
    )?;

    match op {
        "directory" => {
            let kind = request
                .params
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("both");
            let query = request
                .params
                .get("query")
                .and_then(Value::as_str)
                .map(|q| q.trim().to_ascii_lowercase())
                .filter(|q| !q.is_empty());
            let matches_query = |id: &str, name: &str| -> bool {
                match query.as_deref() {
                    None => true,
                    Some(q) => {
                        id.to_ascii_lowercase().contains(q) || name.to_ascii_lowercase().contains(q)
                    }
                }
            };
            let mut out = serde_json::Map::new();
            out.insert("orgId".to_owned(), json!(http.canonical_org()));
            out.insert("projectId".to_owned(), json!(ctx.org_project_id));
            if matches!(kind, "groups" | "both") {
                let path = http.v1_org_path("/teams");
                let resp = http.get(&path).await?;
                let groups: Vec<Value> = resp
                    .get("teams")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter(|t| {
                        let id = t.get("id").and_then(Value::as_str).unwrap_or_default();
                        let name = t.get("name").and_then(Value::as_str).unwrap_or_default();
                        matches_query(id, name)
                    })
                    .map(|t| {
                        json!({
                            "id": t.get("id"),
                            "name": t.get("name"),
                            "memberCount": t.get("memberCount"),
                            "idpManaged": t.get("idpManaged"),
                        })
                    })
                    .collect();
                out.insert("groups".to_owned(), Value::Array(groups));
            }
            if matches!(kind, "members" | "both") {
                let path = http.v1_org_path("/members");
                let resp = http.get(&path).await?;
                let members: Vec<Value> = resp
                    .get("members")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter(|m| {
                        let id = m.get("id").and_then(Value::as_str).unwrap_or_default();
                        let name = m.get("name").and_then(Value::as_str).unwrap_or_default();
                        matches_query(id, name)
                    })
                    .map(|m| {
                        json!({
                            "id": m.get("id"),
                            "name": m.get("name"),
                            "role": m.get("role"),
                            "you": m.get("you"),
                        })
                    })
                    .collect();
                out.insert("members".to_owned(), Value::Array(members));
            }
            Ok(Value::Object(out))
        }
        "grants" => {
            let pid = OrgHttp::segment("projectId", &ctx.org_project_id)?;
            let path = http.ee_org_path(&format!("/projects/{pid}/grants"));
            http.get(&path).await
        }
        "requests" => {
            let status = request
                .params
                .get("status")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "all");
            let proj_path = match status
                .filter(|s| matches!(*s, "pending" | "approved" | "rejected" | "cancelled"))
            {
                Some(st) => http.ee_org_path(&format!("/project-requests?status={st}")),
                None => http.ee_org_path("/project-requests"),
            };
            let repo_path = http.v1_org_path("/repo-requests");
            let (proj_res, repo_res) = tokio::join!(http.get(&proj_path), http.get(&repo_path));
            let proj_json = proj_res?;
            let repo_json = repo_res.unwrap_or_else(|_| json!({ "requests": [] }));
            let own_proj_reqs: Vec<Value> = proj_json
                .get("requests")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|r| {
                    r.get("targetProjectId").and_then(Value::as_str)
                        == Some(ctx.org_project_id.as_str())
                })
                .cloned()
                .collect();
            let repo_reqs: Vec<Value> = repo_json
                .get("requests")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|r| match status {
                    Some(st) => r.get("status").and_then(Value::as_str) == Some(st),
                    None => true,
                })
                .cloned()
                .collect();
            Ok(json!({
                "orgId": http.canonical_org(),
                "projectId": ctx.org_project_id,
                "projectRequests": own_proj_reqs,
                "repoRequests": repo_reqs,
            }))
        }
        "sheds" => {
            let sheds_path = http.ee_org_path("/sheds");
            let leases_path = http.ee_org_path("/leases");
            let (sheds_res, leases_res) = tokio::join!(http.get(&sheds_path), http.get(&leases_path));
            let sheds_resp = sheds_res?;
            let own_leases: Vec<Value> = leases_res
                .ok()
                .and_then(|v| v.get("leases").and_then(Value::as_array).cloned())
                .into_iter()
                .flatten()
                .filter(|lease| lease_matches_project(lease, &ctx.org_project_id))
                .collect();
            Ok(json!({
                "orgId": http.canonical_org(),
                "projectId": ctx.org_project_id,
                "sheds": sheds_resp.get("sheds").cloned().unwrap_or_else(|| json!([])),
                "leases": own_leases,
            }))
        }
        "request_access" => {
            require_clean_taint(core, &ctx.agent_id, "org.project.access.request_access")?;
            let mut body = serde_json::Map::new();
            body.insert("kind".into(), json!("access_project"));
            body.insert("targetProjectId".into(), json!(ctx.org_project_id));
            if let Some(role) = request
                .params
                .get("requestedRole")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                body.insert("requestedRole".into(), json!(role));
            }
            if let Some(reason) = request
                .params
                .get("reason")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                body.insert("reason".into(), json!(reason));
            }
            let path = http.ee_org_path("/project-requests");
            http.post(&path, Some(Value::Object(body))).await
        }
        "request_repo" => {
            require_clean_taint(core, &ctx.agent_id, "org.project.access.request_repo")?;
            let target = request
                .params
                .get("target")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "`target` is required for `request_repo`.".to_owned())?;
            let path = http.v1_org_path("/repo-requests");
            http.post(&path, Some(json!({ "target": target }))).await
        }
        "plan" => {
            build_and_store_plan(
                core,
                &http,
                &ctx.agent_id,
                &ctx.org_id,
                Some(&ctx.org_project_id),
                &request.params,
            )
            .await
        }
        "apply" => {
            require_clean_taint(core, &ctx.agent_id, "org.project.access.apply")?;
            let plan_id = request
                .params
                .get("planId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "`planId` is required.".to_owned())?
                .to_owned();
            let expected_revision = request
                .params
                .get("stateRevision")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "`stateRevision` is required for TOCTOU verification.".to_owned())?
                .to_owned();
            let plan = load_verified_plan(
                core,
                &plan_id,
                &ctx.agent_id,
                &ctx.org_id,
                Some(&ctx.org_project_id),
                &expected_revision,
                false,
            )?;
            let apply_http = OrgHttp::new(
                core,
                &ctx.org_id,
                audit_headers(core, &ctx.agent_id, "org_project_chief", Some(&plan_id)),
            )?;
            verify_live_toctou(&apply_http, &plan).await?;
            if plan.tier == PlanTier::B {
                let approval_args = json!({
                    "planId": plan.plan_id,
                    "stateRevision": plan.state_revision,
                    "orgId": ctx.org_id,
                    "projectId": ctx.org_project_id,
                });
                let scope_badge = format!("Org Project · {}", ctx.project.name);
                return approvals::propose_org_apply(
                    core,
                    request,
                    "org.project.access",
                    "org_project_access",
                    &scope_badge,
                    &plan.summary,
                    plan.seat_delta,
                    &plan.diff,
                    &plan.warnings,
                    approval_args,
                    plugins::caller_of(core, request),
                );
            }
            let consumed = load_verified_plan(
                core,
                &plan_id,
                &ctx.agent_id,
                &ctx.org_id,
                Some(&ctx.org_project_id),
                &expected_revision,
                true,
            )?;
            let results = execute_ops(&apply_http, &consumed.ops).await?;
            trigger_catalog_refresh(core);
            Ok(json!({
                "applied": true,
                "planId": consumed.plan_id,
                "tier": "A",
                "stateRevision": consumed.state_revision,
                "results": results,
            }))
        }
        other => Err(format!(
            "Unknown `org_project_access` op `{other}`. Use one of: directory, grants, requests, sheds, request_access, request_repo, plan, apply."
        )),
    }
}

/// Executes an approved Tier B `org.project.access` grant plan after `ExactCallAuthGate`.
pub(crate) async fn execute_approved_project_access_apply(
    core: &Arc<Core>,
    agent_id: &str,
    arguments: &Value,
) -> Result<Value, String> {
    let ctx = org_project_chief_for(core, agent_id).ok_or_else(|| {
        "Calling agent is no longer an org-linked Project @Chief; refusing approved plan."
            .to_owned()
    })?;
    require_clean_taint(core, agent_id, "org.project.access.apply")?;
    let plan_id = arguments
        .get("planId")
        .and_then(Value::as_str)
        .ok_or_else(|| "Approved org project plan is missing `planId`.".to_owned())?;
    let expected_revision = arguments
        .get("stateRevision")
        .and_then(Value::as_str)
        .ok_or_else(|| "Approved org project plan is missing `stateRevision`.".to_owned())?;
    let plan = load_verified_plan(
        core,
        plan_id,
        agent_id,
        &ctx.org_id,
        Some(&ctx.org_project_id),
        expected_revision,
        false,
    )?;
    let http = OrgHttp::new(
        core,
        &ctx.org_id,
        audit_headers(core, agent_id, "org_project_chief", Some(plan_id)),
    )?;
    verify_live_toctou(&http, &plan).await?;
    let consumed = load_verified_plan(
        core,
        plan_id,
        agent_id,
        &ctx.org_id,
        Some(&ctx.org_project_id),
        expected_revision,
        true,
    )?;
    let results = execute_ops(&http, &consumed.ops).await?;
    trigger_catalog_refresh(core);
    Ok(json!({
        "applied": true,
        "planId": consumed.plan_id,
        "tier": "B",
        "stateRevision": consumed.state_revision,
        "results": results,
    }))
}

fn load_verified_plan(
    core: &Core,
    plan_id: &str,
    agent_id: &str,
    org_id: &str,
    scoped_project_id: Option<&str>,
    expected_revision: &str,
    consume: bool,
) -> Result<StoredOrgPlan, String> {
    let plan = if consume {
        core.org_ops().take_plan(plan_id)
    } else {
        core.org_ops().peek_plan(plan_id)
    }
    .ok_or_else(|| {
        format!("Org plan `{plan_id}` was not found or expired (plans expire after 10 minutes). Re-run `plan` to generate a fresh plan.")
    })?;
    if plan.caller_agent_id != agent_id {
        return Err("Org plan belongs to a different agent session.".to_owned());
    }
    if plan.org_id != org_id || plan.scoped_project_id.as_deref() != scoped_project_id {
        return Err("Org plan scope does not match the caller's current org/project.".to_owned());
    }
    if plan.state_revision != expected_revision {
        return Err(format!(
            "Stale `stateRevision`: expected `{}`, got `{expected_revision}`. Re-run `plan`.",
            plan.state_revision
        ));
    }
    Ok(plan)
}

async fn verify_live_toctou(http: &OrgHttp, plan: &StoredOrgPlan) -> Result<(), String> {
    let live = fetch_snapshot(http, &plan.scope).await?;
    if live.state_revision != plan.state_revision {
        return Err(format!(
            "Org state changed since plan `{}` was created (TOCTOU mismatch: planned `{}`, live `{}`). Re-run `plan` against the latest org state before applying.",
            plan.plan_id, plan.state_revision, live.state_revision
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::tool_wal::is_side_effecting_tool;

    #[test]
    fn audit_cursor_validation_accepts_composite_and_blocks_injection() {
        assert_eq!(validate_audit_cursor("12345").as_deref(), Ok("12345"));
        assert_eq!(
            validate_audit_cursor("1735290000000:2:1000000000042").as_deref(),
            Ok("1735290000000:2:1000000000042")
        );
        assert!(validate_audit_cursor("").is_err());
        assert!(validate_audit_cursor("123&admin=true").is_err());
        assert!(validate_audit_cursor("../secrets").is_err());
        assert!(validate_audit_cursor(&"9".repeat(129)).is_err());
    }

    #[test]
    fn sanitize_json_emails_masks_pii_and_preserves_dual_actor_agent_attribution() {
        let entry = json!({
            "id": "1735290000000:2:42",
            "action": "role_changed",
            "actor": { "id": "user_1", "email": "alice@example.com" },
            "agent": {
                "id": "agent-chief-1",
                "name": "Chief",
                "role": "org_space_chief",
                "planId": "orgplan_abc"
            },
            "detail": { "email": "bob@acme.io", "note": "ok" }
        });
        let sanitized = sanitize_json_emails(&entry);
        assert_eq!(
            sanitized
                .pointer("/actor/emailMasked")
                .and_then(Value::as_str),
            Some("a***@example.com")
        );
        assert!(sanitized.pointer("/actor/email").is_none());
        assert_eq!(
            sanitized
                .pointer("/detail/emailMasked")
                .and_then(Value::as_str),
            Some("b***@acme.io")
        );
        assert!(sanitized.pointer("/detail/email").is_none());
        assert_eq!(
            sanitized.pointer("/agent/id").and_then(Value::as_str),
            Some("agent-chief-1")
        );
        assert_eq!(
            sanitized.pointer("/agent/planId").and_then(Value::as_str),
            Some("orgplan_abc")
        );
    }

    #[test]
    fn lease_matches_project_handles_raw_proj_and_orgproj_identities() {
        let orgproj = json!({ "projectIdentity": "orgproj:org-1:proj-42" });
        let proj = json!({ "projectIdentity": "proj:proj-42" });
        let exact = json!({ "projectIdentity": "proj-42" });
        let other = json!({ "projectIdentity": "orgproj:org-1:proj-99" });
        assert!(lease_matches_project(&orgproj, "proj-42"));
        assert!(lease_matches_project(&proj, "proj-42"));
        assert!(lease_matches_project(&exact, "proj-42"));
        assert!(!lease_matches_project(&other, "proj-42"));
    }

    #[test]
    fn tool_wal_marks_phase2_org_reads_non_side_effecting_and_apply_side_effecting() {
        assert!(!is_side_effecting_tool(None, "org.audit", &json!({})));
        assert!(!is_side_effecting_tool(None, "org.fleet", &json!({})));
        assert!(!is_side_effecting_tool(None, "org.policies", &json!({})));
        assert!(!is_side_effecting_tool(
            None,
            "org",
            &json!({ "action": "audit" })
        ));
        assert!(!is_side_effecting_tool(
            None,
            "org",
            &json!({ "action": "fleet" })
        ));
        assert!(!is_side_effecting_tool(
            None,
            "org",
            &json!({ "action": "policies" })
        ));
        assert!(is_side_effecting_tool(
            None,
            "org",
            &json!({ "action": "apply" })
        ));
        assert!(is_side_effecting_tool(None, "org.apply", &json!({})));
    }

    #[test]
    fn org_apply_enforces_untrusted_taint_and_deterministic_human_gate() {
        use crate::server::auto_classifier::candidate::{ActionCandidate, AuthSnapshot};
        use crate::server::auto_classifier::deterministic::{
            evaluate_deterministic, DeterministicOutcome,
        };
        use crate::server::space::taint::TaintState;
        use sikemux_wire::protocol::PermissionMode;

        let clean = TaintState::default();
        assert!(check_taint_clean(&clean, "org.apply").is_ok());

        let tainted = TaintState {
            read_untrusted: true,
            ..TaintState::default()
        };
        let err = check_taint_clean(&tainted, "org.apply").expect_err("must block tainted apply");
        assert!(err.contains("untrusted-taint"));

        let req = HarnessRequest {
            id: "req-org-apply".into(),
            project: "/tmp/space".into(),
            agent_id: Some("agent-chief".into()),
            method: "org.apply".into(),
            params: json!({ "planId": "orgplan_123", "stateRevision": "rev_1" }),
        };
        let auth = AuthSnapshot {
            policy_version: None,
            taint_epoch: 0,
            permission_mode: PermissionMode::Auto,
            freeze_all: false,
            org_fail_closed: false,
        };
        let clean_cand = ActionCandidate::from_harness_request(
            "agent-chief",
            None,
            &req,
            false,
            &clean,
            auth.clone(),
        )
        .expect("org.apply must classify as an ActionCandidate");
        assert!(matches!(
            evaluate_deterministic(&clean_cand, None, None),
            DeterministicOutcome::AlwaysHuman {
                category: "org_plan_apply",
                ..
            }
        ));

        let lethal = TaintState {
            read_private: true,
            read_untrusted: true,
            ..TaintState::default()
        };
        let lethal_cand = ActionCandidate::from_harness_request(
            "agent-chief",
            None,
            &req,
            false,
            &lethal,
            auth.clone(),
        )
        .expect("org.apply candidate");
        assert!(matches!(
            evaluate_deterministic(&lethal_cand, None, None),
            DeterministicOutcome::HardDeny { .. }
        ));

        for read_method in ["org.audit", "org.fleet", "org.policies"] {
            let read_req = HarnessRequest {
                id: "req-org-read".into(),
                project: "/tmp/space".into(),
                agent_id: Some("agent-chief".into()),
                method: read_method.into(),
                params: json!({}),
            };
            assert!(
                ActionCandidate::from_harness_request(
                    "agent-chief",
                    None,
                    &read_req,
                    false,
                    &clean,
                    auth.clone(),
                )
                .is_none(),
                "{read_method} should not trigger mutation classifier"
            );
        }
    }
}
