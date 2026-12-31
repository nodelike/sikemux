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
    core.servers().primary().account.stand_in(AccountInfo {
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
    let project_key = shares::org_project_key_str(&org_id, &op_id);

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
                    pending_server_move: None,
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
                    hosts: None,
                },
                ShareMember {
                    id: "member-alex".into(),
                    name: "Alex Rivera".into(),
                    image_url: None,
                    you: false,
                    online: None,
                    hosts: None,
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

    // Calling agent_read with "@Alex" + question routes onto active A2A instead of
    // returning "No open agent is called Alex".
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
    assert_eq!(answer["to"], "Alex#@Chief");
    assert!(answer["delivery"].as_str().is_some(), "{answer}");
    assert!(answer["threadId"].as_str().is_some(), "{answer}");

    // Calling without question explains how to coordinate via active A2A.
    let err = crate::server::follow::read(
        &core,
        &req(&folder, "agent.read", json!({ "agent": "@Alex" })),
    )
    .await
    .unwrap_err();
    assert!(
        err.contains("agent_send(to: \"Alex#@Chief\"")
            && err.contains("agent_read(agent: \"Alex#@Chief\""),
        "{err}"
    );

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
        None,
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
                hosts: None,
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
        hosts: None,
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
    core.servers().primary().account.stand_in(AccountInfo {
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
    let proj_key = shares::org_project_key_str(&org_id, &op_id);
    let sales_key = shares::org_project_key_str(&org_id, "op-sales");
    let ai_key = shares::org_project_key_str(&org_id, "op-ai");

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
                    pending_server_move: None,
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
                    hosts: None,
                },
                ShareMember {
                    id: "member-vikas".into(),
                    name: "Vikas".into(),
                    image_url: None,
                    you: false,
                    online: Some(true),
                    hosts: None,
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
) {
    let task = tokio::spawn(std::future::pending::<()>());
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
        attach_mock_session(&core, &org_id, host, key, "member-vikas", true);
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
    attach_mock_session(&core, &org_id, host, &sales_key, "member-vikas", true);
    attach_mock_session(&core, &org_id, host, &miq_key, "member-vikas", false);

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
                    hosts: None,
                },
                ShareMember {
                    id: "member-maya".into(),
                    name: "Maya Patel".into(),
                    image_url: None,
                    you: false,
                    online: Some(true),
                    hosts: None,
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

#[tokio::test(flavor = "multi_thread")]
async fn online_org_teammate_with_member_hosts_and_zero_shares_resolves_cleanly() {
    use crate::server::workspace::{self, AddProjectParamsExt};
    use sikemux_calls::send_teammate::SendTargetsParams;
    use sikemux_calls::workspace::AddProjectParams;
    use sikemux_view::device::{AccountInfo, AccountOrg, OrgRole};
    use sikemux_view::org_catalog::{GitPermission, OrgProjectLink, OrgSyncState, ProjectRole};

    // 1. Backward-compat deserialization: older servers omitting `hosts` parse cleanly.
    let legacy_registry: ShareRegistry = serde_json::from_str(
        r#"{
            "orgs": [{
                "org": "org-swishx",
                "members": [{
                    "id": "member-kishore",
                    "name": "Kishore",
                    "imageUrl": null,
                    "you": false,
                    "online": true
                }],
                "shares": [],
                "mine": []
            }]
        }"#,
    )
    .expect("ShareRegistry without member.hosts must deserialize");
    assert_eq!(legacy_registry.orgs[0].members[0].hosts, None);

    // 2. Online org teammate with `member.hosts` and zero `list.shares`.
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let academy_dir = dir.path().join("academy");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&academy_dir).unwrap();

    let core = Arc::new(Core::new(Default::default(), Some(&data)).unwrap());
    let project = workspace::add_project(&core, AddProjectParams::at(academy_dir))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();
    let org_id = "org-swishx".to_owned();
    core.servers().primary().account.stand_in(AccountInfo {
        name: Some("Ankit".into()),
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
            name: "SwishX".into(),
            role: OrgRole::Member,
            active: true,
            preview: false,
            hidden: false,
            logo: None,
        }],
    });
    core.workspaces()
        .mutate_projects(|projects, _, _| {
            if let Some(p) = projects.iter_mut().find(|p| p.id == project.id) {
                p.org_project = Some(OrgProjectLink {
                    org_id: org_id.clone(),
                    org_name: Some("SwishX".into()),
                    org_logo: None,
                    org_project_id: "org-proj-academy".into(),
                    slug: "academy".into(),
                    role: ProjectRole::Contributor,
                    can_write: true,
                    can_manage: false,
                    can_approve_production: false,
                    git_permission: GitPermission::Write,
                    org_sync_state: OrgSyncState::Active,
                    execution_policy: None,
                    access_source: None,
                    via_break_glass: false,
                    vault_epoch: None,
                    last_synced_at: None,
                    paused: false,
                    discoverable: false,
                    pending_server_move: None,
                });
            }
            Ok(())
        })
        .unwrap();

    let host_k = "1398f62c6d1a457c51ba6a4b5f3dbd2f69fca93216218dc8997e416bd17d93ca".to_owned();
    core.peer().set_registry_for_test(ShareRegistry {
        orgs: vec![OrgShareList {
            org: org_id.clone(),
            members: vec![
                ShareMember {
                    id: "member-ankit".into(),
                    name: "Ankit".into(),
                    image_url: None,
                    you: true,
                    online: Some(true),
                    hosts: Some(vec![
                        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
                    ]),
                },
                ShareMember {
                    id: "member-kishore".into(),
                    name: "Kishore".into(),
                    image_url: None,
                    you: false,
                    online: Some(true),
                    hosts: Some(vec![host_k.clone()]),
                },
            ],
            shares: vec![],
            mine: vec![],
            allowed_repos: None,
            pending_repo_requests: None,
        }],
    });

    assert_eq!(
        hosts_for_member(&core, &org_id, "member-kishore"),
        vec![host_k.clone()]
    );

    let reg = registry_teammates(&core);
    assert_eq!(reg.len(), 1);
    assert_eq!(reg[0].2.name, "Kishore");
    assert!(
        reg[0].3,
        "registry_teammates must report has_host=true from member.hosts"
    );

    let resolved = crate::server::peer_work::resolve_agent_teammate(&core, &folder, "Kishore")
        .expect("online org teammate with member.hosts must not fail with no connected host");
    assert_eq!(resolved.org, org_id);
    assert_eq!(resolved.person.member, "member-kishore");

    let (_, required_hosts) =
        crate::server::peer_send::require_connected_teammate(&core, &org_id, "member-kishore")
            .expect("require_connected_teammate must succeed via member.hosts");
    assert_eq!(required_hosts, vec![host_k.clone()]);

    let a2a = crate::server::messages::resolve_peer_a2a_target(
        &core,
        &folder,
        "agent-chief",
        "Kishore#@Chief",
    )
    .expect("Kishore#@Chief must match")
    .expect("Kishore#@Chief must resolve cleanly");
    assert_eq!(a2a.target.hosts, vec![host_k]);
    assert_eq!(
        a2a.target.local_project_id.as_deref(),
        Some("org-proj-academy")
    );

    let targets = crate::server::peer_send::send_targets(
        &core,
        SendTargetsParams {
            project: Some(folder.clone()),
        },
    );
    assert_eq!(targets.len(), 1);
    assert!(targets[0].online);
    assert!(targets[0].connected);

    let listed = roster::list(&core, &req(&folder, "agent.list", json!({})))
        .await
        .unwrap();
    let line = listed["teammates"][0].as_str().unwrap();
    assert!(line.contains("Kishore (ask: \"Kishore\")"), "{line}");
    assert!(
        line.contains("online (not sharing this project yet)"),
        "{line}"
    );
    assert!(listed["teammatesHint"]
        .as_str()
        .unwrap()
        .contains("Kishore#@Chief"));

    // TeammateStatus stays NotSharing for project-specific board reads.
    let listed_full = roster::list(&core, &req(&folder, "agent.list", json!({ "full": true })))
        .await
        .unwrap();
    assert_eq!(listed_full["teammates"][0]["status"], "not_sharing");
    assert_eq!(listed_full["teammates"][0]["hasHost"], true);
    assert_eq!(listed_full["teammates"][0]["online"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn hosts_for_member_orders_dedups_and_ignores_blank_hosts() {
    use sikemux_view::device::{AccountInfo, AccountOrg, OrgRole};

    let dir = tempfile::tempdir().unwrap();
    let core = Arc::new(Core::new(Default::default(), Some(dir.path())).unwrap());
    let org_id = "org-swishx".to_owned();
    core.servers().primary().account.stand_in(AccountInfo {
        name: Some("Ankit".into()),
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
            name: "SwishX".into(),
            role: OrgRole::Member,
            active: true,
            preview: false,
            hidden: false,
            logo: None,
        }],
    });

    attach_mock_session(
        &core,
        &org_id,
        "host-reading-offline",
        "proj-a",
        "member-k",
        false,
    );
    attach_mock_session(&core, &org_id, "host-connected", "proj-b", "member-k", true);

    core.peer().set_registry_for_test(ShareRegistry {
        orgs: vec![OrgShareList {
            org: org_id.clone(),
            members: vec![ShareMember {
                id: "member-k".into(),
                name: "Kishore".into(),
                image_url: None,
                you: false,
                online: Some(true),
                hosts: Some(vec![
                    "".into(),
                    "   ".into(),
                    "host-share".into(),
                    "host-member-1".into(),
                    "host-connected".into(),
                    "host-member-2".into(),
                    "host-member-1".into(),
                ]),
            }],
            shares: vec![
                SharedProject {
                    project: "proj-c".into(),
                    member: "member-k".into(),
                    host: "  ".into(),
                },
                SharedProject {
                    project: "proj-d".into(),
                    member: "member-k".into(),
                    host: "host-connected".into(),
                },
                SharedProject {
                    project: "proj-e".into(),
                    member: "member-k".into(),
                    host: "host-share".into(),
                },
            ],
            mine: vec![],
            allowed_repos: None,
            pending_repo_requests: None,
        }],
    });

    assert_eq!(
        hosts_for_member(&core, &org_id, "member-k"),
        vec![
            "host-connected".to_owned(),
            "host-reading-offline".to_owned(),
            "host-share".to_owned(),
            "host-member-1".to_owned(),
            "host-member-2".to_owned(),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn member_hosts_respects_revocation_inactive_plan_and_hidden_org() {
    use sikemux_view::device::{AccountInfo, AccountOrg, OrgRole};

    let dir = tempfile::tempdir().unwrap();
    let core = Arc::new(Core::new(Default::default(), Some(dir.path())).unwrap());
    let org_id = "org-swishx".to_owned();
    let set_org = |active: bool, hidden: bool| {
        core.servers().primary().account.stand_in(AccountInfo {
            name: Some("Ankit".into()),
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
                name: "SwishX".into(),
                role: OrgRole::Member,
                active,
                preview: false,
                hidden,
                logo: None,
            }],
        });
    };
    set_org(true, false);

    core.peer().set_registry_for_test(ShareRegistry {
        orgs: vec![OrgShareList {
            org: org_id.clone(),
            members: vec![ShareMember {
                id: "member-k".into(),
                name: "Kishore".into(),
                image_url: None,
                you: false,
                online: Some(true),
                hosts: Some(vec!["host-k".into()]),
            }],
            shares: vec![],
            mine: vec![],
            allowed_repos: None,
            pending_repo_requests: None,
        }],
    });

    // 1. Revoked teammate with member.hosts is strictly refused.
    core.harness()
        .mailbox
        .asks
        .teammates
        .revoke_a2a(&org_id, "member-k", epoch_ms());
    let err = crate::server::peer_work::resolve_agent_teammate(&core, "", "Kishore")
        .err()
        .expect("revoked teammate must be refused");
    assert!(err.contains("revoked"), "{err}");
    let err = crate::server::peer_send::require_connected_teammate(&core, &org_id, "member-k")
        .expect_err("revoked teammate must be refused by require_connected_teammate");
    assert!(err.message.contains("revoked"), "{}", err.message);

    // Clear revocation for plan/hidden checks.
    core.harness()
        .mailbox
        .asks
        .teammates
        .allow_for_test(&org_id, "member-k");

    // 2. Inactive Team plan refuses host discovery and resolution.
    set_org(false, false);
    assert!(hosts_for_member(&core, &org_id, "member-k").is_empty());
    assert!(registry_teammates(&core).is_empty());
    assert!(
        crate::server::peer_send::require_connected_teammate(&core, &org_id, "member-k").is_err()
    );

    // 3. Hidden org refuses host discovery and resolution.
    set_org(true, true);
    assert!(hosts_for_member(&core, &org_id, "member-k").is_empty());
    assert!(registry_teammates(&core).is_empty());
    assert!(
        crate::server::peer_send::require_connected_teammate(&core, &org_id, "member-k").is_err()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn resolve_bound_folder_routes_uncloned_org_project_to_org_space_but_respects_local_pause() {
    use crate::server::workspace::{self, AddProjectParamsExt};
    use sikemux_accounts::peer::{PeerTicketV2, ProjectBinding, CAP_A2A};
    use sikemux_calls::workspace::{AddProjectParams, SpacesParams};
    use sikemux_view::device::{AccountInfo, AccountOrg, OrgRole};
    use sikemux_view::org_catalog::{GitPermission, OrgProjectLink, OrgSyncState, ProjectRole};
    use sikemux_view::workspace::SpaceInfo;

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let academy_dir = dir.path().join("academy");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&academy_dir).unwrap();

    let core = Arc::new(Core::new(Default::default(), Some(&data)).unwrap());
    let org_id = "org-swishx".to_owned();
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
            id: org_id.clone(),
            name: "SwishX".into(),
            role: OrgRole::Owner,
            active: true,
            preview: false,
            hidden: false,
            logo: None,
        }],
    });

    let ticket = PeerTicketV2 {
        v: 2,
        key_id: "k1".into(),
        from_org: org_id.clone(),
        to_org: org_id.clone(),
        project_scope: Some("org-proj-academy".into()),
        member: "member-ankit".into(),
        member_name: "Ankit".into(),
        from: "host-ankit".into(),
        to: "host-kishore".into(),
        caps: vec![CAP_A2A.into()],
        revocation_epoch: 1,
        issued_at: 1,
        expires_at: i64::MAX,
        signature: "00".repeat(64),
    };
    let binding = ProjectBinding::ProjectUid("org-proj-academy".into());

    // Without an org space or matching local project, fails closed.
    assert!(crate::server::peer_a2a::resolve_bound_folder(&core, &ticket, &binding).is_err());

    // With an active org space (no local Academy clone), routes to the org space home.
    workspace::set_spaces(
        &core,
        SpacesParams {
            spaces: vec![SpaceInfo {
                id: "space-org-swishx".into(),
                name: "SwishX".into(),
                icon: "building".into(),
                browser_profile: None,
                org_id: Some(org_id.clone()),
                chief: None,
                overlap_spaces: Vec::new(),
            }],
        },
    )
    .unwrap();
    let space_home = crate::server::peer_a2a::resolve_bound_folder(&core, &ticket, &binding)
        .expect("should route uncloned org project A2A to org space home");
    assert!(
        shares::space_home_org(&core, &space_home).as_deref() == Some(org_id.as_str()),
        "expected org space home, got {space_home}"
    );

    // Once Academy IS linked locally and paused, MUST reject instead of falling back to org space.
    let local = workspace::add_project(&core, AddProjectParams::at(academy_dir))
        .await
        .unwrap();
    let local_folder = local.path.to_string_lossy().into_owned();
    core.workspaces()
        .mutate_projects(|projects, _, _| {
            if let Some(p) = projects.iter_mut().find(|p| p.id == local.id) {
                p.org_project = Some(OrgProjectLink {
                    org_id: org_id.clone(),
                    org_name: Some("SwishX".into()),
                    org_logo: None,
                    org_project_id: "org-proj-academy".into(),
                    slug: "academy".into(),
                    role: ProjectRole::Lead,
                    can_write: true,
                    can_manage: true,
                    can_approve_production: true,
                    git_permission: GitPermission::Write,
                    org_sync_state: OrgSyncState::Active,
                    execution_policy: None,
                    access_source: None,
                    via_break_glass: false,
                    vault_epoch: None,
                    last_synced_at: None,
                    paused: true,
                    discoverable: false,
                    pending_server_move: None,
                });
            }
            Ok(())
        })
        .unwrap();
    let err = crate::server::peer_a2a::resolve_bound_folder(&core, &ticket, &binding)
        .expect_err("paused local org project must reject instead of falling back");
    assert!(err.contains("paused"), "{err}");

    // P1-1: prefixed `proj:` and `orgproj:<org>:<id>` bindings must hit the local paused project
    // and reject instead of falling back to org space home.
    let err_proj = crate::server::peer_a2a::resolve_bound_folder(
        &core,
        &ticket,
        &ProjectBinding::ProjectUid("proj:org-proj-academy".into()),
    )
    .expect_err("proj:-prefixed paused local project must reject instead of falling back");
    assert!(err_proj.contains("paused"), "{err_proj}");

    let err_orgproj = crate::server::peer_a2a::resolve_bound_folder(
        &core,
        &ticket,
        &ProjectBinding::ProjectUid(format!("orgproj:{org_id}:org-proj-academy")),
    )
    .expect_err("orgproj:-prefixed paused local project must reject instead of falling back");
    assert!(err_orgproj.contains("paused"), "{err_orgproj}");

    // Malformed or cross-org `orgproj:` bindings fail closed immediately without falling back.
    assert!(crate::server::peer_a2a::resolve_bound_folder(
        &core,
        &ticket,
        &ProjectBinding::ProjectUid("orgproj:malformed".into()),
    )
    .is_err());
    let err_cross = crate::server::peer_a2a::resolve_bound_folder(
        &core,
        &ticket,
        &ProjectBinding::ProjectUid("orgproj:org-other:org-proj-other".into()),
    )
    .expect_err("cross-org orgproj UID must reject immediately");
    assert!(err_cross.contains("different organization"), "{err_cross}");

    // P2-2: unscoped tickets (`project_scope: None`) must not trigger uncloned-project fallback.
    let mut unscoped_ticket = ticket.clone();
    unscoped_ticket.project_scope = None;
    assert!(crate::server::peer_a2a::resolve_bound_folder(
        &core,
        &unscoped_ticket,
        &ProjectBinding::ProjectUid("org-proj-uncloned".into()),
    )
    .is_err());
    assert!(crate::server::peer_a2a::resolve_bound_folder(
        &core,
        &unscoped_ticket,
        &ProjectBinding::RepoHash("deadbeef".into()),
    )
    .is_err());
    // Explicit org_space_key still routes cleanly without project_scope.
    let explicit_space = crate::server::peer_a2a::resolve_bound_folder(
        &core,
        &unscoped_ticket,
        &ProjectBinding::ProjectUid(shares::org_space_key_str(&org_id)),
    )
    .expect("explicit org_space_key must still route to active org space home");
    assert_eq!(explicit_space, space_home);

    // P1-2: hidden org fails closed on inbound uncloned-project and org-space fallbacks.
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
            id: org_id.clone(),
            name: "SwishX".into(),
            role: OrgRole::Owner,
            active: true,
            preview: false,
            hidden: true,
            logo: None,
        }],
    });
    assert!(
        crate::server::peer_a2a::resolve_bound_folder(
            &core,
            &ticket,
            &ProjectBinding::ProjectUid("org-proj-uncloned".into()),
        )
        .is_err(),
        "hidden org must fail closed on uncloned ProjectUid fallback"
    );
    assert!(
        crate::server::peer_a2a::resolve_bound_folder(
            &core,
            &ticket,
            &ProjectBinding::RepoHash("deadbeef".into()),
        )
        .is_err(),
        "hidden org must fail closed on uncloned RepoHash fallback"
    );
    assert!(
        crate::server::peer_a2a::resolve_bound_folder(
            &core,
            &ticket,
            &ProjectBinding::ProjectUid(shares::org_space_key_str(&org_id)),
        )
        .is_err(),
        "hidden org must fail closed on explicit org_space_key fallback"
    );

    // Inactive Team plan (non-hidden) must also fail closed via `authorize_bound_folder(..., false)`.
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
            id: org_id.clone(),
            name: "SwishX".into(),
            role: OrgRole::Owner,
            active: false,
            preview: false,
            hidden: false,
            logo: None,
        }],
    });
    assert!(
        crate::server::peer_a2a::resolve_bound_folder(
            &core,
            &ticket,
            &ProjectBinding::ProjectUid("org-proj-uncloned".into()),
        )
        .is_err(),
        "inactive org must fail closed on org space fallback"
    );

    let _ = local_folder;
}

