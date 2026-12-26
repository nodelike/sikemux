use super::*;
use crate::accounts::protocol::{OrgShareList, ShareMember, SharedProject};
use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
use crate::server::workspace_state::WorkspaceParts;
use crate::server::ServerCore;
use sikemux_view::device::{AccountInfo, AccountOrg, OrgRole};
use sikemux_view::task_list::TaskSection;

fn test_repo(
    id: &str,
    name: &str,
    path: std::path::PathBuf,
    primary: bool,
    identity: &str,
) -> sikemux_view::workspace::AttachedRepo {
    sikemux_view::workspace::AttachedRepo {
        id: id.into(),
        name: name.into(),
        path: Some(path),
        primary,
        identity: Some(identity.into()),
        git: None,
        code_host: None,
        org_repo_id: None,
        remote_url: None,
        repo_slug: None,
        provider: None,
        default_branch: None,
        suggested_local_path: None,
        existing_project: None,
    }
}

async fn setup_polyrepo_with_alex() -> (Arc<Core>, tempfile::TempDir, String, String, String) {
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().join("acme");
    let child_web = parent.join("acme-web");
    let child_ai = parent.join("ai-service");
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&child_web).unwrap();
    std::fs::create_dir_all(&child_ai).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    let core = Core::new(Default::default(), Some(&data_dir)).unwrap();
    let org_id = "org-acme".to_owned();
    core.account().stand_in(AccountInfo {
        name: Some("Kishore Gunalan".into()),
        email: None,
        picture_hash: None,
        staff: false,
        flags: Vec::new(),
        features: None,
        last_fold_id: None,
        pending_approval: false,
        pending_approval_reason: None,
        orgs: vec![AccountOrg {
            id: org_id.clone(),
            name: "Acme".into(),
            role: OrgRole::Owner,
            active: true,
            preview: false,
            hidden: false,
            logo: None,
        }],
    });

    let project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(parent.clone()))
            .await
            .unwrap();
    let folder = project.path.to_string_lossy().into_owned();
    let op_id = "op-acme".to_owned();
    let project_key = shares::org_project_key(&org_id, &op_id);

    core.workspaces()
        .mutate_projects(|projects, _, _| {
            if let Some(p) = projects.iter_mut().find(|p| p.id == project.id) {
                p.identity = Some(sikemux_view::workspace::org_project_identity(
                    &org_id, &op_id,
                ));
                p.org_project = Some(sikemux_view::org_catalog::OrgProjectLink {
                    org_id: org_id.clone(),
                    org_name: None,
                    org_logo: None,
                    org_project_id: op_id.clone(),
                    slug: "acme".into(),
                    role: sikemux_calls::org_catalog::ProjectRole::Contributor,
                    can_write: true,
                    can_manage: false,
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
                p.repos = vec![
                    test_repo(
                        "r-ai",
                        "ai-service",
                        child_ai.clone(),
                        false,
                        "bitbucket.org/acme/ai-service",
                    ),
                    test_repo(
                        "r-web",
                        "acme-web",
                        child_web.clone(),
                        true,
                        "bitbucket.org/acme/acme-web",
                    ),
                ];
            }
            Ok(())
        })
        .unwrap();

    core.peer().set_registry_for_test(ShareRegistry {
        orgs: vec![OrgShareList {
            org: org_id.clone(),
            members: vec![
                ShareMember {
                    id: "member-kishore".into(),
                    name: "Kishore Gunalan".into(),
                    image_url: None,
                    you: true,
                    online: None,
                },
                ShareMember {
                    id: "member-alex".into(),
                    name: "Alex Rivera".into(),
                    image_url: None,
                    you: false,
                    online: None,
                },
            ],
            shares: vec![SharedProject {
                project: project_key.clone(),
                member: "member-alex".into(),
                host: "a9d7cda84ff7710e77b54e15cc286eb171b38a55a57850be2827fb690a89755f".into(),
            }],
            mine: vec![],
            allowed_repos: None,
            pending_repo_requests: None,
        }],
    });

    (core, dir, folder, org_id, project_key)
}

fn req(project: &str, method: &str, params: Value) -> HarnessRequest {
    HarnessRequest {
        id: "req-1".into(),
        project: project.to_owned(),
        agent_id: Some("agent-chief".into()),
        method: method.to_owned(),
        params,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn polyrepo_teammates_with_zero_tasks_surface_in_agent_list_and_task_list() {
    let (core, _dir, folder, org_id, web_key) = setup_polyrepo_with_alex().await;

    // Even before any P2P board copy arrives (0 tasks, 0 copies), Alex must show up in
    // agent_list (compact, full, allProjects) and task_list with org metadata and ask hint.
    let compact = roster::list(&core, &req(&folder, "agent.list", json!({})))
        .await
        .unwrap();
    assert_eq!(compact["org"]["id"], org_id);
    assert_eq!(compact["org"]["name"], "Acme");
    let teammates = compact["teammates"].as_array().unwrap();
    assert_eq!(teammates.len(), 1);
    let line = teammates[0].as_str().unwrap();
    assert!(line.contains("Alex Rivera"), "{line}");
    assert!(line.contains("ask: \"Alex\""), "{line}");
    assert!(line.contains("acme-web"), "{line}");
    assert!(compact["teammatesHint"]
        .as_str()
        .unwrap()
        .contains("agent_read(agent: \"Alex\""));

    let all_full = roster::list(
        &core,
        &req(
            &folder,
            "agent.list",
            json!({ "allProjects": true, "full": true }),
        ),
    )
    .await
    .unwrap();
    let tm = &all_full["teammates"][0];
    assert_eq!(tm["name"], "Alex Rivera");
    assert_eq!(tm["askTarget"], "Alex");
    assert_eq!(tm["orgId"], org_id);
    assert_eq!(tm["status"], "offline");

    let tasks = with_teammates(
        &core,
        &req(&folder, "task.list", json!({})),
        Ok(json!({ "tasks": [] })),
    )
    .unwrap();
    assert_eq!(tasks["teammatesSharing"][0]["name"], "Alex Rivera");
    assert_eq!(tasks["teammatesSharing"][0]["askTarget"], "Alex");
    assert!(tasks["teammateActivityNote"]
        .as_str()
        .unwrap()
        .contains("agent_read(agent: \"Alex\""));

    // Once a SharedBoard arrives with active intent (still 0 tasks), active work + paths show up.
    core.peer().keep_board_for_test(
        None,
        org_id,
        Teammate {
            member: "member-alex".into(),
            name: "Alex Rivera".into(),
            picture: None,
            you: false,
        },
        web_key,
        epoch_ms(),
        SharedBoard {
            tasks: vec![],
            decisions: vec![],
            active: vec![SharedAgentIntent {
                agent: "Chief".into(),
                title: Some("Ads editor cleanup".into()),
                intent: Some("Ads editor cleanup".into()),
                paths: vec!["src/ads/editor.tsx".into()],
                repo: Some("acme-web".into()),
            }],
            batons: vec![],
        },
    );

    let full_after = roster::list(&core, &req(&folder, "agent.list", json!({ "full": true })))
        .await
        .unwrap();
    assert_eq!(full_after["teammates"][0]["active"][0]["agent"], "@Chief");
    assert_eq!(
        full_after["teammates"][0]["active"][0]["askTarget"],
        "Alex#Chief"
    );
    assert_eq!(
        full_after["teammates"][0]["active"][0]["paths"][0],
        "src/ads/editor.tsx"
    );

    let tasks_after = with_teammates(
        &core,
        &req(&folder, "task.list", json!({})),
        Ok(json!({ "tasks": [] })),
    )
    .unwrap();
    assert_eq!(
        tasks_after["teammateActivity"][0]["askTarget"],
        "Alex#Chief"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_read_resolves_teammate_first_name_at_prefix_case_and_ambiguity() {
    let (core, _dir, folder, org_id, web_key) = setup_polyrepo_with_alex().await;
    core.peer().keep_board_for_test(
        None,
        org_id.clone(),
        Teammate {
            member: "member-alex".into(),
            name: "Alex Rivera".into(),
            picture: None,
            you: false,
        },
        web_key.clone(),
        epoch_ms(),
        SharedBoard {
            tasks: vec![TaskRow {
                of: TaskOf::Task { id: 42 },
                section: TaskSection::Moving,
                title: "Fix campaign export".into(),
                fact: None,
                holder: None,
                since: epoch_ms(),
                dropped: None,
                asked: false,
                proof: None,
                task_id: Some(42),
                work_id: Some("#42".into()),
                ask_ids: Vec::new(),
                needs_you: false,
                lifecycle: sikemux_view::work::WorkLifecycle::Finite,
                standing: None,
                trigger_count: 0,
                rule_count: 0,
                suggested_rule_count: 0,
                summary: None,
                result: None,
                group: None,
                stage: None,
                external_url: None,
            }],
            decisions: vec![],
            active: vec![SharedAgentIntent {
                agent: "Chief".into(),
                title: Some("Campaign export".into()),
                intent: Some("Campaign export".into()),
                paths: vec![],
                repo: Some("acme-web".into()),
            }],
            batons: vec![],
        },
    );

    for variant in ["Alex", "@Alex", "alex", "Alex Rivera", "@Alex Rivera"] {
        let found = resolve_teammate(&core, &folder, variant);
        match found {
            TeammateLookup::Board(target) => {
                assert_eq!(target.person.name, "Alex Rivera", "{variant}");
                assert!(target.focus.is_none(), "{variant}");
            }
            _ => panic!("expected board target for {variant}"),
        }
    }
    for variant in [
        "Alex#chief",
        "@Alex#chief",
        "alex#@Chief",
        "Alex Rivera#chief",
    ] {
        let found = resolve_teammate(&core, &folder, variant);
        match found {
            TeammateLookup::Board(target) => {
                assert_eq!(target.person.name, "Alex Rivera", "{variant}");
                assert!(
                    target
                        .focus
                        .as_deref()
                        .is_some_and(|f| f.eq_ignore_ascii_case("chief")),
                    "{variant}"
                );
            }
            _ => panic!("expected focused board target for {variant}"),
        }
    }
    for variant in ["Alex#42", "@Alex#42", "alex#42", "Alex Rivera#42"] {
        let found = resolve_teammate(&core, &folder, variant);
        match found {
            TeammateLookup::Task(target) => {
                assert_eq!(target.task.person.name, "Alex Rivera", "{variant}");
                assert_eq!(target.task.row.of, TaskOf::Task { id: 42 }, "{variant}");
            }
            _ => panic!("expected task target for {variant}"),
        }
    }

    // Calling agent_read with "@Alex" + question succeeds (returns offline summary when host
    // is not connected rather than "No open agent is called Alex").
    let answer = crate::server::follow::read(
        &core,
        &req(
            &folder,
            "agent.read",
            json!({ "agent": "@Alex", "question": "What are your agents working on?" }),
        ),
    )
    .await
    .unwrap();
    assert_eq!(answer["teammate"], "Alex Rivera");
    assert_eq!(answer["status"], "offline");

    // Calling without question explains how to ask read-only.
    let err = crate::server::follow::read(
        &core,
        &req(&folder, "agent.read", json!({ "agent": "@Alex" })),
    )
    .await
    .unwrap_err();
    assert!(err.contains("agent_read(agent: \"Alex\""), "{err}");

    // Adding a second Alex makes bare "Alex" report an ambiguity error listing both names.
    core.peer().keep_board_for_test(
        None,
        org_id,
        Teammate {
            member: "member-alex-2".into(),
            name: "Alex Chen".into(),
            picture: None,
            you: false,
        },
        web_key,
        epoch_ms(),
        SharedBoard::default(),
    );
    match resolve_teammate(&core, &folder, "Alex") {
        TeammateLookup::Error(msg) => {
            assert!(msg.contains("Alex Rivera"), "{msg}");
            assert!(msg.contains("Alex Chen"), "{msg}");
        }
        _ => panic!("expected ambiguity error for bare Alex"),
    }
    assert!(matches!(
        resolve_teammate(&core, &folder, "Alex Rivera"),
        TeammateLookup::Board(_)
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn space_org_scope_auto_resolves_org_id_from_shared_project() {
    let (core, _dir, folder, org_id, _web_key) = setup_polyrepo_with_alex().await;

    let listed = crate::server::space::tool(
        &core,
        &req(
            &folder,
            "space.call",
            json!({ "action": "list", "scope": "org" }),
        ),
    )
    .await
    .unwrap();
    assert_eq!(listed["scope"], "org");
    assert!(listed["namespace"]
        .as_str()
        .unwrap()
        .starts_with("space-op-"));

    // An unshared project still errors cleanly when orgId is omitted.
    let unshared = tempfile::tempdir().unwrap();
    let unshared_proj = crate::server::workspace::add_project(
        &core,
        AddProjectParams::at(unshared.path().to_owned()),
    )
    .await
    .unwrap();
    let err = crate::server::space::tool(
        &core,
        &req(
            &unshared_proj.path.to_string_lossy(),
            "space.call",
            json!({ "action": "list", "scope": "org" }),
        ),
    )
    .await
    .unwrap_err();
    assert!(err.contains("not shared with an org"), "{err}");

    // Explicit orgId continues to work even on an unshared project.
    let explicit = crate::server::space::tool(
        &core,
        &req(
            &unshared_proj.path.to_string_lossy(),
            "space.call",
            json!({ "action": "list", "scope": "org", "orgId": org_id }),
        ),
    )
    .await
    .unwrap();
    assert_eq!(explicit["scope"], "org");

    // workspace_inspect also exposes the shared org metadata.
    let inspected = crate::server::harness::call(
        &core,
        req(&folder, "workspace.inspect", json!({})),
        "127.0.0.1:0".parse().unwrap(),
        0,
    )
    .await
    .unwrap();
    assert_eq!(inspected["org"]["id"], org_id);
    assert_eq!(inspected["org"]["name"], "Acme");
}

#[tokio::test]
async fn receive_frame_accepts_large_post_auth_payloads() {
    let big_html = "x".repeat(64 * 1024);
    let msg = PeerSay::GiveItem {
        id: 7,
        item: Box::new(sikemux_accounts::peer::GiveItemPayload {
            item_id: "0123456789abcdef0123456789abcdef".into(),
            project_key: String::new(),
            project_name: "demo".into(),
            kind: sikemux_accounts::peer::GiveItemKind::Artifact,
            title: "Big".into(),
            note: None,
            html: big_html.clone(),
            image_b64: None,
            image_name: None,
            chat_baton: None,
            chat_transcript_tail: None,
        }),
    };
    let mut wire = Vec::new();
    join::send(&mut wire, &msg).await.unwrap();
    assert!(wire.len() > 64 * 1024);
    let mut small_cursor = wire.as_slice();
    assert!(
        join::receive::<PeerSay>(&mut small_cursor, Duration::from_secs(1))
            .await
            .is_err()
    );
    let mut cursor = wire.as_slice();
    let decoded: PeerSay = receive_frame(&mut cursor, MAX_FRAME_BYTES).await.unwrap();
    match decoded {
        PeerSay::GiveItem { id, item } => {
            assert_eq!(id, 7);
            assert_eq!(item.html.len(), big_html.len());
        }
        other => panic!("unexpected frame: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn note_registry_emits_boards_topic_when_a_new_member_joins() {
    use crate::server::serving::ServeCore;

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let core = Core::new(Default::default(), Some(&data)).unwrap();
    let bg = tokio::spawn(crate::server::changed::serve(core.clone()));
    let (app, mut frames) =
        crate::server::connection::ClientConn::inside(&core, crate::server::access::Peer::Local);
    core.register_client(app);

    let is_boards = |raw: &[u8]| -> bool {
        let Ok(Some(frame)) = sikemux_wire::protocol::read_frame_sync(&mut &raw[..]) else {
            return false;
        };
        matches!(
            serde_json::from_slice(&frame.payload),
            Ok(sikemux_wire::protocol::ServerMessage::Event {
                event: sikemux_wire::protocol::Event::Changed { topic, .. },
            }) if topic == Topic::Boards.to_json()
        )
    };

    let initial = ShareRegistry {
        orgs: vec![OrgShareList {
            org: "org-acme".into(),
            members: vec![ShareMember {
                id: "member-kishore".into(),
                name: "Kishore Gunalan".into(),
                image_url: None,
                you: true,
                online: None,
            }],
            shares: vec![],
            mine: vec![],
            allowed_repos: None,
            pending_repo_requests: None,
        }],
    };
    note_registry(&core, initial.clone());

    let mut saw_boards = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(frame)) =
            tokio::time::timeout(Duration::from_millis(200), frames.recv()).await
        {
            if is_boards(&frame) {
                saw_boards = true;
                break;
            }
        }
    }
    assert!(
        saw_boards,
        "initial registry load must notify Topic::Boards"
    );

    note_registry(&core, initial.clone());
    let repeated = tokio::time::timeout(Duration::from_millis(120), frames.recv()).await;
    assert!(
        repeated.is_err(),
        "unchanged registry should not emit another Topic::Boards event"
    );

    let mut with_sam = initial;
    with_sam.orgs[0].members.push(ShareMember {
        id: "member-sam".into(),
        name: "Sam Patel".into(),
        image_url: None,
        you: false,
        online: None,
    });
    note_registry(&core, with_sam);

    let mut saw_sam_refresh = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(frame)) =
            tokio::time::timeout(Duration::from_millis(200), frames.recv()).await
        {
            if is_boards(&frame) {
                saw_sam_refresh = true;
                break;
            }
        }
    }
    assert!(
        saw_sam_refresh,
        "new org member in registry must notify Topic::Boards"
    );
    bg.abort();
}

async fn setup_fernhill_polyrepo_with_vikas(
    parent_name: &str,
) -> (
    Arc<Core>,
    tempfile::TempDir,
    String,
    String,
    String,
    String,
    String,
    String,
) {
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().join(parent_name);
    let sales_dir = parent.join("sales-academy-web");
    let ai_dir = parent.join("ai-service");
    let miq_dir = parent.join("marketingiq-web");
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&sales_dir).unwrap();
    std::fs::create_dir_all(&ai_dir).unwrap();
    std::fs::create_dir_all(&miq_dir).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    for (repo_dir, slug) in [
        (&sales_dir, "sales-academy-web"),
        (&ai_dir, "ai-service"),
        (&miq_dir, "marketingiq-web"),
    ] {
        let init = sikemux_process::user_environment::command("git")
            .args(["init", "-q"])
            .current_dir(repo_dir)
            .status()
            .unwrap();
        assert!(init.success());
        let remote = sikemux_process::user_environment::command("git")
            .args([
                "remote",
                "add",
                "origin",
                &format!("https://bitbucket.org/fernhill/{slug}.git"),
            ])
            .current_dir(repo_dir)
            .status()
            .unwrap();
        assert!(remote.success());
    }

    let core = Core::new(Default::default(), Some(&data_dir)).unwrap();
    let org_id = "org-fernhill".to_owned();
    core.account().stand_in(AccountInfo {
        name: Some("Kishore Gunalan".into()),
        email: None,
        picture_hash: None,
        staff: false,
        flags: Vec::new(),
        features: None,
        last_fold_id: None,
        pending_approval: false,
        pending_approval_reason: None,
        orgs: vec![AccountOrg {
            id: org_id.clone(),
            name: "Fernhill".into(),
            role: OrgRole::Owner,
            active: true,
            preview: false,
            hidden: false,
            logo: None,
        }],
    });

    let project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(parent.clone()))
            .await
            .unwrap();
    let folder = project.path.to_string_lossy().into_owned();
    let op_id = format!("op-{parent_name}");
    let proj_key = shares::org_project_key(&org_id, &op_id);
    let sales_key = shares::org_project_key(&org_id, "op-sales");
    let ai_key = shares::org_project_key(&org_id, "op-ai");

    core.workspaces()
        .mutate_projects(|projects, _, _| {
            if let Some(p) = projects.iter_mut().find(|p| p.id == project.id) {
                p.identity = Some(sikemux_view::workspace::org_project_identity(
                    &org_id, &op_id,
                ));
                p.org_project = Some(sikemux_view::org_catalog::OrgProjectLink {
                    org_id: org_id.clone(),
                    org_name: None,
                    org_logo: None,
                    org_project_id: op_id.clone(),
                    slug: parent_name.into(),
                    role: sikemux_calls::org_catalog::ProjectRole::Contributor,
                    can_write: true,
                    can_manage: false,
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
                p.repos = vec![
                    test_repo(
                        "r-sales",
                        "sales-academy-web",
                        sales_dir.clone(),
                        false,
                        "bitbucket.org/fernhill/sales-academy-web",
                    ),
                    test_repo(
                        "r-ai",
                        "ai-service",
                        ai_dir.clone(),
                        false,
                        "bitbucket.org/fernhill/ai-service",
                    ),
                    test_repo(
                        "r-miq",
                        "marketingiq-web",
                        miq_dir.clone(),
                        true,
                        "bitbucket.org/fernhill/marketingiq-web",
                    ),
                ];
            }
            Ok(())
        })
        .unwrap();

    let host = "b9d7cda84ff7710e77b54e15cc286eb171b38a55a57850be2827fb690a89755f".to_owned();
    core.peer().set_registry_for_test(ShareRegistry {
        orgs: vec![OrgShareList {
            org: org_id.clone(),
            members: vec![
                ShareMember {
                    id: "member-kishore".into(),
                    name: "Kishore Gunalan".into(),
                    image_url: None,
                    you: true,
                    online: None,
                },
                ShareMember {
                    id: "member-vikas".into(),
                    name: "Vikas".into(),
                    image_url: None,
                    you: false,
                    online: Some(true),
                },
            ],
            shares: vec![
                SharedProject {
                    project: proj_key.clone(),
                    member: "member-vikas".into(),
                    host: host.clone(),
                },
                SharedProject {
                    project: sales_key.clone(),
                    member: "member-vikas".into(),
                    host: host.clone(),
                },
                SharedProject {
                    project: ai_key.clone(),
                    member: "member-vikas".into(),
                    host: host.clone(),
                },
            ],
            mine: vec![],
            allowed_repos: None,
            pending_repo_requests: None,
        }],
    });

    (
        core, dir, folder, project.id, org_id, sales_key, ai_key, proj_key,
    )
}

fn attach_mock_session(
    core: &Core,
    org: &str,
    host: &str,
    project_key: &str,
    member: &str,
    connected: bool,
    responder: impl Fn(Asking) + Send + 'static,
) {
    let (asks, mut asked) = tokio::sync::mpsc::channel::<Asking>(4);
    let task = tokio::spawn(async move {
        while let Some(asking) = asked.recv().await {
            responder(asking);
        }
    });
    core.peer().reading.locked().insert(
        Reading {
            org: org.to_owned(),
            host: host.to_owned(),
            project: project_key.to_owned(),
        },
        Session {
            task,
            member: member.to_owned(),
            connected: Arc::new(AtomicBool::new(connected)),
            asks,
        },
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn bare_teammate_ask_prefers_matching_workspace_project_over_earlier_unrelated_copy() {
    let (core, _dir, folder, _pid, org_id, sales_key, ai_key, miq_key) =
        setup_fernhill_polyrepo_with_vikas("marketingiq").await;

    // Even before any cached board arrives, bare "Vikas" from this org project resolves
    // directly to this project's canonical org_project_key.
    match resolve_teammate(&core, &folder, "Vikas") {
        TeammateLookup::Board(target) => {
            assert_eq!(target.project_key, miq_key);
        }
        _ => panic!("expected board target before copies arrive"),
    }

    let vikas = Teammate {
        member: "member-vikas".into(),
        name: "Vikas".into(),
        picture: None,
        you: false,
    };
    let now = epoch_ms();
    // Insert unrelated sales-academy-web FIRST with a newer timestamp; unified org_project_key
    // isolation guarantees bare "Vikas" never routes to an unrelated org project.
    core.peer().keep_board_for_test(
        None,
        org_id.clone(),
        vikas.clone(),
        sales_key.clone(),
        now + 5_000,
        SharedBoard {
            tasks: vec![],
            decisions: vec![],
            active: vec![SharedAgentIntent {
                agent: "Chief".into(),
                title: Some("Sales Academy work".into()),
                intent: Some("Sales Academy work".into()),
                paths: vec![],
                repo: Some("sales-academy-web".into()),
            }],
            batons: vec![],
        },
    );
    core.peer().keep_board_for_test(
        None,
        org_id.clone(),
        vikas.clone(),
        ai_key.clone(),
        now,
        SharedBoard {
            tasks: vec![],
            decisions: vec![],
            active: vec![SharedAgentIntent {
                agent: "Chief".into(),
                title: Some("AI service work".into()),
                intent: Some("AI service work".into()),
                paths: vec![],
                repo: Some("ai-service".into()),
            }],
            batons: vec![],
        },
    );
    core.peer().keep_board_for_test(
        None,
        org_id.clone(),
        vikas,
        miq_key.clone(),
        now,
        SharedBoard {
            tasks: vec![],
            decisions: vec![],
            active: vec![SharedAgentIntent {
                agent: "Chief".into(),
                title: Some("MarketingIQ web work".into()),
                intent: Some("MarketingIQ web work".into()),
                paths: vec![],
                repo: Some("marketingiq-web".into()),
            }],
            batons: vec![],
        },
    );

    let host = "b9d7cda84ff7710e77b54e15cc286eb171b38a55a57850be2827fb690a89755f";
    for key in [&sales_key, &ai_key, &miq_key] {
        attach_mock_session(&core, &org_id, host, key, "member-vikas", true, |_| {});
    }

    match resolve_teammate(&core, &folder, "Vikas") {
        TeammateLookup::Board(target) => {
            assert_eq!(target.project_key, miq_key);
            assert_eq!(target.repo.as_deref(), Some("marketingiq-web"));
            assert_eq!(target.active.len(), 1);
            assert_eq!(target.active[0].repo.as_deref(), Some("marketingiq-web"));
        }
        _ => panic!("expected marketingiq-web board target for bare Vikas"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn focused_teammate_ask_keeps_target_and_board_aligned_without_cross_project_fallback() {
    let (core, _dir, folder, _pid, org_id, sales_key, _ai_key, miq_key) =
        setup_fernhill_polyrepo_with_vikas("marketingiq").await;

    let vikas = Teammate {
        member: "member-vikas".into(),
        name: "Vikas".into(),
        picture: None,
        you: false,
    };
    let now = epoch_ms();
    core.peer().keep_board_for_test(
        None,
        org_id.clone(),
        vikas.clone(),
        sales_key.clone(),
        now,
        SharedBoard::default(),
    );
    core.peer().keep_board_for_test(
        None,
        org_id.clone(),
        vikas,
        miq_key.clone(),
        now,
        SharedBoard {
            tasks: vec![],
            decisions: vec![],
            active: vec![SharedAgentIntent {
                agent: "Shizuru".into(),
                title: Some("Inference tuning".into()),
                intent: Some("Inference tuning".into()),
                paths: vec!["src/infer.py".into()],
                repo: Some("ai-service".into()),
            }],
            batons: vec![],
        },
    );

    // Part A: This org project is disconnected, while an unrelated project (sales_key) is
    // connected. ask_board must NOT silently reroute to sales_key.
    let host = "b9d7cda84ff7710e77b54e15cc286eb171b38a55a57850be2827fb690a89755f";
    attach_mock_session(
        &core,
        &org_id,
        host,
        &sales_key,
        "member-vikas",
        true,
        |asking| {
            let _ = asking.answer.send(Ok(json!({
                "status": "answered",
                "repo": "sales-academy-web",
                "facts": { "board": "Board (sales-academy-web)", "active": [] },
                "note": "@Shizuru isn't active and askable on this project now."
            })));
        },
    );

    let offline = crate::server::follow::read(
        &core,
        &req(
            &folder,
            "agent.read",
            json!({ "agent": "Vikas#Shizuru", "question": "What are you working on?" }),
        ),
    )
    .await
    .unwrap();
    assert_eq!(offline["status"], "offline");
    assert_eq!(offline["repo"], "ai-service");
    assert_eq!(offline["teammateAsk"]["target"], "ai-service");
    assert!(offline.get("facts").is_none());

    // Part B: On the answering host, answer_board's facts_only response ("isn't active and
    // askable...") must include `repo` matching `facts.board`, so teammateAsk.target never
    // falls back to `shared_repos.first()` ("ai-service") while facts.board is sales-academy-web.
    core.harness()
        .mailbox
        .asks
        .teammates
        .allow_for_test(&org_id, "member-kishore");
    let asker = crate::server::teammate_asks::Asker {
        org: org_id.clone(),
        member: "member-kishore".into(),
        name: "Kishore".into(),
        picture: None,
        agent: "Chief".into(),
        agent_cli: Some("claude".into()),
    };
    let policy = crate::server::account::OrgPolicy {
        admins_approve_rules: false,
        asking: true,
        daily_questions: 100,
    };
    let sales_child = ChildRepo {
        name: "sales-academy-web".into(),
        rel_path: "sales-academy-web".into(),
        identity: "bitbucket.org/fernhill/sales-academy-web".into(),
    };
    let answered = crate::server::teammate_asks::answer_board_for_test(
        &core,
        &asker,
        &policy,
        &folder,
        Some(&sales_child),
        Some("Shizuru"),
        "What is Shizuru doing?",
    )
    .unwrap();
    assert_eq!(answered["facts"]["board"], "Board (sales-academy-web)");
    assert_eq!(answered["repo"], "sales-academy-web");
    assert!(answered["note"]
        .as_str()
        .unwrap()
        .contains("@Shizuru isn't active and askable"));

    // Verify ask_board preserves the matching target when wrapping that exact response even
    // though shared_repos starts alphabetically with "ai-service".
    let sales_target = super::directory::TeammateBoardTarget {
        person: Teammate {
            member: "member-vikas".into(),
            name: "Vikas".into(),
            picture: None,
            you: false,
        },
        ask_target: "Vikas".into(),
        project_key: sales_key.clone(),
        repo: Some("sales-academy-web".into()),
        focus: Some("Shizuru".into()),
        heard: Some(now),
        shared_repos: vec![
            "ai-service".into(),
            "marketingiq-web".into(),
            "sales-academy-web".into(),
        ],
        active: vec![],
    };
    let answered_clone = answered.clone();
    attach_mock_session(
        &core,
        &org_id,
        host,
        &sales_key,
        "member-vikas",
        true,
        move |asking| {
            let _ = asking.answer.send(Ok(answered_clone.clone()));
        },
    );
    let wrapped = ask_board(
        &core,
        &folder,
        &sales_target,
        "What is Shizuru doing?".into(),
        "Chief".into(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(wrapped["facts"]["board"], "Board (sales-academy-web)");
    assert_eq!(wrapped["teammateAsk"]["target"], "sales-academy-web");
}

#[tokio::test(flavor = "multi_thread")]
async fn teammate_task_holder_stays_consistent_between_agent_list_and_agent_read() {
    use crate::server::board::asked::{Asked, Holder};
    use crate::server::board_state::BoardParts;
    use crate::server::workspace_state::WorkspaceParts;

    let (core, _dir, folder, project_id, org_id, _sales_key, _ai_key, proj_key) =
        setup_fernhill_polyrepo_with_vikas("marketingiq").await;

    let shizuru_id = "agent-shizuru";
    let draft = json!({
        "id": shizuru_id,
        "provider": "claude",
        "project": project_id,
        "cwd": folder,
        "title": "Shizuru",
        "permissionMode": "bypass",
        "createdAt": 1,
    })
    .as_object()
    .cloned()
    .unwrap();
    core.workspaces().put_agent_draft(draft).unwrap();
    core.names().adopt(
        crate::server::names::Adopted {
            agent_id: shizuru_id,
            name: "Shizuru",
            project: folder.clone(),
            parent: None,
            provider: "claude",
            reports: true,
            task: None,
        },
        std::collections::HashSet::from([shizuru_id.to_owned()]),
    );

    // Add (1) a person-asked card (card.owner = None, asked.owners = [Shizuru]) and
    // (2) a regular Progress card owned by Shizuru.
    let now = epoch_ms();
    let asked_task_id = {
        let mut state = core.boards().state.locked();
        let board = state.made(&folder);
        board.ask(
            "Ship marketingiq pricing banner".into(),
            now,
            Asked {
                to: shizuru_id.into(),
                owners: vec![Holder {
                    agent: shizuru_id.into(),
                    before: None,
                }],
                ..Asked::default()
            },
        )
    };
    let (regular_task_id, _) = board::add_card(
        &core,
        &folder,
        &board::By::Person,
        board::Adding {
            title: "Verify AI service latency".into(),
            ..board::Adding::default()
        },
        Some(shizuru_id),
    )
    .unwrap();

    core.harness()
        .mailbox
        .asks
        .teammates
        .allow_for_test(&org_id, "member-kishore");
    let asker = crate::server::teammate_asks::Asker {
        org: org_id.clone(),
        member: "member-kishore".into(),
        name: "Kishore".into(),
        picture: None,
        agent: "Chief".into(),
        agent_cli: Some("claude".into()),
    };
    let policy = crate::server::account::OrgPolicy {
        admins_approve_rules: false,
        asking: true,
        daily_questions: 100,
    };

    // While @Shizuru is OPEN: SharedBoard (agent_list) and told_to_teammate (agent_read)
    // must BOTH report @Shizuru as holding both tasks.
    let shared_open =
        serve::shared_board_for_test(&core, &org_id, "member-kishore", &proj_key).unwrap();
    for task_id in [asked_task_id, regular_task_id] {
        let row = shared_open
            .tasks
            .iter()
            .find(|row| row.of == TaskOf::Task { id: task_id })
            .unwrap();
        assert_eq!(row.section, TaskSection::Moving, "task {task_id} open");
        assert_eq!(
            row.holder.as_ref().map(|h| h.name.as_str()),
            Some("Shizuru"),
            "task {task_id} open"
        );
        let (facts, holder) = board::told_to_teammate(&core, &folder, task_id).unwrap();
        assert_eq!(facts["owner"], "@Shizuru", "task {task_id} open");
        assert_eq!(holder.as_deref(), Some(shizuru_id), "task {task_id} open");
    }

    // After @Shizuru CLOSES via workspace::close, regular_task_id still has card.owner =
    // Some(shizuru_id) on disk. Also test a stale asked card whose asked.owners still points to
    // the now-closed shizuru_id (e.g. loaded from disk after an unclean exit).
    // SharedBoard (agent_list) and agent_read must BOTH report no live holder.
    crate::server::workspace::close(&core, &[shizuru_id.to_owned()]).unwrap();
    let stale_asked_task_id = {
        let mut state = core.boards().state.locked();
        let board = state.made(&folder);
        board.ask(
            "Stale asked card from closed agent".into(),
            now,
            Asked {
                to: shizuru_id.into(),
                owners: vec![Holder {
                    agent: shizuru_id.into(),
                    before: None,
                }],
                ..Asked::default()
            },
        )
    };
    let shared_closed =
        serve::shared_board_for_test(&core, &org_id, "member-kishore", &proj_key).unwrap();
    core.peer().keep_board_for_test(
        None,
        org_id.clone(),
        Teammate {
            member: "member-vikas".into(),
            name: "Vikas".into(),
            picture: None,
            you: false,
        },
        proj_key,
        epoch_ms(),
        shared_closed.clone(),
    );
    let listed = roster::list(&core, &req(&folder, "agent.list", json!({ "full": true })))
        .await
        .unwrap();
    let tm_tasks = listed["teammates"][0]["tasks"].as_array().unwrap();
    for task_id in [stale_asked_task_id, regular_task_id] {
        let row = shared_closed
            .tasks
            .iter()
            .find(|row| row.of == TaskOf::Task { id: task_id })
            .unwrap();
        assert_eq!(row.section, TaskSection::Queued, "task {task_id} closed");
        assert!(row.holder.is_none(), "task {task_id} closed");

        let expected_ref = format!("Vikas#{task_id}");
        let listed_task = tm_tasks
            .iter()
            .find(|item| item["task"] == expected_ref)
            .unwrap();
        assert!(
            listed_task["holder"].is_null(),
            "task {task_id} in agent_list"
        );

        let (facts, holder) = board::told_to_teammate(&core, &folder, task_id).unwrap();
        assert!(facts["owner"].is_null(), "task {task_id} closed facts");
        assert!(holder.is_none(), "task {task_id} closed holder");

        let answered = crate::server::teammate_asks::answer(
            &core,
            &asker,
            &policy,
            &folder,
            task_id,
            "Who is working on this?",
        )
        .unwrap();
        assert!(answered["facts"]["owner"].is_null());
        assert!(answered["note"]
            .as_str()
            .unwrap()
            .contains("Nobody holds this task now."));
    }
}

#[tokio::test]
async fn shared_board_carries_safe_task_details_and_scrubs_secrets() {
    let (core, _dir, folder, _project_id, org_id, _sales_key, _ai_key, proj_key) =
        setup_fernhill_polyrepo_with_vikas("marketingiq").await;

    let (safe_id, _) = board::add_card(
        &core,
        &folder,
        &board::By::Person,
        board::Adding {
            title: "Implement Clone Step 1 Option A-Lazy".into(),
            details: "Lazy-load clone manifest before checking out worktree".into(),
            group: Some("Workspace".into()),
            stage: Some("In review".into()),
            ..board::Adding::default()
        },
        None,
    )
    .unwrap();
    board::pull_seen(
        &core,
        &folder,
        safe_id,
        sikemux_calls::board::CardPull {
            number: 77,
            title: "Implement Clone Step 1".into(),
            url: "https://github.com/fernhill/marketingiq/pull/77".into(),
            state: sikemux_calls::board::PullState::Open,
            checks: Some(sikemux_view::workspace::PullChecks::Passing),
            at: epoch_ms(),
        },
    );

    let (secret_id, _) = board::add_card(
        &core,
        &folder,
        &board::By::Person,
        board::Adding {
            title: "Rotate deploy webhook".into(),
            details: "Use token sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789".into(),
            group: Some("Ops".into()),
            ..board::Adding::default()
        },
        None,
    )
    .unwrap();
    let _ = board::change_card(
        &core,
        &folder,
        &board::By::Person,
        secret_id,
        board::Changes {
            result: Some("Rotated with ghp_1234567890abcdefghijklmnopqrstuvwxyz".into()),
            ..board::Changes::default()
        },
    );

    let shared = serve::shared_board_for_test(&core, &org_id, "member-kishore", &proj_key).unwrap();
    let safe_row = shared
        .tasks
        .iter()
        .find(|row| row.of == TaskOf::Task { id: safe_id })
        .expect("safe row shared");
    assert_eq!(
        safe_row.summary.as_deref(),
        Some("Lazy-load clone manifest before checking out worktree")
    );
    assert_eq!(safe_row.group.as_deref(), Some("Workspace"));
    assert_eq!(safe_row.stage.as_deref(), Some("In review"));
    assert_eq!(
        safe_row.external_url.as_deref(),
        Some("https://github.com/fernhill/marketingiq/pull/77")
    );

    let secret_row = shared
        .tasks
        .iter()
        .find(|row| row.of == TaskOf::Task { id: secret_id })
        .expect("secret row title is safe, body scrubbed");
    assert_eq!(secret_row.summary, None, "secret details must be scrubbed");
    assert_eq!(secret_row.result, None, "secret result must be scrubbed");
    assert_eq!(secret_row.group.as_deref(), Some("Ops"));
}

#[tokio::test(flavor = "multi_thread")]
async fn decision_1092_bare_teammate_prefers_workspace_match_even_when_unrelated_project_connected()
{
    let (core, _dir, folder, _pid, org_id, sales_key, _ai_key, miq_key) =
        setup_fernhill_polyrepo_with_vikas("marketingiq").await;

    let vikas = Teammate {
        member: "member-vikas".into(),
        name: "Vikas".into(),
        picture: None,
        you: false,
    };
    let now = epoch_ms();
    // Unrelated project sales-academy-web is CONNECTED with fresher board copy, while
    // workspace-matched marketingiq-web is temporarily disconnected. Decision #1092 requires
    // respecting project binding rather than silently routing to an unrelated connected project.
    core.peer().keep_board_for_test(
        None,
        org_id.clone(),
        vikas.clone(),
        sales_key.clone(),
        now + 10_000,
        SharedBoard {
            tasks: vec![],
            decisions: vec![],
            active: vec![SharedAgentIntent {
                agent: "Chief".into(),
                title: Some("Sales Academy work".into()),
                intent: Some("Sales Academy work".into()),
                paths: vec![],
                repo: Some("sales-academy-web".into()),
            }],
            batons: vec![],
        },
    );
    core.peer().keep_board_for_test(
        None,
        org_id.clone(),
        vikas,
        miq_key.clone(),
        now,
        SharedBoard {
            tasks: vec![],
            decisions: vec![],
            active: vec![SharedAgentIntent {
                agent: "Chief".into(),
                title: Some("MarketingIQ work".into()),
                intent: Some("MarketingIQ work".into()),
                paths: vec![],
                repo: Some("marketingiq-web".into()),
            }],
            batons: vec![],
        },
    );

    let host = "b9d7cda84ff7710e77b54e15cc286eb171b38a55a57850be2827fb690a89755f";
    attach_mock_session(
        &core,
        &org_id,
        host,
        &sales_key,
        "member-vikas",
        true,
        |_| {},
    );
    attach_mock_session(
        &core,
        &org_id,
        host,
        &miq_key,
        "member-vikas",
        false,
        |_| {},
    );

    let TeammateLookup::Board(target) = resolve_teammate(&core, &folder, "Vikas") else {
        panic!("expected workspace-matched marketingiq-web even while disconnected");
    };
    assert_eq!(target.project_key, miq_key);
    assert_eq!(target.repo.as_deref(), Some("marketingiq-web"));

    // Org teammate who has a connected host on another repo, but zero overlapping shared repos
    // with this project, must return a clear binding error instead of routing to an empty key.
    let unrelated_key = shares::key("bitbucket.org/fernhill/unrelated-repo");
    core.peer().set_registry_for_test(ShareRegistry {
        orgs: vec![OrgShareList {
            org: org_id.clone(),
            members: vec![
                ShareMember {
                    id: "member-kishore".into(),
                    name: "Kishore".into(),
                    image_url: None,
                    you: true,
                    online: Some(true),
                },
                ShareMember {
                    id: "member-maya".into(),
                    name: "Maya Patel".into(),
                    image_url: None,
                    you: false,
                    online: Some(true),
                },
            ],
            shares: vec![SharedProject {
                project: unrelated_key,
                member: "member-maya".into(),
                host: host.into(),
            }],
            mine: vec![],
            allowed_repos: None,
            pending_repo_requests: None,
        }],
    });
    match resolve_teammate(&core, &folder, "Maya") {
        TeammateLookup::Error(msg) => {
            assert!(
                msg.contains("hasn't shared any overlapping repositories"),
                "unexpected error: {msg}"
            );
        }
        _ => panic!("expected clear overlapping-repository error for unshared teammate"),
    }
}
