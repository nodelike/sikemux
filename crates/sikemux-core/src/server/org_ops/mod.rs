//! Folded `org` MCP tool (Org Space `@Chief`) and lazy `org_project_access` slice (org-linked
//! Project `@Chief`) for org governance: Groups, Grants, Requests, People, Audit Log,
//! Fleet/Sheds/Leases/Devices, Policies/Repo Rules/Git Connections/Federations, and safe
//! `plan` / `apply` mutations with TOCTOU `stateRevision`, taint guards, `ExactCallAuthGate`,
//! and dual-actor `SikemuxHost` audit headers.

mod http;
mod plan;
pub(crate) mod stakeholders;

use std::collections::HashMap;
use std::path::Path;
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
use stakeholders::{
    bare_id, value_matches_stakeholder_query, ExternalContactUpsert, StakeholderIndex,
    StakeholderMetaPatch,
};

const PLAN_TTL_MS: u64 = 10 * 60 * 1000;
const MAX_STORED_PLANS: usize = 64;

#[derive(Default)]
pub(crate) struct OrgOps {
    plans: Mutex<HashMap<String, StoredOrgPlan>>,
    stakeholders: StakeholderIndex,
}

impl OrgOps {
    pub(crate) fn new(folder: Option<&Path>) -> Self {
        Self {
            plans: Mutex::new(HashMap::new()),
            stakeholders: StakeholderIndex::new(folder),
        }
    }

    pub(crate) fn stakeholders(&self) -> &StakeholderIndex {
        &self.stakeholders
    }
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

struct OrgReadonlyChiefCtx {
    agent_id: String,
    org_id: String,
    org_name: String,
    org_project_id: Option<String>,
    project_path: Option<String>,
    audit_role: &'static str,
}

fn project_of_chief(core: &Core, agent_id: &str) -> Option<ProjectInfo> {
    core.workspaces()
        .projects()
        .into_iter()
        .find(|project| project.chief.as_deref() == Some(agent_id))
}

fn space_org_for_project(core: &Core, project: &ProjectInfo) -> Option<(String, String)> {
    let space_id = project.space.as_deref()?;
    let view = core.workspaces().view();
    let space = view.spaces.into_iter().find(|s| s.id == space_id)?;
    let org_id = space
        .org_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())?
        .to_owned();
    Some((org_id, space.name))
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

/// Resolves safe read-only org directory/roster access for an Org Space `@Chief`, an org-linked
/// Project `@Chief`, or any Project `@Chief` whose project belongs to an Org Space.
fn org_readonly_chief_for(core: &Core, agent_id: &str) -> Option<OrgReadonlyChiefCtx> {
    if let Some(ctx) = org_space_chief_for(core, agent_id) {
        return Some(OrgReadonlyChiefCtx {
            agent_id: ctx.agent_id,
            org_id: ctx.org_id,
            org_name: ctx.space.name,
            org_project_id: None,
            project_path: None,
            audit_role: "org_space_chief",
        });
    }
    if let Some(ctx) = org_project_chief_for(core, agent_id) {
        let project_path = ctx.project.path.to_string_lossy().into_owned();
        let org_name = space_org_for_project(core, &ctx.project)
            .map(|(_, name)| name)
            .unwrap_or_else(|| ctx.project.name.clone());
        return Some(OrgReadonlyChiefCtx {
            agent_id: ctx.agent_id,
            org_id: ctx.org_id,
            org_name,
            org_project_id: Some(ctx.org_project_id),
            project_path: Some(project_path),
            audit_role: "org_project_chief",
        });
    }
    let project = project_of_chief(core, agent_id)?;
    if project.space_home {
        return None;
    }
    let (org_id, org_name) = space_org_for_project(core, &project)?;
    Some(OrgReadonlyChiefCtx {
        agent_id: agent_id.to_owned(),
        org_id,
        org_name,
        org_project_id: None,
        project_path: Some(project.path.to_string_lossy().into_owned()),
        audit_role: "org_project_chief",
    })
}

/// Plumbing check called by `sikemux-host` (`org.offered`) to decide whether `org` (Org Space
/// `@Chief`) or lazy `org_project_access` (org-linked or org-space Project `@Chief`) is offered.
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
    let org_project_chief = !org_space_chief && org_readonly_chief_for(core, agent_id).is_some();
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
        "The `org` governance action is only available to an Org Space @Chief; personal spaces, project @Chiefs, and workers cannot call it.".to_owned()
    })
}

fn require_org_readonly_chief(
    core: &Core,
    request: &HarnessRequest,
) -> Result<OrgReadonlyChiefCtx, String> {
    let agent_id = require_agent_id(request)?;
    org_readonly_chief_for(core, &agent_id).ok_or_else(|| {
        "Read-only org roster/directory lookup is available to an Org Space @Chief or a Project @Chief inside an org.".to_owned()
    })
}

