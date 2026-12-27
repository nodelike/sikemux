//! Plan validation, safety tier classification (Tier A / Tier B / Tier C), live snapshot
//! TOCTOU hashing (`stateRevision`), blast-radius inspection, and operation execution for
//! `org.plan` / `org.apply` and scoped `org.project.access`.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::http::{mask_email, OrgHttp};

pub(crate) const MAX_OPS_PER_PLAN: usize = 32;
pub(crate) const BULK_MEMBER_THRESHOLD: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum PlanTier {
    A,
    B,
}

impl PlanTier {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::A => "A",
            Self::B => "B",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlanRefusal {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub op_index: Option<usize>,
    pub code: &'static str,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlannedOp {
    pub index: usize,
    pub op: String,
    pub tier: PlanTier,
    pub description: String,
    pub raw: RawOrgOp,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawOrgOp {
    pub op: String,
    #[serde(default, alias = "teamId")]
    pub group_id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub member_id: Option<String>,
    #[serde(default, alias = "members")]
    pub member_ids: Vec<String>,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub target_project_id: Option<String>,
    #[serde(default)]
    pub subject_type: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub can_approve_production: Option<bool>,
    #[serde(default)]
    pub grant_id: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub invite_id: Option<String>,
    #[serde(default)]
    pub request_id: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub slug: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub default_access: Option<String>,
    #[serde(default)]
    pub discoverable: Option<bool>,
    #[serde(default)]
    pub repos: Vec<Value>,
    #[serde(default)]
    pub requested_role: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub decision_note: Option<String>,
    #[serde(default)]
    pub role_override: Option<String>,
    #[serde(default)]
    pub add_repo_rules: Option<bool>,
    #[serde(default)]
    pub resolution_kind: Option<String>,
}

impl RawOrgOp {
    pub(crate) fn resolved_member_ids(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        if let Some(single) = self
            .member_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if seen.insert(single.to_owned()) {
                out.push(single.to_owned());
            }
        }
        for id in &self.member_ids {
            let trimmed = id.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
                out.push(trimmed.to_owned());
            }
        }
        out
    }
}

