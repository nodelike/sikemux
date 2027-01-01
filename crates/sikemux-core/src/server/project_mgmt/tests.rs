use super::*;
use crate::server::ServerCore;
use sikemux_calls::org_catalog::{
    BitbucketLocalMode, GitPermission, OrgCatalogProject, OrgCatalogResponse, OrgProjectStatus,
    ProjectAccessSource, ProjectCreationPolicy, ProjectDefaultAccess, ProjectExecutionPolicy,
    ProjectRole,
};
use sikemux_view::device::OrgRole;
use sikemux_view::org_catalog::OrgProjectLink;
use sikemux_view::workspace::SpaceInfo;

fn make_request(agent_id: &str, method: &str, params: Value) -> HarnessRequest {
    HarnessRequest {
        id: Uuid::new_v4().to_string(),
        project: "/tmp".to_owned(),
        agent_id: Some(agent_id.to_owned()),
        method: method.to_owned(),
        params,
    }
}

fn setup_space_chief(
    core: &Arc<Core>,
    space_id: &str,
    name: &str,
    org_id: Option<&str>,
    chief_id: &str,
) {
    let mut spaces = core.workspaces().spaces();
    spaces.push(SpaceInfo {
        id: space_id.to_owned(),
        name: name.to_owned(),
        icon: String::new(),
        browser_profile: None,
        org_id: org_id.map(ToOwned::to_owned),
        chief: Some(chief_id.to_owned()),
        overlap_spaces: Vec::new(),
    });
    workspace::set_spaces(core, sikemux_calls::workspace::SpacesParams { spaces })
        .expect("set_spaces");
}

fn make_git_dir(parent: &Path, name: &str) -> PathBuf {
    let dir = parent.join(name);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let out = sikemux_process::user_environment::command("git")
        .arg("init")
        .current_dir(&dir)
        .output()
        .expect("git init");
    assert!(out.status.success(), "git init failed");
    dir
}

fn seed_org_catalog(
    core: &Core,
    org_id: &str,
    org_role: OrgRole,
    can_create_projects: bool,
    projects: Vec<OrgCatalogProject>,
) {
    let resp = OrgCatalogResponse {
        org_id: org_id.to_owned(),
        org_role,
        project_creation: if can_create_projects {
            ProjectCreationPolicy::EveryMember
        } else {
            ProjectCreationPolicy::AdminsOnly
        },
        can_create_projects,
        revocation_epoch: 1,
        bitbucket_local_mode: BitbucketLocalMode::Proxy,
        org_vcs_boundaries: Vec::new(),
        projects,
    };
    core.org_catalog_sync().store_cached(
        canonical_org_key(org_id),
        resp,
        Some("W/\"etag-1\"".to_owned()),
        epoch_ms(),
    );
}

fn sample_org_project(
    org_id: &str,
    id: &str,
    name: &str,
    role: ProjectRole,
    can_write: bool,
    can_manage: bool,
    status: OrgProjectStatus,
) -> OrgCatalogProject {
    OrgCatalogProject {
        id: id.to_owned(),
        org_id: org_id.to_owned(),
        slug: slugify_name(name),
        name: name.to_owned(),
        description: String::new(),
        default_access: ProjectDefaultAccess::AllMembers,
        default_project_role: ProjectRole::Contributor,
        execution_policy: ProjectExecutionPolicy::Any,
        production_approval_quorum: 1,
        discoverable: false,
        status,
        created_by: "user_1".to_owned(),
        created_at: "2026-12-01T00:00:00Z".to_owned(),
        updated_at: "2026-12-01T00:00:00Z".to_owned(),
        archived_at: (status == OrgProjectStatus::Archived)
            .then(|| "2026-12-02T00:00:00Z".to_owned()),
        repos: Vec::new(),
        effective_role: role,
        can_write,
        can_manage,
        can_approve_production: can_manage,
        git_permission: if can_write {
            GitPermission::Write
        } else {
            GitPermission::Read
        },
        access_source: ProjectAccessSource::Direct,
        via_break_glass: false,
        vault_epoch: 1,
    }
}

#[tokio::test]
async fn only_space_chief_is_offered_and_allowed_to_call_project_tool() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core = Core::new(Default::default(), Some(dir.path())).expect("core");
    setup_space_chief(&core, "space-personal", "Personal", None, "chief-space-1");

    let offered_chief = tool_offered(
        &core,
        &make_request("chief-space-1", "project.offered", json!({})),
    )
    .expect("offered check");
    assert_eq!(offered_chief["offered"], true);

    let offered_worker = tool_offered(
        &core,
        &make_request("worker-1", "project.offered", json!({})),
    )
    .expect("offered check");
    assert_eq!(offered_worker["offered"], false);

    let err = tool_list(
        &core,
        &make_request(
            "worker-1",
            "project.list",
            json!({ "refreshCatalog": false }),
        ),
    )
    .await
    .expect_err("worker must be rejected");
    assert!(err.contains("Space @Chief"));

    let ok = tool_list(
        &core,
        &make_request(
            "chief-space-1",
            "project.list",
            json!({ "refreshCatalog": false }),
        ),
    )
    .await
    .expect("space chief allowed");
    assert_eq!(ok["space"]["id"], "space-personal");
    assert!(ok["stateRevision"].as_str().unwrap().starts_with("rev-"));
}

#[tokio::test]
async fn list_enforces_space_isolation_and_exact_rbac_capabilities() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core = Core::new(Default::default(), Some(dir.path())).expect("core");
    setup_space_chief(&core, "space-personal", "Personal", None, "chief-personal");
    setup_space_chief(&core, "space-org-a", "Acme", Some("org_a"), "chief-org-a");
    setup_space_chief(&core, "space-org-b", "Beta", Some("org_b"), "chief-org-b");

    let p_personal = make_git_dir(dir.path(), "personal-app");
    let p_org_a = make_git_dir(dir.path(), "acme-api");
    let p_org_b = make_git_dir(dir.path(), "beta-api");

    let proj_personal = workspace::add_project(
        &core,
        AddProjectParams {
            path: p_personal,
            name: Some("Personal App".into()),
            id: Some("proj-personal".into()),
            space: Some("space-personal".into()),
        },
    )
    .await
    .expect("add personal");
    let proj_a = workspace::add_project(
        &core,
        AddProjectParams {
            path: p_org_a,
            name: Some("Acme API".into()),
            id: Some("proj-a".into()),
            space: Some("space-org-a".into()),
        },
    )
    .await
    .expect("add org a");
    let _proj_b = workspace::add_project(
        &core,
        AddProjectParams {
            path: p_org_b,
            name: Some("Beta API".into()),
            id: Some("proj-b".into()),
            space: Some("space-org-b".into()),
        },
    )
    .await
    .expect("add org b");

    // Link proj-a as an active contributor-only org project and proj-b to org_b.
    let _ = core.workspaces().mutate_projects(|projects, _, _| {
        for p in projects.iter_mut() {
            if p.id == proj_a.id {
                p.org_project = Some(OrgProjectLink {
                    org_id: "org_a".into(),
                    org_name: None,
                    org_logo: None,
                    org_project_id: "orgp_a1".into(),
                    slug: "acme-api".into(),
                    role: ProjectRole::Contributor,
                    can_write: true,
                    can_manage: false,
                    can_approve_production: false,
                    git_permission: GitPermission::Write,
                    org_sync_state: OrgSyncState::Active,
                    execution_policy: None,
                    access_source: Some(ProjectAccessSource::Direct),
                    via_break_glass: false,
                    vault_epoch: Some(1),
                    last_synced_at: Some(epoch_ms()),
                    paused: false,
                    discoverable: false,
                    pending_server_move: None,
                });
            } else if p.id == "proj-b" {
                p.org_project = Some(OrgProjectLink {
                    org_id: "org_b".into(),
                    org_name: None,
                    org_logo: None,
                    org_project_id: "orgp_b1".into(),
                    slug: "beta-api".into(),
                    role: ProjectRole::Lead,
                    can_write: true,
                    can_manage: true,
                    can_approve_production: true,
                    git_permission: GitPermission::Write,
                    org_sync_state: OrgSyncState::Active,
                    execution_policy: None,
                    access_source: Some(ProjectAccessSource::Direct),
                    via_break_glass: false,
                    vault_epoch: Some(1),
                    last_synced_at: Some(epoch_ms()),
                    paused: false,
                    discoverable: false,
                    pending_server_move: None,
                });
            }
        }
        Ok(())
    });

    seed_org_catalog(
        &core,
        "org_a",
        OrgRole::Member,
        false,
        vec![sample_org_project(
            "org_a",
            "orgp_a1",
            "Acme API",
            ProjectRole::Contributor,
            true,
            false,
            OrgProjectStatus::Active,
        )],
    );

    // Personal Space sees only Personal App, never org_a or org_b.
    let personal_list = tool_list(
        &core,
        &make_request(
            "chief-personal",
            "project.list",
            json!({ "refreshCatalog": false }),
        ),
    )
    .await
    .expect("personal list");
    let personal_ids: Vec<&str> = personal_list["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert_eq!(personal_ids, vec![proj_personal.id.as_str()]);

    // Org A Space sees only Acme API (not Personal App or Beta API) and exact contributor caps.
    let org_a_list = tool_list(
        &core,
        &make_request(
            "chief-org-a",
            "project.list",
            json!({ "refreshCatalog": false }),
        ),
    )
    .await
    .expect("org a list");
    let org_a_projects = org_a_list["projects"].as_array().unwrap();
    assert_eq!(org_a_projects.len(), 1);
    assert_eq!(org_a_projects[0]["id"], "proj-a");
    let caps = &org_a_projects[0]["capabilities"];
    assert_eq!(caps["canWriteOrg"], true);
    assert_eq!(caps["canAttachDetachOrgRepo"], true);
    assert_eq!(caps["canManageOrg"], false);
    assert_eq!(caps["canArchiveOrg"], false);
    assert_eq!(caps["canMergeAsSource"], false);
    assert!(caps["mergeBlockReason"]
        .as_str()
        .unwrap()
        .contains("org_attach_repo"));

    // Cross-org query explicitly blocked.
    let cross_err = tool_list(
        &core,
        &make_request(
            "chief-org-a",
            "project.list",
            json!({ "refreshCatalog": false, "orgId": "org_b" }),
        ),
    )
    .await
    .expect_err("cross org query must fail");
    assert!(cross_err.contains("Org boundary guard"));
}

#[tokio::test]
async fn plan_enforces_rbac_ceilings_canonical_ordering_and_active_org_merge_block() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core = Core::new(Default::default(), Some(dir.path())).expect("core");
    setup_space_chief(&core, "space-org-a", "Acme", Some("org_a"), "chief-org-a");

    let p_active = make_git_dir(dir.path(), "active-org-proj");
    let p_local = make_git_dir(dir.path(), "local-sprawl");
    workspace::add_project(
        &core,
        AddProjectParams {
            path: p_active,
            name: Some("Active Org".into()),
            id: Some("proj-active".into()),
            space: Some("space-org-a".into()),
        },
    )
    .await
    .expect("add active");
    workspace::add_project(
        &core,
        AddProjectParams {
            path: p_local,
            name: Some("Local Sprawl".into()),
            id: Some("proj-local".into()),
            space: Some("space-org-a".into()),
        },
    )
    .await
    .expect("add local");
    let _ = core.workspaces().mutate_projects(|projects, _, _| {
        if let Some(p) = projects.iter_mut().find(|p| p.id == "proj-active") {
            p.org_project = Some(OrgProjectLink {
                org_id: "org_a".into(),
                org_name: None,
                org_logo: None,
                org_project_id: "orgp_1".into(),
                slug: "active-org".into(),
                role: ProjectRole::Contributor,
                can_write: true,
                can_manage: false,
                can_approve_production: false,
                git_permission: GitPermission::Write,
                org_sync_state: OrgSyncState::Active,
                execution_policy: None,
                access_source: Some(ProjectAccessSource::Direct),
                via_break_glass: false,
                vault_epoch: Some(1),
                last_synced_at: Some(epoch_ms()),
                paused: false,
                discoverable: false,
                pending_server_move: None,
            });
        }
        Ok(())
    });

    seed_org_catalog(
        &core,
        "org_a",
        OrgRole::Member,
        false,
        vec![sample_org_project(
            "org_a",
            "orgp_1",
            "Active Org",
            ProjectRole::Contributor,
            true,
            false,
            OrgProjectStatus::Active,
        )],
    );

    // Contributor cannot archive org project, cannot create org project, and cannot merge active org project.
    let refused = tool_plan(
        &core,
        &make_request(
            "chief-org-a",
            "project.plan",
            json!({
                "operations": [
                    { "op": "create", "scope": "org", "name": "New Shared" },
                    { "op": "org_archive", "projectId": "proj-active" },
                    { "op": "org_restore", "orgProjectId": "orgp_1" },
                    { "op": "merge", "targetProjectId": "proj-local", "sourceProjectIds": ["proj-active"] }
                ]
            }),
        ),
    )
    .await
    .expect("plan returns structured refusals");
    assert_eq!(refused["valid"], false);
    assert!(refused["planId"].is_null());
    let codes: Vec<&str> = refused["refusals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["code"].as_str().unwrap())
        .collect();
    assert_eq!(
        codes,
        vec!["rbac_denied", "rbac_denied", "rbac_denied", "merge_blocked"]
    );

    // Canonical ordering: even when caller submits rename + org_attach_repo before create, plan orders create -> rename -> org_attach_repo.
    let ordered = tool_plan(
        &core,
        &make_request(
            "chief-org-a",
            "project.plan",
            json!({
                "operations": [
                    {
                        "op": "org_attach_repo",
                        "projectId": "proj-active",
                        "provider": "github",
                        "remoteUrl": "https://github.com/acme/web.git",
                        "repoSlug": "acme/web"
                    },
                    { "op": "rename", "projectId": "$new", "name": "New Renamed" },
                    { "op": "create", "scope": "local", "ref": "$new", "name": "New Local" }
                ]
            }),
        ),
    )
    .await
    .expect("ordered plan");
    assert_eq!(ordered["valid"], true);
    assert_eq!(ordered["tier"], 3);
    assert_eq!(ordered["requiresApproval"], true);
    let ops: Vec<&str> = ordered["orderedOps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["op"].as_str().unwrap())
        .collect();
    assert_eq!(ops, vec!["create", "rename", "org_attach_repo"]);
}

#[tokio::test]
async fn tier1_local_create_rename_and_undo_keep_folder_intact() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core = Core::new(Default::default(), Some(dir.path())).expect("core");
    setup_space_chief(&core, "space-personal", "Personal", None, "chief-personal");

    // 1. Tier 1 single local 0-repo create executes without approval card.
    let create_plan = tool_plan(
        &core,
        &make_request(
            "chief-personal",
            "project.plan",
            json!({
                "summary": "Create 0-repo project",
                "operations": [{ "op": "create", "scope": "local", "name": "Q3 Launch" }]
            }),
        ),
    )
    .await
    .expect("plan create");
    assert_eq!(create_plan["valid"], true);
    assert_eq!(create_plan["tier"], 1);
    assert_eq!(create_plan["requiresApproval"], false);

    let create_applied = tool_apply(
        &core,
        &make_request(
            "chief-personal",
            "project.apply",
            json!({
                "planId": create_plan["planId"],
                "stateRevision": create_plan["stateRevision"],
            }),
        ),
    )
    .await
    .expect("apply create");
    assert_eq!(create_applied["ok"], true);
    let created_id = create_applied["applied"][0]["result"]["projectId"]
        .as_str()
        .unwrap()
        .to_owned();
    let original_path = core
        .workspaces()
        .project_info(&created_id)
        .expect("project exists")
        .path
        .clone();

    // 2. Tier 1 display rename changes name ONLY (never moves folder on disk).
    let rename_plan = tool_plan(
        &core,
        &make_request(
            "chief-personal",
            "project.plan",
            json!({
                "operations": [{ "op": "rename", "projectId": created_id, "name": "Q4 Launch" }]
            }),
        ),
    )
    .await
    .expect("plan rename");
    let rename_applied = tool_apply(
        &core,
        &make_request(
            "chief-personal",
            "project.apply",
            json!({ "planId": rename_plan["planId"] }),
        ),
    )
    .await
    .expect("apply rename");
    let updated = core.workspaces().project_info(&created_id).unwrap();
    assert_eq!(updated.name, "Q4 Launch");
    assert_eq!(
        updated.path, original_path,
        "display rename must not move folder"
    );

    // 3. Undo rename restores Q3 Launch.
    let undo_token = rename_applied["batchUndoToken"].as_str().unwrap();
    let undone = tool_undo(
        &core,
        &make_request(
            "chief-personal",
            "project.undo",
            json!({ "batchUndoToken": undo_token }),
        ),
    )
    .await
    .expect("undo rename");
    assert_eq!(undone["ok"], true);
    assert_eq!(
        core.workspaces().project_info(&created_id).unwrap().name,
        "Q3 Launch"
    );
}

#[tokio::test]
async fn tier2_bulk_plan_requires_approval_and_supports_reverse_lifo_undo_and_taint_block() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core = Core::new(Default::default(), Some(dir.path())).expect("core");
    setup_space_chief(&core, "space-personal", "Personal", None, "chief-personal");
    let repo_dir = make_git_dir(dir.path(), "extra-repo");

    let bulk_plan = tool_plan(
        &core,
        &make_request(
            "chief-personal",
            "project.plan",
            json!({
                "summary": "Create project and attach repo",
                "operations": [
                    { "op": "attach_repo", "projectId": "$p", "repoPath": repo_dir.to_string_lossy() },
                    { "op": "create", "scope": "local", "ref": "$p", "name": "Multi Repo" }
                ]
            }),
        ),
    )
    .await
    .expect("bulk plan");
    assert_eq!(bulk_plan["valid"], true);
    assert_eq!(bulk_plan["tier"], 2);
    assert_eq!(bulk_plan["requiresApproval"], true);

    // Calling apply opens a blocking human approval card instead of executing immediately.
    let pending = tool_apply(
        &core,
        &make_request(
            "chief-personal",
            "project.apply",
            json!({ "planId": bulk_plan["planId"] }),
        ),
    )
    .await
    .expect("pending approval");
    assert!(pending.as_str().unwrap().contains("sent for approval"));
    let open_calls = core.harness().questions.open_calls_for_test();
    let gate = open_calls
        .iter()
        .find(|call| {
            call.title
                .as_deref()
                .is_some_and(|t| t.starts_with("Approve project plan"))
        })
        .expect("project plan approval ask");
    assert_eq!(
        gate.pick, None,
        "project.apply approval gate must not set a pick"
    );
    assert!(gate.action.is_some());
    assert!(
        core.workspaces()
            .projects()
            .into_iter()
            .all(|p| p.name != "Multi Repo"),
        "project must not be created before approval"
    );

    // Approve via approvals::settle (choice 0 = Apply plan).
    let approval = core
        .harness()
        .questions
        .open_approvals_for_test()
        .into_iter()
        .next()
        .expect("open approval card");
    let settled = approvals::settle(&core, &approval, Some(0))
        .await
        .expect("settle approval");
    assert!(settled.contains("batchUndoToken"));

    let created = core
        .workspaces()
        .projects()
        .into_iter()
        .find(|p| p.name == "Multi Repo")
        .expect("project created after approval");
    assert_eq!(created.repos.len(), 1);

    // Extract batchUndoToken from settled JSON and test untrusted-taint hard block on undo.
    let settled_body = settled
        .split_once("Result:\n")
        .map(|(_, body)| body)
        .unwrap_or(&settled);
    let settled_json: Value = serde_json::from_str(settled_body).expect("settled json");
    let undo_token = settled_json["batchUndoToken"].as_str().unwrap().to_owned();

    core.space()
        .taint()
        .mark_untrusted("chief-personal", "web:https://untrusted.example");
    let taint_err = tool_undo(
        &core,
        &make_request(
            "chief-personal",
            "project.undo",
            json!({ "batchUndoToken": undo_token }),
        ),
    )
    .await
    .expect_err("untrusted taint must hard-block undo");
    assert!(taint_err.contains("untrusted-taint"));

    // Clear taint and verify reverse-LIFO undo detaches repo and removes created project.
    core.space().taint().clear("chief-personal");
    let undone = tool_undo(
        &core,
        &make_request(
            "chief-personal",
            "project.undo",
            json!({ "batchUndoToken": undo_token }),
        ),
    )
    .await
    .expect("undo bulk");
    assert_eq!(undone["ok"], true);
    assert!(
        core.workspaces().project_info(&created.id).is_none(),
        "created project should be removed on undo"
    );
}