fn require_org_project_chief(
    core: &Core,
    request: &HarnessRequest,
) -> Result<OrgProjectChiefCtx, String> {
    let agent_id = require_agent_id(request)?;
    org_project_chief_for(core, &agent_id).ok_or_else(|| {
        "This `org_project_access` op requires an org-linked Project @Chief.".to_owned()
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

async fn fetch_roster_summary(core: &Core, ctx: &OrgReadonlyChiefCtx) -> Result<Value, String> {
    let http = OrgHttp::new(
        core,
        &ctx.org_id,
        audit_headers(core, &ctx.agent_id, ctx.audit_role, None),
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
        .unwrap_or_else(|| json!({ "id": http.raw_org(), "name": ctx.org_name }));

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
    let contact_scopes = scopes_for_readonly_ctx(ctx, http.canonical_org());
    let external_contacts_count = core
        .org_ops()
        .stakeholders()
        .list_contacts(&contact_scopes, None)
        .len();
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
        "name": org_entry.get("name").and_then(Value::as_str).unwrap_or(&ctx.org_name),
        "role": org_role,
        "seats": org_entry.get("seats").cloned().unwrap_or(Value::Null),
        "counts": {
            "projects": compact_projects.len(),
            "groups": groups_count,
            "members": members_count,
            "externalContacts": external_contacts_count,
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

pub(crate) async fn tool_roster(core: &Core, request: &HarnessRequest) -> Result<Value, String> {
    let ctx = require_org_readonly_chief(core, request)?;
    fetch_roster_summary(core, &ctx).await
}

fn build_directory_enrichment(
    index: &StakeholderIndex,
    org_id: &str,
    raw_teams: &[Value],
    raw_members: &[Value],
) -> (Vec<Value>, Vec<Value>) {
    let mut member_to_groups: HashMap<String, Vec<String>> = HashMap::new();
    for team in raw_teams {
        let Some(gid) = team.get("id").and_then(Value::as_str).map(bare_id) else {
            continue;
        };
        if gid.is_empty() {
            continue;
        }
        if let Some(members) = team
            .get("members")
            .and_then(Value::as_array)
            .or_else(|| team.get("memberIds").and_then(Value::as_array))
        {
            for item in members {
                let mid = match item {
                    Value::String(s) => bare_id(s),
                    Value::Object(map) => map
                        .get("id")
                        .or_else(|| map.get("memberId"))
                        .and_then(Value::as_str)
                        .map(bare_id)
                        .unwrap_or_default(),
                    _ => "",
                };
                if !mid.is_empty() {
                    let list = member_to_groups.entry(mid.to_owned()).or_default();
                    if !list.iter().any(|existing| existing == gid) {
                        list.push(gid.to_owned());
                    }
                }
            }
        }
    }

    let mut enriched_members = Vec::with_capacity(raw_members.len());
    let mut member_lookup: HashMap<String, Value> = HashMap::with_capacity(raw_members.len());
    for raw_member in raw_members {
        let mid = raw_member
            .get("id")
            .and_then(Value::as_str)
            .map(bare_id)
            .unwrap_or_default()
            .to_owned();
        let groups = member_to_groups.get(&mid).map(Vec::as_slice);
        let enriched = index.enrich_member(org_id, raw_member, groups);
        if !mid.is_empty() {
            member_lookup.insert(mid, enriched.clone());
        }
        enriched_members.push(enriched);
    }

    let enriched_groups: Vec<Value> = raw_teams
        .iter()
        .map(|team| index.enrich_group(org_id, team, &member_lookup))
        .collect();

    (enriched_groups, enriched_members)
}

pub(crate) async fn tool_groups(core: &Core, request: &HarnessRequest) -> Result<Value, String> {
    let ctx = require_org_readonly_chief(core, request)?;
    let http = OrgHttp::new(
        core,
        &ctx.org_id,
        audit_headers(core, &ctx.agent_id, ctx.audit_role, None),
    )?;
    let index = core.org_ops().stakeholders();
    let members_path = http.v1_org_path("/members");
    if let Some(group_id) = request
        .params
        .get("groupId")
        .and_then(Value::as_str)
        .map(bare_id)
        .filter(|s| !s.is_empty())
    {
        let seg = OrgHttp::segment("groupId", group_id)?;
        let path = http.v1_org_path(&format!("/teams/{seg}"));
        let (group_res, members_res) = tokio::join!(http.get(&path), http.get(&members_path));
        let group = group_res?;
        let raw_members = members_res
            .ok()
            .and_then(|m| m.get("members").and_then(Value::as_array).cloned())
            .unwrap_or_default();
        let (mut groups, _) =
            build_directory_enrichment(index, http.canonical_org(), &[group], &raw_members);
        return Ok(json!({
            "orgId": http.canonical_org(),
            "group": groups.pop().unwrap_or(Value::Null),
        }));
    }
    let path = http.v1_org_path("/teams");
    let (teams_res, members_res) = tokio::join!(http.get(&path), http.get(&members_path));
    let resp = teams_res?;
    let raw_teams = resp
        .get("teams")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let raw_members = members_res
        .ok()
        .and_then(|m| m.get("members").and_then(Value::as_array).cloned())
        .unwrap_or_default();
    let (groups, _) =
        build_directory_enrichment(index, http.canonical_org(), &raw_teams, &raw_members);
    Ok(json!({
        "orgId": http.canonical_org(),
        "groups": groups,
    }))
}

pub(crate) async fn tool_members(core: &Core, request: &HarnessRequest) -> Result<Value, String> {
    let ctx = require_org_readonly_chief(core, request)?;
    let http = OrgHttp::new(
        core,
        &ctx.org_id,
        audit_headers(core, &ctx.agent_id, ctx.audit_role, None),
    )?;
    let include_invites = request
        .params
        .get("includeInvites")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let members_path = http.v1_org_path("/members");
    let teams_path = http.v1_org_path("/teams");
    let (members_res, teams_res) = tokio::join!(http.get(&members_path), http.get(&teams_path));
    let members_json = members_res?;
    let raw_members = members_json
        .get("members")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let raw_teams = teams_res
        .ok()
        .and_then(|t| t.get("teams").and_then(Value::as_array).cloned())
        .unwrap_or_default();
    let (_, members) = build_directory_enrichment(
        core.org_ops().stakeholders(),
        http.canonical_org(),
        &raw_teams,
        &raw_members,
    );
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
        let grants_path = http.ee_org_path(&format!("/members/{seg}/grants"));
        let grants_val = http.get(&grants_path).await?;
        return Ok(normalize_member_grants_response(grants_val));
    }
    Err("Specify one of `projectId`, `groupId`, or `memberId` to inspect grants.".to_owned())
}

fn project_role_rank(role: Option<&str>) -> u8 {
    match role.map(str::trim) {
        Some("lead") => 3,
        Some("contributor") => 2,
        Some("viewer") => 1,
        _ => 0,
    }
}

/// Recomputes `canManage` (and `canWrite` if present) on every entry of a
/// `GET /ee/v1/orgs/:orgId/members/:memberId/grants` payload from the inspected
/// member's own effective project role (matching EE RBAC: `canManage` requires
/// project `lead` with no org-admin override, and `canWrite` requires active
/// project status + `contributor`/`lead`).
fn normalize_member_grants_response(mut resp: Value) -> Value {
    const GRANT_LIST_KEYS: &[&str] = &["direct", "inherited", "open", "effective", "grants"];

    let Some(obj) = resp.as_object_mut() else {
        return resp;
    };

    let mut project_max_rank: HashMap<String, u8> = HashMap::new();
    for key in GRANT_LIST_KEYS {
        if let Some(entries) = obj.get(*key).and_then(Value::as_array) {
            for entry in entries {
                let Some(item) = entry.as_object() else {
                    continue;
                };
                let rank = project_role_rank(
                    item.get("effectiveRole")
                        .or_else(|| item.get("role"))
                        .and_then(Value::as_str),
                );
                if let Some(pid) = item
                    .get("projectId")
                    .or_else(|| item.get("orgProjectId"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let slot = project_max_rank.entry(pid.to_owned()).or_insert(0);
                    *slot = (*slot).max(rank);
                }
            }
        }
    }

    for key in GRANT_LIST_KEYS {
        if let Some(entries) = obj.get_mut(*key).and_then(Value::as_array_mut) {
            for entry in entries {
                let Some(item) = entry.as_object_mut() else {
                    continue;
                };
                let entry_rank = project_role_rank(
                    item.get("effectiveRole")
                        .or_else(|| item.get("role"))
                        .and_then(Value::as_str),
                );
                let project_rank = item
                    .get("projectId")
                    .or_else(|| item.get("orgProjectId"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .and_then(|pid| project_max_rank.get(pid).copied())
                    .unwrap_or(0);
                let effective_rank = entry_rank.max(project_rank);
                let is_active = item
                    .get("status")
                    .or_else(|| item.get("projectStatus"))
                    .and_then(Value::as_str)
                    != Some("archived");
                let member_can_manage = effective_rank >= 3;
                let member_can_write = is_active && effective_rank >= 2;
                if item.contains_key("canManage") {
                    item.insert("canManage".to_owned(), Value::Bool(member_can_manage));
                }
                if item.contains_key("canWrite") {
                    item.insert("canWrite".to_owned(), Value::Bool(member_can_write));
                }
            }
        }
    }

    resp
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
                if k.eq_ignore_ascii_case("email")
                    || k.eq_ignore_ascii_case("seatEmail")
                    || k.eq_ignore_ascii_case("seat_email")
                {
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
                Some(http.get_optional(&fed_path).await)
            } else {
                None
            }
        },
    );

    assemble_policies_response(
        http.canonical_org(),
        section,
        policy_res,
        rbac_res,
        autonomy_res,
        oidc_res,
        repos_res,
        git_res,
        fed_res,
    )
}

#[allow(clippy::too_many_arguments)]
fn assemble_policies_response(
    canonical_org: &str,
    section: &str,
    policy_res: Option<Result<Value, String>>,
    rbac_res: Option<Result<Value, String>>,
    autonomy_res: Option<Result<Value, String>>,
    oidc_res: Option<Result<Value, String>>,
    repos_res: Option<Result<Value, String>>,
    git_res: Option<Result<Value, String>>,
    fed_res: Option<Result<Option<Value>, String>>,
) -> Result<Value, String> {
    let mut out = serde_json::Map::new();
    let mut errors = serde_json::Map::new();
    out.insert("orgId".to_owned(), json!(canonical_org));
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
    if let Some(fed) = fed_res {
        match fed {
            Ok(Some(val)) => {
                let value = val.get("federations").cloned().unwrap_or(val);
                out.insert("federations".to_owned(), sanitize_json_emails(&value));
            }
            Ok(None) => {
                out.insert("federationsSupported".to_owned(), json!(false));
                if section == "federations" {
                    out.insert("federations".to_owned(), json!([]));
                    out.insert(
                        "note".to_owned(),
                        json!("Org federations are not enabled on this server."),
                    );
                }
            }
            Err(err) if section != "all" => return Err(err),
            Err(err) => {
                errors.insert("federations".to_owned(), json!(err));
            }
        }
    }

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

fn scopes_for_readonly_ctx(ctx: &OrgReadonlyChiefCtx, canonical_org: &str) -> Vec<String> {
    let mut scopes = vec![StakeholderIndex::org_scope(canonical_org)];
    if let Some(ref project) = ctx.project_path {
        let proj_scope = StakeholderIndex::project_scope(project);
        if !scopes.contains(&proj_scope) {
            scopes.push(proj_scope);
        }
    }
    scopes
}

/// Resolves the canonical org ID and allowed StakeholderIndex scopes for a registered project
/// folder. Fails closed (empty scopes) if `folder` is not a registered workspace project.
pub(crate) fn scopes_for_folder(core: &Core, folder: &str) -> (Option<String>, Vec<String>) {
    let Some(project) = core
        .workspaces()
        .projects()
        .into_iter()
        .find(|p| p.path == Path::new(folder))
    else {
        return (None, Vec::new());
    };
    let raw_org_id = project
        .org_project
        .as_ref()
        .filter(|l| l.is_active())
        .map(|l| l.org_id.clone())
        .or_else(|| space_org_for_project(core, &project).map(|(oid, _)| oid));
    let canonical_org = raw_org_id
        .as_deref()
        .map(|oid| crate::server::shares::canonical_org_id(core, oid));
    let mut scopes = Vec::new();
    if let Some(ref oid) = canonical_org {
        scopes.push(StakeholderIndex::org_scope(oid));
    }
    let proj_scope = StakeholderIndex::project_scope(&project.path.to_string_lossy());
    if !scopes.contains(&proj_scope) {
        scopes.push(proj_scope);
    }
    (canonical_org, scopes)
}

fn scopes_for_request(
    core: &Core,
    request: &HarnessRequest,
) -> Result<(Option<String>, Vec<String>, String), String> {
    let agent_id = require_agent_id(request)?;
    // Strictly bind to the caller's registered workspace project — never trust untrusted
    // `request.project` (caller cwd) to hop across orgs or projects.
    let registered_project = core
        .workspaces()
        .agents()
        .into_iter()
        .find(|a| a.id == agent_id)
        .and_then(|agent| {
            core.workspaces()
                .projects()
                .into_iter()
                .find(|p| p.id == agent.project)
        })
        .or_else(|| {
            let folder = core.names().get(&agent_id)?.project;
            core.workspaces()
                .projects()
                .into_iter()
                .find(|p| p.path == Path::new(&folder))
        });

    let Some(project) = registered_project else {
        return Err(
            "Calling agent is not bound to a registered project; cannot access stakeholder scopes."
                .to_owned(),
        );
    };

    let raw_org_id = org_readonly_chief_for(core, &agent_id)
        .map(|ctx| ctx.org_id)
        .or_else(|| {
            project
                .org_project
                .as_ref()
                .filter(|l| l.is_active())
                .map(|l| l.org_id.clone())
        })
        .or_else(|| space_org_for_project(core, &project).map(|(oid, _)| oid));

    let canonical_org = raw_org_id
        .as_deref()
        .map(|oid| crate::server::shares::canonical_org_id(core, oid));

    let mut scopes = Vec::new();
    if let Some(ref oid) = canonical_org {
        scopes.push(StakeholderIndex::org_scope(oid));
    }
    let proj_scope = StakeholderIndex::project_scope(&project.path.to_string_lossy());
    if !scopes.contains(&proj_scope) {
        scopes.push(proj_scope.clone());
    }
    let default_write_scope = canonical_org
        .as_deref()
        .map(StakeholderIndex::org_scope)
        .unwrap_or(proj_scope);
    Ok((canonical_org, scopes, default_write_scope))
}

fn handle_contacts_op(
    core: &Core,
    request: &HarnessRequest,
    org_id: Option<&str>,
    scopes: &[String],
    default_write_scope: &str,
    subop: &str,
) -> Result<Value, String> {
    let index = core.org_ops().stakeholders();
    match subop {
        "list" | "" => {
            let query = request.params.get("query").and_then(Value::as_str);
            let contacts = index.list_contacts(scopes, query);
            Ok(json!({
                "contacts": contacts,
                "count": contacts.len(),
            }))
        }
        "get" => {
            let contact_id = request
                .params
                .get("contactId")
                .or_else(|| request.params.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "`contactId` is required.".to_owned())?;
            let contact = index
                .get_contact(scopes, contact_id)
                .ok_or_else(|| format!("External contact `{contact_id}` was not found."))?;
            Ok(json!({ "contact": contact }))
        }
        "resolve" => {
            let stakeholder_id = request
                .params
                .get("stakeholderId")
                .or_else(|| request.params.get("contactId"))
                .or_else(|| request.params.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    "`stakeholderId` (e.g. `contact:<id>` or `member:<id>`) is required.".to_owned()
                })?;
            let resolved = index
                .resolve_public(org_id, scopes, stakeholder_id)
                .ok_or_else(|| format!("Stakeholder `{stakeholder_id}` was not found."))?;
            Ok(json!({ "resolved": resolved }))
        }
        "upsert" => {
            if let Some(agent_id) = request.agent_id.as_deref() {
                require_clean_taint(core, agent_id, "stakeholder.contacts.upsert")?;
            }
            let write_scope = match request
                .params
                .get("scope")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                None => default_write_scope,
                Some("project") | Some("workspace") => scopes
                    .iter()
                    .find(|s| s.starts_with("project:"))
                    .map(String::as_str)
                    .unwrap_or(default_write_scope),
                Some("org") => scopes
                    .iter()
                    .find(|s| s.starts_with("org:"))
                    .map(String::as_str)
                    .ok_or_else(|| "No org scope is active for this workspace.".to_owned())?,
                Some(other) => {
                    return Err(format!(
                        "Invalid `scope` `{other}`. Use `org`, `project`, or `workspace`."
                    ));
                }
            };
            let input = ExternalContactUpsert::from_params(&request.params)?;
            let contact = index.upsert_contact(write_scope, input)?;
            Ok(json!({ "contact": contact }))
        }
        "delete" => {
            if let Some(agent_id) = request.agent_id.as_deref() {
                require_clean_taint(core, agent_id, "stakeholder.contacts.delete")?;
            }
            let contact_id = request
                .params
                .get("contactId")
                .or_else(|| request.params.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "`contactId` is required.".to_owned())?;
            let deleted = index.delete_contact(scopes, contact_id);
            Ok(json!({
                "deleted": deleted,
                "contactId": stakeholders::opaque_contact_id(contact_id),
            }))
        }
        other => Err(format!(
            "Unknown contacts op `{other}`. Use one of: list, get, upsert, delete, resolve."
        )),
    }
}

/// Workspace-wide External Contacts & opaque stakeholder lookup tool (`stakeholder.contacts`).
/// Works for both solo/personal workspaces and org workspaces while keeping raw email PII out of
/// all responses (Rule #15).
pub(crate) async fn tool_contacts(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    let op = request
        .params
        .get("op")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("list");
    let (org_id, scopes, default_write_scope) = scopes_for_request(core, request)?;
    handle_contacts_op(
        core,
        request,
        org_id.as_deref(),
        &scopes,
        &default_write_scope,
        op,
    )
}

/// Lazy `gatewayOnly` slice for org-linked / org-space Project `@Chief`: read-only org directory
/// and roster lookup (with visible group members, opaque IDs, freeform ownership metadata, and
/// External Contacts), own project's grants/requests/sheds, filing access/repo requests, and
/// proposing own-project grants when the human has `canManage`.
pub(crate) async fn tool_project_access(
    core: &Arc<Core>,
    request: &HarnessRequest,
) -> Result<Value, String> {
    let op = request
        .params
        .get("op")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();

    // Safe read-only org directory/roster, External Contacts, and freeform stakeholder metadata
    // work for any org-scoped Project @Chief (or Org Space @Chief) without requiring an active
    // linked org_project_id.
    match op {
        "roster" => {
            let ctx = require_org_readonly_chief(core, request)?;
            return fetch_roster_summary(core, &ctx).await;
        }
        "directory" => {
            let ctx = require_org_readonly_chief(core, request)?;
            let http = OrgHttp::new(
                core,
                &ctx.org_id,
                audit_headers(core, &ctx.agent_id, ctx.audit_role, None),
            )?;
            let kind = request
                .params
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("all");
            let query = request
                .params
                .get("query")
                .and_then(Value::as_str)
                .map(|q| q.trim().to_ascii_lowercase())
                .filter(|q| !q.is_empty());

            let want_groups = matches!(kind, "groups" | "both" | "all");
            let want_members = matches!(kind, "members" | "both" | "all");
            let want_contacts = matches!(kind, "contacts" | "both" | "all");

            let teams_path = http.v1_org_path("/teams");
            let members_path = http.v1_org_path("/members");
            // Fetch both teams and members whenever either is requested so group member lists
            // always resolve to safe display labels & opaque member:<id> refs (never hidden).
            let (raw_teams, raw_members) = if want_groups || want_members {
                let (teams_res, members_res) =
                    tokio::join!(http.get(&teams_path), http.get(&members_path));
                let teams = if want_groups {
                    teams_res?
                        .get("teams")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default()
                } else {
                    teams_res
                        .ok()
                        .and_then(|v| v.get("teams").and_then(Value::as_array).cloned())
                        .unwrap_or_default()
                };
                let members = if want_members {
                    members_res?
                        .get("members")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default()
                } else {
                    members_res
                        .ok()
                        .and_then(|v| v.get("members").and_then(Value::as_array).cloned())
                        .unwrap_or_default()
                };
                (teams, members)
            } else {
                (Vec::new(), Vec::new())
            };

            let index = core.org_ops().stakeholders();
            let (enriched_groups, enriched_members) =
                build_directory_enrichment(index, http.canonical_org(), &raw_teams, &raw_members);

            let mut out = serde_json::Map::new();
            out.insert("orgId".to_owned(), json!(http.canonical_org()));
            if let Some(pid) = ctx.org_project_id.as_deref() {
                out.insert("projectId".to_owned(), json!(pid));
            }
            if want_groups {
                let groups: Vec<Value> = enriched_groups
                    .into_iter()
                    .filter(|g| {
                        query
                            .as_deref()
                            .is_none_or(|q| value_matches_stakeholder_query(g, q))
                    })
                    .collect();
                out.insert("groups".to_owned(), Value::Array(groups));
            }
            if want_members {
                let members: Vec<Value> = enriched_members
                    .into_iter()
                    .filter(|m| {
                        query
                            .as_deref()
                            .is_none_or(|q| value_matches_stakeholder_query(m, q))
                    })
                    .collect();
                out.insert("members".to_owned(), Value::Array(members));
            }
            if want_contacts {
                let scopes = scopes_for_readonly_ctx(&ctx, http.canonical_org());
                let contacts = index.list_contacts(&scopes, query.as_deref());
                out.insert("contacts".to_owned(), json!(contacts));
            }
            return Ok(Value::Object(out));
        }
        "contacts" => {
            let ctx = require_org_readonly_chief(core, request)?;
            let canonical_org = crate::server::shares::canonical_org_id(core, &ctx.org_id);
            let scopes = scopes_for_readonly_ctx(&ctx, &canonical_org);
            let default_write_scope = StakeholderIndex::org_scope(&canonical_org);
            let subop = request
                .params
                .get("contactOp")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("list");
            return handle_contacts_op(
                core,
                request,
                Some(&canonical_org),
                &scopes,
                &default_write_scope,
                subop,
            );
        }
        "set_metadata" => {
            let ctx = require_org_readonly_chief(core, request)?;
            require_clean_taint(core, &ctx.agent_id, "org.project.access.set_metadata")?;
            let canonical_org = crate::server::shares::canonical_org_id(core, &ctx.org_id);
            let patch = StakeholderMetaPatch::from_params(&request.params)?;
            let index = core.org_ops().stakeholders();
            if let Some(raw_group_id) = request
                .params
                .get("groupId")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                let group_id = stakeholders::validate_entity_id("groupId", raw_group_id)?;
                let meta = index.set_group_meta(&canonical_org, &group_id, patch)?;
                return Ok(json!({
                    "orgId": canonical_org,
                    "stakeholderId": stakeholders::opaque_group_id(&group_id),
                    "metadata": meta,
                }));
            }
            if let Some(raw_member_id) = request
                .params
                .get("memberId")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                let member_id = stakeholders::validate_entity_id("memberId", raw_member_id)?;
                let meta = index.set_member_meta(&canonical_org, &member_id, patch)?;
                return Ok(json!({
                    "orgId": canonical_org,
                    "stakeholderId": stakeholders::opaque_member_id(&member_id),
                    "metadata": meta,
                }));
            }
            return Err(
                "Specify `groupId` or `memberId` to update stakeholder metadata.".to_owned(),
            );
        }
        _ => {}
    }

    let ctx = require_org_project_chief(core, request)?;
    let http = OrgHttp::new(
        core,
        &ctx.org_id,
        audit_headers(core, &ctx.agent_id, "org_project_chief", None),
    )?;

    match op {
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
            "Unknown `org_project_access` op `{other}`. Use one of: roster, directory, contacts, set_metadata, grants, requests, sheds, request_access, request_repo, plan, apply."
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
#[allow(clippy::indexing_slicing)]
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

    #[test]
    fn stakeholder_index_freeform_metadata_and_zero_pii_directory_enrichment() {
        let dir = tempfile::tempdir().unwrap();
        let index = StakeholderIndex::new(Some(dir.path()));

        // Arbitrary user/org-defined freeform focus/owns/delegateTo (Rule #134: zero hardcoded enums).
        let g_patch = StakeholderMetaPatch::from_params(&json!({
            "focus": "Vendor redlines & annual renewals",
            "owns": ["MSA templates", "DPA sign-off"],
            "delegateTo": "member:usr_legal_2"
        }))
        .unwrap();
        let saved_group = index
            .set_group_meta("org_1", "group:grp_legal", g_patch)
            .unwrap();
        assert_eq!(
            saved_group.focus.as_deref(),
            Some("Vendor redlines & annual renewals")
        );
        assert_eq!(saved_group.owns, vec!["MSA templates", "DPA sign-off"]);
        assert_eq!(
            saved_group.delegate_to.as_deref(),
            Some("member:usr_legal_2")
        );

        // Raw email in delegateTo must be rejected (Rule #15).
        assert!(StakeholderMetaPatch::from_params(&json!({
            "delegateTo": "counsel@acme.io"
        }))
        .is_err());

        let m_patch = StakeholderMetaPatch::from_params(&json!({
            "focus": "Quarterly board deck & pricing approvals",
            "owns": ["Annual pricing changes"]
        }))
        .unwrap();
        index.set_member_meta("org_1", "usr_1", m_patch).unwrap();

        let raw_members = vec![
            json!({
                "id": "usr_1",
                "name": "Maya Patel",
                "email": "maya.patel@acme.io",
                "seatEmail": "maya.seat@acme.io",
                "role": "admin"
            }),
            json!({
                "id": "usr_legal_2",
                "displayName": "Jordan Lee",
                "email": "jordan.lee@acme.io",
                "role": "member"
            }),
        ];
        let raw_groups = vec![json!({
            "id": "grp_legal",
            "name": "Deal Desk",
            "memberIds": ["usr_1", "usr_legal_2"]
        })];

        let (enriched_groups, enriched_members) =
            build_directory_enrichment(&index, "org_1", &raw_groups, &raw_members);

        // Group must expose visible members + opaque IDs + freeform metadata.
        let group = &enriched_groups[0];
        assert_eq!(group["stakeholderId"], "group:grp_legal");
        assert_eq!(group["memberCount"], 2);
        assert_eq!(
            group["memberIds"],
            json!(["member:usr_1", "member:usr_legal_2"])
        );
        assert_eq!(group["members"].as_array().unwrap().len(), 2);
        assert_eq!(group["members"][0]["stakeholderId"], "member:usr_1");
        assert_eq!(group["members"][0]["displayLabel"], "Maya Patel");
        assert_eq!(group["focus"], "Vendor redlines & annual renewals");
        assert_eq!(group["delegateTo"], "member:usr_legal_2");

        // Zero raw PII anywhere in enriched members or groups (Rule #15).
        let serialized = serde_json::to_string(&json!({
            "members": enriched_members,
            "groups": enriched_groups
        }))
        .unwrap();
        assert!(!serialized.contains("maya.patel@acme.io"));
        assert!(!serialized.contains("maya.seat@acme.io"));
        assert!(!serialized.contains("jordan.lee@acme.io"));
        assert!(serialized.contains("m***@acme.io"));
        assert!(serialized.contains("j***@acme.io"));

        // Core-internal resolution still resolves member:<id> to the real delivery address.
        let resolved = index
            .resolve_target(Some("org_1"), &[], "member:usr_1")
            .expect("cached member resolves internally");
        assert_eq!(resolved.email.as_deref(), Some("maya.patel@acme.io"));
        assert_eq!(resolved.display_label, "Maya Patel");

        // Query matches freeform owns/focus and member labels.
        assert!(stakeholders::value_matches_stakeholder_query(
            group,
            "dpa sign-off"
        ));
        assert!(stakeholders::value_matches_stakeholder_query(
            group,
            "jordan lee"
        ));

        // Persists across reload.
        let reloaded = StakeholderIndex::new(Some(dir.path()));
        let reloaded_group = reloaded.group_meta("org_1", "grp_legal").unwrap();
        assert_eq!(reloaded_group.owns, vec!["MSA templates", "DPA sign-off"]);
    }

    #[test]
    fn external_contacts_crud_zero_pii_and_core_resolution() {
        let dir = tempfile::tempdir().unwrap();
        let index = StakeholderIndex::new(Some(dir.path()));
        let scope = StakeholderIndex::org_scope("org_acme");
        let scopes = vec![scope.clone()];

        // Reject raw email as displayLabel.
        assert!(ExternalContactUpsert::from_params(&json!({
            "displayLabel": "vendor@supplier.com"
        }))
        .is_err());

        let create_input = ExternalContactUpsert::from_params(&json!({
            "displayLabel": "Priya Nair",
            "organization": "Northstar Legal LLP",
            "role": "Outside Privacy Counsel",
            "preferredChannel": "email",
            "focus": "EU SCCs & GDPR addenda",
            "owns": ["DPA redlines"],
            "email": "priya.nair@northstarlegal.com",
            "notes": "Responds within 1 business day"
        }))
        .unwrap();
        let created = index.upsert_contact(&scope, create_input).unwrap();
        assert!(created.stakeholder_id.starts_with("contact:"));
        assert_eq!(
            created.email_masked.as_deref(),
            Some("p***@northstarlegal.com")
        );
        assert!(created.has_email);

        let public_json = serde_json::to_string(&created).unwrap();
        assert!(!public_json.contains("priya.nair@northstarlegal.com"));

        // Public resolve returns zero PII; Core-internal resolve returns real email.
        let pub_view = index
            .resolve_public(None, &scopes, &created.stakeholder_id)
            .unwrap();
        assert!(!serde_json::to_string(&pub_view)
            .unwrap()
            .contains("priya.nair@northstarlegal.com"));
        let target = index
            .resolve_target(None, &scopes, &created.stakeholder_id)
            .expect("contact resolves internally");
        assert_eq!(
            target.email.as_deref(),
            Some("priya.nair@northstarlegal.com")
        );
        assert_eq!(target.preferred_channel.as_deref(), Some("email"));

        // List & query across reload.
        let reloaded = StakeholderIndex::new(Some(dir.path()));
        let found = reloaded.list_contacts(&scopes, Some("gdpr"));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].stakeholder_id, created.stakeholder_id);

        // Update & delete.
        let update_input = ExternalContactUpsert::from_params(&json!({
            "contactId": created.stakeholder_id,
            "role": "Lead Privacy Partner"
        }))
        .unwrap();
        let updated = reloaded.upsert_contact(&scope, update_input).unwrap();
        assert_eq!(updated.role.as_deref(), Some("Lead Privacy Partner"));
        assert!(reloaded.delete_contact(&scopes, &created.stakeholder_id));
        assert!(reloaded
            .get_contact(&scopes, &created.stakeholder_id)
            .is_none());
    }

    #[tokio::test]
    async fn readonly_org_directory_allowed_for_normal_project_chief_while_admin_stays_gated() {
        use crate::server::workspace::{
            add_project, new_agent, set_spaces, update_project, AddProjectParams,
            AddProjectParamsExt, SpacesParams, UpdateProjectParams,
        };
        use crate::server::workspace_state::WorkspaceParts;
        use crate::server::ServerCore;
        use sikemux_wire::protocol::PermissionMode;

        let dir = tempfile::tempdir().unwrap();
        let proj_dir = dir.path().join("ops-project");
        let space_dir = dir.path().join("org-space");
        std::fs::create_dir_all(&proj_dir).unwrap();
        std::fs::create_dir_all(&space_dir).unwrap();

        let core = Core::new(Default::default(), None).unwrap();
        set_spaces(
            &core,
            SpacesParams {
                spaces: vec![SpaceInfo {
                    id: "space-acme".into(),
                    name: "Acme Corp".into(),
                    icon: "briefcase".into(),
                    browser_profile: None,
                    org_id: Some("org-acme-1".into()),
                    chief: Some("org-space-chief".into()),
                    overlap_spaces: Vec::new(),
                }],
            },
        )
        .unwrap();

        let space_proj = add_project(&core, AddProjectParams::at(space_dir))
            .await
            .unwrap();
        update_project(
            &core,
            UpdateProjectParams::space(space_proj.id.clone(), Some("space-acme".into())),
        )
        .unwrap();

        let normal_proj = add_project(&core, AddProjectParams::at(proj_dir))
            .await
            .unwrap();
        update_project(
            &core,
            UpdateProjectParams::space(normal_proj.id.clone(), Some("space-acme".into())),
        )
        .unwrap();

        core.workspaces()
            .put_agent(new_agent(
                "org-space-chief".into(),
                "claude".into(),
                space_proj.id.clone(),
                space_proj.path.clone(),
                PermissionMode::default(),
            ))
            .unwrap();

        core.workspaces()
            .put_agent(new_agent(
                "normal-proj-chief".into(),
                "claude".into(),
                normal_proj.id.clone(),
                normal_proj.path.clone(),
                PermissionMode::default(),
            ))
            .unwrap();
        core.workspaces()
            .set_chief(&normal_proj.id, "normal-proj-chief", 1)
            .unwrap();

        core.workspaces()
            .put_agent(new_agent(
                "normal-worker".into(),
                "claude".into(),
                normal_proj.id.clone(),
                normal_proj.path.clone(),
                PermissionMode::default(),
            ))
            .unwrap();

        // Org Space @Chief gets full org access.
        let space_ctx = org_readonly_chief_for(&core, "org-space-chief")
            .expect("org space chief should have org access");
        assert_eq!(space_ctx.org_id, "org-acme-1");
        assert_eq!(space_ctx.audit_role, "org_space_chief");

        // Normal Project @Chief in an Org Space gets read-only org directory access...
        let ro_ctx = org_readonly_chief_for(&core, "normal-proj-chief")
            .expect("normal project chief in org space should have read-only org access");
        assert_eq!(ro_ctx.org_id, "org-acme-1");
        assert_eq!(ro_ctx.audit_role, "org_project_chief");

        let offered_req = HarnessRequest {
            id: "req-offered".into(),
            project: normal_proj.path.to_string_lossy().into_owned(),
            agent_id: Some("normal-proj-chief".into()),
            method: "org.offered".into(),
            params: json!({}),
        };
        let offered = tool_offered(&core, &offered_req).unwrap();
        assert_eq!(offered["orgSpaceChief"], false);
        assert_eq!(offered["orgProjectChief"], true);

        // ...but mutating Org Space admin calls stay strictly blocked!
        let admin_req = HarnessRequest {
            id: "req-admin".into(),
            project: normal_proj.path.to_string_lossy().into_owned(),
            agent_id: Some("normal-proj-chief".into()),
            method: "org.apply".into(),
            params: json!({}),
        };
        assert!(require_org_space_chief(&core, &admin_req).is_err());

        // Regular worker cannot call read-only org chief endpoints.
        assert!(org_readonly_chief_for(&core, "normal-worker").is_none());

        // Tool WAL classification for new stakeholder/wait tools.
        assert!(!is_side_effecting_tool(
            None,
            "org.project.access",
            &json!({ "op": "roster" })
        ));
        assert!(!is_side_effecting_tool(
            None,
            "org.project.access",
            &json!({ "op": "contacts", "contactOp": "list" })
        ));
        assert!(is_side_effecting_tool(
            None,
            "org.project.access",
            &json!({ "op": "contacts", "contactOp": "upsert" })
        ));
        assert!(is_side_effecting_tool(
            None,
            "org.project.access",
            &json!({ "op": "set_metadata" })
        ));
        assert!(!is_side_effecting_tool(
            None,
            "stakeholder.contacts",
            &json!({ "op": "resolve" })
        ));
        assert!(is_side_effecting_tool(
            None,
            "stakeholder.contacts",
            &json!({ "op": "upsert" })
        ));
        assert!(!is_side_effecting_tool(
            None,
            "task.wait",
            &json!({ "op": "list" })
        ));
        assert!(is_side_effecting_tool(
            None,
            "task.wait",
            &json!({ "op": "delegate" })
        ));
    }

    #[tokio::test]
    async fn audit_cross_org_and_project_isolation_in_contacts_and_labels() {
        use crate::server::workspace::{
            add_project, new_agent, set_spaces, update_project, AddProjectParams,
            AddProjectParamsExt, SpacesParams, UpdateProjectParams,
        };
        use crate::server::workspace_state::WorkspaceParts;
        use crate::server::ServerCore;
        use sikemux_wire::protocol::PermissionMode;

        let dir = tempfile::tempdir().unwrap();
        let alpha_dir = dir.path().join("proj-alpha");
        let beta_dir = dir.path().join("proj-beta");
        let evil_dir = dir.path().join("unregistered-evil");
        std::fs::create_dir_all(&alpha_dir).unwrap();
        std::fs::create_dir_all(&beta_dir).unwrap();
        std::fs::create_dir_all(&evil_dir).unwrap();

        let core = Arc::new(Core::new(Default::default(), None).unwrap());
        set_spaces(
            &core,
            SpacesParams {
                spaces: vec![
                    SpaceInfo {
                        id: "space-alpha".into(),
                        name: "Alpha Corp".into(),
                        icon: "briefcase".into(),
                        browser_profile: None,
                        org_id: Some("org-alpha".into()),
                        chief: None,
                        overlap_spaces: Vec::new(),
                    },
                    SpaceInfo {
                        id: "space-beta".into(),
                        name: "Beta Corp".into(),
                        icon: "briefcase".into(),
                        browser_profile: None,
                        org_id: Some("org-beta".into()),
                        chief: None,
                        overlap_spaces: Vec::new(),
                    },
                ],
            },
        )
        .unwrap();

        let proj_alpha = add_project(&core, AddProjectParams::at(alpha_dir))
            .await
            .unwrap();
        update_project(
            &core,
            UpdateProjectParams::space(proj_alpha.id.clone(), Some("space-alpha".into())),
        )
        .unwrap();

        let proj_beta = add_project(&core, AddProjectParams::at(beta_dir))
            .await
            .unwrap();
        update_project(
            &core,
            UpdateProjectParams::space(proj_beta.id.clone(), Some("space-beta".into())),
        )
        .unwrap();

        core.workspaces()
            .put_agent(new_agent(
                "agent-alpha".into(),
                "claude".into(),
                proj_alpha.id.clone(),
                proj_alpha.path.clone(),
                PermissionMode::default(),
            ))
            .unwrap();
        core.workspaces()
            .put_agent(new_agent(
                "agent-beta".into(),
                "claude".into(),
                proj_beta.id.clone(),
                proj_beta.path.clone(),
                PermissionMode::default(),
            ))
            .unwrap();

        // Agent Beta creates a confidential contact in Beta's org.
        let beta_create = HarnessRequest {
            id: "req-beta-upsert".into(),
            project: proj_beta.path.to_string_lossy().into_owned(),
            agent_id: Some("agent-beta".into()),
            method: "stakeholder.contacts".into(),
            params: json!({
                "op": "upsert",
                "displayLabel": "Beta Secret Counsel",
                "email": "secret@beta-law.com"
            }),
        };
        let beta_contact = tool_contacts(&core, &beta_create).await.unwrap();
        let beta_contact_id = beta_contact["contact"]["id"].as_str().unwrap().to_owned();

        // Agent Alpha spoofs `request.project = proj_beta` (and `/evil`): MUST stay pinned to Alpha!
        let spoof_list = HarnessRequest {
            id: "req-alpha-spoof-list".into(),
            project: proj_beta.path.to_string_lossy().into_owned(),
            agent_id: Some("agent-alpha".into()),
            method: "stakeholder.contacts".into(),
            params: json!({ "op": "list" }),
        };
        let alpha_list = tool_contacts(&core, &spoof_list).await.unwrap();
        assert_eq!(alpha_list["count"], 0);

        // Agent Alpha cannot get, resolve, or delete Beta's contact even when spoofing project path.
        for op in ["get", "resolve"] {
            let req = HarnessRequest {
                id: format!("req-alpha-{op}"),
                project: proj_beta.path.to_string_lossy().into_owned(),
                agent_id: Some("agent-alpha".into()),
                method: "stakeholder.contacts".into(),
                params: json!({ "op": op, "contactId": beta_contact_id }),
            };
            assert!(
                tool_contacts(&core, &req).await.is_err(),
                "Alpha must not {op} Beta's contact"
            );
        }
        let spoof_delete = HarnessRequest {
            id: "req-alpha-del".into(),
            project: proj_beta.path.to_string_lossy().into_owned(),
            agent_id: Some("agent-alpha".into()),
            method: "stakeholder.contacts".into(),
            params: json!({ "op": "delete", "contactId": beta_contact_id }),
        };
        let del_res = tool_contacts(&core, &spoof_delete).await.unwrap();
        assert_eq!(del_res["deleted"], false);

        // Invalid scope values are rejected.
        let bad_scope = HarnessRequest {
            id: "req-bad-scope".into(),
            project: proj_alpha.path.to_string_lossy().into_owned(),
            agent_id: Some("agent-alpha".into()),
            method: "stakeholder.contacts".into(),
            params: json!({
                "op": "upsert",
                "scope": "org:org-beta",
                "displayLabel": "Injected"
            }),
        };
        assert!(tool_contacts(&core, &bad_scope).await.is_err());

        // Unregistered agent fails closed even if passing a registered project cwd.
        let unreg_req = HarnessRequest {
            id: "req-unreg".into(),
            project: proj_beta.path.to_string_lossy().into_owned(),
            agent_id: Some("ghost-agent".into()),
            method: "stakeholder.contacts".into(),
            params: json!({ "op": "list" }),
        };
        assert!(tool_contacts(&core, &unreg_req).await.is_err());

        // Scoped `display_label_for_ref` never leaks across orgs or projects.
        let canonical_beta = crate::server::shares::canonical_org_id(&core, "org-beta");
        core.org_ops().stakeholders().cache_member_from_raw(
            &canonical_beta,
            &json!({ "id": "usr_beta", "name": "Beta Exec", "email": "exec@beta.io" }),
        );
        let (alpha_org, alpha_scopes) =
            scopes_for_folder(&core, &proj_alpha.path.to_string_lossy());
        let (beta_org, beta_scopes) = scopes_for_folder(&core, &proj_beta.path.to_string_lossy());
        assert!(core
            .org_ops()
            .stakeholders()
            .display_label_for_ref(alpha_org.as_deref(), &alpha_scopes, &beta_contact_id)
            .is_none());
        assert!(core
            .org_ops()
            .stakeholders()
            .display_label_for_ref(alpha_org.as_deref(), &alpha_scopes, "member:usr_beta")
            .is_none());
        assert_eq!(
            core.org_ops()
                .stakeholders()
                .display_label_for_ref(beta_org.as_deref(), &beta_scopes, &beta_contact_id)
                .as_deref(),
            Some("Beta Secret Counsel")
        );
        assert_eq!(
            core.org_ops()
                .stakeholders()
                .display_label_for_ref(beta_org.as_deref(), &beta_scopes, "member:usr_beta")
                .as_deref(),
            Some("Beta Exec")
        );
        // Unregistered folder fails closed.
        let (evil_org, evil_scopes) = scopes_for_folder(&core, &evil_dir.to_string_lossy());
        assert!(evil_org.is_none());
        assert!(evil_scopes.is_empty());
    }

    #[test]
    fn audit_member_pii_sanitization_and_org_meta_caps() {
        let dir = tempfile::tempdir().unwrap();
        let index = StakeholderIndex::new(Some(dir.path()));

        // SSO display names containing raw email addresses must be sanitized in `name`,
        // `displayName`, `displayLabel`, and group member summaries.
        let raw_members = vec![
            json!({
                "id": "usr_sso1",
                "name": "sso.only@corp.io",
                "displayName": "sso.only@corp.io",
                "role": "member"
            }),
            json!({
                "id": "usr_sso2",
                "name": "Dana Brooks <dana.brooks@corp.io>",
                "displayName": "Dana Brooks (dana.brooks@corp.io)",
                "role": "admin"
            }),
        ];
        let raw_teams = vec![json!({
            "id": "grp_sec",
            "name": "Security",
            "members": ["usr_sso1", "usr_sso2"]
        })];
        let (groups, members) =
            build_directory_enrichment(&index, "org_1", &raw_teams, &raw_members);
        let dump = serde_json::to_string(&json!({ "groups": groups, "members": members })).unwrap();
        assert!(
            !dump.contains("sso.only@corp.io"),
            "raw email leaked: {dump}"
        );
        assert!(
            !dump.contains("dana.brooks@corp.io"),
            "raw email leaked: {dump}"
        );
        assert_eq!(members[0]["displayLabel"], "Member usr_sso1");
        assert_eq!(members[0]["name"], "Member usr_sso1");
        assert_eq!(members[1]["displayLabel"], "Dana Brooks");
        assert_eq!(members[1]["name"], "Dana Brooks");

        // Invalid groupId / memberId characters and lengths are rejected.
        let patch = StakeholderMetaPatch::from_params(&json!({ "focus": "Infra" })).unwrap();
        assert!(index
            .set_group_meta("org_1", "../escape", patch.clone())
            .is_err());
        assert!(index
            .set_group_meta("org_1", "has space", patch.clone())
            .is_err());
        assert!(index
            .set_member_meta("org_1", "alice@acme.com", patch.clone())
            .is_err());
        let long_id = "a".repeat(129);
        assert!(index
            .set_member_meta("org_1", &long_id, patch.clone())
            .is_err());

        // Enforce per-org metadata cap (500 entries) while still allowing updates/clears.
        for i in 0..500 {
            index
                .set_group_meta("org_cap", &format!("grp_{i}"), patch.clone())
                .unwrap();
        }
        assert!(index
            .set_group_meta("org_cap", "grp_500_overflow", patch.clone())
            .is_err());
        // Updating existing entry succeeds.
        let update_patch =
            StakeholderMetaPatch::from_params(&json!({ "focus": "Updated" })).unwrap();
        assert!(index
            .set_group_meta("org_cap", "grp_0", update_patch)
            .is_ok());
    }

    #[tokio::test]
    async fn audit_external_chat_taint_and_untrusted_taint_guards() {
        use crate::server::workspace::{
            add_project, new_agent, AddProjectParams, AddProjectParamsExt,
        };
        use crate::server::workspace_state::WorkspaceParts;
        use crate::server::ServerCore;
        use sikemux_wire::protocol::PermissionMode;

        let dir = tempfile::tempdir().unwrap();
        let proj_dir = dir.path().join("proj-taint");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let core = Arc::new(Core::new(Default::default(), None).unwrap());
        let project = add_project(&core, AddProjectParams::at(proj_dir))
            .await
            .unwrap();
        let folder = project.path.to_string_lossy().into_owned();
        core.workspaces()
            .put_agent(new_agent(
                "agent-ext".into(),
                "claude".into(),
                project.id.clone(),
                project.path.clone(),
                PermissionMode::default(),
            ))
            .unwrap();
        core.workspaces()
            .put_agent(new_agent(
                "agent-untrusted".into(),
                "claude".into(),
                project.id.clone(),
                project.path.clone(),
                PermissionMode::default(),
            ))
            .unwrap();

        // External A2A ChatTaint hard-blocks both `stakeholder.*` and `task.wait`.
        core.space().taint().mark_external_chat(
            "agent-ext",
            crate::server::space::taint::ExternalChatTaint {
                scope: crate::server::space::taint::ExternalTaintScope::SameOrg,
                org_id: "peer-org".into(),
                project_scope: folder.clone(),
                bound_folder: folder.clone(),
                thread_id: "thread-1".into(),
                peer_member: "member:peer_1".into(),
                marked_at: 1,
                permanent: false,
                trust_level: None,
            },
        );
        assert!(core
            .space()
            .taint()
            .check_external_chat_tool(
                "agent-ext",
                &folder,
                "stakeholder.contacts",
                &json!({ "op": "list" })
            )
            .is_err());
        assert!(core
            .space()
            .taint()
            .check_external_chat_tool(
                "agent-ext",
                &folder,
                "stakeholder.contacts",
                &json!({ "op": "upsert" })
            )
            .is_err());
        assert!(core
            .space()
            .taint()
            .check_external_chat_tool(
                "agent-ext",
                &folder,
                "task.wait",
                &json!({ "op": "list", "task": 1 })
            )
            .is_err());
        assert!(core
            .space()
            .taint()
            .check_external_chat_tool(
                "agent-ext",
                &folder,
                "task.wait",
                &json!({ "op": "add", "task": 1 })
            )
            .is_err());

        // Untrusted-taint guard blocks mutating `task.wait` and `stakeholder.contacts` writes.
        core.space()
            .taint()
            .mark_untrusted("agent-untrusted", "webhook");
        for op in ["add", "settle", "delegate", "chase"] {
            let req = HarnessRequest {
                id: format!("req-tw-{op}"),
                project: folder.clone(),
                agent_id: Some("agent-untrusted".into()),
                method: "task.wait".into(),
                params: json!({ "op": op, "task": 1 }),
            };
            let err = crate::server::work::tool_task_wait(&core, &req)
                .await
                .unwrap_err();
            assert!(
                err.contains("untrusted-taint guard"),
                "expected taint block for {op}, got: {err}"
            );
        }
        for op in ["upsert", "delete"] {
            let req = HarnessRequest {
                id: format!("req-sc-{op}"),
                project: folder.clone(),
                agent_id: Some("agent-untrusted".into()),
                method: "stakeholder.contacts".into(),
                params: json!({ "op": op, "displayLabel": "X", "contactId": "contact:c_1" }),
            };
            let err = tool_contacts(&core, &req).await.unwrap_err();
            assert!(
                err.contains("untrusted-taint guard"),
                "expected taint block for contacts.{op}, got: {err}"
            );
        }
    }

    #[test]
    fn policies_degrades_cleanly_when_federations_endpoint_returns_404() {
        // section: "all" with federations 404 (Ok(None)) must NOT emit errors.federations.
        let all = assemble_policies_response(
            "org-1",
            "all",
            Some(Ok(json!({ "ruleAdding": "admins_approve" }))),
            Some(Ok(json!({ "projectCreationPolicy": "admins_only" }))),
            Some(Ok(json!({ "mode": "balanced" }))),
            Some(Ok(json!({ "mappings": [] }))),
            Some(Ok(json!({ "rules": [] }))),
            Some(Ok(json!({ "connections": [] }))),
            Some(Ok(None)),
        )
        .expect("section all with unsupported federations");
        assert!(
            all.get("errors").is_none(),
            "federations 404 must not produce noisy errors: {all}"
        );
        assert_eq!(all["federationsSupported"], json!(false));
        assert!(all.get("federations").is_none());
        assert_eq!(
            all["rbacSettings"]["projectCreationPolicy"],
            json!("admins_only")
        );

        // Explicit section: "federations" returns clean unsupported payload instead of 404 error.
        let fed_only = assemble_policies_response(
            "org-1",
            "federations",
            None,
            None,
            None,
            None,
            None,
            None,
            Some(Ok(None)),
        )
        .expect("section federations unsupported");
        assert_eq!(fed_only["federationsSupported"], json!(false));
        assert_eq!(fed_only["federations"], json!([]));
        assert!(fed_only["note"].as_str().is_some());

        // Real non-404 errors (e.g. 500) still surface in errors.federations.
        let real_err = assemble_policies_response(
            "org-1",
            "all",
            Some(Ok(json!({}))),
            None,
            None,
            None,
            None,
            None,
            Some(Err(
                "Org server answered 500 Internal Server Error".to_owned()
            )),
        )
        .expect("section all with 500");
        assert!(
            real_err["errors"]["federations"]
                .as_str()
                .is_some_and(|s| s.contains("500")),
            "expected real 500 error in errors.federations: {real_err}"
        );
    }

    #[test]
    fn member_grants_normalizes_can_manage_for_inspected_viewer_instead_of_caller() {
        // Server returned caller's (org owner's) `canManage: true` on a viewer member's entries.
        let raw_ee_payload = json!({
            "memberId": "mem-viewer",
            "direct": [],
            "inherited": [
                {
                    "projectId": "proj-studio",
                    "projectName": "Studio",
                    "role": "viewer",
                    "canManage": true,
                    "canWrite": true
                }
            ],
            "open": [
                {
                    "projectId": "proj-docs",
                    "projectName": "Docs",
                    "role": "viewer",
                    "canManage": true,
                    "canWrite": true
                }
            ]
        });

        let normalized = normalize_member_grants_response(raw_ee_payload);
        assert_eq!(normalized["inherited"][0]["role"], json!("viewer"));
        assert_eq!(
            normalized["inherited"][0]["canManage"],
            json!(false),
            "viewer member must not inherit caller's canManage=true: {normalized}"
        );
        assert_eq!(normalized["inherited"][0]["canWrite"], json!(false));
        assert_eq!(normalized["open"][0]["role"], json!("viewer"));
        assert_eq!(
            normalized["open"][0]["canManage"],
            json!(false),
            "viewer member open entry must report canManage=false: {normalized}"
        );
        assert_eq!(normalized["open"][0]["canWrite"], json!(false));

        // Mixed roles on the same member: lead on proj-a (even with open viewer), contributor on
        // proj-b, viewer on proj-c, plus archived contributor/lead projects where canWrite is false.
        let mixed = normalize_member_grants_response(json!({
            "direct": [
                { "projectId": "proj-a", "role": "lead", "status": "active", "canManage": false, "canWrite": false },
                { "projectId": "proj-b", "role": "contributor", "status": "active", "canManage": true, "canWrite": false },
                { "projectId": "proj-arch-c", "role": "contributor", "status": "archived", "canManage": true, "canWrite": true },
                { "projectId": "proj-arch-l", "role": "lead", "status": "archived", "canManage": false, "canWrite": true }
            ],
            "open": [
                { "projectId": "proj-a", "role": "viewer", "status": "active", "canManage": false, "canWrite": false },
                { "projectId": "proj-c", "role": "viewer", "status": "active", "canManage": true, "canWrite": true }
            ]
        }));
        assert_eq!(mixed["direct"][0]["canManage"], json!(true));
        assert_eq!(mixed["direct"][0]["canWrite"], json!(true));
        assert_eq!(mixed["open"][0]["canManage"], json!(true));
        assert_eq!(mixed["open"][0]["canWrite"], json!(true));
        assert_eq!(mixed["direct"][1]["canManage"], json!(false));
        assert_eq!(mixed["direct"][1]["canWrite"], json!(true));
        assert_eq!(mixed["direct"][2]["canManage"], json!(false));
        assert_eq!(mixed["direct"][2]["canWrite"], json!(false));
        assert_eq!(mixed["direct"][3]["canManage"], json!(true));
        assert_eq!(mixed["direct"][3]["canWrite"], json!(false));
        assert_eq!(mixed["open"][1]["canManage"], json!(false));
        assert_eq!(mixed["open"][1]["canWrite"], json!(false));

        // Org admin/owner with only `open` viewer access does NOT get canManage=true (strictly
        // requires project `lead`; org admins must use audited break-glass on EE).
        let admin = normalize_member_grants_response(json!({
            "member": { "id": "mem-admin", "orgRole": "admin" },
            "open": [{ "projectId": "proj-c", "role": "viewer", "canManage": true, "canWrite": true }]
        }));
        assert_eq!(admin["open"][0]["canManage"], json!(false));
        assert_eq!(admin["open"][0]["canWrite"], json!(false));
    }
}