#[tokio::test]
async fn local_folder_for_key_and_resolve_bound_folder_isolate_colliding_multiserver_projects() {
    use crate::server::workspace::{self, AddProjectParamsExt};
    use sikemux_accounts::auth_config::AuthConfig;
    use sikemux_accounts::peer::{PeerTicketV2, ProjectBinding, CAP_A2A};
    use sikemux_accounts::RawOrgId;
    use sikemux_calls::workspace::AddProjectParams;
    use sikemux_remote::server::registry::ServerEntry;
    use sikemux_view::device::{AccountInfo, AccountOrg, OrgRole};
    use sikemux_view::org_catalog::OrgProjectLink;

    let dir = tempfile::tempdir().unwrap();
    let dir_a = dir.path().join("ee-a-proj");
    let dir_b = dir.path().join("ee-b-proj");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();

    let core = Arc::new(Core::new(Default::default(), Some(dir.path())).unwrap());
    let add_ee = |api: &str, app: &str, name: &str| {
        let cfg: AuthConfig = serde_json::from_value(serde_json::json!({
            "provider": "oidc",
            "apiOrigin": api,
            "appOrigin": app,
            "serverName": name,
            "oidc": {
                "issuer": "https://login.microsoftonline.com/tenant/v2.0",
                "authorizeUrl": "https://login.microsoftonline.com/tenant/oauth2/v2.0/authorize",
                "clientId": "test-client",
                "scopes": ["openid", "profile", "email"],
                "providerKind": "microsoft",
                "label": "Microsoft"
            }
        }))
        .unwrap();
        let entry = ServerEntry::from_origin(api, None, Some(&cfg), false).unwrap();
        core.servers().add_or_update(entry, false).unwrap()
    };
    let ee_a = add_ee(
        "https://api.ee-a.example.com",
        "https://app.ee-a.example.com",
        "EE-A",
    );
    let ee_b = add_ee(
        "https://api.ee-b.example.com",
        "https://app.ee-b.example.com",
        "EE-B",
    );
    let raw_org = RawOrgId::parse("org-shared").unwrap();
    let org_a = ee_a.canonical_org(&raw_org).into_inner();
    let org_b = ee_b.canonical_org(&raw_org).into_inner();
    let make_info = |org_id: &str, org_name: &str| AccountInfo {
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
            id: org_id.to_owned(),
            name: org_name.to_owned(),
            role: OrgRole::Owner,
            active: true,
            preview: false,
            hidden: false,
            logo: None,
        }],
    };
    ee_a.account.stand_in(make_info(&org_a, "EE-A"));
    ee_b.account.stand_in(make_info(&org_b, "EE-B"));

    let proj_a = workspace::add_project(&core, AddProjectParams::at(dir_a))
        .await
        .unwrap();
    let folder_a = proj_a.path.to_string_lossy().into_owned();
    let shared_project_id = "op-colliding";
    let shared_key = shares::org_project_key_str(&org_a, shared_project_id);
    assert_eq!(
        shared_key,
        shares::org_project_key_str(&org_b, shared_project_id)
    );

    let make_link = |org_id: &str, paused: bool| -> OrgProjectLink {
        serde_json::from_value(serde_json::json!({
            "orgId": org_id,
            "orgProjectId": shared_project_id,
            "slug": "shared",
            "role": "lead",
            "canWrite": true,
            "orgSyncState": "active",
            "paused": paused
        }))
        .unwrap()
    };

    // Only Server A's project exists locally (paused so shared_folder skips it and falls through
    // to local_folder_for_key's fallback scan). Server B MUST NOT route into Server A's folder.
    core.workspaces()
        .mutate_projects(|projects, _, _| {
            if let Some(p) = projects.iter_mut().find(|p| p.id == proj_a.id) {
                p.org_project = Some(make_link(&org_a, true));
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(
        crate::server::peer::local_folder_for_key(&core, &org_b, &shared_key),
        None,
        "local_folder_for_key must not route Server B into Server A's colliding project"
    );
    assert_eq!(
        crate::server::peer::local_folder_for_key(&core, &org_a, &shared_key),
        Some(folder_a.clone()),
        "local_folder_for_key still matches Server A for its own org"
    );

    // Add Server B's project AFTER Server A's in the workspace list.
    let proj_b = workspace::add_project(&core, AddProjectParams::at(dir_b))
        .await
        .unwrap();
    let folder_b = proj_b.path.to_string_lossy().into_owned();
    core.workspaces()
        .mutate_projects(|projects, _, _| {
            if let Some(p) = projects.iter_mut().find(|p| p.id == proj_b.id) {
                p.org_project = Some(make_link(&org_b, false));
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(
        crate::server::peer::local_folder_for_key(&core, &org_b, &shared_key),
        Some(folder_b.clone())
    );

    // Pause Server B as well so shared_folder skips both and ProjectBinding::RepoHash exercises
    // the fallback loop where Server A appears first. It must evaluate Server B (paused), NOT
    // falsely reject against Server A ("different organization")!
    core.workspaces()
        .mutate_projects(|projects, _, _| {
            if let Some(p) = projects.iter_mut().find(|p| p.id == proj_b.id) {
                p.org_project = Some(make_link(&org_b, true));
            }
            Ok(())
        })
        .unwrap();
    let ticket_b = PeerTicketV2 {
        v: 2,
        key_id: "k1".into(),
        from_org: org_b.clone(),
        to_org: org_b.clone(),
        project_scope: Some(shared_key.clone()),
        member: "mem-sender".into(),
        member_name: "Ankit".into(),
        from: "host-sender".into(),
        to: "host-local".into(),
        caps: vec![CAP_A2A.into()],
        revocation_epoch: 1,
        issued_at: 1,
        expires_at: i64::MAX,
        signature: "00".repeat(64),
    };
    let err = crate::server::peer_a2a::resolve_bound_folder(
        &core,
        &ticket_b,
        &ProjectBinding::RepoHash(shared_key),
    )
    .expect_err("paused Server B project should reject as paused");
    assert!(
        err.contains("paused"),
        "RepoHash fallback must skip Server A's colliding project and evaluate Server B; got: {err}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn receiver_inline_unknown_key_refresh_recovers_prod1_on_attempt_1_with_no_cache() {
    use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
    use sikemux_accounts::peer::{ticket_v2_message, PeerTicketV2, CAP_A2A};
    use sikemux_remote::server::registry::{ServerEntry, ServerRegistry};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex as StdMutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::watch;

    let signer = Ed25519KeyPair::from_seed_unchecked(&[0x51u8; 32]).expect("signer");
    let pub_hex: String = signer
        .public_key()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let expected_pub: [u8; 32] = signer.public_key().as_ref().try_into().unwrap();

    // Part 1: Receiver with missing join_public_key receives a valid `prod-1` ticket, refreshes
    // inline with `Cache-Control: no-cache`, updates ServerContext + registry.json, and accepts
    // on Attempt #1.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let origin = format!("http://127.0.0.1:{}", addr.port());
    let origin_resp = origin.clone();
    let pub_hex_resp = pub_hex.clone();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = Arc::clone(&hits);
    let headers: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));
    let headers_clone = Arc::clone(&headers);

    let mock_server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let n = stream.read(&mut buf).await.unwrap();
        headers_clone
            .lock()
            .unwrap()
            .push(String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase());
        hits_clone.fetch_add(1, Ordering::SeqCst);
        let body = serde_json::json!({
            "provider": "oidc",
            "apiOrigin": origin_resp,
            "appOrigin": origin_resp,
            "joinPublicKey": pub_hex_resp,
            "joinKeyId": "prod-1",
            "oidc": {
                "providerKind": "microsoft",
                "label": "Entra ID",
                "authorizeUrl": format!("{origin_resp}/v1/auth/oidc/start")
            }
        })
        .to_string();
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nCache-Control: public, max-age=300\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = stream.write_all(resp.as_bytes()).await;
    });

    let dir = tempfile::tempdir().unwrap();
    let core = Arc::new(Core::new(Default::default(), Some(dir.path())).unwrap());
    let ee_entry = ServerEntry::from_origin(&origin, None, None, false).unwrap();
    let ee = core.servers().add_or_update(ee_entry, false).unwrap();
    let receiver_secret = iroh::SecretKey::from_bytes(&[0x61u8; 32]);
    let to_host = receiver_secret.public().to_string();
    let from_host = iroh::SecretKey::from_bytes(&[0x62u8; 32])
        .public()
        .to_string();
    ee.remote
        .stand_in(receiver_secret, Some("usr_kishore"), Vec::new());
    assert!(
        ee.join_signing_key().is_none(),
        "receiver starts without join_public_key"
    );

    let now = i64::try_from(sikemux_process::clock::epoch_secs()).unwrap();
    let mut ticket = PeerTicketV2 {
        v: 2,
        key_id: "prod-1".into(),
        from_org: "org-swishx".into(),
        to_org: "org-swishx".into(),
        project_scope: Some("space:org-swishx".into()),
        member: "usr_ankit".into(),
        member_name: "Ankit".into(),
        from: from_host.clone(),
        to: to_host.clone(),
        caps: vec![CAP_A2A.into()],
        revocation_epoch: 0,
        issued_at: now - 5,
        expires_at: now + 300,
        signature: String::new(),
    };
    let sig = signer.sign(ticket_v2_message(&ticket).as_bytes());
    ticket.signature = hex::encode(sig.as_ref());

    super::serve::check_peer_v2_with_refresh(&core, &ee, &ticket, &from_host, 0)
        .await
        .expect("receiver must refresh inline and accept prod-1 ticket on Attempt #1");
    mock_server.await.unwrap();

    assert_eq!(hits.load(Ordering::SeqCst), 1);
    {
        let captured = headers.lock().unwrap();
        assert_eq!(captured.len(), 1);
        assert!(
            captured[0].contains("cache-control: no-cache"),
            "forced UnknownKey refresh must send Cache-Control: no-cache, got: {}",
            captured[0]
        );
        assert!(
            !captured[0].contains("if-none-match:"),
            "forced UnknownKey refresh must omit If-None-Match, got: {}",
            captured[0]
        );
    }
    assert_eq!(
        ee.join_signing_key(),
        Some(("prod-1".to_owned(), expected_pub))
    );
    assert_eq!(ee.remote.join_keys().get("prod-1"), Some(&expected_pub));

    // Persisted registry.json also holds the refreshed prod-1 key across restart.
    let reloaded = ServerRegistry::new(Some(dir.path()), None);
    let reloaded_ee = reloaded.get(&ee.server_id).unwrap();
    assert_eq!(
        reloaded_ee.join_signing_key(),
        Some(("prod-1".to_owned(), expected_pub))
    );

    // Part 2: Concurrent burst of 5 incoming UnknownKey requests coalesces into ONE single-flight
    // `/v1/auth/config` fetch and all 5 verify inline on Attempt #1.
    let burst_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let burst_addr = burst_listener.local_addr().unwrap();
    let burst_origin = format!("http://127.0.0.1:{}", burst_addr.port());
    let burst_origin_resp = burst_origin.clone();
    let burst_hits = Arc::new(AtomicUsize::new(0));
    let burst_hits_clone = Arc::clone(&burst_hits);
    let (gate_tx, mut gate_rx) = watch::channel(false);
    let (entered_tx, mut entered_rx) = watch::channel(false);

    let burst_server = tokio::spawn(async move {
        let (mut stream, _) = burst_listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = stream.read(&mut buf).await;
        burst_hits_clone.fetch_add(1, Ordering::SeqCst);
        let _ = entered_tx.send(true);
        let _ = gate_rx.wait_for(|open| *open).await;
        let body = serde_json::json!({
            "provider": "oidc",
            "apiOrigin": burst_origin_resp,
            "appOrigin": burst_origin_resp,
            "joinPublicKey": pub_hex,
            "joinKeyId": "prod-1",
            "oidc": {
                "providerKind": "microsoft",
                "label": "Entra ID",
                "authorizeUrl": format!("{burst_origin_resp}/v1/auth/oidc/start")
            }
        })
        .to_string();
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = stream.write_all(resp.as_bytes()).await;
    });

    let ee_burst_entry = ServerEntry::from_origin(&burst_origin, None, None, false).unwrap();
    let ee_burst = core.servers().add_or_update(ee_burst_entry, false).unwrap();
    let burst_secret = iroh::SecretKey::from_bytes(&[0x63u8; 32]);
    let burst_to = burst_secret.public().to_string();
    ee_burst
        .remote
        .stand_in(burst_secret, Some("usr_kishore"), Vec::new());

    let mut burst_ticket = ticket.clone();
    burst_ticket.to = burst_to;
    let sig = signer.sign(ticket_v2_message(&burst_ticket).as_bytes());
    burst_ticket.signature = hex::encode(sig.as_ref());

    let mut handles = Vec::new();
    for _ in 0..5 {
        let core_c = Arc::clone(&core);
        let ee_c = Arc::clone(&ee_burst);
        let t_c = burst_ticket.clone();
        let from_c = from_host.clone();
        handles.push(tokio::spawn(async move {
            super::serve::check_peer_v2_with_refresh(&core_c, &ee_c, &t_c, &from_c, 0).await
        }));
    }
    tokio::time::timeout(Duration::from_secs(2), entered_rx.wait_for(|v| *v))
        .await
        .expect("single-flight fetch should reach mock server")
        .unwrap();
    // Let sibling tasks join the in-flight watch channel before releasing the HTTP response.
    tokio::time::sleep(Duration::from_millis(25)).await;
    let _ = gate_tx.send(true);

    for handle in handles {
        handle
            .await
            .unwrap()
            .expect("every coalesced request must verify inline on Attempt #1");
    }
    burst_server.await.unwrap();
    assert_eq!(
        burst_hits.load(Ordering::SeqCst),
        1,
        "burst of 5 concurrent UnknownKey requests must coalesce into 1 HTTP request"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn receiver_unknown_key_uses_short_negative_cooldown_and_recovers_after_rollout() {
    use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
    use sikemux_accounts::peer::{ticket_v2_message, PeerTicketV2, CAP_A2A};
    use sikemux_corekit::join::Refusal;
    use sikemux_remote::server::account::{
        UNKNOWN_KEY_REFRESH_NEGATIVE_COOLDOWN, UNKNOWN_KEY_REFRESH_POSITIVE_COOLDOWN,
        UNKNOWN_KEY_REFRESH_TIMEOUT,
    };
    use sikemux_remote::server::registry::ServerEntry;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    // Verify production constants match Decision #1699.
    assert_eq!(
        UNKNOWN_KEY_REFRESH_NEGATIVE_COOLDOWN,
        Duration::from_secs(5)
    );
    assert_eq!(
        UNKNOWN_KEY_REFRESH_POSITIVE_COOLDOWN,
        Duration::from_secs(60)
    );
    assert_eq!(UNKNOWN_KEY_REFRESH_TIMEOUT, Duration::from_secs(3));

    let signer = Ed25519KeyPair::from_seed_unchecked(&[0x71u8; 32]).expect("signer");
    let pub_hex: String = signer
        .public_key()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let origin = format!("http://127.0.0.1:{}", addr.port());
    let origin_resp = origin.clone();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = Arc::clone(&hits);

    let mock_server = tokio::spawn(async move {
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf).await;
            let hit = hits_clone.fetch_add(1, Ordering::SeqCst);
            let resp = match hit {
                // Hit 0: mid-rollout /v1/auth/config missing joinPublicKey/joinKeyId.
                0 => {
                    let body = serde_json::json!({
                        "provider": "oidc",
                        "apiOrigin": origin_resp,
                        "appOrigin": origin_resp,
                        "oidc": {
                            "providerKind": "microsoft",
                            "label": "Entra ID",
                            "authorizeUrl": format!("{origin_resp}/v1/auth/oidc/start")
                        }
                    })
                    .to_string();
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                }
                // Hit 1: transient 500 error.
                1 => {
                    let body = r#"{"error":{"code":"internal","message":"restarting"}}"#;
                    format!(
                        "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                }
                // Hit 2: rollout finished, server advertises prod-1.
                _ => {
                    let body = serde_json::json!({
                        "provider": "oidc",
                        "apiOrigin": origin_resp,
                        "appOrigin": origin_resp,
                        "joinPublicKey": pub_hex,
                        "joinKeyId": "prod-1",
                        "oidc": {
                            "providerKind": "microsoft",
                            "label": "Entra ID",
                            "authorizeUrl": format!("{origin_resp}/v1/auth/oidc/start")
                        }
                    })
                    .to_string();
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                }
            };
            let _ = stream.write_all(resp.as_bytes()).await;
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let core = Arc::new(Core::new(Default::default(), Some(dir.path())).unwrap());
    let ee_entry = ServerEntry::from_origin(&origin, None, None, false).unwrap();
    let ee = core.servers().add_or_update(ee_entry, false).unwrap();
    let receiver_secret = iroh::SecretKey::from_bytes(&[0x72u8; 32]);
    let to_host = receiver_secret.public().to_string();
    let from_host = iroh::SecretKey::from_bytes(&[0x73u8; 32])
        .public()
        .to_string();
    ee.remote
        .stand_in(receiver_secret, Some("usr_kishore"), Vec::new());

    let now = i64::try_from(sikemux_process::clock::epoch_secs()).unwrap();
    let mut ticket = PeerTicketV2 {
        v: 2,
        key_id: "prod-1".into(),
        from_org: "org-swishx".into(),
        to_org: "org-swishx".into(),
        project_scope: Some("space:org-swishx".into()),
        member: "usr_ankit".into(),
        member_name: "Ankit".into(),
        from: from_host.clone(),
        to: to_host,
        caps: vec![CAP_A2A.into()],
        revocation_epoch: 0,
        issued_at: now - 5,
        expires_at: now + 300,
        signature: String::new(),
    };
    let sig = signer.sign(ticket_v2_message(&ticket).as_bytes());
    ticket.signature = hex::encode(sig.as_ref());

    let neg = Duration::from_millis(80);
    let pos = Duration::from_secs(60);
    let timeout = Duration::from_secs(2);

    // Attempt #1: empty-key /v1/auth/config -> fails with UnknownKey and sets short negative cooldown.
    assert_eq!(
        super::serve::check_peer_v2_with_refresh_opts(
            &core, &ee, &ticket, &from_host, 0, timeout, pos, neg
        )
        .await,
        Err(Refusal::UnknownKey)
    );
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // Immediate retry within negative cooldown must NOT hit /v1/auth/config (anti-amplification).
    assert_eq!(
        super::serve::check_peer_v2_with_refresh_opts(
            &core, &ee, &ticket, &from_host, 0, timeout, pos, neg
        )
        .await,
        Err(Refusal::UnknownKey)
    );
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // After negative cooldown elapses: Attempt #2 hits transient 500 -> UnknownKey + short negative cooldown.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        super::serve::check_peer_v2_with_refresh_opts(
            &core, &ee, &ticket, &from_host, 0, timeout, pos, neg
        )
        .await,
        Err(Refusal::UnknownKey)
    );
    assert_eq!(hits.load(Ordering::SeqCst), 2);

    // After negative cooldown elapses again: server now advertises prod-1 -> recovers cleanly
    // instead of remaining poisoned for 60s!
    tokio::time::sleep(Duration::from_millis(100)).await;
    super::serve::check_peer_v2_with_refresh_opts(
        &core, &ee, &ticket, &from_host, 0, timeout, pos, neg,
    )
    .await
    .expect("must recover after short negative cooldown once server advertises prod-1");
    mock_server.await.unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 3);

    // Now that a valid key was populated, a bogus key_id is blocked by the 60s positive cooldown
    // even after waiting past the short negative cooldown.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut bogus_ticket = ticket.clone();
    bogus_ticket.key_id = "bogus-attacker-key".into();
    assert_eq!(
        super::serve::check_peer_v2_with_refresh_opts(
            &core,
            &ee,
            &bogus_ticket,
            &from_host,
            0,
            timeout,
            pos,
            neg,
        )
        .await,
        Err(Refusal::UnknownKey)
    );
    assert_eq!(
        hits.load(Ordering::SeqCst),
        3,
        "positive 60s cooldown must prevent refresh stampede from unknown bogus key_ids"
    );

    // Bounded timeout check: a stalled /v1/auth/config must not block the receiver past `timeout`.
    let slow_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let slow_addr = slow_listener.local_addr().unwrap();
    let slow_origin = format!("http://127.0.0.1:{}", slow_addr.port());
    let slow_server = tokio::spawn(async move {
        let (_stream, _) = slow_listener.accept().await.unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
    });
    let slow_entry = ServerEntry::from_origin(&slow_origin, None, None, false).unwrap();
    let slow_ee = core.servers().add_or_update(slow_entry, false).unwrap();
    let slow_secret = iroh::SecretKey::from_bytes(&[0x74u8; 32]);
    let slow_to = slow_secret.public().to_string();
    slow_ee
        .remote
        .stand_in(slow_secret, Some("usr_kishore"), Vec::new());
    let mut slow_ticket = ticket;
    slow_ticket.to = slow_to;

    let started = std::time::Instant::now();
    let res = super::serve::check_peer_v2_with_refresh_opts(
        &core,
        &slow_ee,
        &slow_ticket,
        &from_host,
        0,
        Duration::from_millis(80),
        pos,
        neg,
    )
    .await;
    assert_eq!(res, Err(Refusal::UnknownKey));
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "inline refresh must honor bounded timeout, elapsed={:?}",
        started.elapsed()
    );
    slow_server.abort();
}