#[tokio::test]
async fn apply_rejects_stale_toctou_state_revision() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core = Core::new(Default::default(), Some(dir.path())).expect("core");
    setup_space_chief(&core, "space-personal", "Personal", None, "chief-personal");

    let plan = tool_plan(
        &core,
        &make_request(
            "chief-personal",
            "project.plan",
            json!({
                "operations": [{ "op": "create", "scope": "local", "name": "Alpha" }]
            }),
        ),
    )
    .await
    .expect("plan");

    // Mutate workspace out-of-band so live stateRevision drifts.
    let other_dir = make_git_dir(dir.path(), "concurrent-proj");
    workspace::add_project(
        &core,
        AddProjectParams {
            path: other_dir,
            name: Some("Concurrent".into()),
            id: Some("proj-concurrent".into()),
            space: Some("space-personal".into()),
        },
    )
    .await
    .expect("add concurrent");

    let err = tool_apply(
        &core,
        &make_request(
            "chief-personal",
            "project.apply",
            json!({ "planId": plan["planId"] }),
        ),
    )
    .await
    .expect_err("stale revision must fail");
    assert!(err.contains("changed since `project.plan`"));
}

#[tokio::test(flavor = "multi_thread")]
async fn merge_plan_apply_and_undo_delegate_to_core_merge_projects() {
    use sikemux_calls::memory::{MemoryAddParams, MemoryParams, NewMemory};
    use sikemux_view::memory::Store;

    let dir = tempfile::tempdir().expect("tempdir");
    let core =
        Core::new(Default::default(), Some(&dir.path().join("data"))).expect("core with data_dir");
    setup_space_chief(&core, "space-personal", "Personal", None, "chief-personal");

    let shop_dir = make_git_dir(dir.path(), "shop");
    let api_dir = make_git_dir(dir.path(), "api");
    let shop = workspace::add_project(
        &core,
        AddProjectParams {
            path: shop_dir,
            name: Some("Shop".into()),
            id: Some("proj-shop".into()),
            space: Some("space-personal".into()),
        },
    )
    .await
    .expect("add shop");
    let api = workspace::add_project(
        &core,
        AddProjectParams {
            path: api_dir,
            name: Some("API".into()),
            id: Some("proj-api".into()),
            space: Some("space-personal".into()),
        },
    )
    .await
    .expect("add api");

    // Seed a project memory rule on `api` so we verify real core merge + undo moves and restores it.
    crate::server::memory::person_add(
        &core,
        crate::server::access::Peer::App,
        MemoryAddParams {
            project: api.path.to_string_lossy().into_owned(),
            entry: NewMemory::Rule {
                text: "Keep API backward compatible".into(),
                goal: None,
                sensitive: false,
                store: Store::Project,
                pinned: false,
                supersedes: None,
            },
        },
    )
    .await
    .expect("add api rule");

    // Plan the merge via Space @Chief `project.plan`.
    let plan = tool_plan(
        &core,
        &make_request(
            "chief-personal",
            "project.plan",
            json!({
                "summary": "Fold API into Shop",
                "operations": [{
                    "op": "merge",
                    "targetProjectId": shop.id,
                    "sourceProjectIds": [api.id],
                }]
            }),
        ),
    )
    .await
    .expect("merge plan");
    assert_eq!(plan["valid"], true);
    assert_eq!(plan["tier"], 2);
    assert_eq!(plan["requiresApproval"], true);
    assert!(
        plan["diff"][0].as_str().unwrap().contains("1 note(s)"),
        "preview diff should reflect real merge_projects::preview counts: {:?}",
        plan["diff"]
    );

    // Apply opens a blocking human approval card.
    let pending = tool_apply(
        &core,
        &make_request(
            "chief-personal",
            "project.apply",
            json!({
                "planId": plan["planId"],
                "stateRevision": plan["stateRevision"],
            }),
        ),
    )
    .await
    .expect("pending approval");
    assert!(pending.as_str().unwrap().contains("sent for approval"));

    // Approve and execute real `merge_projects::merge`.
    let approval = core
        .harness()
        .questions
        .open_approvals_for_test()
        .into_iter()
        .next()
        .expect("open approval");
    let settled = approvals::settle(&core, &approval, Some(0))
        .await
        .expect("settle merge");
    let settled_body = settled
        .split_once("Result:\n")
        .map(|(_, body)| body)
        .unwrap_or(&settled);
    let settled_json: Value = serde_json::from_str(settled_body).expect("settled json");
    assert_eq!(settled_json["ok"], true, "merge result: {settled_json}");

    // `api` left the rail and its repo + rule moved into `shop`.
    assert!(core.workspaces().project_info(&api.id).is_none());
    let merged_shop = core
        .workspaces()
        .project_info(&shop.id)
        .expect("shop remains");
    assert_eq!(merged_shop.repos.len(), 2);

    let shop_rules: Vec<String> = crate::server::memory::person_view(
        &core,
        crate::server::access::Peer::App,
        MemoryParams {
            project: shop.path.to_string_lossy().into_owned(),
        },
    )
    .await
    .expect("shop memory")
    .stores
    .into_iter()
    .filter(|s| s.store == Store::Project)
    .flat_map(|s| s.rules)
    .map(|r| r.rule.text)
    .collect();
    assert_eq!(shop_rules, vec!["Keep API backward compatible"]);

    // Undo via `project.undo` delegates to `merge_projects::undo` and restores `api`.
    let undo_token = settled_json["batchUndoToken"]
        .as_str()
        .expect("batchUndoToken");
    let undone = tool_undo(
        &core,
        &make_request(
            "chief-personal",
            "project.undo",
            json!({ "batchUndoToken": undo_token }),
        ),
    )
    .await
    .expect("undo merge");
    assert_eq!(undone["ok"], true, "undo result: {undone}");
    assert!(core.workspaces().project_info(&api.id).is_some());

    let api_rules: Vec<String> = crate::server::memory::person_view(
        &core,
        crate::server::access::Peer::App,
        MemoryParams {
            project: api.path.to_string_lossy().into_owned(),
        },
    )
    .await
    .expect("api memory")
    .stores
    .into_iter()
    .filter(|s| s.store == Store::Project)
    .flat_map(|s| s.rules)
    .map(|r| r.rule.text)
    .collect();
    assert_eq!(api_rules, vec!["Keep API backward compatible"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn compound_create_rename_merge_undoes_cleanly_in_reverse_lifo_order() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core =
        Core::new(Default::default(), Some(&dir.path().join("data"))).expect("core with data_dir");
    setup_space_chief(&core, "space-personal", "Personal", None, "chief-personal");

    let svc_a_dir = make_git_dir(dir.path(), "svc-a");
    let svc_b_dir = make_git_dir(dir.path(), "svc-b");
    let svc_a = workspace::add_project(
        &core,
        AddProjectParams {
            path: svc_a_dir,
            name: Some("Service A".into()),
            id: Some("proj-svc-a".into()),
            space: Some("space-personal".into()),
        },
    )
    .await
    .expect("add svc-a");
    let svc_b = workspace::add_project(
        &core,
        AddProjectParams {
            path: svc_b_dir,
            name: Some("Service B".into()),
            id: Some("proj-svc-b".into()),
            space: Some("space-personal".into()),
        },
    )
    .await
    .expect("add svc-b");

    // Submit out-of-order: merge -> rename -> create. Canonical order must run create -> rename -> merge.
    let plan = tool_plan(
        &core,
        &make_request(
            "chief-personal",
            "project.plan",
            json!({
                "summary": "Group services into Platform",
                "operations": [
                    {
                        "op": "merge",
                        "targetProjectId": "$plat",
                        "sourceIds": [svc_a.id, svc_b.id]
                    },
                    { "op": "rename", "projectId": "$plat", "name": "Platform" },
                    { "op": "create", "scope": "local", "ref": "$plat", "name": "Plat" }
                ]
            }),
        ),
    )
    .await
    .expect("compound plan");
    assert_eq!(plan["valid"], true);
    let ordered_ops: Vec<&str> = plan["orderedOps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["op"].as_str().unwrap())
        .collect();
    assert_eq!(ordered_ops, vec!["create", "rename", "merge"]);

    let _pending = tool_apply(
        &core,
        &make_request(
            "chief-personal",
            "project.apply",
            json!({ "planId": plan["planId"] }),
        ),
    )
    .await
    .expect("pending approval");

    let approval = core
        .harness()
        .questions
        .open_approvals_for_test()
        .into_iter()
        .next()
        .expect("open approval");
    let settled = approvals::settle(&core, &approval, Some(0))
        .await
        .expect("settle compound");
    let settled_body = settled
        .split_once("Result:\n")
        .map(|(_, body)| body)
        .unwrap_or(&settled);
    let settled_json: Value = serde_json::from_str(settled_body).expect("settled json");
    assert_eq!(settled_json["ok"], true, "compound result: {settled_json}");

    let plat = core
        .workspaces()
        .projects()
        .into_iter()
        .find(|p| p.name == "Platform")
        .expect("Platform project created and renamed");
    assert!(core.workspaces().project_info(&svc_a.id).is_none());
    assert!(core.workspaces().project_info(&svc_b.id).is_none());
    assert_eq!(plat.repos.len(), 2);

    // Reverse-LIFO undo: unmerge first -> undo rename -> remove created Platform.
    let undo_token = settled_json["batchUndoToken"]
        .as_str()
        .expect("batchUndoToken");
    let undone = tool_undo(
        &core,
        &make_request(
            "chief-personal",
            "project.undo",
            json!({ "batchUndoToken": undo_token }),
        ),
    )
    .await
    .expect("undo compound");
    assert_eq!(undone["ok"], true, "undo compound: {undone}");
    assert!(core.workspaces().project_info(&plat.id).is_none());
    assert!(core.workspaces().project_info(&svc_a.id).is_some());
    assert!(core.workspaces().project_info(&svc_b.id).is_some());
}

fn make_git_dir_with_remote(parent: &Path, name: &str, remote_url: Option<&str>) -> PathBuf {
    let dir = make_git_dir(parent, name);
    if let Some(url) = remote_url {
        let out = sikemux_process::user_environment::command("git")
            .args(["remote", "add", "origin", url])
            .current_dir(&dir)
            .output()
            .expect("git remote add");
        assert!(out.status.success(), "git remote add failed");
    }
    dir
}

#[tokio::test]
async fn list_and_plan_include_inherited_and_legacy_shared_space_projects_without_cross_space_leaks(
) {
    let dir = tempfile::tempdir().expect("tempdir");
    let core =
        Core::new(Default::default(), Some(&dir.path().join("data"))).expect("core with data_dir");

    setup_space_chief(
        &core,
        "space-work",
        "Work",
        Some("org_swishx"),
        "chief-work",
    );
    setup_space_chief(
        &core,
        "space-other-org",
        "Other Org",
        Some("org_other"),
        "chief-other-org",
    );
    setup_space_chief(&core, "space-personal", "Home", None, "chief-personal");

    // Work Space 0-repo container + inherited child repos (persisted space: None, inherited via Reaches).
    let swishx_root = dir.path().join("swishx");
    std::fs::create_dir_all(&swishx_root).expect("mkdir swishx");
    let miq_web = make_git_dir(&swishx_root, "marketingiq-web");
    let academy_mob = make_git_dir(&swishx_root, "academy-mobile");
    let terraform = make_git_dir(&swishx_root, "terraform");
    let analytics = make_git_dir(&swishx_root, "analytics-service");

    // Multi-repo project explicitly placed in Work Space.
    let miq_root = dir.path().join("marketingiq");
    std::fs::create_dir_all(&miq_root).expect("mkdir marketingiq");
    let miq_r1 = make_git_dir(&miq_root, "api");
    let miq_r2 = make_git_dir(&miq_root, "worker");

    // Standalone repo outside swishx/ with space: None, connected via legacy board share.
    let user_svc = make_git_dir(dir.path(), "user-service");

    // Other org Space container + inherited child.
    let other_root = dir.path().join("other-org");
    std::fs::create_dir_all(&other_root).expect("mkdir other-org");
    let other_secret = make_git_dir(&other_root, "secret-svc");

    // Personal Space container + inherited child.
    let personal_root = dir.path().join("personal");
    std::fs::create_dir_all(&personal_root).expect("mkdir personal");
    let personal_app = make_git_dir(&personal_root, "side-project");

    workspace::add_project(
        &core,
        AddProjectParams {
            path: swishx_root.clone(),
            name: Some("swishx".into()),
            id: Some("proj-swishx".into()),
            space: Some("space-work".into()),
        },
    )
    .await
    .expect("add swishx");

    let miq = workspace::add_project(
        &core,
        AddProjectParams {
            path: miq_root.clone(),
            name: Some("marketingiq".into()),
            id: Some("proj-marketingiq".into()),
            space: Some("space-work".into()),
        },
    )
    .await
    .expect("add marketingiq");
    workspace::attach_project_repo(
        &core,
        AttachProjectRepoParams {
            project_id: miq.id.clone(),
            path: miq_r1,
            name: Some("api".into()),
            primary: true,
        },
    )
    .await
    .expect("attach miq api");
    workspace::attach_project_repo(
        &core,
        AttachProjectRepoParams {
            project_id: miq.id.clone(),
            path: miq_r2,
            name: Some("worker".into()),
            primary: false,
        },
    )
    .await
    .expect("attach miq worker");

    for (id, name, path) in [
        ("proj-miq-web", "marketingiq-web", miq_web),
        ("proj-academy", "academy-mobile", academy_mob),
        ("proj-terraform", "terraform", terraform),
        ("proj-analytics", "analytics-service", analytics),
    ] {
        workspace::add_project(
            &core,
            AddProjectParams {
                path,
                name: Some(name.into()),
                id: Some(id.into()),
                space: None,
            },
        )
        .await
        .expect("add inherited child");
    }

    let user_svc_proj = workspace::add_project(
        &core,
        AddProjectParams {
            path: user_svc.clone(),
            name: Some("user-service".into()),
            id: Some("proj-user-svc".into()),
            space: None,
        },
    )
    .await
    .expect("add user-service");
    let user_svc_id = user_svc_proj.id.clone();
    core.workspaces()
        .mutate_projects(|projects, _, _| {
            if let Some(p) = projects.iter_mut().find(|p| p.id == user_svc_id) {
                p.org_project = Some(sikemux_view::org_catalog::OrgProjectLink {
                    org_id: "org_swishx".into(),
                    org_name: None,
                    org_logo: None,
                    org_project_id: "op-user-svc".into(),
                    slug: "user-service".into(),
                    role: sikemux_view::org_catalog::ProjectRole::Lead,
                    can_write: true,
                    can_manage: true,
                    can_approve_production: false,
                    git_permission: sikemux_calls::org_catalog::GitPermission::Write,
                    org_sync_state: sikemux_view::org_catalog::OrgSyncState::Active,
                    execution_policy: None,
                    access_source: Some(sikemux_calls::org_catalog::ProjectAccessSource::Direct),
                    via_break_glass: false,
                    vault_epoch: Some(1),
                    last_synced_at: Some(1),
                    paused: false,
                    discoverable: false,
                    pending_server_move: None,
                });
            }
            Ok(())
        })
        .expect("link user-service to org");
    seed_org_catalog(
        &core,
        "org_swishx",
        OrgRole::Admin,
        true,
        vec![sample_org_project(
            "org_swishx",
            "op-user-svc",
            "user-service",
            ProjectRole::Lead,
            true,
            true,
            OrgProjectStatus::Active,
        )],
    );

    workspace::add_project(
        &core,
        AddProjectParams {
            path: other_root,
            name: Some("other-org".into()),
            id: Some("proj-other-root".into()),
            space: Some("space-other-org".into()),
        },
    )
    .await
    .expect("add other root");
    workspace::add_project(
        &core,
        AddProjectParams {
            path: other_secret,
            name: Some("secret-svc".into()),
            id: Some("proj-other-secret".into()),
            space: None,
        },
    )
    .await
    .expect("add other secret");

    workspace::add_project(
        &core,
        AddProjectParams {
            path: personal_root,
            name: Some("personal".into()),
            id: Some("proj-personal-root".into()),
            space: Some("space-personal".into()),
        },
    )
    .await
    .expect("add personal root");
    workspace::add_project(
        &core,
        AddProjectParams {
            path: personal_app,
            name: Some("side-project".into()),
            id: Some("proj-personal-app".into()),
            space: None,
        },
    )
    .await
    .expect("add personal app");

    // Work Space `project.list` must return all 7 Work Space projects (including inherited children
    // and legacy org-shared project) and zero projects from Personal or Other Org spaces.
    let work_list = tool_list(
        &core,
        &make_request(
            "chief-work",
            "project.list",
            json!({ "refreshCatalog": false, "includeArchived": true, "includeGroupingHints": true }),
        ),
    )
    .await
    .expect("work list");
    let mut work_ids: Vec<&str> = work_list["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    work_ids.sort();
    assert_eq!(
        work_ids,
        vec![
            "proj-academy",
            "proj-analytics",
            "proj-marketingiq",
            "proj-miq-web",
            "proj-swishx",
            "proj-terraform",
            "proj-user-svc",
        ]
    );
    // Effective space on inherited children matches `Workspaces::projects_in_space`.
    let tf_row = work_list["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "proj-terraform")
        .unwrap();
    assert_eq!(tf_row["space"], "space-work");

    // Work Space `project.plan` can target both an inherited child and the legacy org-shared project.
    let valid_plan = tool_plan(
        &core,
        &make_request(
            "chief-work",
            "project.plan",
            json!({
                "summary": "Rename inherited and legacy-shared projects",
                "operations": [
                    { "op": "rename", "scope": "local", "projectId": "proj-terraform", "name": "Terraform Infra" },
                    { "op": "rename", "scope": "org", "projectId": "proj-user-svc", "name": "User Service" }
                ]
            }),
        ),
    )
    .await
    .expect("work plan");
    assert_eq!(
        valid_plan["valid"], true,
        "refusals: {:?}",
        valid_plan["refusals"]
    );

    // Cross-Space targets remain refused.
    let cross_plan = tool_plan(
        &core,
        &make_request(
            "chief-work",
            "project.plan",
            json!({
                "operations": [
                    { "op": "rename", "scope": "local", "projectId": "proj-other-secret", "name": "Nope" },
                    { "op": "rename", "scope": "local", "projectId": "proj-personal-app", "name": "Nope2" }
                ]
            }),
        ),
    )
    .await
    .expect("cross plan");
    assert_eq!(cross_plan["valid"], false);
    let codes: Vec<&str> = cross_plan["refusals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["code"].as_str().unwrap())
        .collect();
    assert_eq!(codes, vec!["not_in_space", "not_in_space"]);

    // Personal Space must NEVER see inherited org-Space children or legacy org-shared projects.
    let personal_list = tool_list(
        &core,
        &make_request(
            "chief-personal",
            "project.list",
            json!({ "refreshCatalog": false }),
        ),
    )
    .await
    .expect("personal list");
    let mut personal_ids: Vec<&str> = personal_list["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    personal_ids.sort();
    assert_eq!(
        personal_ids,
        vec!["proj-personal-app", "proj-personal-root"]
    );

    // Other Org Space must ONLY see its own container + inherited child.
    let other_list = tool_list(
        &core,
        &make_request(
            "chief-other-org",
            "project.list",
            json!({ "refreshCatalog": false }),
        ),
    )
    .await
    .expect("other list");
    let mut other_ids: Vec<&str> = other_list["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    other_ids.sort();
    assert_eq!(other_ids, vec!["proj-other-root", "proj-other-secret"]);
}

#[tokio::test]
async fn list_discovers_unattached_child_git_repos_and_plan_attaches_them_safely() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core =
        Core::new(Default::default(), Some(&dir.path().join("data"))).expect("core with data_dir");

    setup_space_chief(
        &core,
        "space-work",
        "Work",
        Some("org_swishx"),
        "chief-work",
    );
    setup_space_chief(&core, "space-personal", "Home", None, "chief-personal");

    let swishx_root = dir.path().join("swishx");
    std::fs::create_dir_all(&swishx_root).expect("mkdir swishx");

    // Unopened depth-1 git repo with GitHub SSH remote.
    let billing_dir = make_git_dir_with_remote(
        &swishx_root,
        "unopened-billing",
        Some("git@github.com:swishx/billing-service.git"),
    );
    // Commit once so we can also create a linked worktree to verify worktrees are skipped.
    let commit_out = sikemux_process::user_environment::command("git")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "--allow-empty",
            "-m",
            "init",
        ])
        .current_dir(&billing_dir)
        .output()
        .expect("git commit");
    assert!(commit_out.status.success(), "git commit failed");
    let wt_dir = swishx_root.join("linked-wt");
    let wt_out = sikemux_process::user_environment::command("git")
        .args([
            "worktree",
            "add",
            "-b",
            "wt-branch",
            wt_dir.to_str().unwrap(),
        ])
        .current_dir(&billing_dir)
        .output()
        .expect("git worktree add");
    assert!(wt_out.status.success(), "git worktree add failed");

    // Unopened depth-2 git repo with Bitbucket Cloud HTTPS remote.
    let services_dir = swishx_root.join("services");
    std::fs::create_dir_all(&services_dir).expect("mkdir services");
    let _auth_dir = make_git_dir_with_remote(
        &services_dir,
        "unopened-auth",
        Some("https://bitbucket.org/swishx/auth-svc.git"),
    );

    // Depth-1 git repo already opened as a separate project in the SAME Space (inherits space-work).
    let tf_dir = make_git_dir_with_remote(
        &swishx_root,
        "opened-terraform",
        Some("git@gitlab.com:swishx/terraform.git"),
    );

    // Depth-1 git repo already attached to `swishx` (must be excluded from `discoveredRepos`).
    let attached_dir = make_git_dir_with_remote(
        &swishx_root,
        "attached-api",
        Some("https://github.com/swishx/attached-api.git"),
    );

    // Git repo inside `node_modules` (must be skipped).
    let nm_dir = swishx_root.join("node_modules");
    std::fs::create_dir_all(&nm_dir).expect("mkdir node_modules");
    let _fake_nm = make_git_dir(&nm_dir, "fake-repo");

    // Child repo explicitly placed in Personal Space (must NOT leak into Work Space discovery or plan).
    let personal_child = make_git_dir_with_remote(
        &swishx_root,
        "personal-escape",
        Some("git@github.com:me/personal.git"),
    );

    let swishx_proj = workspace::add_project(
        &core,
        AddProjectParams {
            path: swishx_root.clone(),
            name: Some("swishx".into()),
            id: Some("proj-swishx".into()),
            space: Some("space-work".into()),
        },
    )
    .await
    .expect("add swishx");
    workspace::attach_project_repo(
        &core,
        AttachProjectRepoParams {
            project_id: swishx_proj.id.clone(),
            path: attached_dir,
            name: Some("attached-api".into()),
            primary: true,
        },
    )
    .await
    .expect("attach api");

    workspace::add_project(
        &core,
        AddProjectParams {
            path: tf_dir,
            name: Some("terraform".into()),
            id: Some("proj-terraform".into()),
            space: None,
        },
    )
    .await
    .expect("add terraform");

    workspace::add_project(
        &core,
        AddProjectParams {
            path: personal_child.clone(),
            name: Some("personal-escape".into()),
            id: Some("proj-personal-escape".into()),
            space: Some("space-personal".into()),
        },
    )
    .await
    .expect("add personal child");

    let list = tool_list(
        &core,
        &make_request(
            "chief-work",
            "project.list",
            json!({ "refreshCatalog": false }),
        ),
    )
    .await
    .expect("work list");
    let projects = list["projects"].as_array().unwrap();
    let swishx_row = projects
        .iter()
        .find(|p| p["id"] == "proj-swishx")
        .expect("swishx row");
    let discovered = swishx_row["discoveredRepos"]
        .as_array()
        .expect("discoveredRepos array");
    let names: Vec<&str> = discovered
        .iter()
        .map(|d| d["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        vec![
            "opened-terraform",
            "services/unopened-auth",
            "unopened-billing"
        ],
        "unexpected discoveredRepos: {discovered:?}"
    );

    let billing = discovered
        .iter()
        .find(|d| d["name"] == "unopened-billing")
        .unwrap();
    assert_eq!(
        billing["remoteUrl"],
        "git@github.com:swishx/billing-service.git"
    );
    assert_eq!(billing["repoSlug"], "swishx/billing-service");
    assert_eq!(billing["provider"], "github");
    assert!(billing["alreadyOpenedProjectId"].is_null());

    let auth = discovered
        .iter()
        .find(|d| d["name"] == "services/unopened-auth")
        .unwrap();
    assert_eq!(auth["repoSlug"], "swishx/auth-svc");
    assert_eq!(auth["provider"], "bitbucket_cloud");
    assert!(auth["alreadyOpenedProjectId"].is_null());

    let opened_tf = discovered
        .iter()
        .find(|d| d["name"] == "opened-terraform")
        .unwrap();
    assert_eq!(opened_tf["repoSlug"], "swishx/terraform");
    assert_eq!(opened_tf["provider"], "gitlab");
    assert_eq!(opened_tf["alreadyOpenedProjectId"], "proj-terraform");

    // A git-repo project itself does not descend for child repos.
    let tf_row = projects
        .iter()
        .find(|p| p["id"] == "proj-terraform")
        .expect("terraform row");
    assert_eq!(tf_row["discoveredRepos"].as_array().unwrap().len(), 0);

    // Work Space `project.plan` + `project.apply` can cleanly attach the unopened discovered repo.
    let billing_path = billing["path"].as_str().unwrap().to_owned();
    let attach_plan = tool_plan(
        &core,
        &make_request(
            "chief-work",
            "project.plan",
            json!({
                "summary": "Attach discovered billing repo to swishx",
                "operations": [
                    { "op": "attach_repo", "scope": "local", "projectId": "proj-swishx", "repoPath": billing_path }
                ]
            }),
        ),
    )
    .await
    .expect("attach plan");
    assert_eq!(
        attach_plan["valid"], true,
        "refusals: {:?}",
        attach_plan["refusals"]
    );
    let applied = tool_apply(
        &core,
        &make_request(
            "chief-work",
            "project.apply",
            json!({ "planId": attach_plan["planId"] }),
        ),
    )
    .await
    .expect("attach apply");
    assert_eq!(applied["ok"], true, "apply failed: {applied}");

    // Once attached, `unopened-billing` moves from `discoveredRepos` into `repos`.
    let after_list = tool_list(
        &core,
        &make_request(
            "chief-work",
            "project.list",
            json!({ "refreshCatalog": false }),
        ),
    )
    .await
    .expect("after list");
    let after_swishx = after_list["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "proj-swishx")
        .unwrap();
    assert_eq!(after_swishx["repoCount"], 2);
    let after_names: Vec<&str> = after_swishx["discoveredRepos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        after_names,
        vec!["opened-terraform", "services/unopened-auth"]
    );

    // Attempting to attach the child repo that was moved to Personal Space is refused.
    let blocked_plan = tool_plan(
        &core,
        &make_request(
            "chief-work",
            "project.plan",
            json!({
                "operations": [
                    {
                        "op": "attach_repo",
                        "scope": "local",
                        "projectId": "proj-swishx",
                        "repoPath": personal_child.to_string_lossy()
                    }
                ]
            }),
        ),
    )
    .await
    .expect("blocked plan");
    assert_eq!(blocked_plan["valid"], false);
    assert_eq!(blocked_plan["refusals"][0]["code"], "space_boundary");
}

#[test]
fn parse_remote_metadata_classifies_ssh_bitbucket_org_as_bitbucket_cloud() {
    for url in [
        "git@ssh.bitbucket.org:benplat/academy-mobile.git",
        "ssh://git@ssh.bitbucket.org/benplat/academy-mobile.git",
        "ssh://git@ssh.bitbucket.org:22/benplat/academy-mobile.git",
        "git@altssh.bitbucket.org:benplat/academy-mobile.git",
        "git@bitbucket.org:benplat/academy-mobile.git",
        "https://bitbucket.org/benplat/academy-mobile.git",
    ] {
        let (slug, provider) = parse_remote_metadata(url);
        assert_eq!(
            slug.as_deref(),
            Some("benplat/academy-mobile"),
            "slug mismatch for {url}"
        );
        assert_eq!(
            provider,
            Some(sikemux_calls::org_catalog::GitProvider::BitbucketCloud),
            "provider mismatch for {url}"
        );
    }

    let (_, dc_provider) =
        parse_remote_metadata("https://bitbucket.acme.internal/scm/proj/repo.git");
    assert_eq!(
        dc_provider,
        Some(sikemux_calls::org_catalog::GitProvider::BitbucketDc)
    );
}

#[tokio::test]
async fn rename_and_org_connect_preserve_memory_counts_and_self_heal_orphaned_store() {
    use crate::server::memory;
    use sikemux_calls::memory::{MemoryAddParams, NewMemory};
    use sikemux_calls::org_catalog::{GitProvider, OrgCatalogRepo};
    use sikemux_serve::server::access::Peer;
    use sikemux_view::memory::Store;

    let dir = tempfile::tempdir().expect("tempdir");
    let data_dir = dir.path().join("data");
    let core = Core::new(Default::default(), Some(&data_dir)).expect("core with data_dir");

    setup_space_chief(
        &core,
        "space-work",
        "Work",
        Some("org_swishx"),
        "chief-work",
    );

    let studio_dir = dir.path().join("marketingiq");
    std::fs::create_dir_all(&studio_dir).expect("mkdir marketingiq");
    let web_repo = make_git_dir_with_remote(
        &studio_dir,
        "marketingiq-web",
        Some("git@ssh.bitbucket.org:benplat/marketingiq-web.git"),
    );

    let miq = workspace::add_project(
        &core,
        AddProjectParams {
            path: studio_dir.clone(),
            name: Some("marketingiq".into()),
            id: Some("proj-studio".into()),
            space: Some("space-work".into()),
        },
    )
    .await
    .expect("add marketingiq");
    workspace::attach_project_repo(
        &core,
        AttachProjectRepoParams {
            project_id: miq.id.clone(),
            path: web_repo.clone(),
            name: Some("marketingiq-web".into()),
            primary: true,
        },
    )
    .await
    .expect("attach web repo");
    memory::rekey(&core, &[]);

    let studio_path = studio_dir.to_string_lossy().into_owned();
    for rule_text in ["Always use pnpm in Studio", "Never push directly to prod"] {
        memory::person_add(
            &core,
            Peer::App,
            MemoryAddParams {
                project: studio_path.clone(),
                entry: NewMemory::Rule {
                    text: rule_text.into(),
                    goal: None,
                    sensitive: false,
                    store: Store::Project,
                    pinned: false,
                    supersedes: None,
                },
            },
        )
        .await
        .expect("add project rule");
    }
    memory::person_add(
        &core,
        Peer::App,
        MemoryAddParams {
            project: studio_path.clone(),
            entry: NewMemory::Knowledge {
                text: "Studio deploys via Bitbucket Pipelines".into(),
                about: Vec::new(),
                sensitive: false,
                check: None,
                store: Store::Project,
                pinned: false,
                supersedes: None,
            },
        },
    )
    .await
    .expect("add project knowledge");

    async fn list_activity(core: &Arc<Core>) -> (u64, u64, Value) {
        let list = tool_list(
            core,
            &make_request(
                "chief-work",
                "project.list",
                json!({ "refreshCatalog": false }),
            ),
        )
        .await
        .expect("list");
        let row = list["projects"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == "proj-studio")
            .cloned()
            .expect("proj-studio row");
        (
            row["activity"]["memoryRules"].as_u64().unwrap(),
            row["activity"]["memoryKnowledge"].as_u64().unwrap(),
            row,
        )
    }

    assert_eq!(list_activity(&core).await.0, 2);
    assert_eq!(list_activity(&core).await.1, 1);

    // 1. Rename `marketingiq` -> `Studio` via `project.plan` + `project.apply`.
    let rename_plan = tool_plan(
        &core,
        &make_request(
            "chief-work",
            "project.plan",
            json!({
                "summary": "Rename marketingiq to Studio",
                "operations": [
                    { "op": "rename", "scope": "local", "projectId": "proj-studio", "name": "Studio" }
                ]
            }),
        ),
    )
    .await
    .expect("rename plan");
    assert_eq!(rename_plan["valid"], true);
    let applied = tool_apply(
        &core,
        &make_request(
            "chief-work",
            "project.apply",
            json!({ "planId": rename_plan["planId"] }),
        ),
    )
    .await
    .expect("rename apply");
    assert_eq!(applied["ok"], true);
    let (rules_after_rename, know_after_rename, _) = list_activity(&core).await;
    assert_eq!((rules_after_rename, know_after_rename), (2, 1));

    // 2. Connect `Studio` to org project (transitions identity from `ws:...` -> `orgproj:...`).
    let mut cproj = sample_org_project(
        "org_swishx",
        "op-studio",
        "Studio",
        ProjectRole::Lead,
        true,
        true,
        OrgProjectStatus::Active,
    );
    cproj.repos.push(OrgCatalogRepo {
        id: "org-repo-web".into(),
        alias: "marketingiq-web".into(),
        provider: GitProvider::BitbucketCloud,
        repo_slug: "benplat/marketingiq-web".into(),
        remote_url: "git@ssh.bitbucket.org:benplat/marketingiq-web.git".into(),
        default_branch: Some("main".into()),
        is_primary: false,
        project_hash: None,
        created_at: "2026-12-26T00:00:00Z".into(),
    });
    let canonical_org = canonical_org_key("org_swishx");
    core.workspaces()
        .mutate_projects(|projects, _, _| {
            let _ = org_catalog::sync::connect_local_project(
                projects,
                &HashMap::new(),
                "proj-studio",
                &canonical_org,
                Some("space-work"),
                &cproj,
                1,
                |p| core.workspaces().is_managed_project(p),
            )?;
            Ok(())
        })
        .expect("connect_local_project");
    // Even without explicit `renamed` pairs, `memory::rekey` detects the previous folder->key
    // mapping and migrates the store cleanly so counts never drop to 0.
    memory::rekey(&core, &[]);
    let (rules_after_connect, know_after_connect, studio_row) = list_activity(&core).await;
    assert_eq!(
        (rules_after_connect, know_after_connect),
        (2, 1),
        "Studio memory dropped after org connect: {studio_row}"
    );

    // 3. Restart self-healing: simulate an already-split state (project identity already
    //    `orgproj:...`, while SQLite still holds an orphaned `ws:...` store whose `was` includes
    //    Studio's folder path) and verify `memory::rekey(&restarted, &[])` recovers it.
    let split_dir = tempfile::tempdir().expect("split tempdir");
    let split_data = split_dir.path().join("data");
    std::fs::create_dir_all(&split_data).expect("mkdir split_data");
    let canonical_studio_path = {
        let first = Core::new(Default::default(), Some(&split_data)).expect("first core");
        setup_space_chief(
            &first,
            "space-work",
            "Work",
            Some("org_swishx"),
            "chief-work",
        );
        let p = workspace::add_project(
            &first,
            AddProjectParams {
                path: studio_dir.clone(),
                name: Some("Studio".into()),
                id: Some("proj-studio".into()),
                space: Some("space-work".into()),
            },
        )
        .await
        .expect("add split studio");
        let p_path = p.path.to_string_lossy().into_owned();
        // Seed memory under the initial folder key, then rekey to `ws:...` so `was` records folder.
        memory::person_add(
            &first,
            Peer::App,
            MemoryAddParams {
                project: p_path.clone(),
                entry: NewMemory::Rule {
                    text: "Orphaned Studio rule".into(),
                    goal: None,
                    sensitive: false,
                    store: Store::Project,
                    pinned: false,
                    supersedes: None,
                },
            },
        )
        .await
        .expect("add orphaned rule");
        first
            .workspaces()
            .mutate_projects(|projects, _, _| {
                if let Some(proj) = projects.iter_mut().find(|x| x.id == p.id) {
                    proj.identity = Some("ws:legacy-studio".into());
                }
                Ok(())
            })
            .expect("set ws identity");
        memory::rekey(&first, &[]);
        // Now simulate the old buggy publish_org that changed identity to `orgproj:...` WITHOUT
        // calling `memory::rekey` before process restart.
        first
            .workspaces()
            .mutate_projects(|projects, _, _| {
                if let Some(proj) = projects.iter_mut().find(|x| x.id == p.id) {
                    proj.identity = Some(format!("orgproj:{canonical_org}:op-studio"));
                }
                Ok(())
            })
            .expect("set orgproj identity without rekey");
        crate::server::part::Part::flush(first.workspaces());
        p_path
    };

    assert!(
        split_data.join("memory.sqlite3").exists(),
        "memory.sqlite3 should persist across restart"
    );
    assert!(
        split_data.join("workspace.json").exists(),
        "workspace.json should persist across restart"
    );
    let restarted = Core::new(Default::default(), Some(&split_data)).expect("restarted core");
    memory::rekey(&restarted, &[]);
    assert_eq!(
        memory::project_entry_counts(&restarted, &canonical_studio_path),
        (1, 0)
    );
    let (healed_rules, healed_knowledge, _) = list_activity(&restarted).await;
    assert_eq!((healed_rules, healed_knowledge), (1, 0));
}

#[tokio::test]
async fn publish_org_repo_inspection_and_reconcile_populate_org_repo_metadata() {
    use sikemux_calls::org_catalog::{GitProvider, OrgCatalogRepo};

    let dir = tempfile::tempdir().expect("tempdir");
    let core =
        Core::new(Default::default(), Some(&dir.path().join("data"))).expect("core with data_dir");

    setup_space_chief(
        &core,
        "space-work",
        "Work",
        Some("org_swishx"),
        "chief-work",
    );

    let academy_root = dir.path().join("academy");
    std::fs::create_dir_all(&academy_root).expect("mkdir academy");
    let mobile_repo = make_git_dir_with_remote(
        &academy_root,
        "academy-mobile",
        Some("git@ssh.bitbucket.org:benplat/academy-mobile.git"),
    );
    let web_repo = make_git_dir_with_remote(
        &academy_root,
        "academy-web",
        Some("https://bitbucket.org/benplat/academy-web.git"),
    );
    let extra_repo = make_git_dir_with_remote(
        &academy_root,
        "academy-api",
        Some("git@bitbucket.org:benplat/academy-api.git"),
    );

    let academy = workspace::add_project(
        &core,
        AddProjectParams {
            path: academy_root.clone(),
            name: Some("Academy".into()),
            id: Some("proj-academy".into()),
            space: Some("space-work".into()),
        },
    )
    .await
    .expect("add academy");

    for (idx, (name, path)) in [
        ("academy-mobile", &mobile_repo),
        ("academy-web", &web_repo),
        ("academy-api", &extra_repo),
    ]
    .into_iter()
    .enumerate()
    {
        workspace::attach_project_repo(
            &core,
            AttachProjectRepoParams {
                project_id: academy.id.clone(),
                path: path.clone(),
                name: Some(name.into()),
                primary: idx == 0,
            },
        )
        .await
        .expect("attach repo");
    }

    // 1. `inspect_local_repos_for_publish` populates remoteUrl, repoSlug, BitbucketCloud provider,
    //    normalized identity, and defaultBranch directly from local git repos (including ssh.bitbucket.org).
    let local = core
        .workspaces()
        .project_info(&academy.id)
        .expect("academy project");
    let inspected = inspect_local_repos_for_publish(local.repos.clone());
    assert_eq!(inspected.len(), 3);
    assert_eq!(
        inspected[0].identity,
        "bitbucket.org/benplat/academy-mobile"
    );
    assert_eq!(inspected[0].provider, Some(GitProvider::BitbucketCloud));
    assert_eq!(
        inspected[0].repo_slug.as_deref(),
        Some("benplat/academy-mobile")
    );
    assert!(
        inspected[0]
            .default_branch
            .as_deref()
            .is_some_and(|b| !b.is_empty()),
        "expected defaultBranch from git HEAD, got {:?}",
        inspected[0].default_branch
    );

    // 2. `serialize_org_repo_input` guarantees a non-empty string `alias` (required by EE API)
    //    even when the plan omits `alias`.
    let mut used = HashSet::new();
    let raw_without_alias = OrgRepoInput {
        alias: None,
        provider: GitProvider::BitbucketCloud,
        remote_url: "git@ssh.bitbucket.org:benplat/academy-mobile.git".into(),
        repo_slug: "benplat/academy-mobile".into(),
        default_branch: Some("main".into()),
        is_primary: None,
    };
    let serialized = serialize_org_repo_input(&raw_without_alias, &mut used);
    assert_eq!(serialized["alias"], "academy-mobile");
    assert_eq!(serialized["provider"], "bitbucket_cloud");
    // Second identical leaf gets a unique suffix instead of colliding.
    let serialized_dup = serialize_org_repo_input(&raw_without_alias, &mut used);
    assert_eq!(serialized_dup["alias"], "academy-mobile-2");

    // 3. After populating local repo identities + binding to the published org project +
    //    reconciling an extra `org_attach_repo`, `project.list` immediately exposes non-null
    //    `orgRepoId`, `remoteUrl`, `repoSlug`, `provider`, and `defaultBranch` for every repo.
    core.workspaces()
        .mutate_projects(|projects, _, _| {
            if let Some(proj) = projects.iter_mut().find(|p| p.id == academy.id) {
                for (repo, meta) in proj.repos.iter_mut().zip(inspected.iter()) {
                    repo.identity = Some(meta.identity.clone());
                    repo.remote_url = Some(meta.remote_url.clone());
                    repo.repo_slug = meta.repo_slug.clone();
                    repo.provider = meta.provider;
                    repo.default_branch = meta.default_branch.clone();
                }
            }
            Ok(())
        })
        .expect("populate local repo meta");

    let mut cproj = sample_org_project(
        "org_swishx",
        "op-academy",
        "Academy",
        ProjectRole::Lead,
        true,
        true,
        OrgProjectStatus::Active,
    );
    cproj.repos = vec![
        OrgCatalogRepo {
            id: "org-repo-mob".into(),
            alias: "academy-mobile".into(),
            provider: GitProvider::BitbucketCloud,
            repo_slug: "benplat/academy-mobile".into(),
            remote_url: "git@ssh.bitbucket.org:benplat/academy-mobile.git".into(),
            default_branch: Some("main".into()),
            is_primary: false,
            project_hash: None,
            created_at: "2026-12-26T00:00:00Z".into(),
        },
        OrgCatalogRepo {
            id: "org-repo-web".into(),
            alias: "academy-web".into(),
            provider: GitProvider::BitbucketCloud,
            repo_slug: "benplat/academy-web".into(),
            remote_url: "https://bitbucket.org/benplat/academy-web.git".into(),
            default_branch: Some("main".into()),
            is_primary: false,
            project_hash: None,
            created_at: "2026-12-26T00:00:00Z".into(),
        },
    ];
    seed_org_catalog(
        &core,
        "org_swishx",
        OrgRole::Admin,
        true,
        vec![cproj.clone()],
    );

    let canonical_org = canonical_org_key("org_swishx");
    core.workspaces()
        .mutate_projects(|projects, _, _| {
            let _ = org_catalog::sync::connect_local_project(
                projects,
                &HashMap::new(),
                &academy.id,
                &canonical_org,
                Some("space-work"),
                &cproj,
                1,
                |p| core.workspaces().is_managed_project(p),
            )?;
            Ok(())
        })
        .expect("connect academy");

    // Simulate `org_attach_repo` reconciling the 3rd repo immediately without waiting for SSE.
    org_catalog::reconcile_attached_org_repo(
        &core,
        "org_swishx",
        "op-academy",
        OrgCatalogRepo {
            id: "org-repo-api".into(),
            alias: "academy-api".into(),
            provider: GitProvider::BitbucketCloud,
            repo_slug: "benplat/academy-api".into(),
            remote_url: "git@bitbucket.org:benplat/academy-api.git".into(),
            default_branch: Some("develop".into()),
            is_primary: false,
            project_hash: None,
            created_at: "2026-12-26T00:00:00Z".into(),
        },
    );

    let list = tool_list(
        &core,
        &make_request(
            "chief-work",
            "project.list",
            json!({ "refreshCatalog": false }),
        ),
    )
    .await
    .expect("list after publish");
    let row = list["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "proj-academy")
        .expect("proj-academy row");
    let repos = row["repos"].as_array().expect("repos array");
    assert_eq!(repos.len(), 3, "expected 3 merged repos, got {repos:?}");
    for (expected_slug, expected_org_repo_id, expected_branch) in [
        ("benplat/academy-mobile", "org-repo-mob", "main"),
        ("benplat/academy-web", "org-repo-web", "main"),
        ("benplat/academy-api", "org-repo-api", "develop"),
    ] {
        let entry = repos
            .iter()
            .find(|r| r["repoSlug"] == expected_slug)
            .unwrap_or_else(|| panic!("missing repo {expected_slug} in {repos:?}"));
        assert_eq!(entry["orgRepoId"], expected_org_repo_id);
        assert_eq!(entry["provider"], "bitbucket_cloud");
        assert_eq!(entry["defaultBranch"], expected_branch);
        assert!(entry["remoteUrl"].as_str().is_some_and(|u| !u.is_empty()));
        assert!(entry["path"].as_str().is_some_and(|p| !p.is_empty()));
    }
}

#[tokio::test]
async fn approval_card_resolves_human_repo_and_project_names_instead_of_uuids() {
    use sikemux_calls::org_catalog::OrgCatalogRepo;

    let dir = tempfile::tempdir().expect("tempdir");
    let core = Core::new(Default::default(), Some(dir.path())).expect("core");
    setup_space_chief(
        &core,
        "space-swishx",
        "SwishX",
        Some("org_swishx"),
        "chief-swishx",
    );

    let primary_dir = make_git_dir(dir.path(), "sales-academy-mobile");
    let web_dir = make_git_dir(dir.path(), "sales-academy-web");
    let legacy_dir = make_git_dir(dir.path(), "sales-academy-legacy");
    let extra_dir = make_git_dir(dir.path(), "sales-academy-docs");

    let academy = workspace::add_project(
        &core,
        AddProjectParams {
            path: primary_dir,
            name: Some("Academy".into()),
            id: Some("proj-academy".into()),
            space: Some("space-swishx".into()),
        },
    )
    .await
    .expect("add academy");

    let after_web = workspace::attach_project_repo(
        &core,
        AttachProjectRepoParams {
            project_id: academy.id.clone(),
            path: web_dir,
            name: Some("sales-academy-web".into()),
            primary: false,
        },
    )
    .await
    .expect("attach web");
    let web_repo_uuid = after_web
        .repos
        .iter()
        .find(|r| r.name == "sales-academy-web")
        .expect("web repo")
        .id
        .clone();

    let after_legacy = workspace::attach_project_repo(
        &core,
        AttachProjectRepoParams {
            project_id: academy.id.clone(),
            path: legacy_dir,
            name: Some("sales-academy-legacy".into()),
            primary: false,
        },
    )
    .await
    .expect("attach legacy");
    let legacy_repo_uuid = after_legacy
        .repos
        .iter()
        .find(|r| r.name == "sales-academy-legacy")
        .expect("legacy repo")
        .id
        .clone();

    let org_project_uuid = "11111111-2222-3333-4444-555555555555";
    let org_repo_uuid = "4e96ad3b-1380-4108-9185-251f0c094126";
    let archived_org_uuid = "99999999-8888-7777-6666-555555555555";

    let mut active_org_proj = sample_org_project(
        "org_swishx",
        org_project_uuid,
        "Academy Catalog",
        ProjectRole::Lead,
        true,
        true,
        OrgProjectStatus::Active,
    );
    active_org_proj.repos.push(OrgCatalogRepo {
        id: org_repo_uuid.into(),
        alias: "sales-academy-web".into(),
        provider: GitProvider::Github,
        remote_url: "https://github.com/swishx/sales-academy-web.git".into(),
        repo_slug: "swishx/sales-academy-web".into(),
        default_branch: Some("main".into()),
        is_primary: false,
        project_hash: None,
        created_at: "2026-12-26T00:00:00Z".into(),
    });
    let archived_org_proj = sample_org_project(
        "org_swishx",
        archived_org_uuid,
        "Legacy Portal",
        ProjectRole::Lead,
        true,
        true,
        OrgProjectStatus::Archived,
    );

    seed_org_catalog(
        &core,
        "org_swishx",
        OrgRole::Admin,
        true,
        vec![active_org_proj, archived_org_proj],
    );

    // 1. Tier 2 local bulk plan inside the org Space: exercises the full `project.plan` ->
    //    `project.apply` -> blocking approval card pipeline end-to-end.
    let local_plan = tool_plan(
        &core,
        &make_request(
            "chief-swishx",
            "project.plan",
            json!({
                "summary": "Clean up Academy local repos",
                "operations": [
                    { "op": "create", "scope": "local", "ref": "$draft", "name": "Draft Hub" },
                    { "op": "rename", "projectId": "$draft", "name": "Academy Docs" },
                    { "op": "attach_repo", "projectId": "$draft", "repoPath": extra_dir.to_string_lossy() },
                    { "op": "set_primary_repo", "projectId": academy.id, "repoId": web_repo_uuid },
                    { "op": "detach_repo", "projectId": academy.id, "repoId": legacy_repo_uuid }
                ]
            }),
        ),
    )
    .await
    .expect("local bulk plan");
    assert_eq!(
        local_plan["valid"], true,
        "refusals: {:?}",
        local_plan["refusals"]
    );
    assert_eq!(local_plan["requiresApproval"], true);

    let pending = tool_apply(
        &core,
        &make_request(
            "chief-swishx",
            "project.apply",
            json!({ "planId": local_plan["planId"] }),
        ),
    )
    .await
    .expect("pending approval");
    assert!(pending.as_str().unwrap().contains("sent for approval"));

    let open_calls = core.harness().questions.open_calls_for_test();
    let gate = open_calls
        .iter()
        .find(|call| {
            call.title
                .as_deref()
                .is_some_and(|t| t.starts_with("Approve project plan"))
        })
        .expect("project plan approval card");
    let card_text = &gate.question;
    assert!(
        card_text.contains("Scope: Org Space: SwishX\n"),
        "approval card should show human org space name without raw org id:\n{card_text}"
    );
    assert!(
        card_text.contains("Set primary repo of `Academy` to `sales-academy-web`"),
        "approval card missing human set_primary_repo line:\n{card_text}"
    );
    assert!(
        card_text.contains("Detach repo `sales-academy-legacy` from local project `Academy`"),
        "approval card missing human detach_repo line:\n{card_text}"
    );
    assert!(
        card_text.contains("Rename local project `Draft Hub` -> `Academy Docs`"),
        "approval card missing resolved planned ref name:\n{card_text}"
    );
    assert!(
        card_text.contains("`sales-academy-docs`") && card_text.contains("to `Academy Docs`"),
        "approval card missing repo basename or planned renamed project:\n{card_text}"
    );
    for forbidden in [
        web_repo_uuid.as_str(),
        legacy_repo_uuid.as_str(),
        "org_swishx",
        "$draft",
    ] {
        assert!(
            !card_text.contains(forbidden),
            "approval card must not leak raw id `{forbidden}`:\n{card_text}"
        );
    }

    // 2. Tier 3 shared org plan: verify every org operation diff line resolves human repo,
    //    project, and org names instead of raw UUIDs or org IDs.
    let org_plan = tool_plan(
        &core,
        &make_request(
            "chief-swishx",
            "project.plan",
            json!({
                "summary": "Clean up Academy org catalog",
                "operations": [
                    { "op": "create", "scope": "local", "ref": "$draft", "name": "Draft Hub" },
                    { "op": "rename", "projectId": "$draft", "name": "Academy Docs" },
                    { "op": "publish_org", "projectId": "$draft" },
                    { "op": "org_update", "orgProjectId": org_project_uuid, "name": "Sales Academy" },
                    {
                        "op": "org_attach_repo",
                        "orgProjectId": org_project_uuid,
                        "provider": "github",
                        "remoteUrl": "https://github.com/swishx/sales-academy-api.git",
                        "repoSlug": "swishx/sales-academy-api"
                    },
                    { "op": "org_detach_repo", "orgProjectId": org_project_uuid, "orgRepoId": org_repo_uuid },
                    { "op": "org_archive", "orgProjectId": org_project_uuid },
                    { "op": "org_restore", "orgProjectId": archived_org_uuid }
                ]
            }),
        ),
    )
    .await
    .expect("org plan");
    assert_eq!(
        org_plan["valid"], true,
        "refusals: {:?}",
        org_plan["refusals"]
    );
    assert_eq!(org_plan["requiresApproval"], true);

    let diff: Vec<String> = org_plan["diff"]
        .as_array()
        .expect("diff array")
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    let joined_diff = diff.join("\n");

    assert!(
        diff.iter()
            .any(|line| line == "Publish local project `Academy Docs` to `SwishX`"),
        "expected org display name in publish_org diff, got:\n{joined_diff}"
    );
    assert!(
        diff.iter().any(|line| line
            == "Update shared org project `Academy Catalog` -> `Sales Academy` in `SwishX`"),
        "expected human project & org names in org_update diff, got:\n{joined_diff}"
    );
    assert!(
        diff.iter().any(|line| line
            == "Attach org repo `swishx/sales-academy-api` to shared org project `Sales Academy` in `SwishX`"),
        "expected human repo slug & project name in org_attach_repo diff, got:\n{joined_diff}"
    );
    assert!(
        diff.iter().any(|line| line
            == "Detach org repo `sales-academy-web` from shared org project `Sales Academy` in `SwishX`"),
        "expected human org repo & project names in org_detach_repo diff, got:\n{joined_diff}"
    );
    assert!(
        diff.iter()
            .any(|line| line == "Archive shared org project `Sales Academy` in `SwishX`"),
        "expected human project & org names in org_archive diff, got:\n{joined_diff}"
    );
    assert!(
        diff.iter()
            .any(|line| line == "Restore archived shared org project `Legacy Portal` in `SwishX`"),
        "expected human archived project name in org_restore diff, got:\n{joined_diff}"
    );
    for forbidden in [
        org_project_uuid,
        org_repo_uuid,
        archived_org_uuid,
        "org_swishx",
        "$draft",
    ] {
        assert!(
            !joined_diff.contains(forbidden),
            "org plan diff must not leak raw id `{forbidden}`:\n{joined_diff}"
        );
    }
}

#[tokio::test]
async fn publish_org_plan_and_payload_surface_discovered_child_repos_with_generic_provider_and_sanitized_aliases(
) {
    let dir = tempfile::tempdir().expect("tempdir");
    let core =
        Core::new(Default::default(), Some(&dir.path().join("data"))).expect("core with data_dir");

    setup_space_chief(
        &core,
        "space-work",
        "Work",
        Some("org_swishx"),
        "chief-work",
    );
    seed_org_catalog(&core, "org_swishx", OrgRole::Admin, true, Vec::new());

    // Plain container folder (0 attached repos), mirroring Studio/Academy layout.
    let studio_root = dir.path().join("studio");
    std::fs::create_dir_all(studio_root.join("services")).expect("mkdir services");
    let _gitea_repo = make_git_dir_with_remote(
        &studio_root.join("services"),
        "auth-api",
        Some("https://git.company.internal/team/auth-api.git"),
    );
    let _bb_repo = make_git_dir_with_remote(
        &studio_root,
        "Studio Web (v2)",
        Some("https://bitbucket.org/benplat/studio-web.git"),
    );
    let already_opened_repo = make_git_dir_with_remote(
        &studio_root,
        "standalone-tool",
        Some("https://github.com/benplat/standalone-tool.git"),
    );

    let studio = workspace::add_project(
        &core,
        AddProjectParams {
            path: studio_root.clone(),
            name: Some("Studio".into()),
            id: Some("proj-studio".into()),
            space: Some("space-work".into()),
        },
    )
    .await
    .expect("add studio container");
    assert!(
        studio.repos.is_empty(),
        "container starts with 0 attached repos"
    );

    workspace::add_project(
        &core,
        AddProjectParams {
            path: already_opened_repo,
            name: Some("Standalone Tool".into()),
            id: Some("proj-standalone".into()),
            space: Some("space-work".into()),
        },
    )
    .await
    .expect("add standalone project");

    // 1. `project.plan` with `publish_org` must surface the 2 unattached discovered child repos
    //    and warn about the 1 already-opened nested repo instead of silently publishing 0 repos.
    let plan = tool_plan(
        &core,
        &make_request(
            "chief-work",
            "project.plan",
            json!({
                "summary": "Publish Studio to Work org",
                "operations": [
                    { "op": "publish_org", "projectId": "proj-studio" }
                ]
            }),
        ),
    )
    .await
    .expect("publish_org plan");
    assert_eq!(plan["valid"], true, "plan={plan}");
    let desc = plan["orderedOps"][0]["description"]
        .as_str()
        .expect("description");
    assert!(
        desc.contains("2 repo(s)") && desc.contains("auto-attaching 2 discovered child repo(s)"),
        "expected discovered child repos in plan description, got: {desc}"
    );
    assert!(desc.contains("Studio Web (v2)") && desc.contains("services/auth-api"));
    let warnings = plan["warnings"].as_array().expect("warnings array");
    assert!(
        warnings
            .iter()
            .filter_map(Value::as_str)
            .any(|w| w.contains("already opened as separate projects")),
        "expected warning for already-opened nested repo, got: {warnings:?}"
    );

    // 2. Building the EE `publish_org` repo payload from discovered children produces both repos
    //    with `generic` & `bitbucket_cloud` providers and sanitized EE `ALIAS_RE` slugs.
    let all_projects = resolved_workspace_projects(&core);
    let space = core
        .workspaces()
        .spaces()
        .into_iter()
        .find(|s| s.id == "space-work")
        .expect("space-work");
    let scoped = scoped_projects_from(&core, &space, &all_projects);
    let scope = SpacePathScope::build(&core, &space, &all_projects, &scoped, &[]);
    let local = core
        .workspaces()
        .project_info("proj-studio")
        .expect("proj-studio");
    let input = build_single_project_discovery_input(&core, &local, &[]);
    let discovered: Vec<DiscoveredChildRepo> = discover_child_repos_sync(vec![input], scope)
        .remove("proj-studio")
        .unwrap_or_default()
        .into_iter()
        .filter(|c| c.already_opened_project_id.is_none())
        .collect();
    assert_eq!(discovered.len(), 2);

    let resolved = inspect_child_repos_for_publish(&discovered);
    let payload = build_publish_org_repos_payload(&[], &resolved);
    assert_eq!(payload.len(), 2, "payload={payload:?}");

    let gitea = payload
        .iter()
        .find(|r| r["remoteUrl"] == "https://git.company.internal/team/auth-api.git")
        .expect("gitea repo in payload");
    assert_eq!(gitea["alias"], "services-auth-api");
    assert_eq!(gitea["provider"], "generic");
    assert_eq!(gitea["repoSlug"], "team/auth-api");

    let bb = payload
        .iter()
        .find(|r| r["remoteUrl"] == "https://bitbucket.org/benplat/studio-web.git")
        .expect("bitbucket repo in payload");
    assert_eq!(bb["alias"], "studio-web-v2");
    assert_eq!(bb["provider"], "bitbucket_cloud");
    assert_eq!(bb["repoSlug"], "benplat/studio-web");
}

#[tokio::test]
async fn publish_org_guards_against_org_match_hint_duplicates_and_allows_stale_or_other_org_hints()
{
    use sikemux_view::org_catalog::OrgMatchHint;

    let dir = tempfile::tempdir().expect("tempdir");
    let core =
        Core::new(Default::default(), Some(&dir.path().join("data"))).expect("core with data_dir");

    setup_space_chief(
        &core,
        "space-work",
        "Work",
        Some("org_swishx"),
        "chief-work",
    );

    let active_proj = sample_org_project(
        "org_swishx",
        "op-studio-active",
        "Studio",
        ProjectRole::Lead,
        true,
        true,
        OrgProjectStatus::Active,
    );
    let archived_proj = sample_org_project(
        "org_swishx",
        "op-studio-archived",
        "Studio Legacy",
        ProjectRole::Lead,
        true,
        true,
        OrgProjectStatus::Archived,
    );
    seed_org_catalog(
        &core,
        "org_swishx",
        OrgRole::Admin,
        true,
        vec![active_proj, archived_proj],
    );

    let studio_dir = make_git_dir_with_remote(
        dir.path(),
        "studio",
        Some("https://bitbucket.org/benplat/studio.git"),
    );
    workspace::add_project(
        &core,
        AddProjectParams {
            path: studio_dir,
            name: Some("Studio".into()),
            id: Some("proj-studio".into()),
            space: Some("space-work".into()),
        },
    )
    .await
    .expect("add studio");

    let set_hint = |hint: Option<OrgMatchHint>| {
        core.workspaces()
            .mutate_projects(|projects, _, _| {
                if let Some(p) = projects.iter_mut().find(|p| p.id == "proj-studio") {
                    p.org_match_hint = hint.clone();
                }
                Ok(())
            })
            .expect("set org_match_hint");
    };

    // 1. Active matching hint in same org -> refused with `org_match_hint_exists` + `connect_org` guidance.
    set_hint(Some(OrgMatchHint {
        org_id: canonical_org_key("org_swishx"),
        org_project_id: "op-studio-active".into(),
        org_project_name: "Studio".into(),
        org_project_slug: "studio".into(),
        matched_repo_identity: Some("bitbucket.org/benplat/studio".into()),
    }));
    let refused_active = tool_plan(
        &core,
        &make_request(
            "chief-work",
            "project.plan",
            json!({
                "summary": "Try duplicate publish",
                "operations": [{ "op": "publish_org", "projectId": "proj-studio" }]
            }),
        ),
    )
    .await
    .expect("plan refused active");
    assert_eq!(refused_active["valid"], false);
    assert_eq!(
        refused_active["refusals"][0]["code"],
        "org_match_hint_exists"
    );
    let reason = refused_active["refusals"][0]["reason"]
        .as_str()
        .expect("reason");
    assert!(reason.contains("connect_org") && reason.contains("op-studio-active"));

    // 2. Archived matching hint in same org -> refused with `org_restore` + `connect_org` guidance.
    set_hint(Some(OrgMatchHint {
        org_id: canonical_org_key("org_swishx"),
        org_project_id: "op-studio-archived".into(),
        org_project_name: "Studio Legacy".into(),
        org_project_slug: "studio-legacy".into(),
        matched_repo_identity: None,
    }));
    let refused_archived = tool_plan(
        &core,
        &make_request(
            "chief-work",
            "project.plan",
            json!({
                "summary": "Try duplicate publish on archived match",
                "operations": [{ "op": "publish_org", "projectId": "proj-studio" }]
            }),
        ),
    )
    .await
    .expect("plan refused archived");
    assert_eq!(refused_archived["valid"], false);
    assert_eq!(
        refused_archived["refusals"][0]["code"],
        "org_match_hint_exists"
    );
    let archived_reason = refused_archived["refusals"][0]["reason"]
        .as_str()
        .expect("reason");
    assert!(archived_reason.contains("org_restore") && archived_reason.contains("connect_org"));

    // 3. Stale hint (project no longer exists in catalog) -> allowed.
    set_hint(Some(OrgMatchHint {
        org_id: canonical_org_key("org_swishx"),
        org_project_id: "op-deleted".into(),
        org_project_name: "Deleted Studio".into(),
        org_project_slug: "deleted-studio".into(),
        matched_repo_identity: None,
    }));
    let allowed_stale = tool_plan(
        &core,
        &make_request(
            "chief-work",
            "project.plan",
            json!({
                "summary": "Publish after stale hint",
                "operations": [{ "op": "publish_org", "projectId": "proj-studio" }]
            }),
        ),
    )
    .await
    .expect("plan allowed stale");
    assert_eq!(
        allowed_stale["valid"], true,
        "allowed_stale={allowed_stale}"
    );

    // 4. Hint belonging to another org -> allowed.
    set_hint(Some(OrgMatchHint {
        org_id: canonical_org_key("org_other"),
        org_project_id: "op-studio-active".into(),
        org_project_name: "Studio".into(),
        org_project_slug: "studio".into(),
        matched_repo_identity: None,
    }));
    let allowed_other_org = tool_plan(
        &core,
        &make_request(
            "chief-work",
            "project.plan",
            json!({
                "summary": "Publish when hint is in another org",
                "operations": [{ "op": "publish_org", "projectId": "proj-studio" }]
            }),
        ),
    )
    .await
    .expect("plan allowed other org");
    assert_eq!(
        allowed_other_org["valid"], true,
        "allowed_other_org={allowed_other_org}"
    );
}

#[tokio::test]
async fn keep_local_plan_and_apply_detaches_org_project_and_exits_org_space() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core =
        Core::new(Default::default(), Some(&dir.path().join("data"))).expect("core with data_dir");

    setup_space_chief(&core, "space-work", "Work", Some("org_acme"), "chief-work");
    let studio_cat = sample_org_project(
        "org_acme",
        "op-studio",
        "Studio",
        ProjectRole::Lead,
        true,
        true,
        OrgProjectStatus::Active,
    );
    seed_org_catalog(&core, "org_acme", OrgRole::Admin, true, vec![studio_cat]);

    let studio_dir = make_git_dir_with_remote(
        dir.path(),
        "studio",
        Some("https://github.com/acme/studio.git"),
    );
    let real_studio_dir =
        sikemux_process::files::real_path(&studio_dir).unwrap_or_else(|_| studio_dir.clone());
    workspace::add_project(
        &core,
        AddProjectParams {
            path: studio_dir.clone(),
            name: Some("Studio".into()),
            id: Some("proj-studio".into()),
            space: Some("space-work".into()),
        },
    )
    .await
    .expect("add studio");
    core.workspaces()
        .mutate_projects(|projects, _, _| {
            let p = projects
                .iter_mut()
                .find(|p| p.id == "proj-studio")
                .expect("proj-studio");
            p.identity = Some("orgproj:org_acme:op-studio".into());
            p.repos = vec![sikemux_view::workspace::AttachedRepo {
                id: "repo-studio".into(),
                name: "studio".into(),
                path: Some(real_studio_dir.clone()),
                primary: true,
                identity: Some("github.com/acme/studio".into()),
                git: None,
                code_host: None,
                org_repo_id: Some("r-studio".into()),
                remote_url: Some("https://github.com/acme/studio.git".into()),
                repo_slug: Some("acme/studio".into()),
                provider: Some(sikemux_view::org_catalog::GitProvider::Github),
                default_branch: Some("main".into()),
                suggested_local_path: None,
                existing_project: None,
            }];
            p.org_project = Some(sikemux_view::org_catalog::OrgProjectLink {
                org_id: canonical_org_key("org_acme"),
                org_project_id: "op-studio".into(),
                slug: "studio".into(),
                org_name: Some("Acme".into()),
                org_logo: None,
                role: ProjectRole::Lead,
                access_source: Some(sikemux_view::org_catalog::ProjectAccessSource::Direct),
                can_write: true,
                can_manage: true,
                can_approve_production: true,
                git_permission: sikemux_view::org_catalog::GitPermission::Write,
                execution_policy: Some(sikemux_view::org_catalog::ProjectExecutionPolicy::Any),
                org_sync_state: sikemux_view::org_catalog::OrgSyncState::Active,
                via_break_glass: false,
                vault_epoch: Some(1),
                last_synced_at: Some(1),
                discoverable: true,
                paused: false,
                pending_server_move: None,
            });
            Ok(())
        })
        .expect("link org project");

    // Active org project cannot be kept local via keep_local.
    let refused_active = tool_plan(
        &core,
        &make_request(
            "chief-work",
            "project.plan",
            json!({
                "summary": "Try keep_local while still active",
                "operations": [{ "op": "keep_local", "projectId": "proj-studio" }]
            }),
        ),
    )
    .await
    .expect("plan refused while active");
    assert_eq!(
        refused_active["valid"], false,
        "refused_active={refused_active}"
    );
    assert_eq!(
        refused_active["refusals"][0]["code"],
        "org_project_still_active"
    );

    // Once revoked/archived, keep_local plans and applies cleanly.
    core.workspaces()
        .mutate_projects(|projects, _, _| {
            let p = projects
                .iter_mut()
                .find(|p| p.id == "proj-studio")
                .expect("proj-studio");
            p.org_project.as_mut().expect("org_project").org_sync_state =
                sikemux_view::org_catalog::OrgSyncState::Revoked;
            Ok(())
        })
        .expect("mark revoked");

    let plan = tool_plan(
        &core,
        &make_request(
            "chief-work",
            "project.plan",
            json!({
                "summary": "Keep Studio local only",
                "operations": [{ "op": "keep_local", "projectId": "proj-studio" }]
            }),
        ),
    )
    .await
    .expect("plan keep_local");
    assert_eq!(plan["valid"], true, "plan={plan}");
    let plan_id = plan["planId"].as_str().expect("planId");

    let pending = tool_apply(
        &core,
        &make_request("chief-work", "project.apply", json!({ "planId": plan_id })),
    )
    .await
    .expect("apply keep_local pending approval");
    assert!(
        pending
            .as_str()
            .is_some_and(|s| s.contains("sent for approval")),
        "expected Tier 2 approval gate, got {pending}"
    );
    let approval = core
        .harness()
        .questions
        .open_approvals_for_test()
        .into_iter()
        .next()
        .expect("open approval card for keep_local");
    let settled = approvals::settle(&core, &approval, Some(0))
        .await
        .expect("settle keep_local approval");
    assert!(settled.contains("proj-studio"), "settled={settled}");

    let after = core
        .workspaces()
        .project_info("proj-studio")
        .expect("proj-studio remains locally");
    assert!(
        after.org_project.is_none(),
        "keep_local must detach org_project"
    );
    assert!(
        after.space.is_none(),
        "keep_local must exit the Org Space cleanly"
    );
    assert_eq!(
        after.identity.as_deref(),
        Some("github.com/acme/studio"),
        "keep_local must restore local git identity instead of ws:<uuid>"
    );
    assert!(
        after.kept_separate.iter().any(|k| k.contains("op-studio")),
        "keep_local must record opt-out in kept_separate: {:?}",
        after.kept_separate
    );
}

#[tokio::test]
async fn space_chief_roster_and_spawn_resolve_by_org_slug_and_id_and_surface_org_project() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core =
        Core::new(Default::default(), Some(&dir.path().join("data"))).expect("core with data_dir");

    setup_space_chief(&core, "space-work", "Work", Some("org_acme"), "chief-work");
    let studio_dir = make_git_dir_with_remote(
        dir.path(),
        "studio-web",
        Some("https://github.com/acme/studio-web.git"),
    );
    workspace::add_project(
        &core,
        AddProjectParams {
            path: studio_dir.clone(),
            name: Some("Studio".into()),
            id: Some("proj-studio".into()),
            space: Some("space-work".into()),
        },
    )
    .await
    .expect("add studio");
    core.workspaces()
        .mutate_projects(|projects, _, _| {
            let p = projects
                .iter_mut()
                .find(|p| p.id == "proj-studio")
                .expect("proj-studio");
            p.identity = Some("orgproj:org_acme:op-studio-99".into());
            p.org_project = Some(sikemux_view::org_catalog::OrgProjectLink {
                org_id: canonical_org_key("org_acme"),
                org_project_id: "op-studio-99".into(),
                slug: "studio-platform".into(),
                org_name: Some("Acme".into()),
                org_logo: None,
                role: ProjectRole::Lead,
                access_source: Some(sikemux_view::org_catalog::ProjectAccessSource::Direct),
                can_write: true,
                can_manage: true,
                can_approve_production: true,
                git_permission: sikemux_view::org_catalog::GitPermission::Write,
                execution_policy: Some(sikemux_view::org_catalog::ProjectExecutionPolicy::Any),
                org_sync_state: sikemux_view::org_catalog::OrgSyncState::Active,
                via_break_glass: false,
                vault_epoch: Some(1),
                last_synced_at: Some(1),
                discoverable: true,
                paused: false,
                pending_server_move: None,
            });
            Ok(())
        })
        .expect("link org project");

    // 1. Spawn target resolution matches by org_project.slug (case-insensitive) AND org_project.id.
    let (cwd_by_slug, _) = crate::server::spawn::target_project_cwd(
        &core,
        "chief-work",
        &make_request(
            "chief-work",
            "agent.spawn",
            json!({ "project": "STUDIO-PLATFORM" }),
        ),
        dir.path().to_path_buf(),
    )
    .expect("resolve by org_project.slug");
    let (cwd_by_org_id, _) = crate::server::spawn::target_project_cwd(
        &core,
        "chief-work",
        &make_request(
            "chief-work",
            "agent.spawn",
            json!({ "project": "op-studio-99" }),
        ),
        dir.path().to_path_buf(),
    )
    .expect("resolve by org_project.id");
    let real_studio_dir =
        sikemux_process::files::real_path(&studio_dir).unwrap_or_else(|_| studio_dir.clone());
    assert_eq!(cwd_by_slug, real_studio_dir);
    assert_eq!(cwd_by_org_id, real_studio_dir);

    // 2. Space @Chief roster summary surfaces `orgId` and per-project `orgProject` status.
    let listed =
        crate::server::roster::list(&core, &make_request("chief-work", "agent.list", json!({})))
            .await
            .expect("roster list");
    assert_eq!(listed["space"]["orgId"], "org_acme");
    let proj_row = listed["space"]["projects"]
        .as_array()
        .expect("space projects")
        .iter()
        .find(|p| p["id"] == "proj-studio")
        .expect("proj-studio in space summary");
    assert_eq!(proj_row["orgProject"]["orgProjectId"], "op-studio-99");
    assert_eq!(proj_row["orgProject"]["slug"], "studio-platform");
    assert_eq!(proj_row["orgProject"]["discoverable"], true);
}

fn insert_ready_test_chat(core: &Arc<Core>, agent_id: &str, cwd: &Path) {
    use crate::server::chat;
    use sikemux_wire::protocol::{ChatLaunch, ChatStart, PermissionMode};

    let inserted = core
        .chats()
        .insert(
            core,
            ChatLaunch {
                agent_id: agent_id.to_owned(),
                provider: "claude".to_owned(),
                cwd: cwd.to_path_buf(),
                program: PathBuf::from("claude"),
                args: Vec::new(),
                env: std::collections::BTreeMap::new(),
                mcp_servers: Vec::new(),
                resume_id: None,
                permission_mode: PermissionMode::WorkspaceWrite,
                model: None,
                model_provider: None,
                effort: None,
                account: None,
                fallbacks: Vec::new(),
            },
            chat::Origin::default(),
            None,
        )
        .expect("insert test chat");
    inserted.chat.mark_ready(ChatStart {
        session_id: format!("sess-{agent_id}"),
        capabilities: json!({}),
        setup: json!({}),
    });
}

async fn spawn_mock_ee_catalog_server(
    org_id: &str,
    initial_projects: Vec<OrgCatalogProject>,
) -> (String, Arc<std::sync::Mutex<Vec<OrgCatalogProject>>>) {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    let projects = Arc::new(std::sync::Mutex::new(initial_projects));
    let state = Arc::clone(&projects);
    let org = org_id.to_owned();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock ee server");
    let base_url = format!("http://{}", listener.local_addr().expect("local addr"));

    tokio::spawn(async move {
        let mut next_id: u64 = 1;
        while let Ok((stream, _)) = listener.accept().await {
            let mut reader = BufReader::new(stream);
            let mut request_line = String::new();
            if reader.read_line(&mut request_line).await.unwrap_or(0) == 0 {
                continue;
            }
            let mut content_length = 0usize;
            let mut if_none_match: Option<String> = None;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                    break;
                }
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    break;
                }
                if let Some((k, v)) = trimmed.split_once(':') {
                    let key = k.trim().to_ascii_lowercase();
                    let val = v.trim();
                    if key == "content-length" {
                        content_length = val.parse().unwrap_or(0);
                    } else if key == "if-none-match" {
                        if_none_match = Some(val.to_owned());
                    }
                }
            }
            let mut body_bytes = vec![0u8; content_length];
            if content_length > 0 {
                let _ = reader.read_exact(&mut body_bytes).await;
            }
            let parts: Vec<&str> = request_line.split_whitespace().collect();
            let method = parts.first().copied().unwrap_or("");
            let path = parts.get(1).copied().unwrap_or("");

            let catalog_path = format!("/ee/v1/orgs/{org}/catalog");
            let projects_path = format!("/ee/v1/orgs/{org}/projects");
            let current_etag = format!("W/\"etag-{next_id}\"");

            let (status, resp_body) = if method == "GET" && path == catalog_path {
                if if_none_match.as_deref() == Some(current_etag.as_str()) {
                    ("304 Not Modified", String::new())
                } else {
                    let list = state.lock().expect("lock projects").clone();
                    let payload = OrgCatalogResponse {
                        org_id: org.clone(),
                        org_role: OrgRole::Admin,
                        project_creation: ProjectCreationPolicy::EveryMember,
                        can_create_projects: true,
                        revocation_epoch: 1,
                        bitbucket_local_mode: BitbucketLocalMode::Proxy,
                        org_vcs_boundaries: Vec::new(),
                        projects: list,
                    };
                    (
                        "200 OK",
                        serde_json::to_string(&payload).expect("serialize catalog"),
                    )
                }
            } else if method == "POST" && path == projects_path {
                let req_json: Value = serde_json::from_slice(&body_bytes).unwrap_or_default();
                let name = req_json["name"].as_str().unwrap_or("Unnamed").to_owned();
                let slug = req_json["slug"]
                    .as_str()
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| slugify_name(&name));
                let new_id = format!("op-{next_id}");
                next_id += 1;
                let mut proj = sample_org_project(
                    &org,
                    &new_id,
                    &name,
                    ProjectRole::Lead,
                    true,
                    true,
                    OrgProjectStatus::Active,
                );
                proj.slug = slug;
                state.lock().expect("lock projects").push(proj.clone());
                (
                    "201 Created",
                    serde_json::to_string(&proj).expect("serialize created org project"),
                )
            } else {
                (
                    "404 Not Found",
                    json!({ "error": { "message": format!("unhandled {method} {path}") } })
                        .to_string(),
                )
            };

            let resp = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\netag: {current_etag}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{resp_body}",
                resp_body.len()
            );
            let _ = reader.into_inner().write_all(resp.as_bytes()).await;
        }
    });

    (base_url, projects)
}

