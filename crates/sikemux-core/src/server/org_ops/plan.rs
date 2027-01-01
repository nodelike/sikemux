//! Plan validation, safety tier classification (Tier A / Tier B / Tier C), live snapshot
//! TOCTOU hashing (`stateRevision`), blast-radius inspection, and operation execution for
//! `org.plan` / `org.apply` and scoped `org.project.access`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::http::{mask_email, OrgHttp};

pub(crate) const MAX_OPS_PER_PLAN: usize = 32;
pub(crate) const BULK_MEMBER_THRESHOLD: usize = 5;
const SHED_ENROLL_MIN_TTL_SECS: u64 = 60;
const SHED_ENROLL_MAX_TTL_SECS: u64 = 3_600;
const LEASE_MIN_TTL_MS: u64 = 5_000;
const LEASE_MAX_TTL_MS: u64 = 300_000;
const FED_MIN_TTL_SECS: u64 = 60;
const FED_MAX_TTL_SECS: u64 = 30 * 24 * 60 * 60;
const FED_MIN_DAILY_WAKES: u64 = 1;
const FED_MAX_DAILY_WAKES: u64 = 500;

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
    #[serde(default, rename = "ref")]
    pub ref_name: Option<String>,
    #[serde(default, alias = "teamId")]
    pub group_id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, alias = "userId")]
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
    #[serde(default)]
    pub shed_id: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub ttl_secs: Option<u64>,
    #[serde(default)]
    pub ttl_ms: Option<u64>,
    #[serde(default)]
    pub project_identity: Option<String>,
    #[serde(default)]
    pub holder_host: Option<String>,
    #[serde(default)]
    pub holder_name: Option<String>,
    #[serde(default)]
    pub active_runs: Option<u64>,
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub rule_id: Option<String>,
    #[serde(default)]
    pub connection_id: Option<String>,
    #[serde(default)]
    pub federation_id: Option<String>,
    #[serde(default)]
    pub invite_token: Option<String>,
    #[serde(default)]
    pub project_binding: Option<Value>,
    #[serde(default)]
    pub allowed_caps: Vec<String>,
    #[serde(default)]
    pub max_daily_wakes: Option<u64>,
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
    pub include_sheds: bool,
    pub include_leases: bool,
    pub include_pending_devices: bool,
    pub include_repo_rules: bool,
    pub include_org_policy: bool,
    pub include_git_connections: bool,
    pub include_federations: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct OrgSnapshot {
    pub org_role: String,
    pub seats_held: u64,
    pub seats_limit: u64,
    pub org_policy_rule_adding: Option<String>,
    pub teams: BTreeMap<String, TeamInfo>,
    pub members: BTreeMap<String, MemberInfo>,
    pub projects: BTreeMap<String, ProjectInfo>,
    pub project_grants: BTreeMap<String, Vec<GrantInfo>>,
    pub invites: BTreeMap<String, InviteInfo>,
    pub project_requests: BTreeMap<String, ProjectRequestInfo>,
    pub repo_requests: BTreeMap<String, RepoRequestInfo>,
    pub sheds: BTreeMap<String, ShedInfo>,
    pub leases: BTreeMap<String, LeaseInfo>,
    pub pending_devices: BTreeMap<String, PendingDeviceInfo>,
    pub repo_rules: BTreeMap<String, RepoRuleInfo>,
    pub git_connections: BTreeMap<String, GitConnectionInfo>,
    pub federations: BTreeMap<String, FederationInfo>,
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

#[derive(Clone, Debug, Serialize)]
pub(crate) struct ShedInfo {
    pub shed_id: String,
    pub name: String,
    pub status: String,
    pub active_runs: u64,
    pub min_revocation_epoch: u64,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct LeaseInfo {
    pub project_identity: String,
    pub holder_host: String,
    pub holder_name: String,
    pub fencing_epoch: u64,
    pub expires_at_ms: u64,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct PendingDeviceInfo {
    pub id: String,
    pub label: String,
    pub user_id: String,
    pub status: String,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct RepoRuleInfo {
    pub id: String,
    pub kind: String,
    pub host: String,
    pub owner: String,
    pub repo: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct GitConnectionInfo {
    pub id: String,
    pub provider: String,
    pub label: String,
    pub status: String,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct FederationInfo {
    pub id: String,
    pub status: String,
    pub label: String,
    pub initiator_org_id: String,
    pub acceptor_org_id: Option<String>,
    pub revocation_epoch: u64,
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
            | "audit_clear"
            | "audit_modify"
            | "idp_config"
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
            "shed_enroll_token_create" | "shed_revoke" | "shed_revoke_member" => {
                scope.include_sheds = true;
            }
            "lease_takeover" => {
                scope.include_leases = true;
            }
            "device_approve" | "device_reject" | "device_revoke" => {
                scope.include_pending_devices = true;
            }
            "repo_rule_add" => {
                scope.include_repo_rules = true;
                scope.include_org_policy = true;
            }
            "repo_rule_remove" => {
                scope.include_repo_rules = true;
            }
            "git_connection_delete" => {
                scope.include_git_connections = true;
            }
            "federation_create" | "federation_accept" | "federation_revoke" => {
                scope.include_federations = true;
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
                sikemux_base::sort::by(&mut grants, |a, b| a.id.cmp(&b.id));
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

    let sheds_path = http.ee_org_path("/sheds");
    let leases_path = http.ee_org_path("/leases");
    let devices_path = http.ee_org_path("/devices/pending");
    let repos_path = http.v1_org_path("/repos");
    let policy_path = http.v1_org_path("/policy");
    let git_path = http.ee_org_path("/git-connections");
    let fed_path = http.ee_org_path("/federations");

    let (sheds_res, leases_res, devices_res, repos_res, policy_res, git_res, fed_res) = tokio::join!(
        async {
            if scope.include_sheds {
                http.get(&sheds_path).await.ok()
            } else {
                None
            }
        },
        async {
            if scope.include_leases {
                http.get(&leases_path).await.ok()
            } else {
                None
            }
        },
        async {
            if scope.include_pending_devices && is_org_admin_role(&snap.org_role) {
                http.get(&devices_path).await.ok()
            } else {
                None
            }
        },
        async {
            if scope.include_repo_rules {
                http.get(&repos_path).await.ok()
            } else {
                None
            }
        },
        async {
            if scope.include_org_policy {
                http.get(&policy_path).await.ok()
            } else {
                None
            }
        },
        async {
            if scope.include_git_connections && is_org_admin_role(&snap.org_role) {
                http.get(&git_path).await.ok()
            } else {
                None
            }
        },
        async {
            if scope.include_federations {
                http.get(&fed_path).await.ok()
            } else {
                None
            }
        },
    );

    if let Some(resp) = sheds_res {
        if let Some(sheds) = resp.get("sheds").and_then(Value::as_array) {
            for shed in sheds {
                let Some(id) = shed.get("shedId").and_then(Value::as_str) else {
                    continue;
                };
                snap.sheds.insert(
                    id.to_owned(),
                    ShedInfo {
                        shed_id: id.to_owned(),
                        name: shed
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or(id)
                            .to_owned(),
                        status: shed
                            .get("status")
                            .and_then(Value::as_str)
                            .unwrap_or("active")
                            .to_owned(),
                        active_runs: shed.get("activeRuns").and_then(Value::as_u64).unwrap_or(0),
                        min_revocation_epoch: shed
                            .get("minRevocationEpoch")
                            .and_then(Value::as_u64)
                            .unwrap_or(0),
                    },
                );
            }
        }
    }

    if let Some(resp) = leases_res {
        if let Some(leases) = resp.get("leases").and_then(Value::as_array) {
            for lease in leases {
                let Some(identity) = lease.get("projectIdentity").and_then(Value::as_str) else {
                    continue;
                };
                let holder_host = lease
                    .get("holderHost")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                snap.leases.insert(
                    identity.to_owned(),
                    LeaseInfo {
                        project_identity: identity.to_owned(),
                        holder_name: lease
                            .get("holderName")
                            .and_then(Value::as_str)
                            .unwrap_or(&holder_host)
                            .to_owned(),
                        holder_host,
                        fencing_epoch: lease
                            .get("fencingEpoch")
                            .and_then(Value::as_u64)
                            .unwrap_or(0),
                        expires_at_ms: lease
                            .get("expiresAtMs")
                            .and_then(Value::as_u64)
                            .unwrap_or(0),
                    },
                );
            }
        }
    }

    if let Some(resp) = devices_res {
        if let Some(devices) = resp.get("devices").and_then(Value::as_array) {
            for device in devices {
                let Some(id) = device
                    .get("id")
                    .or_else(|| device.get("deviceId"))
                    .and_then(Value::as_str)
                else {
                    continue;
                };
                let label = device
                    .get("name")
                    .or_else(|| device.get("deviceName"))
                    .or_else(|| device.get("label"))
                    .and_then(Value::as_str)
                    .unwrap_or(id)
                    .to_owned();
                snap.pending_devices.insert(
                    id.to_owned(),
                    PendingDeviceInfo {
                        id: id.to_owned(),
                        label,
                        user_id: device
                            .get("userId")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        status: device
                            .get("status")
                            .and_then(Value::as_str)
                            .unwrap_or("pending")
                            .to_owned(),
                    },
                );
            }
        }
    }

    if let Some(resp) = repos_res {
        if let Some(rules) = resp.get("rules").and_then(Value::as_array) {
            for rule in rules {
                let Some(id) = rule.get("id").and_then(Value::as_str) else {
                    continue;
                };
                snap.repo_rules.insert(
                    id.to_owned(),
                    RepoRuleInfo {
                        id: id.to_owned(),
                        kind: rule
                            .get("kind")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        host: rule
                            .get("host")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        owner: rule
                            .get("owner")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        repo: rule.get("repo").and_then(Value::as_str).map(str::to_owned),
                    },
                );
            }
        }
    }

    if let Some(resp) = policy_res {
        snap.org_policy_rule_adding = resp
            .get("ruleAdding")
            .and_then(Value::as_str)
            .map(str::to_owned);
    }

    if let Some(resp) = git_res {
        if let Some(connections) = resp.get("connections").and_then(Value::as_array) {
            for conn in connections {
                let Some(id) = conn.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let label = conn
                    .get("label")
                    .or_else(|| conn.get("name"))
                    .or_else(|| conn.get("accountLogin"))
                    .and_then(Value::as_str)
                    .unwrap_or(id)
                    .to_owned();
                snap.git_connections.insert(
                    id.to_owned(),
                    GitConnectionInfo {
                        id: id.to_owned(),
                        provider: conn
                            .get("provider")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown")
                            .to_owned(),
                        label,
                        status: conn
                            .get("status")
                            .and_then(Value::as_str)
                            .unwrap_or("active")
                            .to_owned(),
                    },
                );
            }
        }
    }

    if let Some(resp) = fed_res {
        if let Some(feds) = resp.get("federations").and_then(Value::as_array) {
            for fed in feds {
                let Some(id) = fed.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let label = fed
                    .pointer("/initiator/label")
                    .or_else(|| fed.pointer("/acceptor/label"))
                    .and_then(Value::as_str)
                    .unwrap_or(id)
                    .to_owned();
                snap.federations.insert(
                    id.to_owned(),
                    FederationInfo {
                        id: id.to_owned(),
                        status: fed
                            .get("status")
                            .and_then(Value::as_str)
                            .unwrap_or("pending")
                            .to_owned(),
                        label,
                        initiator_org_id: fed
                            .pointer("/initiator/orgId")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        acceptor_org_id: fed
                            .pointer("/acceptor/orgId")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        revocation_epoch: fed
                            .get("revocationEpoch")
                            .and_then(Value::as_u64)
                            .unwrap_or(0),
                    },
                );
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
        "orgPolicyRuleAdding": snap.org_policy_rule_adding,
        "teams": snap.teams,
        "members": snap.members,
        "projects": snap.projects,
        "projectGrants": snap.project_grants,
        "invites": snap.invites,
        "projectRequests": snap.project_requests,
        "repoRequests": snap.repo_requests,
        "sheds": snap.sheds,
        "leases": snap.leases,
        "pendingDevices": snap.pending_devices,
        "repoRules": snap.repo_rules,
        "gitConnections": snap.git_connections,
        "federations": snap.federations,
    });
    let bytes = serde_json::to_vec(&payload).unwrap_or_default();
    let digest = Sha256::digest(&bytes);
    let prefix = digest.get(..12).unwrap_or(digest.as_slice());
    format!("orgrev_{}", hex::encode(prefix))
}

fn validate_project_binding(raw: Option<&Value>) -> Result<(String, String), String> {
    let Some(obj) = raw.and_then(Value::as_object) else {
        return Err("`projectBinding` must be an object with `kind` and `value`.".to_owned());
    };
    let kind = obj
        .get("kind")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    let value = obj
        .get("value")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    match kind {
        "repoHash" => {
            let valid_hex = value.len() == 64
                && value
                    .bytes()
                    .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'));
            if !valid_hex {
                return Err(
                    "`projectBinding.value` for `repoHash` must be a 64-character lowercase hex SHA-256 hash."
                        .to_owned(),
                );
            }
            Ok((kind.to_owned(), value.to_owned()))
        }
        "projectUid" => {
            if value.is_empty() || value.len() > 256 {
                return Err(
                    "`projectBinding.value` for `projectUid` must be 1..=256 characters."
                        .to_owned(),
                );
            }
            Ok((kind.to_owned(), value.to_owned()))
        }
        _ => Err("`projectBinding.kind` must be `repoHash` or `projectUid`.".to_owned()),
    }
}

fn validate_federation_caps(raw: &[String]) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for cap in raw {
        let trimmed = cap.trim();
        if !matches!(trimmed, "read" | "ask" | "a2a") {
            return Err(format!(
                "Unsupported federation capability `{trimmed}` (allowed: `read`, `ask`, `a2a`)."
            ));
        }
        if seen.insert(trimmed.to_owned()) {
            out.push(trimmed.to_owned());
        }
    }
    Ok(out)
}

#[derive(Clone, Debug)]
struct PlannedGroupRef {
    name: String,
    member_count: u64,
    grant_count: u64,
    deleted: bool,
}

enum ResolvedGroupRef {
    Existing(TeamInfo),
    Planned {
        ref_key: String,
        name: String,
        member_count: u64,
        grant_count: u64,
    },
}

fn is_ref_id(raw: &str) -> bool {
    raw.starts_with('$')
}

fn normalize_and_validate_ref(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let name = trimmed.strip_prefix('$').unwrap_or(trimmed);
    if name.is_empty() || name.len() > 64 {
        return Err(
            "`ref` must be 1..=64 ASCII alphanumeric, `_`, or `-` characters (optional leading `$`)."
                .to_owned(),
        );
    }
    if !name
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
    {
        return Err(format!(
            "Invalid `ref` `{trimmed}`: only ASCII letters, digits, `_`, and `-` are allowed."
        ));
    }
    Ok(format!("${name}"))
}

fn resolve_group_ref_for_plan(
    gid: &str,
    idx: usize,
    snap: &OrgSnapshot,
    planned_group_refs: &HashMap<String, PlannedGroupRef>,
    declared_refs: &HashMap<String, usize>,
) -> Result<ResolvedGroupRef, PlanRefusal> {
    if is_ref_id(gid) {
        let normalized = match normalize_and_validate_ref(gid) {
            Ok(key) => key,
            Err(reason) => {
                return Err(PlanRefusal {
                    op_index: Some(idx),
                    code: "invalid_ref",
                    reason,
                });
            }
        };
        if let Some(planned) = planned_group_refs.get(&normalized) {
            if planned.deleted {
                return Err(PlanRefusal {
                    op_index: Some(idx),
                    code: "not_found",
                    reason: format!(
                        "Group `{normalized}` was already deleted earlier in this plan."
                    ),
                });
            }
            return Ok(ResolvedGroupRef::Planned {
                ref_key: normalized,
                name: planned.name.clone(),
                member_count: planned.member_count,
                grant_count: planned.grant_count,
            });
        }
        return Err(match declared_refs.get(&normalized) {
            Some(&decl_idx) if decl_idx == idx => PlanRefusal {
                op_index: Some(idx),
                code: "cyclic_ref",
                reason: format!("Operation cannot reference its own `ref` `{normalized}`."),
            },
            Some(&decl_idx) if decl_idx > idx => PlanRefusal {
                op_index: Some(idx),
                code: "forward_ref",
                reason: format!(
                    "Forward `$ref` `{normalized}` is declared at step #{} (declare `group_create` with `ref` before referencing it).",
                    decl_idx + 1
                ),
            },
            Some(&decl_idx) => PlanRefusal {
                op_index: Some(idx),
                code: "ref_producer_refused",
                reason: format!(
                    "Upstream `group_create` for `{normalized}` (step #{}) was refused.",
                    decl_idx + 1
                ),
            },
            None => PlanRefusal {
                op_index: Some(idx),
                code: "unknown_ref",
                reason: format!(
                    "Unknown `$ref` `{normalized}` (declare it with `ref` on an earlier `group_create`)."
                ),
            },
        });
    }
    snap.teams
        .get(gid)
        .cloned()
        .map(ResolvedGroupRef::Existing)
        .ok_or_else(|| PlanRefusal {
            op_index: Some(idx),
            code: "not_found",
            reason: format!("Group `{gid}` not found."),
        })
}

fn resolve_ref_or_id(raw: &str, ref_ids: &HashMap<String, String>) -> Result<String, String> {
    let trimmed = raw.trim();
    if is_ref_id(trimmed) {
        let key = normalize_and_validate_ref(trimmed)?;
        ref_ids
            .get(&key)
            .cloned()
            .ok_or_else(|| format!("Unresolved `$ref` `{key}` during apply."))
    } else {
        Ok(trimmed.to_owned())
    }
}

fn extract_created_group_id(resp: &Value) -> Option<String> {
    resp.get("id")
        .or_else(|| resp.pointer("/team/id"))
        .or_else(|| resp.pointer("/group/id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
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

    let mut declared_refs: HashMap<String, usize> = HashMap::new();
    for (idx, op) in raw_ops.iter().enumerate() {
        if op.op.trim() == "group_create" {
            if let Some(raw_ref) = op
                .ref_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if let Ok(key) = normalize_and_validate_ref(raw_ref) {
                    declared_refs.entry(key).or_insert(idx);
                }
            }
        }
    }
    let mut seen_ref_decls: HashSet<String> = HashSet::new();
    let mut planned_group_refs: HashMap<String, PlannedGroupRef> = HashMap::new();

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

        if let Some(raw_ref) = raw
            .ref_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if op_name != "group_create" {
                refusals.push(PlanRefusal {
                    op_index: Some(idx),
                    code: "invalid_ref",
                    reason: format!(
                        "Only `group_create` may declare a `ref` (got `{op_name}` with `ref: \"{raw_ref}\"`)."
                    ),
                });
                continue;
            }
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
                let normalized_ref = if let Some(raw_ref) = raw
                    .ref_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let key = match normalize_and_validate_ref(raw_ref) {
                        Ok(k) => k,
                        Err(reason) => {
                            refusals.push(PlanRefusal {
                                op_index: Some(idx),
                                code: "invalid_ref",
                                reason,
                            });
                            continue;
                        }
                    };
                    if !seen_ref_decls.insert(key.clone()) {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "duplicate_ref",
                            reason: format!("Duplicate `ref` `{key}` in org plan."),
                        });
                        continue;
                    }
                    Some(key)
                } else {
                    None
                };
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
                let desc = match &normalized_ref {
                    Some(ref_key) => {
                        raw.ref_name = Some(ref_key.clone());
                        planned_group_refs.insert(
                            ref_key.clone(),
                            PlannedGroupRef {
                                name: name.to_owned(),
                                member_count: 0,
                                grant_count: 0,
                                deleted: false,
                            },
                        );
                        format!("Create manual group \"{name}\" (ref `{ref_key}`)")
                    }
                    None => format!("Create manual group \"{name}\""),
                };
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
                let resolved = match resolve_group_ref_for_plan(
                    gid,
                    idx,
                    snap,
                    &planned_group_refs,
                    &declared_refs,
                ) {
                    Ok(g) => g,
                    Err(refusal) => {
                        refusals.push(refusal);
                        continue;
                    }
                };
                let desc = match resolved {
                    ResolvedGroupRef::Existing(team) => {
                        format!("Rename group \"{}\" (`{gid}`) to \"{name}\"", team.name)
                    }
                    ResolvedGroupRef::Planned {
                        ref_key,
                        name: old_name,
                        ..
                    } => {
                        raw.group_id = Some(ref_key.clone());
                        if let Some(entry) = planned_group_refs.get_mut(&ref_key) {
                            entry.name = name.to_owned();
                        }
                        format!("Rename new group \"{old_name}\" (`{ref_key}`) to \"{name}\"")
                    }
                };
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
                let gid = raw
                    .group_id
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_owned();
                let resolved = match resolve_group_ref_for_plan(
                    &gid,
                    idx,
                    snap,
                    &planned_group_refs,
                    &declared_refs,
                ) {
                    Ok(g) => g,
                    Err(refusal) => {
                        refusals.push(refusal);
                        continue;
                    }
                };
                let (label, target_key, member_count, grant_count) = match resolved {
                    ResolvedGroupRef::Existing(team) => (
                        format!("group \"{}\"", team.name),
                        gid.to_owned(),
                        team.member_count,
                        team.grant_count,
                    ),
                    ResolvedGroupRef::Planned {
                        ref_key,
                        name,
                        member_count,
                        grant_count,
                    } => {
                        raw.group_id = Some(ref_key.clone());
                        if let Some(entry) = planned_group_refs.get_mut(&ref_key) {
                            entry.deleted = true;
                        }
                        (
                            format!("new group \"{name}\""),
                            ref_key,
                            member_count,
                            grant_count,
                        )
                    }
                };
                let has_blast = member_count > 0 || grant_count > 0;
                let op_tier = if has_blast { PlanTier::B } else { PlanTier::A };
                if op_tier == PlanTier::B {
                    tier = PlanTier::B;
                    warnings.push(format!(
                        "Deleting {label} (`{target_key}`) affects {member_count} member(s) and revokes {grant_count} project grant(s) (may also revoke PDEK vault access and shed leases)."
                    ));
                }
                let desc = format!(
                    "Delete {label} (`{target_key}`; {member_count} member(s), {grant_count} grant(s))"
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
                let gid = raw
                    .group_id
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_owned();
                let resolved = match resolve_group_ref_for_plan(
                    &gid,
                    idx,
                    snap,
                    &planned_group_refs,
                    &declared_refs,
                ) {
                    Ok(g) => g,
                    Err(refusal) => {
                        refusals.push(refusal);
                        continue;
                    }
                };
                let (counter_key, team_name, grant_count, idp_managed, planned_ref_key) =
                    match resolved {
                        ResolvedGroupRef::Existing(team) => (
                            gid.to_owned(),
                            team.name,
                            team.grant_count,
                            team.idp_managed,
                            None,
                        ),
                        ResolvedGroupRef::Planned {
                            ref_key,
                            name,
                            grant_count,
                            ..
                        } => {
                            raw.group_id = Some(ref_key.clone());
                            (ref_key.clone(), name, grant_count, false, Some(ref_key))
                        }
                    };
                if idp_managed {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "idp_managed_membership",
                        reason: format!(
                            "Group \"{team_name}\" (`{gid}`) is IdP-managed; membership cannot be edited manually in Sikemux (update membership in your identity provider instead)."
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
                if let Some(ref ref_key) = planned_ref_key {
                    if let Some(entry) = planned_group_refs.get_mut(ref_key) {
                        if is_remove {
                            entry.member_count =
                                entry.member_count.saturating_sub(ids.len() as u64);
                        } else {
                            entry.member_count =
                                entry.member_count.saturating_add(ids.len() as u64);
                        }
                    }
                }
                let counter = if is_remove {
                    group_removes.entry(counter_key).or_insert(0)
                } else {
                    group_adds.entry(counter_key).or_insert(0)
                };
                *counter += ids.len();
                let bulk = *counter > BULK_MEMBER_THRESHOLD;
                let op_tier = if bulk { PlanTier::B } else { PlanTier::A };
                if op_tier == PlanTier::B {
                    tier = PlanTier::B;
                    warnings.push(format!(
                        "Bulk membership change ({} members > {BULK_MEMBER_THRESHOLD}) on group \"{team_name}\" requires human approval.",
                        *counter
                    ));
                }
                if is_remove && grant_count > 0 {
                    warnings.push(format!(
                        "Removing {} member(s) from \"{team_name}\" (`{grant_count}` project grant(s)) may revoke inherited PDEK vault access and shed leases.",
                        ids.len(),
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
                let target_label = match &planned_ref_key {
                    Some(ref_key) => format!("new group \"{team_name}\" (`{ref_key}`)"),
                    None => format!("group \"{team_name}\""),
                };
                let desc = format!(
                    "{verb} {} member(s) [{}] {prep} {target_label}",
                    ids.len(),
                    names.join(", "),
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
                let mut is_planned_group_ref = false;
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
                    let resolved = match resolve_group_ref_for_plan(
                        gid,
                        idx,
                        snap,
                        &planned_group_refs,
                        &declared_refs,
                    ) {
                        Ok(g) => g,
                        Err(refusal) => {
                            refusals.push(refusal);
                            continue;
                        }
                    };
                    match resolved {
                        ResolvedGroupRef::Existing(t) => format!("group \"{}\" (`{gid}`)", t.name),
                        ResolvedGroupRef::Planned { ref_key, name, .. } => {
                            is_planned_group_ref = true;
                            raw.group_id = Some(ref_key.clone());
                            if let Some(entry) = planned_group_refs.get_mut(&ref_key) {
                                entry.grant_count = entry.grant_count.saturating_add(1);
                            }
                            format!("new group \"{name}\" (`{ref_key}`)")
                        }
                    }
                };

                let existing_grant = if is_planned_group_ref {
                    None
                } else {
                    snap.project_grants
                        .get(pid)
                        .map(Vec::as_slice)
                        .unwrap_or(&[])
                        .iter()
                        .find(|g| {
                            g.subject_type == subject_norm
                                && if subject_norm == "member" {
                                    g.member_id.as_deref()
                                        == raw.member_id.as_deref().map(str::trim)
                                } else {
                                    g.team_id.as_deref() == raw.group_id.as_deref().map(str::trim)
                                }
                        })
                };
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
                if let Some(gid) = raw
                    .group_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| is_ref_id(s))
                {
                    if let Err(refusal) = resolve_group_ref_for_plan(
                        gid,
                        idx,
                        snap,
                        &planned_group_refs,
                        &declared_refs,
                    ) {
                        refusals.push(refusal);
                        continue;
                    }
                }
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
            "shed_enroll_token_create" => {
                if !is_admin {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "insufficient_permission",
                        reason:
                            "Generating shed enrollment tokens requires org admin or owner role."
                                .to_owned(),
                    });
                    continue;
                }
                if let Some(ttl) = raw.ttl_secs {
                    if !(SHED_ENROLL_MIN_TTL_SECS..=SHED_ENROLL_MAX_TTL_SECS).contains(&ttl) {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "invalid_argument",
                            reason: format!(
                                "`ttlSecs` must be between {SHED_ENROLL_MIN_TTL_SECS} and {SHED_ENROLL_MAX_TTL_SECS} seconds."
                            ),
                        });
                        continue;
                    }
                }
                if let Some(lbl) = raw.label.as_deref().map(str::trim) {
                    if lbl.len() > 120 {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "invalid_argument",
                            reason: "`label` must be at most 120 characters.".to_owned(),
                        });
                        continue;
                    }
                }
                tier = PlanTier::B;
                warnings.push(
                    "Generates a single-use `SMXSHED1_` enrollment token allowing a new Org Shed to join this org until expiry."
                        .to_owned(),
                );
                let label_note = raw
                    .label
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|l| format!(" \"{l}\""))
                    .unwrap_or_default();
                let ttl_note = raw
                    .ttl_secs
                    .map(|s| format!(" (TTL {s}s)"))
                    .unwrap_or_default();
                let desc = format!("Generate shed enrollment token{label_note}{ttl_note}");
                diff.push(desc.clone());
                planned.push(PlannedOp {
                    index: idx,
                    op: raw.op.clone(),
                    tier: PlanTier::B,
                    description: desc,
                    raw,
                });
            }
            "shed_revoke" => {
                if !is_admin {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "insufficient_permission",
                        reason: "Revoking org sheds requires org admin or owner role.".to_owned(),
                    });
                    continue;
                }
                let sid = raw.shed_id.as_deref().map(str::trim).unwrap_or_default();
                let Some(shed) = snap.sheds.get(sid) else {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "not_found",
                        reason: format!("Org shed `{sid}` not found."),
                    });
                    continue;
                };
                if shed.status == "revoked" {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "invalid_state",
                        reason: format!("Org shed \"{}\" (`{sid}`) is already revoked.", shed.name),
                    });
                    continue;
                }
                tier = PlanTier::B;
                if shed.active_runs > 0 {
                    warnings.push(format!(
                        "Shed \"{}\" (`{sid}`) reports {} active run(s); revoking immediately invalidates its control-plane auth.",
                        shed.name, shed.active_runs
                    ));
                } else {
                    warnings.push(format!(
                        "Revoking shed \"{}\" (`{sid}`) immediately invalidates its credentials and requires re-enrollment.",
                        shed.name
                    ));
                }
                let desc = format!(
                    "Revoke shed \"{}\" (`{sid}`; {} active run(s))",
                    shed.name, shed.active_runs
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
            "shed_revoke_member" => {
                if !is_admin {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "insufficient_permission",
                        reason: "Revoking member shed tickets requires org admin or owner role."
                            .to_owned(),
                    });
                    continue;
                }
                let target_member = raw
                    .member_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(mid) = target_member {
                    if !snap.members.contains_key(mid) {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "member_not_found",
                            reason: format!("Org member `{mid}` not found."),
                        });
                        continue;
                    }
                }
                tier = PlanTier::B;
                warnings.push(
                    "Bumps org/shed `minRevocationEpoch`, immediately invalidating existing ShedAccessTickets across enrolled sheds."
                        .to_owned(),
                );
                let desc = match target_member {
                    Some(mid) => {
                        let name = snap
                            .members
                            .get(mid)
                            .map(|m| m.name.as_str())
                            .unwrap_or(mid);
                        format!(
                            "Revoke shed tickets for {name} (`{mid}`) (bumps minRevocationEpoch)"
                        )
                    }
                    None => "Revoke all org shed tickets (bumps org minRevocationEpoch)".to_owned(),
                };
                diff.push(desc.clone());
                planned.push(PlannedOp {
                    index: idx,
                    op: raw.op.clone(),
                    tier: PlanTier::B,
                    description: desc,
                    raw,
                });
            }
            "lease_takeover" => {
                let project_identity = raw
                    .project_identity
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or_default();
                let holder_host = raw
                    .holder_host
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or_default();
                if project_identity.is_empty() || holder_host.is_empty() {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "invalid_argument",
                        reason:
                            "`lease_takeover` requires non-empty `projectIdentity` and `holderHost`."
                                .to_owned(),
                    });
                    continue;
                }
                if let Some(ttl_ms) = raw.ttl_ms {
                    if !(LEASE_MIN_TTL_MS..=LEASE_MAX_TTL_MS).contains(&ttl_ms) {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "invalid_argument",
                            reason: format!(
                                "`ttlMs` must be between {LEASE_MIN_TTL_MS} and {LEASE_MAX_TTL_MS} ms."
                            ),
                        });
                        continue;
                    }
                }
                tier = PlanTier::B;
                if let Some(existing) = snap.leases.get(project_identity) {
                    warnings.push(format!(
                        "Force-taking lease for `{project_identity}` from `{}` (`{}`, fencingEpoch {}); may interrupt in-flight runs on the previous holder.",
                        existing.holder_name, existing.holder_host, existing.fencing_epoch
                    ));
                } else {
                    warnings.push(format!(
                        "Force-takeover bumps the lease fencing epoch for `{project_identity}`."
                    ));
                }
                let desc = format!(
                    "Force-takeover execution lease `{project_identity}` to host `{holder_host}`"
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
            "device_approve" | "device_reject" | "device_revoke" => {
                if !is_admin {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "insufficient_permission",
                        reason: "Managing org device approvals requires org admin or owner role."
                            .to_owned(),
                    });
                    continue;
                }
                let did = raw.device_id.as_deref().map(str::trim).unwrap_or_default();
                if did.is_empty() {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "invalid_argument",
                        reason: format!("`{op_name}` requires a non-empty `deviceId`."),
                    });
                    continue;
                }
                let pending = snap.pending_devices.get(did);
                if matches!(op_name, "device_approve" | "device_reject") && pending.is_none() {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "not_found",
                        reason: format!("Pending device `{did}` not found."),
                    });
                    continue;
                }
                tier = PlanTier::B;
                match op_name {
                    "device_approve" => warnings.push(format!(
                        "Approving device `{did}` grants it org-scoped host credentials."
                    )),
                    "device_revoke" => warnings.push(format!(
                        "Revoking device `{did}` invalidates its active org sessions immediately."
                    )),
                    _ => {}
                }
                let verb = match op_name {
                    "device_approve" => "Approve",
                    "device_reject" => "Reject",
                    _ => "Revoke",
                };
                let label_note = pending
                    .filter(|d| d.label != d.id)
                    .map(|d| format!(" \"{}\"", d.label))
                    .unwrap_or_default();
                let desc = format!("{verb} device{label_note} (`{did}`)");
                diff.push(desc.clone());
                planned.push(PlannedOp {
                    index: idx,
                    op: raw.op.clone(),
                    tier: PlanTier::B,
                    description: desc,
                    raw,
                });
            }
            "repo_rule_add" => {
                let can_add =
                    is_admin || snap.org_policy_rule_adding.as_deref() == Some("every_member");
                if !can_add {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "insufficient_permission",
                        reason: "Adding org repo rules requires org admin or owner role under current org policy."
                            .to_owned(),
                    });
                    continue;
                }
                let target = raw.target.as_deref().map(str::trim).unwrap_or_default();
                if target.is_empty() || target.len() > 256 {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "invalid_argument",
                        reason: "`repo_rule_add` requires a non-empty `target` (e.g. `github.com/org` or `github.com/org/repo`)."
                            .to_owned(),
                    });
                    continue;
                }
                tier = PlanTier::B;
                let desc = format!("Add org repo rule `{target}`");
                diff.push(desc.clone());
                planned.push(PlannedOp {
                    index: idx,
                    op: raw.op.clone(),
                    tier: PlanTier::B,
                    description: desc,
                    raw,
                });
            }
            "repo_rule_remove" => {
                if !is_admin {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "insufficient_permission",
                        reason: "Removing org repo rules requires org admin or owner role."
                            .to_owned(),
                    });
                    continue;
                }
                let rid = raw.rule_id.as_deref().map(str::trim).unwrap_or_default();
                let Some(rule) = snap.repo_rules.get(rid) else {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "not_found",
                        reason: format!("Org repo rule `{rid}` not found."),
                    });
                    continue;
                };
                tier = PlanTier::B;
                let target_desc = match rule.repo.as_deref() {
                    Some(r) if !r.is_empty() => format!("{}/{}/{}", rule.host, rule.owner, r),
                    _ => format!("{}/{}", rule.host, rule.owner),
                };
                let desc = format!("Remove org repo rule `{rid}` (`{target_desc}`)");
                diff.push(desc.clone());
                planned.push(PlannedOp {
                    index: idx,
                    op: raw.op.clone(),
                    tier: PlanTier::B,
                    description: desc,
                    raw,
                });
            }
            "git_connection_delete" => {
                if !is_admin {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "insufficient_permission",
                        reason: "Disconnecting Git connections requires org admin or owner role."
                            .to_owned(),
                    });
                    continue;
                }
                let cid = raw
                    .connection_id
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or_default();
                let Some(conn) = snap.git_connections.get(cid) else {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "not_found",
                        reason: format!("Git connection `{cid}` not found."),
                    });
                    continue;
                };
                tier = PlanTier::B;
                warnings.push(format!(
                    "Disconnecting Git connection \"{}\" (`{cid}`, provider `{}`) revokes brokered git credentials for projects using it.",
                    conn.label, conn.provider
                ));
                let desc = format!(
                    "Disconnect Git connection \"{}\" (`{cid}`, provider `{}`)",
                    conn.label, conn.provider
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
            "federation_create" => {
                if !is_admin {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "insufficient_permission",
                        reason: "Creating org federation invites requires org admin or owner role."
                            .to_owned(),
                    });
                    continue;
                }
                let (bind_kind, bind_val) =
                    match validate_project_binding(raw.project_binding.as_ref()) {
                        Ok(v) => v,
                        Err(reason) => {
                            refusals.push(PlanRefusal {
                                op_index: Some(idx),
                                code: "invalid_argument",
                                reason,
                            });
                            continue;
                        }
                    };
                let label = raw.label.as_deref().map(str::trim).unwrap_or_default();
                if label.is_empty() || label.len() > 128 {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "invalid_argument",
                        reason: "`federation_create` requires `label` (1..=128 characters)."
                            .to_owned(),
                    });
                    continue;
                }
                let caps = match validate_federation_caps(&raw.allowed_caps) {
                    Ok(c) => c,
                    Err(reason) => {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "invalid_argument",
                            reason,
                        });
                        continue;
                    }
                };
                if let Some(wakes) = raw.max_daily_wakes {
                    if !(FED_MIN_DAILY_WAKES..=FED_MAX_DAILY_WAKES).contains(&wakes) {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "invalid_argument",
                            reason: format!(
                                "`maxDailyWakes` must be between {FED_MIN_DAILY_WAKES} and {FED_MAX_DAILY_WAKES}."
                            ),
                        });
                        continue;
                    }
                }
                if let Some(ttl) = raw.ttl_secs {
                    if !(FED_MIN_TTL_SECS..=FED_MAX_TTL_SECS).contains(&ttl) {
                        refusals.push(PlanRefusal {
                            op_index: Some(idx),
                            code: "invalid_argument",
                            reason: format!(
                                "`ttlSecs` must be between {FED_MIN_TTL_SECS} and {FED_MAX_TTL_SECS} seconds."
                            ),
                        });
                        continue;
                    }
                }
                tier = PlanTier::B;
                warnings.push(
                    "Creates a cross-org federation invite token; share only with the intended partner org admin."
                        .to_owned(),
                );
                let caps_note = if caps.is_empty() {
                    "default caps".to_owned()
                } else {
                    format!("caps: [{}]", caps.join(", "))
                };
                let desc = format!(
                    "Create org federation invite \"{label}\" (`{bind_kind}:{bind_val}`, {caps_note})"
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
            "federation_accept" => {
                if !is_admin {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "insufficient_permission",
                        reason:
                            "Accepting org federation invites requires org admin or owner role."
                                .to_owned(),
                    });
                    continue;
                }
                let token = raw
                    .invite_token
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or_default();
                if token.is_empty() {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "invalid_argument",
                        reason: "`federation_accept` requires a non-empty `inviteToken`."
                            .to_owned(),
                    });
                    continue;
                }
                let (bind_kind, bind_val) =
                    match validate_project_binding(raw.project_binding.as_ref()) {
                        Ok(v) => v,
                        Err(reason) => {
                            refusals.push(PlanRefusal {
                                op_index: Some(idx),
                                code: "invalid_argument",
                                reason,
                            });
                            continue;
                        }
                    };
                let label = raw.label.as_deref().map(str::trim).unwrap_or_default();
                if label.is_empty() || label.len() > 128 {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "invalid_argument",
                        reason: "`federation_accept` requires `label` (1..=128 characters)."
                            .to_owned(),
                    });
                    continue;
                }
                tier = PlanTier::B;
                warnings.push(
                    "Accepting a cross-org federation invite enables peer communication with an external organization."
                        .to_owned(),
                );
                // Never include the raw inviteToken in diff/warnings/approval cards.
                let desc = format!(
                    "Accept org federation invite for \"{label}\" (`{bind_kind}:{bind_val}`, token redacted)"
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
            "federation_revoke" => {
                if !is_admin {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "insufficient_permission",
                        reason: "Revoking org federations requires org admin or owner role."
                            .to_owned(),
                    });
                    continue;
                }
                let fid = raw
                    .federation_id
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or_default();
                let Some(fed) = snap.federations.get(fid) else {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "not_found",
                        reason: format!("Org federation `{fid}` not found."),
                    });
                    continue;
                };
                if fed.status == "revoked" {
                    refusals.push(PlanRefusal {
                        op_index: Some(idx),
                        code: "invalid_state",
                        reason: format!("Org federation `{fid}` is already revoked."),
                    });
                    continue;
                }
                tier = PlanTier::B;
                warnings.push(format!(
                    "Revoking federation \"{}\" (`{fid}`) immediately terminates cross-org peer access and purges queued dead drops.",
                    fed.label
                ));
                let desc = format!(
                    "Revoke org federation \"{}\" (`{fid}`, status `{}`)",
                    fed.label, fed.status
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

pub(crate) trait OrgOpsTransport {
    fn v1_org_path(&self, suffix: &str) -> String;
    fn ee_org_path(&self, suffix: &str) -> String;
    fn post(
        &self,
        path: &str,
        body: Option<Value>,
    ) -> impl std::future::Future<Output = Result<Value, String>> + Send;
    fn put(
        &self,
        path: &str,
        body: Option<Value>,
    ) -> impl std::future::Future<Output = Result<Value, String>> + Send;
    fn delete(
        &self,
        path: &str,
        body: Option<Value>,
    ) -> impl std::future::Future<Output = Result<Value, String>> + Send;
}

impl OrgOpsTransport for OrgHttp {
    fn v1_org_path(&self, suffix: &str) -> String {
        OrgHttp::v1_org_path(self, suffix)
    }

    fn ee_org_path(&self, suffix: &str) -> String {
        OrgHttp::ee_org_path(self, suffix)
    }

    async fn post(&self, path: &str, body: Option<Value>) -> Result<Value, String> {
        OrgHttp::post(self, path, body).await
    }

    async fn put(&self, path: &str, body: Option<Value>) -> Result<Value, String> {
        OrgHttp::put(self, path, body).await
    }

    async fn delete(&self, path: &str, body: Option<Value>) -> Result<Value, String> {
        OrgHttp::delete(self, path, body).await
    }
}

pub(crate) async fn execute_ops(http: &OrgHttp, ops: &[PlannedOp]) -> Result<Vec<Value>, String> {
    execute_ops_with(http, ops).await
}

async fn execute_ops_with<T: OrgOpsTransport + Sync>(
    http: &T,
    ops: &[PlannedOp],
) -> Result<Vec<Value>, String> {
    let mut results = Vec::with_capacity(ops.len());
    let mut ref_group_ids: HashMap<String, String> = HashMap::new();
    for item in ops {
        let raw = &item.raw;
        let outcome = match raw.op.as_str() {
            "group_create" => {
                let name = raw.name.as_deref().unwrap_or_default().trim();
                let path = http.v1_org_path("/teams");
                let created = http.post(&path, Some(json!({ "name": name }))).await?;
                if let Some(ref_name) = raw
                    .ref_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let key = normalize_and_validate_ref(ref_name)?;
                    let created_id = extract_created_group_id(&created).ok_or_else(|| {
                        format!(
                            "`group_create` succeeded for `{name}` (ref `{key}`) but response did not include group `id`."
                        )
                    })?;
                    ref_group_ids.insert(key, created_id);
                }
                created
            }
            "group_rename" => {
                let resolved_gid =
                    resolve_ref_or_id(raw.group_id.as_deref().unwrap_or_default(), &ref_group_ids)?;
                let gid = OrgHttp::segment("groupId", &resolved_gid)?;
                let name = raw.name.as_deref().unwrap_or_default().trim();
                let path = http.v1_org_path(&format!("/teams/{gid}/name"));
                http.post(&path, Some(json!({ "name": name }))).await?
            }
            "group_delete" => {
                let resolved_gid =
                    resolve_ref_or_id(raw.group_id.as_deref().unwrap_or_default(), &ref_group_ids)?;
                let gid = OrgHttp::segment("groupId", &resolved_gid)?;
                let path = http.v1_org_path(&format!("/teams/{gid}"));
                http.delete(&path, None).await?
            }
            "group_add_members" => {
                let resolved_gid =
                    resolve_ref_or_id(raw.group_id.as_deref().unwrap_or_default(), &ref_group_ids)?;
                let gid = OrgHttp::segment("groupId", &resolved_gid)?;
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
                let resolved_gid =
                    resolve_ref_or_id(raw.group_id.as_deref().unwrap_or_default(), &ref_group_ids)?;
                let gid = OrgHttp::segment("groupId", &resolved_gid)?;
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
                    let resolved_gid = resolve_ref_or_id(
                        raw.group_id.as_deref().unwrap_or_default(),
                        &ref_group_ids,
                    )?;
                    body.insert("teamId".into(), json!(resolved_gid));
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
                        let resolved_gid = resolve_ref_or_id(tid, &ref_group_ids)?;
                        body.insert("teamId".into(), json!(resolved_gid));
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
            "shed_enroll_token_create" => {
                let mut body = serde_json::Map::new();
                if let Some(label) = raw
                    .label
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    body.insert("label".into(), json!(label));
                }
                if let Some(ttl_secs) = raw.ttl_secs {
                    body.insert("ttlSecs".into(), json!(ttl_secs));
                }
                let path = http.ee_org_path("/sheds/enroll-tokens");
                http.post(&path, Some(Value::Object(body))).await?
            }
            "shed_revoke" => {
                let sid = OrgHttp::segment("shedId", raw.shed_id.as_deref().unwrap_or_default())?;
                let mut body = serde_json::Map::new();
                if let Some(reason) = raw
                    .reason
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    body.insert("reason".into(), json!(reason));
                }
                let path = http.ee_org_path(&format!("/sheds/{sid}/revoke"));
                http.post(&path, Some(Value::Object(body))).await?
            }
            "shed_revoke_member" => {
                let mut body = serde_json::Map::new();
                if let Some(mid) = raw
                    .member_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    body.insert("userId".into(), json!(mid));
                }
                let path = http.ee_org_path("/sheds/revoke-member");
                http.post(&path, Some(Value::Object(body))).await?
            }
            "lease_takeover" => {
                let mut body = serde_json::Map::new();
                body.insert(
                    "projectIdentity".into(),
                    json!(raw.project_identity.as_deref().unwrap_or_default().trim()),
                );
                body.insert(
                    "holderHost".into(),
                    json!(raw.holder_host.as_deref().unwrap_or_default().trim()),
                );
                if let Some(holder_name) = raw
                    .holder_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    body.insert("holderName".into(), json!(holder_name));
                }
                if let Some(ttl_ms) = raw.ttl_ms {
                    body.insert("ttlMs".into(), json!(ttl_ms));
                }
                if let Some(active_runs) = raw.active_runs {
                    body.insert("activeRuns".into(), json!(active_runs));
                }
                let path = http.ee_org_path("/leases/takeover");
                http.post(&path, Some(Value::Object(body))).await?
            }
            "device_approve" | "device_reject" | "device_revoke" => {
                let did =
                    OrgHttp::segment("deviceId", raw.device_id.as_deref().unwrap_or_default())?;
                let action = match raw.op.as_str() {
                    "device_approve" => "approve",
                    "device_reject" => "reject",
                    _ => "revoke",
                };
                let mut body = serde_json::Map::new();
                if let Some(reason) = raw
                    .reason
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    body.insert("reason".into(), json!(reason));
                }
                let path = http.ee_org_path(&format!("/devices/{did}/{action}"));
                http.post(&path, Some(Value::Object(body))).await?
            }
            "repo_rule_add" => {
                let target = raw.target.as_deref().unwrap_or_default().trim();
                let path = http.v1_org_path("/repos");
                http.post(&path, Some(json!({ "target": target }))).await?
            }
            "repo_rule_remove" => {
                let rid = OrgHttp::segment("ruleId", raw.rule_id.as_deref().unwrap_or_default())?;
                let path = http.v1_org_path(&format!("/repos/{rid}"));
                http.delete(&path, None).await?
            }
            "git_connection_delete" => {
                let cid = OrgHttp::segment(
                    "connectionId",
                    raw.connection_id.as_deref().unwrap_or_default(),
                )?;
                let path = http.ee_org_path(&format!("/git-connections/{cid}"));
                http.delete(&path, None).await?
            }
            "federation_create" => {
                let mut body = serde_json::Map::new();
                if let Some(binding) = raw.project_binding.clone() {
                    body.insert("projectBinding".into(), binding);
                }
                body.insert(
                    "label".into(),
                    json!(raw.label.as_deref().unwrap_or_default().trim()),
                );
                if !raw.allowed_caps.is_empty() {
                    body.insert("allowedCaps".into(), json!(raw.allowed_caps));
                }
                if let Some(wakes) = raw.max_daily_wakes {
                    body.insert("maxDailyWakes".into(), json!(wakes));
                }
                if let Some(ttl_secs) = raw.ttl_secs {
                    body.insert("ttlSecs".into(), json!(ttl_secs));
                }
                if let Some(pid) = raw
                    .project_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    body.insert("projectId".into(), json!(pid));
                }
                let member_ids = raw.resolved_member_ids();
                if !member_ids.is_empty() {
                    body.insert("memberIds".into(), json!(member_ids));
                }
                let path = http.ee_org_path("/federations/invites");
                http.post(&path, Some(Value::Object(body))).await?
            }
            "federation_accept" => {
                let mut body = serde_json::Map::new();
                body.insert(
                    "inviteToken".into(),
                    json!(raw.invite_token.as_deref().unwrap_or_default().trim()),
                );
                if let Some(binding) = raw.project_binding.clone() {
                    body.insert("projectBinding".into(), binding);
                }
                body.insert(
                    "label".into(),
                    json!(raw.label.as_deref().unwrap_or_default().trim()),
                );
                if let Some(pid) = raw
                    .project_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    body.insert("projectId".into(), json!(pid));
                }
                let member_ids = raw.resolved_member_ids();
                if !member_ids.is_empty() {
                    body.insert("memberIds".into(), json!(member_ids));
                }
                let path = http.ee_org_path("/federations/accept");
                http.post(&path, Some(Value::Object(body))).await?
            }
            "federation_revoke" => {
                let fid = OrgHttp::segment(
                    "federationId",
                    raw.federation_id.as_deref().unwrap_or_default(),
                )?;
                let path = http.ee_org_path(&format!("/federations/{fid}/revoke"));
                http.post(&path, Some(json!({}))).await?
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

#[cfg(test)]
mod tests {
    use super::*;

    fn admin_snapshot() -> OrgSnapshot {
        let mut snap = OrgSnapshot {
            org_role: "admin".to_owned(),
            seats_held: 4,
            seats_limit: 10,
            org_policy_rule_adding: Some("admins_approve".to_owned()),
            ..OrgSnapshot::default()
        };
        snap.members.insert(
            "mem-1".to_owned(),
            MemberInfo {
                id: "mem-1".to_owned(),
                name: "Alice".to_owned(),
                role: "member".to_owned(),
                you: false,
            },
        );
        snap.sheds.insert(
            "shed-1".to_owned(),
            ShedInfo {
                shed_id: "shed-1".to_owned(),
                name: "us-east-shed".to_owned(),
                status: "active".to_owned(),
                active_runs: 3,
                min_revocation_epoch: 1,
            },
        );
        snap.sheds.insert(
            "shed-revoked".to_owned(),
            ShedInfo {
                shed_id: "shed-revoked".to_owned(),
                name: "old-shed".to_owned(),
                status: "revoked".to_owned(),
                active_runs: 0,
                min_revocation_epoch: 1,
            },
        );
        snap.leases.insert(
            "orgproj:org-1:proj-1".to_owned(),
            LeaseInfo {
                project_identity: "orgproj:org-1:proj-1".to_owned(),
                holder_host: "host-a".to_owned(),
                holder_name: "laptop-a".to_owned(),
                fencing_epoch: 7,
                expires_at_ms: 9_999_999,
            },
        );
        snap.pending_devices.insert(
            "dev-pending".to_owned(),
            PendingDeviceInfo {
                id: "dev-pending".to_owned(),
                label: "MacBook Pro".to_owned(),
                user_id: "mem-1".to_owned(),
                status: "pending".to_owned(),
            },
        );
        snap.repo_rules.insert(
            "rule-1".to_owned(),
            RepoRuleInfo {
                id: "rule-1".to_owned(),
                kind: "owner".to_owned(),
                host: "github.com".to_owned(),
                owner: "acme".to_owned(),
                repo: None,
            },
        );
        snap.repo_requests.insert(
            "rreq-1".to_owned(),
            RepoRequestInfo {
                id: "rreq-1".to_owned(),
                target: "github.com/acme/web".to_owned(),
                status: "pending".to_owned(),
            },
        );
        snap.git_connections.insert(
            "git-1".to_owned(),
            GitConnectionInfo {
                id: "git-1".to_owned(),
                provider: "github".to_owned(),
                label: "acme-app".to_owned(),
                status: "active".to_owned(),
            },
        );
        snap.federations.insert(
            "fed-1".to_owned(),
            FederationInfo {
                id: "fed-1".to_owned(),
                status: "active".to_owned(),
                label: "Partner Sync".to_owned(),
                initiator_org_id: "org-1".to_owned(),
                acceptor_org_id: Some("org-2".to_owned()),
                revocation_epoch: 2,
            },
        );
        snap.state_revision = compute_state_revision(&snap);
        snap
    }

    #[test]
    fn fleet_ops_classify_as_tier_b_and_validate_bounds_and_blast_radius() {
        let snap = admin_snapshot();
        let ops: Vec<RawOrgOp> = serde_json::from_value(json!([
            { "op": "shed_enroll_token_create", "label": "ci-runner", "ttlSecs": 600 },
            { "op": "shed_revoke", "shedId": "shed-1", "reason": "compromised" },
            { "op": "shed_revoke_member", "userId": "mem-1" },
            {
                "op": "lease_takeover",
                "projectIdentity": "orgproj:org-1:proj-1",
                "holderHost": "shed-2",
                "ttlMs": 30000
            },
            { "op": "device_approve", "deviceId": "dev-pending" },
            { "op": "device_revoke", "deviceId": "dev-already-active" }
        ]))
        .expect("valid fleet ops");

        let scope = scope_for_ops(&ops, None);
        assert!(scope.include_sheds);
        assert!(scope.include_leases);
        assert!(scope.include_pending_devices);

        let eval = evaluate_plan(ops, &snap, scope, None);
        assert!(eval.refusals.is_empty(), "refusals: {:?}", eval.refusals);
        assert_eq!(eval.tier, PlanTier::B);
        assert_eq!(eval.ops.len(), 6);
        assert!(eval.ops.iter().all(|o| o.tier == PlanTier::B));
        assert!(eval.warnings.iter().any(|w| w.contains("3 active run(s)")));
        assert!(eval.warnings.iter().any(|w| w.contains("fencingEpoch 7")));

        // Out-of-bounds TTL, already-revoked shed, and missing pending device are refused.
        let bad_ops: Vec<RawOrgOp> = serde_json::from_value(json!([
            { "op": "shed_enroll_token_create", "ttlSecs": 10 },
            { "op": "shed_revoke", "shedId": "shed-revoked" },
            { "op": "lease_takeover", "projectIdentity": "p", "holderHost": "h", "ttlMs": 100 },
            { "op": "device_reject", "deviceId": "dev-missing" }
        ]))
        .expect("bad fleet ops");
        let bad_eval = evaluate_plan(bad_ops, &snap, SnapshotScope::default(), None);
        assert_eq!(bad_eval.refusals.len(), 4);
    }

    #[test]
    fn policies_repo_git_and_federation_ops_gate_tier_b_and_redact_invite_token() {
        let snap = admin_snapshot();
        let secret_token = "skx_fedinv_super_secret_token_never_leak";
        let repo_hash = "a".repeat(64);
        let ops: Vec<RawOrgOp> = serde_json::from_value(json!([
            { "op": "repo_rule_add", "target": "github.com/acme/api" },
            { "op": "repo_rule_remove", "ruleId": "rule-1" },
            { "op": "repo_request_approve", "requestId": "rreq-1" },
            { "op": "git_connection_delete", "connectionId": "git-1" },
            {
                "op": "federation_create",
                "label": "Partner API",
                "projectBinding": { "kind": "repoHash", "value": repo_hash },
                "allowedCaps": ["read", "ask"],
                "maxDailyWakes": 25,
                "ttlSecs": 3600
            },
            {
                "op": "federation_accept",
                "inviteToken": secret_token,
                "label": "Partner Accept",
                "projectBinding": { "kind": "projectUid", "value": "proj:1234" }
            },
            { "op": "federation_revoke", "federationId": "fed-1" }
        ]))
        .expect("valid policy/repo/fed ops");

        let scope = scope_for_ops(&ops, None);
        assert!(scope.include_repo_rules);
        assert!(scope.include_org_policy);
        assert!(scope.include_repo_requests);
        assert!(scope.include_git_connections);
        assert!(scope.include_federations);

        let eval = evaluate_plan(ops, &snap, scope, None);
        assert!(eval.refusals.is_empty(), "refusals: {:?}", eval.refusals);
        assert_eq!(eval.tier, PlanTier::B);
        assert_eq!(eval.ops.len(), 7);
        assert!(eval.ops.iter().all(|o| o.tier == PlanTier::B));
        for line in eval.diff.iter().chain(eval.warnings.iter()) {
            assert!(
                !line.contains(secret_token),
                "federation inviteToken leaked into plan output: {line}"
            );
        }
    }

    #[test]
    fn tier_c_and_project_chief_isolation_refuse_disallowed_ops() {
        let snap = admin_snapshot();
        let tier_c_ops: Vec<RawOrgOp> = serde_json::from_value(json!([
            { "op": "git_connection_create" },
            { "op": "audit_delete" },
            { "op": "idp_config" },
            { "op": "org_delete" },
            { "op": "billing_update" }
        ]))
        .expect("tier c ops");
        let eval = evaluate_plan(tier_c_ops, &snap, SnapshotScope::default(), None);
        assert_eq!(eval.refusals.len(), 5);
        assert!(eval.refusals.iter().all(|r| r.code == "tier_c_human_only"));

        // Project @Chief cannot plan Phase 2 org-wide fleet/repo/federation ops.
        let scoped_ops: Vec<RawOrgOp> = serde_json::from_value(json!([
            { "op": "shed_revoke", "shedId": "shed-1" },
            { "op": "repo_rule_add", "target": "github.com/acme/api" },
            { "op": "federation_revoke", "federationId": "fed-1" }
        ]))
        .expect("scoped ops");
        let scoped_eval =
            evaluate_plan(scoped_ops, &snap, SnapshotScope::default(), Some("proj-1"));
        assert_eq!(scoped_eval.refusals.len(), 3);
        assert!(scoped_eval
            .refusals
            .iter()
            .all(|r| r.code == "project_scope_only"));
    }

    #[test]
    fn state_revision_detects_phase2_toctou_mutations() {
        let base = admin_snapshot();
        let mut shed_changed = base.clone();
        if let Some(shed) = shed_changed.sheds.get_mut("shed-1") {
            shed.active_runs = 4;
        }
        assert_ne!(
            compute_state_revision(&base),
            compute_state_revision(&shed_changed)
        );

        let mut fed_changed = base.clone();
        if let Some(fed) = fed_changed.federations.get_mut("fed-1") {
            fed.status = "revoked".to_owned();
        }
        assert_ne!(
            compute_state_revision(&base),
            compute_state_revision(&fed_changed)
        );

        let mut git_changed = base.clone();
        git_changed.git_connections.remove("git-1");
        assert_ne!(
            compute_state_revision(&base),
            compute_state_revision(&git_changed)
        );
    }

    #[test]
    fn non_admin_member_repo_rule_add_respects_org_policy() {
        let mut snap = admin_snapshot();
        snap.org_role = "member".to_owned();
        let ops: Vec<RawOrgOp> = serde_json::from_value(
            json!([{ "op": "repo_rule_add", "target": "github.com/acme/x" }]),
        )
        .expect("repo rule add");
        let denied = evaluate_plan(ops.clone(), &snap, SnapshotScope::default(), None);
        assert_eq!(denied.refusals.len(), 1);
        assert_eq!(
            denied.refusals.first().map(|r| r.code),
            Some("insufficient_permission")
        );

        snap.org_policy_rule_adding = Some("every_member".to_owned());
        let allowed = evaluate_plan(ops, &snap, SnapshotScope::default(), None);
        assert!(allowed.refusals.is_empty());
        assert_eq!(allowed.tier, PlanTier::B);
    }

    struct MockOrgTransport {
        calls: std::sync::Mutex<Vec<(String, String, Option<Value>)>>,
        create_group_response: Result<Value, String>,
    }

    impl MockOrgTransport {
        fn new(create_group_response: Result<Value, String>) -> Self {
            Self {
                calls: std::sync::Mutex::new(Vec::new()),
                create_group_response,
            }
        }

        fn recorded(&self) -> Vec<(String, String, Option<Value>)> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl OrgOpsTransport for MockOrgTransport {
        fn v1_org_path(&self, suffix: &str) -> String {
            format!("/v1/orgs/org-1{suffix}")
        }

        fn ee_org_path(&self, suffix: &str) -> String {
            format!("/ee/v1/orgs/org-1{suffix}")
        }

        async fn post(&self, path: &str, body: Option<Value>) -> Result<Value, String> {
            self.calls
                .lock()
                .unwrap()
                .push(("POST".to_owned(), path.to_owned(), body));
            if path.ends_with("/teams") {
                return self.create_group_response.clone();
            }
            Ok(json!({ "ok": true }))
        }

        async fn put(&self, path: &str, body: Option<Value>) -> Result<Value, String> {
            self.calls
                .lock()
                .unwrap()
                .push(("PUT".to_owned(), path.to_owned(), body));
            Ok(json!({ "ok": true }))
        }

        async fn delete(&self, path: &str, body: Option<Value>) -> Result<Value, String> {
            self.calls
                .lock()
                .unwrap()
                .push(("DELETE".to_owned(), path.to_owned(), body));
            Ok(json!({ "ok": true }))
        }
    }

    #[tokio::test]
    async fn group_create_ref_chaining_plans_and_resolves_during_apply() {
        let mut snap = admin_snapshot();
        snap.projects.insert(
            "proj-studio".to_owned(),
            ProjectInfo {
                id: "proj-studio".to_owned(),
                slug: "studio".to_owned(),
                name: "Studio".to_owned(),
                status: "active".to_owned(),
                effective_role: Some("lead".to_owned()),
                can_manage: true,
                can_approve_production: true,
            },
        );
        snap.state_revision = compute_state_revision(&snap);

        let ops: Vec<RawOrgOp> = serde_json::from_value(json!([
            { "op": "group_create", "name": "Alpha Squad", "ref": "alpha" },
            { "op": "group_add_members", "groupId": "$alpha", "memberId": "mem-1" },
            { "op": "grant_set", "projectId": "proj-studio", "groupId": "$alpha", "role": "viewer" },
            { "op": "group_rename", "groupId": "$alpha", "name": "Alpha Core" }
        ]))
        .expect("valid chained ops");

        let eval = evaluate_plan(ops, &snap, SnapshotScope::default(), None);
        assert!(eval.refusals.is_empty(), "refusals: {:?}", eval.refusals);
        assert_eq!(eval.tier, PlanTier::A);
        assert_eq!(eval.ops.len(), 4);
        assert!(
            eval.diff[0].contains("Alpha Squad") && eval.diff[0].contains("$alpha"),
            "unexpected create diff: {}",
            eval.diff[0]
        );
        assert!(
            eval.diff[1].contains("Alpha Squad") && eval.diff[1].contains("$alpha"),
            "unexpected add_members diff: {}",
            eval.diff[1]
        );
        assert!(
            eval.diff[2].contains("Studio") && eval.diff[2].contains("Alpha Squad"),
            "unexpected grant_set diff: {}",
            eval.diff[2]
        );
        assert!(
            eval.diff[3].contains("Alpha Squad") && eval.diff[3].contains("Alpha Core"),
            "unexpected rename diff: {}",
            eval.diff[3]
        );

        let mock = MockOrgTransport::new(Ok(json!({
            "id": "team-uuid-42",
            "name": "Alpha Squad"
        })));
        let results = execute_ops_with(&mock, &eval.ops)
            .await
            .expect("chained execute_ops");
        assert_eq!(results.len(), 4);
        assert_eq!(results[1]["result"]["groupId"], json!("team-uuid-42"));

        let calls = mock.recorded();
        assert_eq!(calls.len(), 4);
        assert_eq!(calls[0].0, "POST");
        assert_eq!(calls[0].1, "/v1/orgs/org-1/teams");
        assert_eq!(calls[1].0, "PUT");
        assert_eq!(
            calls[1].1,
            "/v1/orgs/org-1/teams/team-uuid-42/members/mem-1"
        );
        assert_eq!(calls[2].0, "PUT");
        assert_eq!(calls[2].1, "/ee/v1/orgs/org-1/projects/proj-studio/grants");
        assert_eq!(
            calls[2].2.as_ref().and_then(|b| b.get("teamId")),
            Some(&json!("team-uuid-42"))
        );
        assert_eq!(calls[3].0, "POST");
        assert_eq!(calls[3].1, "/v1/orgs/org-1/teams/team-uuid-42/name");
    }

    #[tokio::test]
    async fn group_ref_chaining_rejects_bad_refs_and_stops_on_failed_upstream() {
        let mut snap = admin_snapshot();
        snap.projects.insert(
            "proj-studio".to_owned(),
            ProjectInfo {
                id: "proj-studio".to_owned(),
                slug: "studio".to_owned(),
                name: "Studio".to_owned(),
                status: "active".to_owned(),
                effective_role: Some("lead".to_owned()),
                can_manage: true,
                can_approve_production: true,
            },
        );
        snap.state_revision = compute_state_revision(&snap);

        // Unknown ref, forward ref, duplicate ref, invalid ref syntax, ref on non-producer.
        let bad_ops: Vec<RawOrgOp> = serde_json::from_value(json!([
            { "op": "group_add_members", "groupId": "$missing", "memberId": "mem-1" },
            { "op": "grant_set", "projectId": "proj-studio", "groupId": "$later", "role": "viewer" },
            { "op": "group_create", "name": "Later Group", "ref": "later" },
            { "op": "group_create", "name": "Dup Group", "ref": "$later" },
            { "op": "group_create", "name": "Bad Ref", "ref": "bad ref!" },
            { "op": "group_rename", "groupId": "$later", "name": "X", "ref": "nope" }
        ]))
        .expect("bad ref ops");
        let eval = evaluate_plan(bad_ops, &snap, SnapshotScope::default(), None);
        let codes: Vec<&str> = eval.refusals.iter().map(|r| r.code).collect();
        assert_eq!(
            codes,
            vec![
                "unknown_ref",
                "forward_ref",
                "duplicate_ref",
                "invalid_ref",
                "invalid_ref"
            ],
            "refusals: {:?}",
            eval.refusals
        );

        // Upstream producer refused (empty name) -> downstream consumer gets ref_producer_refused.
        let refused_upstream: Vec<RawOrgOp> = serde_json::from_value(json!([
            { "op": "group_create", "name": "", "ref": "broken" },
            { "op": "group_add_members", "groupId": "$broken", "memberId": "mem-1" }
        ]))
        .expect("refused upstream ops");
        let eval_up = evaluate_plan(refused_upstream, &snap, SnapshotScope::default(), None);
        let up_codes: Vec<&str> = eval_up.refusals.iter().map(|r| r.code).collect();
        assert_eq!(up_codes, vec!["invalid_argument", "ref_producer_refused"]);

        // Runtime failure on upstream group_create aborts immediately without calling downstream ops.
        let valid_ops: Vec<RawOrgOp> = serde_json::from_value(json!([
            { "op": "group_create", "name": "Alpha Squad", "ref": "alpha" },
            { "op": "group_add_members", "groupId": "$alpha", "memberId": "mem-1" },
            { "op": "grant_set", "projectId": "proj-studio", "groupId": "$alpha", "role": "viewer" }
        ]))
        .expect("valid ops");
        let planned = evaluate_plan(valid_ops, &snap, SnapshotScope::default(), None);
        assert!(planned.refusals.is_empty());

        let failing_mock = MockOrgTransport::new(Err("409 name already exists".to_owned()));
        let err = execute_ops_with(&failing_mock, &planned.ops)
            .await
            .expect_err("failed upstream create must abort apply");
        assert!(err.contains("409"), "unexpected err: {err}");
        assert_eq!(
            failing_mock.recorded().len(),
            1,
            "downstream ops must never execute after failed upstream group_create"
        );
    }
}
