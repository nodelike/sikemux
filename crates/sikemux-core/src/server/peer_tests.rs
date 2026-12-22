use super::*;
use crate::accounts::protocol::{OrgShareList, ShareMember, SharedProject};
use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
use crate::server::ServerCore;
use sikemux_git::remote::ProjectIdentities;
use sikemux_view::device::{AccountInfo, AccountOrg, OrgRole};
use sikemux_view::task_list::TaskSection;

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
    let web_identity = "bitbucket.org/acme/acme-web".to_owned();
    let ai_identity = "bitbucket.org/acme/ai-service".to_owned();
    let web_key = shares::key(&web_identity);
    let ai_key = shares::key(&ai_identity);

    shares::set_identities(
        &core,
        &[(
            project.path.clone(),
            Some(ProjectIdentities::Children(vec![
                ChildRepo {
                    name: "ai-service".into(),
                    rel_path: "ai-service".into(),
                    identity: ai_identity,
                },
                ChildRepo {
                    name: "acme-web".into(),
                    rel_path: "acme-web".into(),
                    identity: web_identity,
                },
            ])),
        )],
    );
    board::person_share(&core, folder.clone(), Some(org_id.clone()))
        .await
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
            shares: vec![
                SharedProject {
                    project: web_key.clone(),
                    member: "member-alex".into(),
                    host: "a9d7cda84ff7710e77b54e15cc286eb171b38a55a57850be2827fb690a89755f".into(),
                },
                SharedProject {
                    project: ai_key,
                    member: "member-alex".into(),
                    host: "a9d7cda84ff7710e77b54e15cc286eb171b38a55a57850be2827fb690a89755f".into(),
                },
            ],
            mine: vec![],
            allowed_repos: None,
            pending_repo_requests: None,
        }],
    });

    (core, dir, folder, org_id, web_key)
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
            TeammateLookup::Task(task) => {
                assert_eq!(task.person.name, "Alex Rivera", "{variant}");
                assert_eq!(task.row.of, TaskOf::Task { id: 42 }, "{variant}");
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