#[tokio::test]
async fn org_space_chief_discovers_and_adopts_personal_projects_with_approval_and_strict_cross_org_isolation(
) {
    let dir = tempfile::tempdir().expect("tempdir");
    let core =
        Core::new(Default::default(), Some(&dir.path().join("data"))).expect("core with data_dir");

    setup_space_chief(&core, "space-personal", "Personal", None, "chief-personal");
    setup_space_chief(
        &core,
        "space-nodelike",
        "NODELIKE",
        Some("org_nodelike"),
        "chief-nodelike",
    );
    setup_space_chief(
        &core,
        "space-other",
        "OtherOrg",
        Some("org_other"),
        "chief-other",
    );
    setup_space_chief(
        &core,
        "space-restricted",
        "RestrictedOrg",
        Some("org_restricted"),
        "chief-restricted",
    );

    seed_org_catalog(&core, "org_nodelike", OrgRole::Admin, true, Vec::new());
    seed_org_catalog(&core, "org_other", OrgRole::Admin, true, Vec::new());
    seed_org_catalog(&core, "org_restricted", OrgRole::Member, false, Vec::new());

    let p_sikemux = make_git_dir(dir.path(), "sikemux");
    let p_gotrade = make_git_dir(dir.path(), "gotrade");
    let p_other_linked = make_git_dir(dir.path(), "other-linked");
    let p_other_legacy = make_git_dir(dir.path(), "other-legacy");
    let p_other_space_only = make_git_dir(dir.path(), "other-space-only");
    let p_extra_subrepo = make_git_dir(dir.path(), "sikemux-subrepo");
    let p_merge_src = make_git_dir(dir.path(), "gotrade-extra");

    let proj_sikemux = workspace::add_project(
        &core,
        AddProjectParams {
            path: p_sikemux.clone(),
            name: Some("Sikemux".into()),
            id: Some("proj-personal-sikemux".into()),
            space: Some("space-personal".into()),
        },
    )
    .await
    .expect("add personal sikemux");
    let proj_gotrade = workspace::add_project(
        &core,
        AddProjectParams {
            path: p_gotrade.clone(),
            name: Some("GoTrade".into()),
            id: Some("proj-unassigned-gotrade".into()),
            space: None,
        },
    )
    .await
    .expect("add unassigned gotrade");
    let proj_other_linked = workspace::add_project(
        &core,
        AddProjectParams {
            path: p_other_linked.clone(),
            name: Some("Other Linked".into()),
            id: Some("proj-other-linked".into()),
            space: Some("space-other".into()),
        },
    )
    .await
    .expect("add other linked");
    let proj_other_legacy = workspace::add_project(
        &core,
        AddProjectParams {
            path: p_other_legacy.clone(),
            name: Some("Other Legacy".into()),
            id: Some("proj-other-legacy".into()),
            space: None,
        },
    )
    .await
    .expect("add other legacy");
    let proj_other_space_only = workspace::add_project(
        &core,
        AddProjectParams {
            path: p_other_space_only.clone(),
            name: Some("Other Space Only".into()),
            id: Some("proj-other-space-only".into()),
            space: Some("space-other".into()),
        },
    )
    .await
    .expect("add other space only");

    // Link proj_other_linked to org_other and mark proj_other_legacy as legacy-shared to org_other.
    core.workspaces()
        .mutate_projects(|projects, _, _| {
            if let Some(p) = projects.iter_mut().find(|p| p.id == proj_other_linked.id) {
                p.org_project = Some(OrgProjectLink {
                    org_id: canonical_org_key("org_other"),
                    org_name: Some("OtherOrg".into()),
                    org_logo: None,
                    org_project_id: "op-other-1".into(),
                    slug: "other-linked".into(),
                    role: ProjectRole::Lead,
                    can_write: true,
                    can_manage: true,
                    can_approve_production: true,
                    git_permission: GitPermission::Write,
                    org_sync_state: sikemux_view::org_catalog::OrgSyncState::Active,
                    execution_policy: None,
                    access_source: Some(ProjectAccessSource::Direct),
                    via_break_glass: false,
                    vault_epoch: Some(1),
                    last_synced_at: Some(epoch_ms()),
                    paused: false,
                    discoverable: false,
                    pending_server_move: None,
                });
            }
            Ok(())
        })
        .expect("link other org project");
    {
        let mut boards = core.boards().state.locked();
        let folder = proj_other_legacy.path.to_string_lossy().into_owned();
        let board = boards.boards.entry(folder).or_default();
        board.settings.shared_with = Some(canonical_org_key("org_other"));
    }

    // Seed live chats on both personal/unassigned projects to verify zero chat loss on adoption.
    insert_ready_test_chat(&core, "chat-sikemux-1", &proj_sikemux.path);
    insert_ready_test_chat(&core, "chat-gotrade-1", &proj_gotrade.path);

    // 1. `project.list` for NODELIKE @Chief surfaces ONLY personal/unassigned local projects in
    //    `adoptableLocal` (with `adoptableFromPersonal: true`) and ZERO other-org projects.
    let list = tool_list(
        &core,
        &make_request(
            "chief-nodelike",
            "project.list",
            json!({ "refreshCatalog": false }),
        ),
    )
    .await
    .expect("nodelike list");
    assert_eq!(list["projects"].as_array().unwrap().len(), 0);
    let adoptable = list["adoptableLocal"]
        .as_array()
        .expect("adoptableLocal array");
    let adoptable_ids: BTreeSet<&str> = adoptable.iter().filter_map(|p| p["id"].as_str()).collect();
    assert_eq!(
        adoptable_ids,
        BTreeSet::from(["proj-personal-sikemux", "proj-unassigned-gotrade"]),
        "adoptableLocal leaked or missed projects: {adoptable:?}"
    );
    for row in adoptable {
        assert_eq!(row["adoptableFromPersonal"], true);
        assert_eq!(row["activity"]["activeAgents"], 1);
    }

    // Member without create/manage permission sees no adoptable personal projects.
    let restricted_list = tool_list(
        &core,
        &make_request(
            "chief-restricted",
            "project.list",
            json!({ "refreshCatalog": false }),
        ),
    )
    .await
    .expect("restricted list");
    assert_eq!(
        restricted_list["adoptableLocal"].as_array().unwrap().len(),
        0
    );

    // 2. Cross-org projects stay strictly invisible & hard-refused; error messages distinguish
    //    "another org's project" from "personal/unassigned local project".
    for other_id in [
        proj_other_linked.id.as_str(),
        proj_other_legacy.id.as_str(),
        proj_other_space_only.id.as_str(),
    ] {
        let plan = tool_plan(
            &core,
            &make_request(
                "chief-nodelike",
                "project.plan",
                json!({
                    "summary": "Attempt cross-org publish",
                    "operations": [{ "op": "publish_org", "projectId": other_id }]
                }),
            ),
        )
        .await
        .expect("cross-org publish plan");
        assert_eq!(plan["valid"], false);
        assert_eq!(plan["refusals"][0]["code"], "not_in_space");
    }

    let other_path_plan = tool_plan(
        &core,
        &make_request(
            "chief-nodelike",
            "project.plan",
            json!({
                "summary": "Attempt cross-org create",
                "operations": [{
                    "op": "create",
                    "scope": "local",
                    "name": "Steal",
                    "folder": proj_other_linked.path.to_string_lossy()
                }]
            }),
        ),
    )
    .await
    .expect("other org path plan");
    assert_eq!(other_path_plan["valid"], false);
    assert_eq!(other_path_plan["refusals"][0]["code"], "space_boundary");
    let other_reason = other_path_plan["refusals"][0]["reason"].as_str().unwrap();
    assert!(
        other_reason.contains("another org's project"),
        "expected cross-org distinction, got: {other_reason}"
    );

    let restricted_personal_plan = tool_plan(
        &core,
        &make_request(
            "chief-restricted",
            "project.plan",
            json!({
                "summary": "Member tries personal adoption",
                "operations": [{
                    "op": "attach_repo",
                    "projectId": "proj-personal-sikemux",
                    "repoPath": p_extra_subrepo.to_string_lossy()
                }]
            }),
        ),
    )
    .await
    .expect("restricted personal plan");
    assert_eq!(restricted_personal_plan["valid"], false);
    assert_eq!(
        restricted_personal_plan["refusals"][0]["code"],
        "space_boundary"
    );
    let restricted_reason = restricted_personal_plan["refusals"][0]["reason"]
        .as_str()
        .unwrap();
    assert!(
        restricted_reason.contains("personal/unassigned local project"),
        "expected personal distinction, got: {restricted_reason}"
    );

    // 3. Single `attach_repo` adopting a personal project MUST force human approval (Tier 2),
    //    name the exact local project in diff & warnings, update `space` in place without losing
    //    chats, and undo cleanly.
    let attach_plan = tool_plan(
        &core,
        &make_request(
            "chief-nodelike",
            "project.plan",
            json!({
                "summary": "Adopt Sikemux and attach subrepo",
                "operations": [{
                    "op": "attach_repo",
                    "projectId": "proj-personal-sikemux",
                    "repoPath": p_extra_subrepo.to_string_lossy()
                }]
            }),
        ),
    )
    .await
    .expect("attach adopt plan");
    assert_eq!(attach_plan["valid"], true, "attach_plan={attach_plan}");
    assert_eq!(attach_plan["requiresApproval"], true);
    assert_eq!(attach_plan["tier"], 2);
    assert_eq!(attach_plan["approvalKind"], "personal_to_org_adoption");
    let attach_diff = attach_plan["diff"][0].as_str().unwrap();
    assert!(
        attach_diff.contains("Sikemux") && attach_diff.contains("Adopt personal/unassigned"),
        "expected exact adopted project name in diff, got: {attach_diff}"
    );
    assert!(
        attach_plan["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .any(|w| w.contains("Sikemux") && w.contains("existing chats")),
        "expected adoption warning naming Sikemux, got: {:?}",
        attach_plan["warnings"]
    );

    let pending = tool_apply(
        &core,
        &make_request(
            "chief-nodelike",
            "project.apply",
            json!({ "planId": attach_plan["planId"] }),
        ),
    )
    .await
    .expect("attach apply approval gate");
    assert!(pending.as_str().unwrap().contains("sent for approval"));
    // Before human approval, Sikemux is still in Personal Space.
    assert_eq!(
        core.workspaces()
            .project_info("proj-personal-sikemux")
            .unwrap()
            .space
            .as_deref(),
        Some("space-personal")
    );

    let approval = core
        .harness()
        .questions
        .open_approvals_for_test()
        .into_iter()
        .next()
        .expect("open approval card");
    let settled = approvals::settle(&core, &approval, Some(0))
        .await
        .expect("approve attach adoption");
    let settled_json: Value = serde_json::from_str(
        settled
            .split_once("Result:\n")
            .map(|(_, b)| b)
            .unwrap_or(&settled),
    )
    .expect("settled json");
    assert_eq!(settled_json["ok"], true);

    let adopted_sikemux = core
        .workspaces()
        .project_info("proj-personal-sikemux")
        .expect("sikemux kept same id");
    assert_eq!(adopted_sikemux.path, proj_sikemux.path);
    assert_eq!(adopted_sikemux.space.as_deref(), Some("space-nodelike"));
    assert_eq!(adopted_sikemux.repos.len(), 2);
    assert!(
        core.chats().get("chat-sikemux-1").is_some(),
        "existing chat must survive personal->org adoption"
    );

    // Undo restores previous Personal Space and detaches the repo without dropping chats.
    let undo_token = settled_json["batchUndoToken"]
        .as_str()
        .expect("batchUndoToken");
    let undone = tool_undo(
        &core,
        &make_request(
            "chief-nodelike",
            "project.undo",
            json!({ "batchUndoToken": undo_token }),
        ),
    )
    .await
    .expect("undo adopt attach");
    assert_eq!(undone["ok"], true);
    let restored_sikemux = core
        .workspaces()
        .project_info("proj-personal-sikemux")
        .expect("sikemux still exists");
    assert_eq!(restored_sikemux.space.as_deref(), Some("space-personal"));
    assert_eq!(restored_sikemux.repos.len(), 1);
    assert!(core.chats().get("chat-sikemux-1").is_some());

    // 4. `merge` adopting an unassigned local project as target updates `space` in place,
    //    preserves chats, forces approval, and undoes cleanly.
    let merge_src = workspace::add_project(
        &core,
        AddProjectParams {
            path: p_merge_src,
            name: Some("GoTrade Extra".into()),
            id: Some("proj-gotrade-extra".into()),
            space: Some("space-personal".into()),
        },
    )
    .await
    .expect("add personal merge src");

    let merge_plan = tool_plan(
        &core,
        &make_request(
            "chief-nodelike",
            "project.plan",
            json!({
                "summary": "Adopt GoTrade via merge",
                "operations": [{
                    "op": "merge",
                    "targetProjectId": "proj-unassigned-gotrade",
                    "sourceProjectIds": [merge_src.id]
                }]
            }),
        ),
    )
    .await
    .expect("merge adopt plan");
    assert_eq!(merge_plan["valid"], true, "merge_plan={merge_plan}");
    assert_eq!(merge_plan["requiresApproval"], true);
    assert!(merge_plan["diff"][0].as_str().unwrap().contains("GoTrade"));

    let _ = tool_apply(
        &core,
        &make_request(
            "chief-nodelike",
            "project.apply",
            json!({ "planId": merge_plan["planId"] }),
        ),
    )
    .await
    .expect("merge apply gate");
    let merge_approval = core
        .harness()
        .questions
        .open_approvals_for_test()
        .into_iter()
        .last()
        .expect("merge approval");
    let merge_settled = approvals::settle(&core, &merge_approval, Some(0))
        .await
        .expect("settle merge adoption");
    let merge_json: Value = serde_json::from_str(
        merge_settled
            .split_once("Result:\n")
            .map(|(_, b)| b)
            .unwrap_or(&merge_settled),
    )
    .expect("merge settled json");
    assert_eq!(merge_json["ok"], true);
    let adopted_gotrade = core
        .workspaces()
        .project_info("proj-unassigned-gotrade")
        .expect("gotrade exists");
    assert_eq!(adopted_gotrade.space.as_deref(), Some("space-nodelike"));
    assert!(core.chats().get("chat-gotrade-1").is_some());

    let merge_undo_token = merge_json["batchUndoToken"]
        .as_str()
        .expect("merge batchUndoToken");
    let merge_undone = tool_undo(
        &core,
        &make_request(
            "chief-nodelike",
            "project.undo",
            json!({ "batchUndoToken": merge_undo_token }),
        ),
    )
    .await
    .expect("undo merge adoption");
    assert_eq!(merge_undone["ok"], true);
    assert_eq!(
        core.workspaces()
            .project_info("proj-unassigned-gotrade")
            .unwrap()
            .space,
        None
    );
    assert!(core
        .workspaces()
        .project_info("proj-gotrade-extra")
        .is_some());
    assert!(core.chats().get("chat-gotrade-1").is_some());

    // Merging a personal source into an org-space target also succeeds cleanly and forces approval.
    let org_hub_dir = make_git_dir(dir.path(), "nodelike-hub");
    let org_hub = workspace::add_project(
        &core,
        AddProjectParams {
            path: org_hub_dir,
            name: Some("NODELIKE Hub".into()),
            id: Some("proj-nodelike-hub".into()),
            space: Some("space-nodelike".into()),
        },
    )
    .await
    .expect("add org hub");
    let merge_into_org_plan = tool_plan(
        &core,
        &make_request(
            "chief-nodelike",
            "project.plan",
            json!({
                "summary": "Merge personal GoTrade Extra into NODELIKE Hub",
                "operations": [{
                    "op": "merge",
                    "targetProjectId": org_hub.id,
                    "sourceProjectIds": ["proj-gotrade-extra"]
                }]
            }),
        ),
    )
    .await
    .expect("merge personal into org plan");
    assert_eq!(
        merge_into_org_plan["valid"], true,
        "merge_into_org_plan={merge_into_org_plan}"
    );
    assert_eq!(merge_into_org_plan["requiresApproval"], true);
    assert!(merge_into_org_plan["diff"][0]
        .as_str()
        .unwrap()
        .contains("GoTrade Extra"));
}

#[tokio::test]
async fn org_space_chief_publish_org_and_create_org_connect_org_ref_end_to_end() {
    use crate::server::remote_state::RemoteParts;
    use sikemux_view::device::{AccountInfo, AccountOrg};

    let dir = tempfile::tempdir().expect("tempdir");
    let core =
        Core::new(Default::default(), Some(&dir.path().join("data"))).expect("core with data_dir");

    let (base_url, mock_projects) = spawn_mock_ee_catalog_server("org_nodelike", Vec::new()).await;
    core.servers().primary().remote.stand_in(
        iroh::SecretKey::generate(),
        Some("member-kishore"),
        Vec::new(),
    );
    core.servers().primary().remote.set_accounts_api(&base_url);
    core.servers().primary().account.stand_in(AccountInfo {
        name: Some("Kishore".into()),
        email: None,
        picture_hash: None,
        staff: false,
        flags: Vec::new(),
        features: None,
        last_fold_id: None,
        pending_approval: false,
        pending_approval_reason: None,
        orgs: vec![AccountOrg {
            id: "org_nodelike".into(),
            name: "NODELIKE".into(),
            role: OrgRole::Admin,
            active: true,
            preview: false,
            hidden: false,
            logo: None,
        }],
    });

    setup_space_chief(&core, "space-personal", "Personal", None, "chief-personal");
    setup_space_chief(
        &core,
        "space-nodelike",
        "NODELIKE",
        Some("org_nodelike"),
        "chief-nodelike",
    );
    seed_org_catalog(&core, "org_nodelike", OrgRole::Admin, true, Vec::new());

    let p_sikemux = make_git_dir_with_remote(
        dir.path(),
        "sikemux",
        Some("https://github.com/nodelike/sikemux.git"),
    );
    let p_anumana = make_git_dir_with_remote(
        dir.path(),
        "anumana",
        Some("https://github.com/nodelike/anumana.git"),
    );

    let proj_sikemux = workspace::add_project(
        &core,
        AddProjectParams {
            path: p_sikemux,
            name: Some("Sikemux".into()),
            id: Some("proj-personal-sikemux".into()),
            space: Some("space-personal".into()),
        },
    )
    .await
    .expect("add sikemux");
    let proj_anumana = workspace::add_project(
        &core,
        AddProjectParams {
            path: p_anumana,
            name: Some("Anumana".into()),
            id: Some("proj-unassigned-anumana".into()),
            space: None,
        },
    )
    .await
    .expect("add anumana");
    insert_ready_test_chat(&core, "chat-sikemux-pub", &proj_sikemux.path);
    insert_ready_test_chat(&core, "chat-anumana-conn", &proj_anumana.path);

    // 1. Bug 1 end-to-end: `publish_org` adopts personal local project into NODELIKE in place,
    //    forcing Tier 3 human approval and preserving id, path, and existing chats.
    let pub_plan = tool_plan(
        &core,
        &make_request(
            "chief-nodelike",
            "project.plan",
            json!({
                "summary": "Publish Sikemux to NODELIKE",
                "operations": [{ "op": "publish_org", "projectId": "proj-personal-sikemux" }]
            }),
        ),
    )
    .await
    .expect("publish plan");
    assert_eq!(pub_plan["valid"], true, "pub_plan={pub_plan}");
    assert_eq!(pub_plan["requiresApproval"], true);
    assert_eq!(pub_plan["tier"], 3);
    assert!(
        pub_plan["diff"][0].as_str().unwrap().contains("Sikemux")
            && pub_plan["diff"][0]
                .as_str()
                .unwrap()
                .contains("Adopt personal/unassigned"),
        "expected adoption diff naming Sikemux: {:?}",
        pub_plan["diff"]
    );

    let _ = tool_apply(
        &core,
        &make_request(
            "chief-nodelike",
            "project.apply",
            json!({ "planId": pub_plan["planId"] }),
        ),
    )
    .await
    .expect("publish approval gate");
    let pub_approval = core
        .harness()
        .questions
        .open_approvals_for_test()
        .into_iter()
        .next()
        .expect("publish approval card");
    let pub_settled = approvals::settle(&core, &pub_approval, Some(0))
        .await
        .expect("settle publish_org");
    let pub_json: Value = serde_json::from_str(
        pub_settled
            .split_once("Result:\n")
            .map(|(_, b)| b)
            .unwrap_or(&pub_settled),
    )
    .expect("publish settled json");
    assert_eq!(pub_json["ok"], true, "pub_json={pub_json}");

    let published = core
        .workspaces()
        .project_info("proj-personal-sikemux")
        .expect("sikemux kept id");
    assert_eq!(published.path, proj_sikemux.path);
    assert_eq!(published.space.as_deref(), Some("space-nodelike"));
    assert_eq!(
        published
            .org_project
            .as_ref()
            .map(|l| l.org_project_id.as_str()),
        Some("op-1")
    );
    assert!(core.chats().get("chat-sikemux-pub").is_some());

    // Refresh catalog after Part 1 so `stateRevision` reflects the newly published org project ETag.
    let _ = tool_list(
        &core,
        &make_request(
            "chief-nodelike",
            "project.list",
            json!({ "refreshCatalog": true }),
        ),
    )
    .await
    .expect("refresh catalog before chain plan");

    // 2. Bug 4 end-to-end: `create(scope: "org", ref: "org_anumana")` + `connect_org` chaining
    //    via `$org_anumana` — even when submitted out-of-order (`connect_org` first)!
    let chain_plan = tool_plan(
        &core,
        &make_request(
            "chief-nodelike",
            "project.plan",
            json!({
                "summary": "Create Anumana org project and connect local checkout",
                "operations": [
                    {
                        "op": "connect_org",
                        "projectId": "proj-unassigned-anumana",
                        "orgProjectId": "$org_anumana"
                    },
                    {
                        "op": "create",
                        "scope": "org",
                        "ref": "org_anumana",
                        "name": "Anumana"
                    }
                ]
            }),
        ),
    )
    .await
    .expect("chain plan");
    assert_eq!(chain_plan["valid"], true, "chain_plan={chain_plan}");
    assert_eq!(chain_plan["requiresApproval"], true);
    assert_eq!(chain_plan["tier"], 3);
    // Canonical ordering must run `create(org)` before `connect_org`.
    assert_eq!(chain_plan["orderedOps"][0]["op"], "create");
    assert_eq!(chain_plan["orderedOps"][0]["scope"], "org");
    assert_eq!(chain_plan["orderedOps"][1]["op"], "connect_org");
    let connect_diff = chain_plan["diff"][1].as_str().unwrap();
    assert!(
        connect_diff.contains("Anumana") && !connect_diff.contains("$org_anumana"),
        "expected resolved org project name in diff, got: {connect_diff}"
    );

    let _ = tool_apply(
        &core,
        &make_request(
            "chief-nodelike",
            "project.apply",
            json!({ "planId": chain_plan["planId"] }),
        ),
    )
    .await
    .expect("chain approval gate");
    let chain_approval = core
        .harness()
        .questions
        .open_approvals_for_test()
        .into_iter()
        .last()
        .expect("chain approval card");
    let chain_settled = approvals::settle(&core, &chain_approval, Some(0))
        .await
        .expect("settle create+connect_org");
    let chain_json: Value = serde_json::from_str(
        chain_settled
            .split_once("Result:\n")
            .map(|(_, b)| b)
            .unwrap_or(&chain_settled),
    )
    .expect("chain settled json");
    assert_eq!(chain_json["ok"], true, "chain_json={chain_json}");
    assert_eq!(mock_projects.lock().unwrap().len(), 2);

    let connected = core
        .workspaces()
        .project_info("proj-unassigned-anumana")
        .expect("anumana kept id");
    assert_eq!(connected.path, proj_anumana.path);
    assert_eq!(connected.space.as_deref(), Some("space-nodelike"));
    assert_eq!(
        connected
            .org_project
            .as_ref()
            .map(|l| l.org_project_id.as_str()),
        Some("op-2")
    );
    assert!(core.chats().get("chat-anumana-conn").is_some());

    // 3. Bug 4 negative checks: unknown `$ref` and wrong-scope local `$ref` in `orgProjectId`.
    let bad_refs = tool_plan(
        &core,
        &make_request(
            "chief-nodelike",
            "project.plan",
            json!({
                "summary": "Invalid connect_org refs",
                "operations": [
                    { "op": "create", "scope": "local", "ref": "local_only", "name": "Local Only" },
                    { "op": "connect_org", "projectId": "$local_only", "orgProjectId": "$missing_org" },
                    { "op": "connect_org", "projectId": "$local_only", "orgProjectId": "$local_only" }
                ]
            }),
        ),
    )
    .await
    .expect("bad refs plan");
    assert_eq!(bad_refs["valid"], false);
    let refusal_codes: Vec<&str> = bad_refs["refusals"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["code"].as_str())
        .collect();
    assert!(
        refusal_codes.contains(&"unknown_ref") && refusal_codes.contains(&"invalid_target"),
        "expected unknown_ref and invalid_target, got: {refusal_codes:?}"
    );
}

#[tokio::test]
async fn create_local_on_existing_path_never_pushes_destructive_undo_and_plans_refuse_duplicates() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core =
        Core::new(Default::default(), Some(&dir.path().join("data"))).expect("core with data_dir");

    setup_space_chief(&core, "space-personal", "Personal", None, "chief-personal");
    setup_space_chief(
        &core,
        "space-nodelike",
        "NODELIKE",
        Some("org_nodelike"),
        "chief-nodelike",
    );
    seed_org_catalog(&core, "org_nodelike", OrgRole::Admin, true, Vec::new());

    let in_scope_dir = make_git_dir(dir.path(), "in-scope");
    let personal_dir = make_git_dir(dir.path(), "personal-app");

    let proj_in_scope = workspace::add_project(
        &core,
        AddProjectParams {
            path: in_scope_dir,
            name: Some("In Scope".into()),
            id: Some("proj-in-scope".into()),
            space: Some("space-nodelike".into()),
        },
    )
    .await
    .expect("add in-scope");
    let proj_personal = workspace::add_project(
        &core,
        AddProjectParams {
            path: personal_dir,
            name: Some("Personal App".into()),
            id: Some("proj-personal".into()),
            space: Some("space-personal".into()),
        },
    )
    .await
    .expect("add personal");

    // 1. Plan-time guard refuses existing in-scope and adoptable personal roots cleanly.
    let dup_in_scope = tool_plan(
        &core,
        &make_request(
            "chief-nodelike",
            "project.plan",
            json!({
                "summary": "Duplicate local create",
                "operations": [{
                    "op": "create",
                    "scope": "local",
                    "name": "In Scope Dup",
                    "folder": proj_in_scope.path.to_string_lossy()
                }]
            }),
        ),
    )
    .await
    .expect("dup in-scope plan");
    assert_eq!(dup_in_scope["valid"], false);
    assert_eq!(dup_in_scope["refusals"][0]["code"], "already_exists");

    let dup_personal = tool_plan(
        &core,
        &make_request(
            "chief-nodelike",
            "project.plan",
            json!({
                "summary": "Duplicate create on adoptable personal path",
                "operations": [{
                    "op": "create",
                    "scope": "local",
                    "name": "Personal Dup",
                    "folder": proj_personal.path.to_string_lossy()
                }]
            }),
        ),
    )
    .await
    .expect("dup personal plan");
    assert_eq!(dup_personal["valid"], false);
    assert_eq!(dup_personal["refusals"][0]["code"], "already_exists");
    let dup_personal_reason = dup_personal["refusals"][0]["reason"].as_str().unwrap();
    assert!(
        dup_personal_reason.contains("proj-personal")
            && dup_personal_reason.contains("publish_org"),
        "expected adoption guidance naming proj-personal, got: {dup_personal_reason}"
    );

    // 2. Apply-time guard: even if `execute_plan` runs `create(local)` for a path that already
    //    exists (e.g. race condition), it MUST NOT push `UndoEntry::CreateLocal`.
    let space = core
        .workspaces()
        .spaces()
        .into_iter()
        .find(|s| s.id == "space-nodelike")
        .expect("space-nodelike");
    let create_existing_raw: RawOperation = serde_json::from_value(json!({
        "op": "create",
        "scope": "local",
        "name": "Race Dup",
        "folder": proj_in_scope.path.to_string_lossy()
    }))
    .expect("raw create");
    let rename_raw: RawOperation = serde_json::from_value(json!({
        "op": "rename",
        "scope": "local",
        "projectId": "proj-in-scope",
        "name": "In Scope Renamed"
    }))
    .expect("raw rename");

    // 2a. Standalone `create(local)` on existing path produces NO undo token at all.
    let now = epoch_ms();
    let solo_plan = StoredPlan {
        plan_id: "plan-race-solo".into(),
        caller_agent_id: "chief-nodelike".into(),
        space_id: space.id.clone(),
        state_revision: "rev-test".into(),
        summary: "Race solo".into(),
        tier: 1,
        requires_approval: false,
        ordered_ops: vec![PlannedOp {
            index: 0,
            phase: 10,
            op: "create".into(),
            scope: OpScope::Local,
            description: "Create local".into(),
            adopted_personal_names: Vec::new(),
            warnings: Vec::new(),
            raw: create_existing_raw.clone(),
        }],
        diff_lines: vec!["Create local".into()],
        created_at: now,
        expires_at: now + 60_000,
    };
    let solo_res = execute_plan(&core, &space, solo_plan)
        .await
        .expect("execute solo race");
    assert_eq!(solo_res["ok"], true);
    assert_eq!(solo_res["applied"][0]["result"]["created"], false);
    assert_eq!(
        solo_res["applied"][0]["result"]["projectId"],
        "proj-in-scope"
    );
    assert!(
        solo_res["batchUndoToken"].is_null(),
        "must not emit undo token for pre-existing project: {solo_res}"
    );
    assert!(core.workspaces().project_info("proj-in-scope").is_some());

    // 2b. Compound plan (`create(local)` on existing path + `rename`): undo reverts the rename
    //     ONLY and NEVER removes the pre-existing project.
    let compound_plan = StoredPlan {
        plan_id: "plan-race-compound".into(),
        caller_agent_id: "chief-nodelike".into(),
        space_id: space.id.clone(),
        state_revision: "rev-test".into(),
        summary: "Race compound".into(),
        tier: 2,
        requires_approval: true,
        ordered_ops: vec![
            PlannedOp {
                index: 0,
                phase: 10,
                op: "create".into(),
                scope: OpScope::Local,
                description: "Create local".into(),
                adopted_personal_names: Vec::new(),
                warnings: Vec::new(),
                raw: create_existing_raw,
            },
            PlannedOp {
                index: 1,
                phase: 20,
                op: "rename".into(),
                scope: OpScope::Local,
                description: "Rename local".into(),
                adopted_personal_names: Vec::new(),
                warnings: Vec::new(),
                raw: rename_raw,
            },
        ],
        diff_lines: vec!["Create local".into(), "Rename local".into()],
        created_at: now,
        expires_at: now + 60_000,
    };
    let compound_res = execute_plan(&core, &space, compound_plan)
        .await
        .expect("execute compound race");
    assert_eq!(compound_res["ok"], true);
    assert_eq!(
        core.workspaces()
            .project_info("proj-in-scope")
            .unwrap()
            .name,
        "In Scope Renamed"
    );

    let undo_token = compound_res["batchUndoToken"]
        .as_str()
        .expect("rename undo token");
    let undone = tool_undo(
        &core,
        &make_request(
            "chief-nodelike",
            "project.undo",
            json!({ "batchUndoToken": undo_token }),
        ),
    )
    .await
    .expect("undo compound race");
    assert_eq!(undone["ok"], true);
    let surviving = core
        .workspaces()
        .project_info("proj-in-scope")
        .expect("pre-existing project MUST NOT be removed by undo");
    assert_eq!(surviving.name, "In Scope");
}