/// Which slices of live org state must be fetched for both `plan` and TOCTOU re-check on `apply`.
#[derive(Clone, Debug, Default)]
pub(crate) struct SnapshotScope {
    pub project_ids: BTreeSet<String>,
    pub include_invites: bool,
    pub include_project_requests: bool,
    pub include_repo_requests: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct OrgSnapshot {
    pub org_role: String,
    pub seats_held: u64,
    pub seats_limit: u64,
    pub teams: BTreeMap<String, TeamInfo>,
    pub members: BTreeMap<String, MemberInfo>,
    pub projects: BTreeMap<String, ProjectInfo>,
    pub project_grants: BTreeMap<String, Vec<GrantInfo>>,
    pub invites: BTreeMap<String, InviteInfo>,
    pub project_requests: BTreeMap<String, ProjectRequestInfo>,
    pub repo_requests: BTreeMap<String, RepoRequestInfo>,
    pub state_revision: String,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct TeamInfo {
    pub id: String,
    pub name: String,
    pub member_count: u64,
    pub grant_count: u64,
    pub idp_managed: bool,
    pub members: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct MemberInfo {
    pub id: String,
    pub name: String,
    pub role: String,
    pub you: bool,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct ProjectInfo {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub status: String,
    pub effective_role: Option<String>,
    pub can_manage: bool,
    pub can_approve_production: bool,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct GrantInfo {
    pub id: String,
    pub subject_type: String,
    pub member_id: Option<String>,
    pub team_id: Option<String>,
    pub role: String,
    pub can_approve_production: bool,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct InviteInfo {
    pub id: String,
    pub role: String,
    pub has_email: bool,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct ProjectRequestInfo {
    pub id: String,
    pub kind: String,
    pub status: String,
    pub target_project_id: Option<String>,
    pub can_decide: bool,
    pub requested_by: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct RepoRequestInfo {
    pub id: String,
    pub target: String,
    pub status: String,
}

pub(crate) struct PlanEvaluation {
    pub tier: PlanTier,
    pub ops: Vec<PlannedOp>,
    pub diff: Vec<String>,
    pub warnings: Vec<String>,
    pub refusals: Vec<PlanRefusal>,
    pub seat_delta: i64,
    pub state_revision: String,
    pub scope: SnapshotScope,
}

pub(crate) fn is_tier_c_op(op: &str) -> bool {
    matches!(
        op,
        "org_create"
            | "org_rename"
            | "org_delete"
            | "org_leave"
            | "org_logo_set"
            | "org_logo_delete"
            | "domain_add"
            | "domain_verify"
            | "domain_delete"
            | "domain_offer"
            | "billing_update"
            | "billing_checkout"
            | "billing_portal"
            | "sso_config"
            | "license_reload"
            | "git_connection_create"
            | "audit_delete"
    ) || op.starts_with("org_")
        || op.starts_with("billing_")
        || op.starts_with("domain_")
        || op.starts_with("sso_")
        || op.starts_with("license_")
}

pub(crate) fn is_org_admin_role(role: &str) -> bool {
    matches!(role, "owner" | "admin")
}

pub(crate) fn scope_for_ops(ops: &[RawOrgOp], fixed_project_id: Option<&str>) -> SnapshotScope {
    let mut scope = SnapshotScope::default();
    if let Some(pid) = fixed_project_id {
        scope.project_ids.insert(pid.to_owned());
    }
    for op in ops {
        match op.op.as_str() {
            "grant_set" | "grant_revoke" => {
                if let Some(pid) = op
                    .project_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    scope.project_ids.insert(pid.to_owned());
                }
            }
            "invite_create" | "invite_revoke" => {
                scope.include_invites = true;
            }
            "project_request_approve" | "project_request_reject" | "project_request_cancel" => {
                scope.include_project_requests = true;
            }
            "repo_request_approve" | "repo_request_deny" => {
                scope.include_repo_requests = true;
            }
            _ => {}
        }
    }
    scope
}

pub(crate) async fn fetch_snapshot(
    http: &OrgHttp,
    scope: &SnapshotScope,
) -> Result<OrgSnapshot, String> {
    let orgs_path = http.v1_orgs_path();
    let teams_path = http.v1_org_path("/teams");
    let members_path = http.v1_org_path("/members");
    let catalog_path = http.ee_org_path("/catalog");

    let (orgs_res, teams_res, members_res, catalog_res) = tokio::join!(
        http.get(&orgs_path),
        http.get(&teams_path),
        http.get(&members_path),
        http.get(&catalog_path),
    );
    let orgs_json = orgs_res?;
    let teams_json = teams_res?;
    let members_json = members_res?;
    let catalog_json = catalog_res?;

    let mut snap = OrgSnapshot::default();

    if let Some(orgs) = orgs_json.get("orgs").and_then(Value::as_array) {
        if let Some(org) = orgs
            .iter()
            .find(|o| o.get("id").and_then(Value::as_str) == Some(http.raw_org()))
        {
            snap.org_role = org
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or("member")
                .to_owned();
            snap.seats_held = org
                .pointer("/seats/held")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            snap.seats_limit = org
                .pointer("/seats/limit")
                .and_then(Value::as_u64)
                .unwrap_or(0);
        }
    }
    if snap.org_role.is_empty() {
        snap.org_role = catalog_json
            .get("orgRole")
            .and_then(Value::as_str)
            .unwrap_or("member")
            .to_owned();
    }

    if let Some(teams) = teams_json.get("teams").and_then(Value::as_array) {
        for team in teams {
            let Some(id) = team.get("id").and_then(Value::as_str) else {
                continue;
            };
            let mut members: Vec<String> = team
                .get("members")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            members.sort();
            let member_count = team
                .get("memberCount")
                .and_then(Value::as_u64)
                .unwrap_or(members.len() as u64);
            snap.teams.insert(
                id.to_owned(),
                TeamInfo {
                    id: id.to_owned(),
                    name: team
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    member_count,
                    grant_count: team.get("grantCount").and_then(Value::as_u64).unwrap_or(0),
                    idp_managed: team
                        .get("idpManaged")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    members,
                },
            );
        }
    }

    if let Some(members) = members_json.get("members").and_then(Value::as_array) {
        for member in members {
            let Some(id) = member.get("id").and_then(Value::as_str) else {
                continue;
            };
            snap.members.insert(
                id.to_owned(),
                MemberInfo {
                    id: id.to_owned(),
                    name: member
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or(id)
                        .to_owned(),
                    role: member
                        .get("role")
                        .and_then(Value::as_str)
                        .unwrap_or("member")
                        .to_owned(),
                    you: member.get("you").and_then(Value::as_bool).unwrap_or(false),
                },
            );
        }
    }

    if let Some(projects) = catalog_json.get("projects").and_then(Value::as_array) {
        for project in projects {
            let Some(id) = project.get("id").and_then(Value::as_str) else {
                continue;
            };
            snap.projects.insert(
                id.to_owned(),
                ProjectInfo {
                    id: id.to_owned(),
                    slug: project
                        .get("slug")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    name: project
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or(id)
                        .to_owned(),
                    status: project
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("active")
                        .to_owned(),
                    effective_role: project
                        .get("effectiveRole")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    can_manage: project
                        .get("canManage")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    can_approve_production: project
                        .get("canApproveProduction")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                },
            );
        }
    }

    for project_id in &scope.project_ids {
        if let Ok(seg) = OrgHttp::segment("projectId", project_id) {
            let path = http.ee_org_path(&format!("/projects/{seg}/grants"));
            if let Ok(resp) = http.get(&path).await {
                let mut grants: Vec<GrantInfo> = resp
                    .get("grants")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|g| {
                        Some(GrantInfo {
                            id: g.get("id")?.as_str()?.to_owned(),
                            subject_type: g.get("subjectType")?.as_str()?.to_owned(),
                            member_id: g.get("memberId").and_then(Value::as_str).map(str::to_owned),
                            team_id: g.get("teamId").and_then(Value::as_str).map(str::to_owned),
                            role: g.get("role")?.as_str()?.to_owned(),
                            can_approve_production: g
                                .get("canApproveProduction")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                        })
                    })
                    .collect();
                grants.sort_by(|a, b| a.id.cmp(&b.id));
                snap.project_grants.insert(project_id.clone(), grants);
            }
        }
    }

    if scope.include_invites && is_org_admin_role(&snap.org_role) {
        let path = http.v1_org_path("/invites");
        if let Ok(resp) = http.get(&path).await {
            if let Some(invites) = resp.get("invites").and_then(Value::as_array) {
                for invite in invites {
                    let Some(id) = invite.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    snap.invites.insert(
                        id.to_owned(),
                        InviteInfo {
                            id: id.to_owned(),
                            role: invite
                                .get("role")
                                .and_then(Value::as_str)
                                .unwrap_or("member")
                                .to_owned(),
                            has_email: invite
                                .get("email")
                                .and_then(Value::as_str)
                                .is_some_and(|e| !e.trim().is_empty()),
                        },
                    );
                }
            }
        }
    }

    if scope.include_project_requests {
        let path = http.ee_org_path("/project-requests");
        if let Ok(resp) = http.get(&path).await {
            if let Some(reqs) = resp.get("requests").and_then(Value::as_array) {
                for req in reqs {
                    let Some(id) = req.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    snap.project_requests.insert(
                        id.to_owned(),
                        ProjectRequestInfo {
                            id: id.to_owned(),
                            kind: req
                                .get("kind")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned(),
                            status: req
                                .get("status")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned(),
                            target_project_id: req
                                .get("targetProjectId")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            can_decide: req
                                .get("canDecide")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                            requested_by: req
                                .get("requestedBy")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                        },
                    );
                }
            }
        }
    }

    if scope.include_repo_requests {
        let path = http.v1_org_path("/repo-requests");
        if let Ok(resp) = http.get(&path).await {
            if let Some(reqs) = resp.get("requests").and_then(Value::as_array) {
                for req in reqs {
                    let Some(id) = req.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    snap.repo_requests.insert(
                        id.to_owned(),
                        RepoRequestInfo {
                            id: id.to_owned(),
                            target: req
                                .get("target")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned(),
                            status: req
                                .get("status")
                                .and_then(Value::as_str)
                                .unwrap_or("pending")
                                .to_owned(),
                        },
                    );
                }
            }
        }
    }

    snap.state_revision = compute_state_revision(&snap);
    Ok(snap)
}

pub(crate) fn compute_state_revision(snap: &OrgSnapshot) -> String {
    let payload = json!({
        "orgRole": snap.org_role,
        "seatsHeld": snap.seats_held,
        "seatsLimit": snap.seats_limit,
        "teams": snap.teams,
        "members": snap.members,
        "projects": snap.projects,
        "projectGrants": snap.project_grants,
        "invites": snap.invites,
        "projectRequests": snap.project_requests,
        "repoRequests": snap.repo_requests,
    });
    let bytes = serde_json::to_vec(&payload).unwrap_or_default();
    let digest = Sha256::digest(&bytes);
    let prefix = digest.get(..12).unwrap_or(digest.as_slice());
    format!("orgrev_{}", hex::encode(prefix))
}

pub(crate) fn evaluate_plan(
    raw_ops: Vec<RawOrgOp>,
    snap: &OrgSnapshot,
    scope: SnapshotScope,
    project_only_id: Option<&str>,
) -> PlanEvaluation {
    let mut planned = Vec::with_capacity(raw_ops.len());
    let mut diff = Vec::new();
    let mut warnings = Vec::new();
    let mut refusals = Vec::new();
    let mut tier = PlanTier::A;
    let mut seat_delta: i64 = 0;

    let is_admin = is_org_admin_role(&snap.org_role);
    let is_owner = snap.org_role == "owner";
    let owner_count = snap.members.values().filter(|m| m.role == "owner").count();
    let mut owners_removed_or_demoted: BTreeSet<String> = BTreeSet::new();
    let mut group_adds: HashMap<String, usize> = HashMap::new();
    let mut group_removes: HashMap<String, usize> = HashMap::new();

    if raw_ops.is_empty() {
        refusals.push(PlanRefusal {
            op_index: None,
            code: "empty_plan",
            reason: "At least one operation is required in `ops`.".to_owned(),
        });
    } else if raw_ops.len() > MAX_OPS_PER_PLAN {
        refusals.push(PlanRefusal {
            op_index: None,
            code: "too_many_ops",
            reason: format!("A single org plan may contain at most {MAX_OPS_PER_PLAN} operations."),
        });
    }

    for (idx, mut raw) in raw_ops.into_iter().enumerate() {
        raw.op = raw.op.trim().to_owned();
        let op_name = raw.op.as_str();

        if is_tier_c_op(op_name) {
            refusals.push(PlanRefusal {
                op_index: Some(idx),
                code: "tier_c_human_only",
                reason: format!(
                    "Tier C operation `{op_name}` is hard-refused for agents and must be performed by a human session in the Sikemux web console."
                ),
            });
            continue;
        }

        if let Some(fixed_project) = project_only_id {
            if !matches!(op_name, "grant_set" | "grant_revoke") {
                refusals.push(PlanRefusal {
                    op_index: Some(idx),
                    code: "project_scope_only",
                    reason: format!(
                        "`org_project_access` can only plan `grant_set` and `grant_revoke` on its own project (got `{op_name}`)."
                    ),
                });
                continue;
            }
            match raw.project_id.as_deref().map(str::trim) {
                None | Some("") => {
                    raw.project_id = Some(fixed_project.to_owned());
                }
                Some(pid) if pid != fixed_project => {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "cross_project_forbidden",
                        reason: format!(
                            "`org_project_access` is strictly scoped to project `{fixed_project}` and cannot modify `{pid}`."
                        ),
                    });
                    continue;
                }
                Some(_) => {}
            }
        }

        match op_name {
            "group_create" => {
                if !is_admin {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "insufficient_permission",
                        reason: "Creating org groups requires org admin or owner role.".to_owned(),
                    });
                    continue;
                }
                let name = raw.name.as_deref().map(str::trim).unwrap_or_default();
                if name.is_empty() || name.len() > 80 {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "invalid_argument",
                        reason: "`group_create` requires a non-empty `name` (max 80 chars)."
                            .to_owned(),
                    });
                    continue;
                }
                let desc = format!("Create manual group \"{name}\"");
                diff.push(desc.clone());
                planned.push(PlannedOp {
                    index: idx,
                    op: raw.op.clone(),
                    tier: PlanTier::A,
                    description: desc,
                    raw,
                });
            }
            "group_rename" => {
                if !is_admin {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "insufficient_permission",
                        reason: "Renaming org groups requires org admin or owner role.".to_owned(),
                    });
                    continue;
                }
                let gid = raw.group_id.as_deref().map(str::trim).unwrap_or_default();
                let name = raw.name.as_deref().map(str::trim).unwrap_or_default();
                if gid.is_empty() || name.is_empty() || name.len() > 80 {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "invalid_argument",
                        reason:
                            "`group_rename` requires `groupId` and a non-empty `name` (max 80 chars)."
                                .to_owned(),
                    });
                    continue;
                }
                let Some(team) = snap.teams.get(gid) else {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "not_found",
                        reason: format!("Group `{gid}` not found."),
                    });
                    continue;
                };
                let desc = format!("Rename group \"{}\" (`{gid}`) to \"{name}\"", team.name);
                diff.push(desc.clone());
                planned.push(PlannedOp {
                    index: idx,
                    op: raw.op.clone(),
                    tier: PlanTier::A,
                    description: desc,
                    raw,
                });
            }
            "group_delete" => {
                if !is_admin {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "insufficient_permission",
                        reason: "Deleting org groups requires org admin or owner role.".to_owned(),
                    });
                    continue;
                }
                let gid = raw.group_id.as_deref().map(str::trim).unwrap_or_default();
                let Some(team) = snap.teams.get(gid) else {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "not_found",
                        reason: format!("Group `{gid}` not found."),
                    });
                    continue;
                };
                let has_blast = team.member_count > 0 || team.grant_count > 0;
                let op_tier = if has_blast { PlanTier::B } else { PlanTier::A };
                if op_tier == PlanTier::B {
                    tier = PlanTier::B;
                    warnings.push(format!(
                        "Deleting group \"{}\" (`{gid}`) affects {} member(s) and revokes {} project grant(s) (may also revoke PDEK vault access and shed leases).",
                        team.name, team.member_count, team.grant_count
                    ));
                }
                let desc = format!(
                    "Delete group \"{}\" (`{gid}`; {} member(s), {} grant(s))",
                    team.name, team.member_count, team.grant_count
                );
                diff.push(desc.clone());
                planned.push(PlannedOp {
                    index: idx,
                    op: raw.op.clone(),
                    tier: op_tier,
                    description: desc,
                    raw,
                });
            }
            "group_add_members" | "group_remove_members" => {
                let is_remove = op_name == "group_remove_members";
                if !is_admin {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "insufficient_permission",
                        reason: "Modifying group membership requires org admin or owner role."
                            .to_owned(),
                    });
                    continue;
                }
                let gid = raw.group_id.as_deref().map(str::trim).unwrap_or_default();
                let Some(team) = snap.teams.get(gid) else {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "not_found",
                        reason: format!("Group `{gid}` not found."),
                    });
                    continue;
                };
                if team.idp_managed {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "idp_managed_membership",
                        reason: format!(
                            "Group \"{}\" (`{gid}`) is IdP-managed; membership cannot be edited manually in Sikemux (update membership in your identity provider instead).",
                            team.name
                        ),
                    });
                    continue;
                }
                let ids = raw.resolved_member_ids();
                if ids.is_empty() {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "invalid_argument",
                        reason: format!(
                            "`{op_name}` requires at least one `memberId` or `memberIds`."
                        ),
                    });
                    continue;
                }
                let missing: Vec<&str> = ids
                    .iter()
                    .filter(|id| !snap.members.contains_key(id.as_str()))
                    .map(String::as_str)
                    .collect();
                if !missing.is_empty() {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "member_not_found",
                        reason: format!("Unknown org member(s): {}", missing.join(", ")),
                    });
                    continue;
                }
                let counter = if is_remove {
                    group_removes.entry(gid.to_owned()).or_insert(0)
                } else {
                    group_adds.entry(gid.to_owned()).or_insert(0)
                };
                *counter += ids.len();
                let bulk = *counter > BULK_MEMBER_THRESHOLD;
                let op_tier = if bulk { PlanTier::B } else { PlanTier::A };
                if op_tier == PlanTier::B {
                    tier = PlanTier::B;
                    warnings.push(format!(
                        "Bulk membership change ({} members > {BULK_MEMBER_THRESHOLD}) on group \"{}\" requires human approval.",
                        *counter, team.name
                    ));
                }
                if is_remove && team.grant_count > 0 {
                    warnings.push(format!(
                        "Removing {} member(s) from \"{}\" (`{}` project grant(s)) may revoke inherited PDEK vault access and shed leases.",
                        ids.len(),
                        team.name,
                        team.grant_count
                    ));
                }
                let names: Vec<String> = ids
                    .iter()
                    .map(|id| {
                        snap.members
                            .get(id)
                            .map(|m| format!("{} (`{id}`)", m.name))
                            .unwrap_or_else(|| format!("`{id}`"))
                    })
                    .collect();
                let verb = if is_remove { "Remove" } else { "Add" };
                let prep = if is_remove { "from" } else { "to" };
                let desc = format!(
                    "{verb} {} member(s) [{}] {prep} group \"{}\"",
                    ids.len(),
                    names.join(", "),
                    team.name
                );
                diff.push(desc.clone());
                planned.push(PlannedOp {
                    index: idx,
                    op: raw.op.clone(),
                    tier: op_tier,
                    description: desc,
                    raw,
                });
            }
            "grant_set" => {
                let pid = raw.project_id.as_deref().map(str::trim).unwrap_or_default();
                let Some(project) = snap.projects.get(pid) else {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "not_found",
                        reason: format!("Project `{pid}` not found in org catalog."),
                    });
                    continue;
                };
                if !project.can_manage && !is_admin {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "insufficient_permission",
                        reason: format!(
                            "You do not have `canManage` permission on project \"{}\" (`{pid}`).",
                            project.name
                        ),
                    });
                    continue;
                }
                let role = raw.role.as_deref().map(str::trim).unwrap_or_default();
                if !matches!(role, "viewer" | "contributor" | "lead") {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "invalid_argument",
                        reason:
                            "`grant_set` requires `role` in `viewer`, `contributor`, or `lead`."
                                .to_owned(),
                    });
                    continue;
                }
                let subject_norm = match raw.subject_type.as_deref().map(str::trim) {
                    Some("member") => "member",
                    Some("team" | "group") => "team",
                    None if raw.member_id.is_some() && raw.group_id.is_none() => "member",
                    None if raw.group_id.is_some() && raw.member_id.is_none() => "team",
                    _ => {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "invalid_argument",
                            reason: "`grant_set` requires `subjectType` (`member` or `team`/`group`) and matching `memberId` or `groupId`.".to_owned(),
                        });
                        continue;
                    }
                };
                raw.subject_type = Some(subject_norm.to_owned());
                let subject_label = if subject_norm == "member" {
                    let mid = raw.member_id.as_deref().map(str::trim).unwrap_or_default();
                    let Some(m) = snap.members.get(mid) else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "member_not_found",
                            reason: format!("Member `{mid}` not found in org."),
                        });
                        continue;
                    };
                    format!("member {} (`{mid}`)", m.name)
                } else {
                    let gid = raw.group_id.as_deref().map(str::trim).unwrap_or_default();
                    let Some(t) = snap.teams.get(gid) else {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "not_found",
                            reason: format!("Group `{gid}` not found in org."),
                        });
                        continue;
                    };
                    format!("group \"{}\" (`{gid}`)", t.name)
                };

                let existing_grant = snap
                    .project_grants
                    .get(pid)
                    .map(Vec::as_slice)
                    .unwrap_or(&[])
                    .iter()
                    .find(|g| {
                        g.subject_type == subject_norm
                            && if subject_norm == "member" {
                                g.member_id.as_deref() == raw.member_id.as_deref().map(str::trim)
                            } else {
                                g.team_id.as_deref() == raw.group_id.as_deref().map(str::trim)
                            }
                    });
                let touches_privileged_existing =
                    existing_grant.is_some_and(|g| g.role == "lead" || g.can_approve_production);
                let prod_approver = raw.can_approve_production == Some(true);
                let op_tier = if role == "lead" || prod_approver || touches_privileged_existing {
                    PlanTier::B
                } else {
                    PlanTier::A
                };
                if op_tier == PlanTier::B {
                    tier = PlanTier::B;
                }
                let prod_note = if prod_approver {
                    " + canApproveProduction"
                } else {
                    ""
                };
                let desc = format!(
                    "Grant `{role}`{prod_note} on project \"{}\" to {subject_label}",
                    project.name
                );
                diff.push(desc.clone());
                planned.push(PlannedOp {
                    index: idx,
                    op: raw.op.clone(),
                    tier: op_tier,
                    description: desc,
                    raw,
                });
            }
            "grant_revoke" => {
                let pid = raw.project_id.as_deref().map(str::trim).unwrap_or_default();
                let Some(project) = snap.projects.get(pid) else {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "not_found",
                        reason: format!("Project `{pid}` not found in org catalog."),
                    });
                    continue;
                };
                if !project.can_manage && !is_admin {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "insufficient_permission",
                        reason: format!(
                            "You do not have `canManage` permission on project \"{}\" (`{pid}`).",
                            project.name
                        ),
                    });
                    continue;
                }
                if let Some(st) = raw.subject_type.as_deref().map(str::trim) {
                    if st == "group" {
                        raw.subject_type = Some("team".to_owned());
                    }
                }
                let existing = snap
                    .project_grants
                    .get(pid)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let matched = existing.iter().find(|g| {
                    if let Some(gid) = raw
                        .grant_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        return g.id == gid;
                    }
                    let subject_matches = match raw.subject_type.as_deref() {
                        Some(st) => g.subject_type == st,
                        None => true,
                    };
                    let target_matches = match (
                        raw.member_id
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty()),
                        raw.group_id
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty()),
                    ) {
                        (Some(mid), _) => g.member_id.as_deref() == Some(mid),
                        (_, Some(tid)) => g.team_id.as_deref() == Some(tid),
                        _ => false,
                    };
                    subject_matches && target_matches
                });
                let Some(grant) = matched else {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "grant_not_found",
                        reason: format!(
                            "Matching grant not found on project \"{}\" (`{pid}`). Specify `grantId` or (`subjectType` + `memberId`/`groupId`).",
                            project.name
                        ),
                    });
                    continue;
                };
                let mut op_tier = PlanTier::A;
                if grant.role == "lead" || grant.can_approve_production {
                    op_tier = PlanTier::B;
                    let lead_count = existing.iter().filter(|g| g.role == "lead").count();
                    if grant.role == "lead" && lead_count <= 1 {
                        warnings.push(format!(
                            "Revoking the last explicit `lead` grant on project \"{}\" may be rejected by the server if no other lead remains.",
                            project.name
                        ));
                    }
                }
                if grant.subject_type == "team" {
                    if let Some(tid) = grant.team_id.as_deref() {
                        if let Some(team) = snap.teams.get(tid) {
                            if team.grant_count > 1 {
                                op_tier = PlanTier::B;
                                warnings.push(format!(
                                    "Group \"{}\" is attached to {} projects (> 1); revoking its grant requires human approval.",
                                    team.name, team.grant_count
                                ));
                            }
                        }
                    }
                }
                if op_tier == PlanTier::B {
                    tier = PlanTier::B;
                }
                warnings.push(format!(
                    "Revoking `{}` grant `{}` on project \"{}\" may rotate the project PDEK vault epoch and revoke shed leases.",
                    grant.role, grant.id, project.name
                ));
                raw.grant_id = Some(grant.id.clone());
                let desc = format!(
                    "Revoke `{}` grant (`{}`) on project \"{}\"",
                    grant.role, grant.id, project.name
                );
                diff.push(desc.clone());
                planned.push(PlannedOp {
                    index: idx,
                    op: raw.op.clone(),
                    tier: op_tier,
                    description: desc,
                    raw,
                });
            }
            "project_request_create" => {
                let kind = raw.kind.as_deref().map(str::trim).unwrap_or_default();
                if !matches!(kind, "create_project" | "attach_repo" | "access_project") {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "invalid_argument",
                        reason: "`project_request_create` requires `kind` in `create_project`, `attach_repo`, or `access_project`.".to_owned(),
                    });
                    continue;
                }
                if matches!(kind, "attach_repo" | "access_project")
                    && raw
                        .target_project_id
                        .as_deref()
                        .or(raw.project_id.as_deref())
                        .map(str::trim)
                        .unwrap_or_default()
                        .is_empty()
                {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "invalid_argument",
                        reason: format!(
                            "`project_request_create` (`{kind}`) requires `targetProjectId`."
                        ),
                    });
                    continue;
                }
                let desc = format!("File `{kind}` project request");
                diff.push(desc.clone());
                planned.push(PlannedOp {
                    index: idx,
                    op: raw.op.clone(),
                    tier: PlanTier::A,
                    description: desc,
                    raw,
                });
            }
            "project_request_cancel" => {
                let rid = raw.request_id.as_deref().map(str::trim).unwrap_or_default();
                let Some(req) = snap.project_requests.get(rid) else {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "not_found",
                        reason: format!("Project request `{rid}` not found."),
                    });
                    continue;
                };
                if req.status != "pending" {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "invalid_state",
                        reason: format!("Project request `{rid}` is `{}` (only `pending` requests can be cancelled).", req.status),
                    });
                    continue;
                }
                let desc = format!("Cancel pending `{}` project request `{rid}`", req.kind);
                diff.push(desc.clone());
                planned.push(PlannedOp {
                    index: idx,
                    op: raw.op.clone(),
                    tier: PlanTier::A,
                    description: desc,
                    raw,
                });
            }
            "project_request_approve" | "project_request_reject" => {
                let is_approve = op_name == "project_request_approve";
                let rid = raw.request_id.as_deref().map(str::trim).unwrap_or_default();
                let Some(req) = snap.project_requests.get(rid) else {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "not_found",
                        reason: format!("Project request `{rid}` not found."),
                    });
                    continue;
                };
                if req.status != "pending" {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "invalid_state",
                        reason: format!("Project request `{rid}` is already `{}`.", req.status),
                    });
                    continue;
                }
                if !req.can_decide && !is_admin {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "insufficient_permission",
                        reason: format!(
                            "You are not authorized to decide project request `{rid}`."
                        ),
                    });
                    continue;
                }
                tier = PlanTier::B;
                let verb = if is_approve { "Approve" } else { "Reject" };
                let desc = format!("{verb} `{}` project request `{rid}`", req.kind);
                diff.push(desc.clone());
                planned.push(PlannedOp {
                    index: idx,
                    op: raw.op.clone(),
                    tier: PlanTier::B,
                    description: desc,
                    raw,
                });
            }
            "repo_request_create" => {
                let target = raw.target.as_deref().map(str::trim).unwrap_or_default();
                if target.is_empty() {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "invalid_argument",
                        reason: "`repo_request_create` requires a non-empty `target`.".to_owned(),
                    });
                    continue;
                }
                let desc = format!("File repo access request for `{target}`");
                diff.push(desc.clone());
                planned.push(PlannedOp {
                    index: idx,
                    op: raw.op.clone(),
                    tier: PlanTier::A,
                    description: desc,
                    raw,
                });
            }
            "repo_request_approve" | "repo_request_deny" => {
                if !is_admin {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "insufficient_permission",
                        reason: "Deciding repo requests requires org admin or owner role."
                            .to_owned(),
                    });
                    continue;
                }
                let rid = raw.request_id.as_deref().map(str::trim).unwrap_or_default();
                let Some(req) = snap.repo_requests.get(rid) else {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "not_found",
                        reason: format!("Repo request `{rid}` not found."),
                    });
                    continue;
                };
                if req.status != "pending" {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "invalid_state",
                        reason: format!("Repo request `{rid}` is already `{}`.", req.status),
                    });
                    continue;
                }
                tier = PlanTier::B;
                let verb = if op_name == "repo_request_approve" {
                    "Approve"
                } else {
                    "Deny"
                };
                let desc = format!("{verb} repo request `{rid}` (`{}`)", req.target);
                diff.push(desc.clone());
                planned.push(PlannedOp {
                    index: idx,
                    op: raw.op.clone(),
                    tier: PlanTier::B,
                    description: desc,
                    raw,
                });
            }
            "invite_create" => {
                if !is_admin {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "insufficient_permission",
                        reason: "Inviting external users requires org admin or owner role."
                            .to_owned(),
                    });
                    continue;
                }
                let role = raw.role.as_deref().map(str::trim).unwrap_or("member");
                if !matches!(role, "owner" | "admin" | "member" | "guest") {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "invalid_argument",
                        reason:
                            "`invite_create` requires `role` in `owner`, `admin`, `member`, or `guest`."
                                .to_owned(),
                    });
                    continue;
                }
                if role == "owner" && !is_owner {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "insufficient_permission",
                        reason: "Only an org owner can create an `owner` invite.".to_owned(),
                    });
                    continue;
                }
                seat_delta += 1;
                let projected_held = snap.seats_held.saturating_add(seat_delta.max(0) as u64);
                if snap.seats_limit > 0 && projected_held > snap.seats_limit {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "seat_limit_reached",
                        reason: format!(
                            "Org seat limit reached ({}/{} seats held; cannot add +{} seat(s)). Add seats in web console billing first.",
                            snap.seats_held, snap.seats_limit, seat_delta
                        ),
                    });
                    continue;
                }
                tier = PlanTier::B;
                let recipient = raw
                    .email
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(mask_email)
                    .unwrap_or_else(|| "shareable invite link".to_owned());
                let seat_info = if snap.seats_limit > 0 {
                    format!(
                        "seatDelta: +1 ({} -> {} / {})",
                        snap.seats_held, projected_held, snap.seats_limit
                    )
                } else {
                    "seatDelta: +1".to_owned()
                };
                let desc = format!("Invite {recipient} as `{role}` ({seat_info})");
                diff.push(desc.clone());
                planned.push(PlannedOp {
                    index: idx,
                    op: raw.op.clone(),
                    tier: PlanTier::B,
                    description: desc,
                    raw,
                });
            }
            "invite_revoke" => {
                if !is_admin {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "insufficient_permission",
                        reason: "Revoking org invites requires org admin or owner role.".to_owned(),
                    });
                    continue;
                }
                let iid = raw.invite_id.as_deref().map(str::trim).unwrap_or_default();
                let Some(inv) = snap.invites.get(iid) else {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "not_found",
                        reason: format!("Pending invite `{iid}` not found."),
                    });
                    continue;
                };
                tier = PlanTier::B;
                let desc = format!("Revoke `{}` invite `{iid}`", inv.role);
                diff.push(desc.clone());
                planned.push(PlannedOp {
                    index: idx,
                    op: raw.op.clone(),
                    tier: PlanTier::B,
                    description: desc,
                    raw,
                });
            }
            "member_role_set" => {
                if !is_admin {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "insufficient_permission",
                        reason: "Changing org member roles requires org admin or owner role."
                            .to_owned(),
                    });
                    continue;
                }
                let mid = raw.member_id.as_deref().map(str::trim).unwrap_or_default();
                let new_role = raw.role.as_deref().map(str::trim).unwrap_or_default();
                if !matches!(new_role, "owner" | "admin" | "member" | "guest") {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "invalid_argument",
                        reason: "`member_role_set` requires `role` in `owner`, `admin`, `member`, or `guest`.".to_owned(),
                    });
                    continue;
                }
                let Some(member) = snap.members.get(mid) else {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "member_not_found",
                        reason: format!("Org member `{mid}` not found."),
                    });
                    continue;
                };
                if (member.role == "owner" || new_role == "owner") && !is_owner {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "insufficient_permission",
                        reason: "Only an org owner can promote or demote an `owner`.".to_owned(),
                    });
                    continue;
                }
                if member.role == "owner" && new_role != "owner" {
                    owners_removed_or_demoted.insert(mid.to_owned());
                    if owner_count <= owners_removed_or_demoted.len() {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "last_owner_guard",
                            reason: "Cannot demote the last org owner.".to_owned(),
                        });
                        continue;
                    }
                }
                tier = PlanTier::B;
                let desc = format!(
                    "Change org role of {} (`{mid}`) from `{}` to `{new_role}`",
                    member.name, member.role
                );
                diff.push(desc.clone());
                planned.push(PlannedOp {
                    index: idx,
                    op: raw.op.clone(),
                    tier: PlanTier::B,
                    description: desc,
                    raw,
                });
            }
            "member_remove" => {
                if !is_admin {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "insufficient_permission",
                        reason: "Offboarding org members requires org admin or owner role."
                            .to_owned(),
                    });
                    continue;
                }
                let mid = raw.member_id.as_deref().map(str::trim).unwrap_or_default();
                let Some(member) = snap.members.get(mid) else {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "member_not_found",
                        reason: format!("Org member `{mid}` not found."),
                    });
                    continue;
                };
                if member.you {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "tier_c_human_only",
                        reason: "Leaving an org yourself is a Tier C action and must be done in the web console.".to_owned(),
                    });
                    continue;
                }
                if member.role == "owner" {
                    if !is_owner {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "insufficient_permission",
                            reason: "Only an org owner can remove another `owner`.".to_owned(),
                        });
                        continue;
                    }
                    owners_removed_or_demoted.insert(mid.to_owned());
                    if owner_count <= owners_removed_or_demoted.len() {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "last_owner_guard",
                            reason: "Cannot remove the last org owner.".to_owned(),
                        });
                        continue;
                    }
                }
                tier = PlanTier::B;
                warnings.push(format!(
                    "Offboarding {} (`{mid}`) revokes all org project grants, PDEK vault access, and active shed leases.",
                    member.name
                ));
                let desc = format!(
                    "Offboard {} (`{mid}`, role `{}`) from org",
                    member.name, member.role
                );
                diff.push(desc.clone());
                planned.push(PlannedOp {
                    index: idx,
                    op: raw.op.clone(),
                    tier: PlanTier::B,
                    description: desc,
                    raw,
                });
            }
            "project_break_glass" => {
                if !is_admin {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "insufficient_permission",
                        reason: "Break-glass project join requires org admin or owner role."
                            .to_owned(),
                    });
                    continue;
                }
                let pid = raw.project_id.as_deref().map(str::trim).unwrap_or_default();
                let reason = raw.reason.as_deref().map(str::trim).unwrap_or_default();
                if pid.is_empty() || reason.chars().count() < 5 {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "invalid_argument",
                        reason: "`project_break_glass` requires `projectId` and an explicit `reason` (at least 5 characters).".to_owned(),
                    });
                    continue;
                }
                tier = PlanTier::B;
                let pname = snap
                    .projects
                    .get(pid)
                    .map(|p| p.name.as_str())
                    .unwrap_or(pid);
                warnings.push(format!(
                    "Break-glass join on \"{pname}\" (`{pid}`) writes a high-severity audit event visible to org owners."
                ));
                let desc = format!(
                    "Break-glass join project \"{pname}\" (`{pid}`): {}",
                    crate::text::clipped(&crate::text::one_line(reason), 120)
                );
                diff.push(desc.clone());
                planned.push(PlannedOp {
                    index: idx,
                    op: raw.op.clone(),
                    tier: PlanTier::B,
                    description: desc,
                    raw,
                });
            }
            unknown => {
                refusals.push(PlanRefusal {
                    op_index: Some(idx),
                    code: "unknown_op",
                    reason: format!("Unknown org operation `{unknown}`."),
                });
            }
        }
    }

    PlanEvaluation {
        tier,
        ops: planned,
        diff,
        warnings,
        refusals,
        seat_delta,
        state_revision: snap.state_revision.clone(),
        scope,
    }
}

