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
    let scope = SpacePathScope::build(&core, &space, &all_projects, &scoped);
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