#[tokio::test]
async fn refused_ref_producer_prunes_dependent_consumers_from_ordered_ops_and_diff() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core =
        Core::new(Default::default(), Some(&dir.path().join("data"))).expect("core with data_dir");

    setup_space_chief(
        &core,
        "space-nodelike",
        "NODELIKE",
        Some("org_nodelike"),
        "chief-nodelike",
    );
    setup_space_chief(
        &core,
        "space-other",
        "OtherOrg",
        Some("org_other"),
        "chief-other",
    );
    setup_space_chief(
        &core,
        "space-member",
        "MemberOrg",
        Some("org_member"),
        "chief-member",
    );
    seed_org_catalog(&core, "org_nodelike", OrgRole::Admin, true, Vec::new());
    seed_org_catalog(&core, "org_other", OrgRole::Admin, true, Vec::new());
    seed_org_catalog(&core, "org_member", OrgRole::Member, false, Vec::new());

    let other_dir = make_git_dir(dir.path(), "other-repo");
    let member_dir = make_git_dir(dir.path(), "member-repo");

    let proj_other = workspace::add_project(
        &core,
        AddProjectParams {
            path: other_dir,
            name: Some("Other Repo".into()),
            id: Some("proj-other".into()),
            space: Some("space-other".into()),
        },
    )
    .await
    .expect("add other");
    let _proj_member = workspace::add_project(
        &core,
        AddProjectParams {
            path: member_dir,
            name: Some("Member Repo".into()),
            id: Some("proj-member".into()),
            space: Some("space-member".into()),
        },
    )
    .await
    .expect("add member");

    // 1. In-order: refused `create(local)` prunes dependent `publish_org` from `orderedOps` & `diff`.
    let in_order = tool_plan(
        &core,
        &make_request(
            "chief-nodelike",
            "project.plan",
            json!({
                "summary": "In-order refused producer",
                "operations": [
                    {
                        "op": "create",
                        "scope": "local",
                        "ref": "local_other",
                        "name": "Other",
                        "folder": proj_other.path.to_string_lossy()
                    },
                    {
                        "op": "publish_org",
                        "projectId": "$local_other"
                    }
                ]
            }),
        ),
    )
    .await
    .expect("in-order plan");
    assert_eq!(in_order["valid"], false);
    assert_eq!(in_order["orderedOps"].as_array().unwrap().len(), 0);
    assert_eq!(in_order["diff"].as_array().unwrap().len(), 0);
    let in_order_refusals = in_order["refusals"].as_array().unwrap();
    assert_eq!(in_order_refusals.len(), 2);
    assert_eq!(in_order_refusals[0]["code"], "space_boundary");
    assert_eq!(in_order_refusals[1]["code"], "ref_producer_refused");

    // 2. Out-of-order: consumers listed BEFORE the refused producer are also pruned cleanly.
    let out_of_order = tool_plan(
        &core,
        &make_request(
            "chief-nodelike",
            "project.plan",
            json!({
                "summary": "Out-of-order refused producer",
                "operations": [
                    { "op": "publish_org", "projectId": "$local_other" },
                    { "op": "rename", "projectId": "$local_other", "name": "Renamed Other" },
                    {
                        "op": "create",
                        "scope": "local",
                        "ref": "local_other",
                        "name": "Other",
                        "folder": proj_other.path.to_string_lossy()
                    }
                ]
            }),
        ),
    )
    .await
    .expect("out-of-order plan");
    assert_eq!(out_of_order["valid"], false);
    assert_eq!(out_of_order["orderedOps"].as_array().unwrap().len(), 0);
    assert_eq!(out_of_order["diff"].as_array().unwrap().len(), 0);
    let pruned_count = out_of_order["refusals"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["code"] == "ref_producer_refused")
        .count();
    assert_eq!(pruned_count, 2);

    // 3. Mixed plan: valid unrelated op remains in `orderedOps`/`diff`, refused chain is omitted.
    let mixed = tool_plan(
        &core,
        &make_request(
            "chief-nodelike",
            "project.plan",
            json!({
                "summary": "Mixed valid and refused",
                "operations": [
                    { "op": "create", "scope": "local", "ref": "ok_local", "name": "Clean App" },
                    {
                        "op": "create",
                        "scope": "local",
                        "ref": "bad_local",
                        "name": "Other",
                        "folder": proj_other.path.to_string_lossy()
                    },
                    { "op": "publish_org", "projectId": "$bad_local" }
                ]
            }),
        ),
    )
    .await
    .expect("mixed plan");
    assert_eq!(mixed["valid"], false);
    assert_eq!(mixed["orderedOps"].as_array().unwrap().len(), 1);
    assert_eq!(mixed["diff"].as_array().unwrap().len(), 1);
    assert!(mixed["diff"][0].as_str().unwrap().contains("Clean App"));

    // 4. Org producer refused by RBAC prunes dependent `connect_org` consumer too.
    let rbac_refused = tool_plan(
        &core,
        &make_request(
            "chief-member",
            "project.plan",
            json!({
                "summary": "RBAC refused org producer",
                "operations": [
                    { "op": "create", "scope": "org", "ref": "org_x", "name": "Denied Org" },
                    {
                        "op": "connect_org",
                        "projectId": "proj-member",
                        "orgProjectId": "$org_x"
                    }
                ]
            }),
        ),
    )
    .await
    .expect("rbac refused plan");
    assert_eq!(rbac_refused["valid"], false);
    assert_eq!(rbac_refused["orderedOps"].as_array().unwrap().len(), 0);
    assert_eq!(rbac_refused["diff"].as_array().unwrap().len(), 0);
    let rbac_codes: Vec<&str> = rbac_refused["refusals"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["code"].as_str())
        .collect();
    assert_eq!(rbac_codes, vec!["rbac_denied", "ref_producer_refused"]);
}