pub(crate) async fn execute_ops(http: &OrgHttp, ops: &[PlannedOp]) -> Result<Vec<Value>, String> {
    let mut results = Vec::with_capacity(ops.len());
    for item in ops {
        let raw = &item.raw;
        let outcome = match raw.op.as_str() {
            "group_create" => {
                let name = raw.name.as_deref().unwrap_or_default().trim();
                let path = http.v1_org_path("/teams");
                http.post(&path, Some(json!({ "name": name }))).await?
            }
            "group_rename" => {
                let gid = OrgHttp::segment("groupId", raw.group_id.as_deref().unwrap_or_default())?;
                let name = raw.name.as_deref().unwrap_or_default().trim();
                let path = http.v1_org_path(&format!("/teams/{gid}/name"));
                http.post(&path, Some(json!({ "name": name }))).await?
            }
            "group_delete" => {
                let gid = OrgHttp::segment("groupId", raw.group_id.as_deref().unwrap_or_default())?;
                let path = http.v1_org_path(&format!("/teams/{gid}"));
                http.delete(&path, None).await?
            }
            "group_add_members" => {
                let gid = OrgHttp::segment("groupId", raw.group_id.as_deref().unwrap_or_default())?;
                let ids = raw.resolved_member_ids();
                let mut added = Vec::with_capacity(ids.len());
                for mid in ids {
                    let mid_seg = OrgHttp::segment("memberId", &mid)?;
                    let path = http.v1_org_path(&format!("/teams/{gid}/members/{mid_seg}"));
                    http.put(&path, None).await?;
                    added.push(mid);
                }
                json!({ "groupId": gid, "added": added })
            }
            "group_remove_members" => {
                let gid = OrgHttp::segment("groupId", raw.group_id.as_deref().unwrap_or_default())?;
                let ids = raw.resolved_member_ids();
                let mut removed = Vec::with_capacity(ids.len());
                for mid in ids {
                    let mid_seg = OrgHttp::segment("memberId", &mid)?;
                    let path = http.v1_org_path(&format!("/teams/{gid}/members/{mid_seg}"));
                    http.delete(&path, None).await?;
                    removed.push(mid);
                }
                json!({ "groupId": gid, "removed": removed })
            }
            "grant_set" => {
                let pid =
                    OrgHttp::segment("projectId", raw.project_id.as_deref().unwrap_or_default())?;
                let subject_type = raw.subject_type.as_deref().unwrap_or("member");
                let mut body = serde_json::Map::new();
                body.insert("subjectType".into(), json!(subject_type));
                body.insert(
                    "role".into(),
                    json!(raw.role.as_deref().unwrap_or("viewer")),
                );
                if subject_type == "member" {
                    body.insert(
                        "memberId".into(),
                        json!(raw.member_id.as_deref().unwrap_or_default().trim()),
                    );
                } else {
                    body.insert(
                        "teamId".into(),
                        json!(raw.group_id.as_deref().unwrap_or_default().trim()),
                    );
                }
                if let Some(prod) = raw.can_approve_production {
                    body.insert("canApproveProduction".into(), json!(prod));
                }
                let path = http.ee_org_path(&format!("/projects/{pid}/grants"));
                http.put(&path, Some(Value::Object(body))).await?
            }
            "grant_revoke" => {
                let pid =
                    OrgHttp::segment("projectId", raw.project_id.as_deref().unwrap_or_default())?;
                if let Some(grant_id) = raw
                    .grant_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let gid = OrgHttp::segment("grantId", grant_id)?;
                    let path = http.ee_org_path(&format!("/projects/{pid}/grants/{gid}"));
                    http.delete(&path, None).await?
                } else {
                    let mut body = serde_json::Map::new();
                    if let Some(st) = raw.subject_type.as_deref() {
                        body.insert("subjectType".into(), json!(st));
                    }
                    if let Some(mid) = raw.member_id.as_deref() {
                        body.insert("memberId".into(), json!(mid.trim()));
                    }
                    if let Some(tid) = raw.group_id.as_deref() {
                        body.insert("teamId".into(), json!(tid.trim()));
                    }
                    let path = http.ee_org_path(&format!("/projects/{pid}/grants"));
                    http.delete(&path, Some(Value::Object(body))).await?
                }
            }
            "project_request_create" => {
                let mut body = serde_json::Map::new();
                body.insert(
                    "kind".into(),
                    json!(raw.kind.as_deref().unwrap_or_default().trim()),
                );
                if let Some(v) = raw
                    .target_project_id
                    .as_deref()
                    .or(raw.project_id.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    body.insert("targetProjectId".into(), json!(v));
                }
                if let Some(v) = raw.slug.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    body.insert("slug".into(), json!(v));
                }
                if let Some(v) = raw.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    body.insert("name".into(), json!(v));
                }
                if let Some(v) = raw.description.as_deref() {
                    body.insert("description".into(), json!(v));
                }
                if let Some(v) = raw.default_access.as_deref() {
                    body.insert("defaultAccess".into(), json!(v));
                }
                if let Some(v) = raw.discoverable {
                    body.insert("discoverable".into(), json!(v));
                }
                if !raw.repos.is_empty() {
                    body.insert("repos".into(), json!(raw.repos));
                }
                if let Some(v) = raw.requested_role.as_deref() {
                    body.insert("requestedRole".into(), json!(v));
                }
                if let Some(v) = raw.reason.as_deref() {
                    body.insert("reason".into(), json!(v));
                }
                let path = http.ee_org_path("/project-requests");
                http.post(&path, Some(Value::Object(body))).await?
            }
            "project_request_cancel" => {
                let rid =
                    OrgHttp::segment("requestId", raw.request_id.as_deref().unwrap_or_default())?;
                let body = raw
                    .decision_note
                    .as_deref()
                    .map(|n| json!({ "decisionNote": n }))
                    .unwrap_or_else(|| json!({}));
                let path = http.ee_org_path(&format!("/project-requests/{rid}/cancel"));
                http.post(&path, Some(body)).await?
            }
            "project_request_approve" => {
                let rid =
                    OrgHttp::segment("requestId", raw.request_id.as_deref().unwrap_or_default())?;
                let mut body = serde_json::Map::new();
                if let Some(v) = raw.decision_note.as_deref() {
                    body.insert("decisionNote".into(), json!(v));
                }
                if let Some(v) = raw.role_override.as_deref() {
                    body.insert("roleOverride".into(), json!(v));
                }
                if let Some(v) = raw.add_repo_rules {
                    body.insert("addRepoRules".into(), json!(v));
                }
                if let Some(v) = raw.resolution_kind.as_deref() {
                    body.insert("resolutionKind".into(), json!(v));
                }
                if let Some(v) = raw.target_project_id.as_deref() {
                    body.insert("targetProjectId".into(), json!(v));
                }
                if let Some(v) = raw.name.as_deref() {
                    body.insert("name".into(), json!(v));
                }
                if let Some(v) = raw.slug.as_deref() {
                    body.insert("slug".into(), json!(v));
                }
                if let Some(v) = raw.description.as_deref() {
                    body.insert("description".into(), json!(v));
                }
                if let Some(v) = raw.default_access.as_deref() {
                    body.insert("defaultAccess".into(), json!(v));
                }
                if let Some(v) = raw.discoverable {
                    body.insert("discoverable".into(), json!(v));
                }
                if !raw.repos.is_empty() {
                    body.insert("repos".into(), json!(raw.repos));
                }
                let path = http.ee_org_path(&format!("/project-requests/{rid}/approve"));
                http.post(&path, Some(Value::Object(body))).await?
            }
            "project_request_reject" => {
                let rid =
                    OrgHttp::segment("requestId", raw.request_id.as_deref().unwrap_or_default())?;
                let body = raw
                    .decision_note
                    .as_deref()
                    .map(|n| json!({ "decisionNote": n }))
                    .unwrap_or_else(|| json!({}));
                let path = http.ee_org_path(&format!("/project-requests/{rid}/reject"));
                http.post(&path, Some(body)).await?
            }
            "repo_request_create" => {
                let target = raw.target.as_deref().unwrap_or_default().trim();
                let path = http.v1_org_path("/repo-requests");
                http.post(&path, Some(json!({ "target": target }))).await?
            }
            "repo_request_approve" => {
                let rid =
                    OrgHttp::segment("requestId", raw.request_id.as_deref().unwrap_or_default())?;
                let path = http.v1_org_path(&format!("/repo-requests/{rid}/approve"));
                http.post(&path, Some(json!({}))).await?
            }
            "repo_request_deny" => {
                let rid =
                    OrgHttp::segment("requestId", raw.request_id.as_deref().unwrap_or_default())?;
                let path = http.v1_org_path(&format!("/repo-requests/{rid}/deny"));
                http.post(&path, Some(json!({}))).await?
            }
            "invite_create" => {
                let mut body = serde_json::Map::new();
                body.insert(
                    "role".into(),
                    json!(raw.role.as_deref().unwrap_or("member").trim()),
                );
                if let Some(email) = raw
                    .email
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    body.insert("email".into(), json!(email));
                }
                let path = http.v1_org_path("/invites");
                let mut resp = http.post(&path, Some(Value::Object(body))).await?;
                // Redact raw invite email in tool result (Rule #15); keep inviteId/role/link.
                if let Some(inv) = resp.get_mut("invite").and_then(Value::as_object_mut) {
                    if let Some(email) = inv
                        .remove("email")
                        .and_then(|v| v.as_str().map(str::to_owned))
                    {
                        inv.insert("emailMasked".into(), json!(mask_email(&email)));
                    }
                }
                resp
            }
            "invite_revoke" => {
                let iid =
                    OrgHttp::segment("inviteId", raw.invite_id.as_deref().unwrap_or_default())?;
                let path = http.v1_org_path(&format!("/invites/{iid}"));
                http.delete(&path, None).await?
            }
            "member_role_set" => {
                let mid =
                    OrgHttp::segment("memberId", raw.member_id.as_deref().unwrap_or_default())?;
                let role = raw.role.as_deref().unwrap_or("member").trim();
                let path = http.v1_org_path(&format!("/members/{mid}/role"));
                http.put(&path, Some(json!({ "role": role }))).await?
            }
            "member_remove" => {
                let mid =
                    OrgHttp::segment("memberId", raw.member_id.as_deref().unwrap_or_default())?;
                let path = http.v1_org_path(&format!("/members/{mid}"));
                http.delete(&path, None).await?
            }
            "project_break_glass" => {
                let pid =
                    OrgHttp::segment("projectId", raw.project_id.as_deref().unwrap_or_default())?;
                let reason = raw.reason.as_deref().unwrap_or_default().trim();
                let path = http.ee_org_path(&format!("/projects/{pid}/break-glass"));
                http.post(&path, Some(json!({ "reason": reason }))).await?
            }
            other => return Err(format!("Unsupported org operation `{other}`.")),
        };
        results.push(json!({
            "index": item.index,
            "op": item.op,
            "description": item.description,
            "result": outcome,
        }));
    }
    Ok(results)
}