#[tokio::test]
async fn revoked_org_projects_in_space_are_listed_and_relinkable_without_cross_org_hijack() {
    use crate::server::remote_state::RemoteParts;
    use sikemux_view::device::{AccountInfo, AccountOrg};
    use sikemux_view::org_catalog::OrgMatchHint;

    let dir = tempfile::tempdir().expect("tempdir");
    let core =
        Core::new(Default::default(), Some(&dir.path().join("data"))).expect("core with data_dir");

    let new_org = "org_new_co";
    let old_org = "org_old_revoked";
    let other_org = "org_other_active";

    let new_alpha = sample_org_project(
        new_org,
        "op-shared-id",
        "Alpha",
        ProjectRole::Lead,
        true,
        true,
        OrgProjectStatus::Active,
    );
    let new_beta = sample_org_project(
        new_org,
        "op-new-beta",
        "Beta",
        ProjectRole::Lead,
        true,
        true,
        OrgProjectStatus::Active,
    );
    let new_gamma = sample_org_project(
        new_org,
        "op-new-gamma",
        "Gamma",
        ProjectRole::Lead,
        true,
        true,
        OrgProjectStatus::Active,
    );

    let (base_url, _mock_projects) = spawn_mock_ee_catalog_server(
        new_org,
        vec![new_alpha.clone(), new_beta.clone(), new_gamma.clone()],
    )
    .await;
    core.servers().primary().remote.stand_in(
        iroh::SecretKey::generate(),
        Some("member-1"),
        Vec::new(),
    );
    core.servers().primary().remote.set_accounts_api(&base_url);
    core.servers().primary().account.stand_in(AccountInfo {
        name: Some("Tester".into()),
        email: None,
        picture_hash: None,
        staff: false,
        flags: Vec::new(),
        features: None,
        last_fold_id: None,
        pending_approval: false,
        pending_approval_reason: None,
        orgs: vec![AccountOrg {
            id: new_org.into(),
            name: "NewCo".into(),
            role: OrgRole::Admin,
            active: true,
            preview: false,
            hidden: false,
            logo: None,
        }],
    });

    setup_space_chief(&core, "space-personal", "Personal", None, "chief-personal");
    setup_space_chief(&core, "space-new", "NewCo", Some(new_org), "chief-new");
    setup_space_chief(
        &core,
        "space-other",
        "OtherCo",
        Some(other_org),
        "chief-other",
    );
    seed_org_catalog(
        &core,
        new_org,
        OrgRole::Admin,
        true,
        vec![new_alpha, new_beta, new_gamma],
    );

    let make_link = |org_id: &str, op_id: &str, slug: &str, state: OrgSyncState| OrgProjectLink {
        org_id: canonical_org_key(org_id),
        org_name: Some(org_id.to_owned()),
        org_logo: None,
        org_project_id: op_id.to_owned(),
        slug: slug.to_owned(),
        role: ProjectRole::Lead,
        can_write: true,
        can_manage: true,
        can_approve_production: true,
        git_permission: GitPermission::Write,
        org_sync_state: state,
        execution_policy: Some(ProjectExecutionPolicy::Any),
        access_source: Some(ProjectAccessSource::Direct),
        via_break_glass: false,
        vault_epoch: Some(1),
        last_synced_at: Some(epoch_ms()),
        paused: false,
        discoverable: false,
        pending_server_move: None,
    };

    // 1. Two local projects inside `space-new` still linked to the old revoked org.
    //    `proj-revoked-alpha` intentionally reuses `op-shared-id` from the old org to verify it
    //    never suppresses `new_org`'s `op-shared-id` from `unlinkedOrgProjects` or resolves org ops.
    let alpha_dir = make_git_dir_with_remote(
        dir.path(),
        "alpha",
        Some("https://github.com/newco/alpha.git"),
    );
    let beta_dir = make_git_dir_with_remote(
        dir.path(),
        "beta",
        Some("https://github.com/newco/beta.git"),
    );
    // 2. Unassigned revoked project with `orgMatchHint` for `new_org` (eligible) vs without hint (excluded).
    let gamma_dir = make_git_dir_with_remote(
        dir.path(),
        "gamma",
        Some("https://github.com/newco/gamma.git"),
    );
    let unhinted_dir = make_git_dir(dir.path(), "orphan-unhinted");
    // 3. Cross-org isolation guards: active/archived foreign-org links in `space-new`, and a
    //    revoked project sitting inside `space-other`.
    let active_other_dir = make_git_dir(dir.path(), "other-active");
    let archived_other_dir = make_git_dir(dir.path(), "other-archived");
    let revoked_in_other_space_dir = make_git_dir(dir.path(), "other-space-revoked");

    for (id, name, path, space) in [
        (
            "proj-revoked-alpha",
            "Alpha",
            alpha_dir.clone(),
            Some("space-new"),
        ),
        (
            "proj-revoked-beta",
            "Beta",
            beta_dir.clone(),
            Some("space-new"),
        ),
        (
            "proj-revoked-gamma-hinted",
            "Gamma",
            gamma_dir.clone(),
            None,
        ),
        ("proj-revoked-unhinted", "Orphan", unhinted_dir, None),
        (
            "proj-other-active",
            "OtherActive",
            active_other_dir,
            Some("space-new"),
        ),
        (
            "proj-other-archived",
            "OtherArchived",
            archived_other_dir,
            Some("space-new"),
        ),
        (
            "proj-other-space-revoked",
            "OtherSpaceRevoked",
            revoked_in_other_space_dir,
            Some("space-other"),
        ),
    ] {
        workspace::add_project(
            &core,
            AddProjectParams {
                path,
                name: Some(name.into()),
                id: Some(id.into()),
                space: space.map(ToOwned::to_owned),
            },
        )
        .await
        .expect("add project");
    }

    core.workspaces()
        .mutate_projects(|projects, _, _| {
            for p in projects.iter_mut() {
                match p.id.as_str() {
                    "proj-revoked-alpha" => {
                        p.org_project = Some(make_link(
                            old_org,
                            "op-shared-id",
                            "alpha",
                            OrgSyncState::Revoked,
                        ));
                        p.org_match_hint = Some(OrgMatchHint {
                            org_id: canonical_org_key(new_org),
                            org_project_id: "op-shared-id".into(),
                            org_project_name: "Alpha".into(),
                            org_project_slug: "alpha".into(),
                            matched_repo_identity: Some("github.com/newco/alpha".into()),
                        });
                    }
                    "proj-revoked-beta" => {
                        p.org_project = Some(make_link(
                            old_org,
                            "op-old-beta",
                            "beta",
                            OrgSyncState::Revoked,
                        ));
                        p.org_match_hint = Some(OrgMatchHint {
                            org_id: canonical_org_key(new_org),
                            org_project_id: "op-new-beta".into(),
                            org_project_name: "Beta".into(),
                            org_project_slug: "beta".into(),
                            matched_repo_identity: Some("github.com/newco/beta".into()),
                        });
                    }
                    "proj-revoked-gamma-hinted" => {
                        p.org_project = Some(make_link(
                            old_org,
                            "op-old-gamma",
                            "gamma",
                            OrgSyncState::Revoked,
                        ));
                        p.org_match_hint = Some(OrgMatchHint {
                            org_id: canonical_org_key(new_org),
                            org_project_id: "op-new-gamma".into(),
                            org_project_name: "Gamma".into(),
                            org_project_slug: "gamma".into(),
                            matched_repo_identity: Some("github.com/newco/gamma".into()),
                        });
                    }
                    "proj-revoked-unhinted" => {
                        p.org_project = Some(make_link(
                            old_org,
                            "op-old-orphan",
                            "orphan",
                            OrgSyncState::Revoked,
                        ));
                    }
                    "proj-other-active" => {
                        p.org_project = Some(make_link(
                            other_org,
                            "op-other-active",
                            "other-active",
                            OrgSyncState::Active,
                        ));
                        p.org_match_hint = Some(OrgMatchHint {
                            org_id: canonical_org_key(new_org),
                            org_project_id: "op-shared-id".into(),
                            org_project_name: "Alpha".into(),
                            org_project_slug: "alpha".into(),
                            matched_repo_identity: None,
                        });
                    }
                    "proj-other-archived" => {
                        p.org_project = Some(make_link(
                            other_org,
                            "op-other-archived",
                            "other-archived",
                            OrgSyncState::Archived,
                        ));
                    }
                    "proj-other-space-revoked" => {
                        p.org_project = Some(make_link(
                            old_org,
                            "op-other-space",
                            "other-space-revoked",
                            OrgSyncState::Revoked,
                        ));
                        p.org_match_hint = Some(OrgMatchHint {
                            org_id: canonical_org_key(new_org),
                            org_project_id: "op-new-beta".into(),
                            org_project_name: "Beta".into(),
                            org_project_slug: "beta".into(),
                            matched_repo_identity: None,
                        });
                    }
                    _ => {}
                }
            }
            Ok(())
        })
        .expect("seed org links");

    insert_ready_test_chat(&core, "chat-alpha-relink", &alpha_dir);

    // `project.list` for `space-new` returns the two revoked projects in the Space plus the
    // unassigned revoked project hinted to `new_org`, exposing `orgMatchHint` and `orgProject`,
    // while strictly hiding active/archived/other-Space/unhinted foreign-org projects.
    let list = tool_list(
        &core,
        &make_request(
            "chief-new",
            "project.list",
            json!({ "refreshCatalog": false, "includeArchived": true }),
        ),
    )
    .await
    .expect("list for space-new");
    let listed_ids: BTreeSet<&str> = list["projects"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["id"].as_str())
        .collect();
    assert_eq!(
        listed_ids,
        BTreeSet::from([
            "proj-revoked-alpha",
            "proj-revoked-beta",
            "proj-revoked-gamma-hinted",
        ]),
        "unexpected listed projects: {list}"
    );
    let alpha_row = list["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "proj-revoked-alpha")
        .expect("alpha row");
    assert_eq!(alpha_row["orgMatchHint"]["orgProjectId"], "op-shared-id");
    assert_eq!(alpha_row["orgProject"]["orgSyncState"], "revoked");
    assert_eq!(alpha_row["capabilities"]["canManageOrg"], false);
    assert_eq!(alpha_row["capabilities"]["canPublishOrg"], false);

    // Colliding old orgProjectId (`op-shared-id`) must NOT hide `new_org`'s unlinked catalog project.
    let unlinked_ids: BTreeSet<&str> = list["unlinkedOrgProjects"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["orgProjectId"].as_str())
        .collect();
    assert_eq!(
        unlinked_ids,
        BTreeSet::from(["op-shared-id", "op-new-beta", "op-new-gamma"]),
        "unlinkedOrgProjects={}",
        list["unlinkedOrgProjects"]
    );

    // Personal Space still never sees any org-linked projects (including revoked ones).
    let personal_list = tool_list(
        &core,
        &make_request(
            "chief-personal",
            "project.list",
            json!({ "refreshCatalog": false, "includeArchived": true }),
        ),
    )
    .await
    .expect("personal list");
    assert!(
        personal_list["projects"].as_array().unwrap().is_empty(),
        "personal Space leaked org projects: {personal_list}"
    );

    // Org-scoped mutations passing a revoked old-org `projectId` must NOT resolve its old
    // `org_project_id` against `new_org` (even when the ID collides!).
    let bad_org_ops = tool_plan(
        &core,
        &make_request(
            "chief-new",
            "project.plan",
            json!({
                "summary": "Should not mutate new_org via old revoked link",
                "operations": [
                    { "op": "org_update", "projectId": "proj-revoked-alpha", "name": "Hijack" },
                    { "op": "org_archive", "projectId": "proj-revoked-alpha" },
                    { "op": "org_restore", "projectId": "proj-revoked-alpha" }
                ]
            }),
        ),
    )
    .await
    .expect("bad org ops plan");
    assert_eq!(bad_org_ops["valid"], false, "bad_org_ops={bad_org_ops}");
    let bad_codes: Vec<&str> = bad_org_ops["refusals"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["code"].as_str())
        .collect();
    assert_eq!(bad_codes, vec!["not_found", "not_found", "missing_field"]);

    // Cross-org isolation: `connect_org` on active, archived, other-Space, or unhinted foreign
    // projects stays strictly refused with `not_in_space`.
    for forbidden_id in [
        "proj-other-active",
        "proj-other-archived",
        "proj-other-space-revoked",
        "proj-revoked-unhinted",
    ] {
        let refused = tool_plan(
            &core,
            &make_request(
                "chief-new",
                "project.plan",
                json!({
                    "summary": "Attempt forbidden relink",
                    "operations": [{
                        "op": "connect_org",
                        "projectId": forbidden_id,
                        "orgProjectId": "op-shared-id"
                    }]
                }),
            ),
        )
        .await
        .expect("refused connect_org");
        assert_eq!(
            refused["valid"], false,
            "expected refusal for {forbidden_id}"
        );
        assert_eq!(refused["refusals"][0]["code"], "not_in_space");
    }

    // `project.plan` with `connect_org` for both revoked projects in `space-new` returns a valid
    // Tier 2 planId, and approving `project.apply` relinks both in place to `new_org`.
    let relink_plan = tool_plan(
        &core,
        &make_request(
            "chief-new",
            "project.plan",
            json!({
                "summary": "Relink revoked projects to NewCo",
                "operations": [
                    {
                        "op": "connect_org",
                        "projectId": "proj-revoked-alpha",
                        "orgProjectId": "op-shared-id"
                    },
                    {
                        "op": "connect_org",
                        "projectId": "proj-revoked-beta",
                        "orgProjectId": "op-new-beta"
                    }
                ]
            }),
        ),
    )
    .await
    .expect("relink plan");
    assert_eq!(relink_plan["valid"], true, "relink_plan={relink_plan}");
    assert_eq!(relink_plan["tier"], 2);
    assert_eq!(relink_plan["requiresApproval"], true);
    let plan_id = relink_plan["planId"].as_str().expect("planId");

    let pending = tool_apply(
        &core,
        &make_request("chief-new", "project.apply", json!({ "planId": plan_id })),
    )
    .await
    .expect("apply relink pending approval");
    assert!(
        pending
            .as_str()
            .is_some_and(|s| s.contains("sent for approval")),
        "expected Tier 2 approval gate, got {pending}"
    );
    let approval = core
        .harness()
        .questions
        .open_approvals_for_test()
        .into_iter()
        .next()
        .expect("open approval card");
    let settled = approvals::settle(&core, &approval, Some(0))
        .await
        .expect("settle relink approval");
    assert!(settled.contains("proj-revoked-alpha"), "settled={settled}");
    assert!(settled.contains("proj-revoked-beta"), "settled={settled}");

    for (local_id, expected_op_id) in [
        ("proj-revoked-alpha", "op-shared-id"),
        ("proj-revoked-beta", "op-new-beta"),
    ] {
        let project = core
            .workspaces()
            .project_info(local_id)
            .expect("relinked project remains in place");
        let link = project.org_project.expect("org_project linked");
        assert_eq!(canonical_org_key(&link.org_id), canonical_org_key(new_org));
        assert_eq!(link.org_project_id, expected_op_id);
        assert_eq!(link.org_sync_state, OrgSyncState::Active);
        assert!(project.org_match_hint.is_none());
        assert_eq!(project.space.as_deref(), Some("space-new"));
    }
    assert!(
        core.chats().get("chat-alpha-relink").is_some(),
        "relinking must preserve existing chats"
    );
}

#[tokio::test]
async fn org_update_diff_shows_exact_field_changes_and_validates_default_project_role() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core = Core::new(Default::default(), Some(dir.path())).expect("core");
    let org_id = "org-swishx";
    let proj_uuid = "11111111-2222-3333-4444-555555555555";

    setup_space_chief(
        &core,
        "space-swishx",
        "SwishX",
        Some(org_id),
        "chief-swishx",
    );
    let mut studio = sample_org_project(
        org_id,
        proj_uuid,
        "Studio",
        ProjectRole::Lead,
        true,
        true,
        OrgProjectStatus::Active,
    );
    studio.discoverable = true;
    seed_org_catalog(&core, org_id, OrgRole::Owner, true, vec![studio]);

    // 1. org_update changing defaultAccess, defaultProjectRole, and discoverable renders exact
    //    before -> after field changes in the plan diff.
    let plan = tool_plan(
        &core,
        &make_request(
            "chief-swishx",
            "project.plan",
            json!({
                "summary": "Tighten Studio access defaults",
                "operations": [
                    {
                        "op": "org_update",
                        "orgProjectId": proj_uuid,
                        "defaultAccess": "assigned_only",
                        "defaultProjectRole": "viewer",
                        "discoverable": false
                    }
                ]
            }),
        ),
    )
    .await
    .expect("org_update plan");
    assert_eq!(plan["valid"], true, "refusals: {:?}", plan["refusals"]);
    let diff = plan["diff"][0].as_str().expect("diff line");
    assert!(
        diff.contains("defaultAccess: all_members -> assigned_only"),
        "expected defaultAccess before -> after in diff, got: {diff}"
    );
    assert!(
        diff.contains("defaultProjectRole: contributor -> viewer"),
        "expected defaultProjectRole before -> after in diff, got: {diff}"
    );
    assert!(
        diff.contains("discoverable: true -> false"),
        "expected discoverable before -> after in diff, got: {diff}"
    );

    // 2. org_update with ONLY defaultProjectRole is accepted (not refused as missing_field).
    let role_only = tool_plan(
        &core,
        &make_request(
            "chief-swishx",
            "project.plan",
            json!({
                "operations": [
                    {
                        "op": "org_update",
                        "orgProjectId": proj_uuid,
                        "defaultProjectRole": "viewer"
                    }
                ]
            }),
        ),
    )
    .await
    .expect("role_only plan");
    assert_eq!(
        role_only["valid"], true,
        "refusals: {:?}",
        role_only["refusals"]
    );
    assert!(
        role_only["diff"][0]
            .as_str()
            .is_some_and(|d| d.contains("defaultProjectRole: contributor -> viewer")),
        "unexpected role_only diff: {}",
        role_only["diff"]
    );

    // 3. create (scope: org) accepts defaultAccess + defaultProjectRole and surfaces them in diff.
    let create_plan = tool_plan(
        &core,
        &make_request(
            "chief-swishx",
            "project.plan",
            json!({
                "operations": [
                    {
                        "op": "create",
                        "scope": "org",
                        "name": "Viewer Portal",
                        "defaultAccess": "all_members",
                        "defaultProjectRole": "viewer"
                    }
                ]
            }),
        ),
    )
    .await
    .expect("org create plan");
    assert_eq!(
        create_plan["valid"], true,
        "refusals: {:?}",
        create_plan["refusals"]
    );
    let create_diff = create_plan["diff"][0].as_str().expect("create diff");
    assert!(
        create_diff.contains("defaultAccess: all_members")
            && create_diff.contains("defaultProjectRole: viewer"),
        "expected defaultAccess and defaultProjectRole in org create diff: {create_diff}"
    );

    // 4. Invalid defaultProjectRole (including "lead" and blank) and invalid/blank defaultAccess
    //    are refused during planning.
    let invalid = tool_plan(
        &core,
        &make_request(
            "chief-swishx",
            "project.plan",
            json!({
                "operations": [
                    {
                        "op": "org_update",
                        "orgProjectId": proj_uuid,
                        "defaultProjectRole": "superuser"
                    },
                    {
                        "op": "org_update",
                        "orgProjectId": proj_uuid,
                        "defaultProjectRole": "lead"
                    },
                    {
                        "op": "org_update",
                        "orgProjectId": proj_uuid,
                        "defaultProjectRole": "   "
                    },
                    {
                        "op": "org_update",
                        "orgProjectId": proj_uuid,
                        "defaultAccess": "public"
                    },
                    {
                        "op": "org_update",
                        "orgProjectId": proj_uuid,
                        "defaultAccess": ""
                    },
                    {
                        "op": "create",
                        "scope": "org",
                        "name": "Bad Default Lead",
                        "defaultAccess": "all_members",
                        "defaultProjectRole": "lead"
                    }
                ]
            }),
        ),
    )
    .await
    .expect("invalid plan");
    assert_eq!(invalid["valid"], false);
    let refusals = invalid["refusals"].as_array().expect("refusals");
    assert_eq!(refusals.len(), 6, "refusals: {refusals:?}");
    assert!(refusals
        .iter()
        .all(|r| r["code"] == json!("invalid_argument")));
}
