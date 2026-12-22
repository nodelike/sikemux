use super::*;
use crate::server::ServerCore;
use sikemux_repo::server::repo_state::RepoParts;

#[test]
fn pending_trust_reason_is_recognized_for_outbox_queueing() {
    assert!(is_pending_trust(
        "Waiting for Alice to accept your first request."
    ));
    assert!(!is_pending_trust("teammate is no longer sharing this org"));
}

#[tokio::test(flavor = "multi_thread")]
async fn handle_give_item_builds_screenshot_html_on_receiver() {
    let dir = tempfile::tempdir().unwrap();
    let core = Arc::new(Core::new(Default::default(), Some(dir.path())).unwrap());
    core.harness()
        .mailbox
        .asks
        .teammates
        .allow_for_test("org-1", "mem-1");

    let raw = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let b64 = base64::engine::general_purpose::STANDARD.encode(&raw);
    let item_id = "0123456789abcdef0123456789abcdef".to_owned();
    let ticket = PeerTicket {
        v: 1,
        key_id: String::new(),
        org: "org-1".into(),
        member: "mem-1".into(),
        member_name: "Alice".into(),
        from: "host-1".into(),
        to: "host-2".into(),
        issued_at: 1,
        expires_at: 9_999_999_999,
        signature: String::new(),
    };
    let payload = GiveItemPayload {
        item_id: item_id.clone(),
        project_key: String::new(),
        project_name: "demo".into(),
        kind: GiveItemKind::Screenshot,
        title: "snap.png".into(),
        note: None,
        html: String::new(),
        image_b64: Some(b64.clone()),
        image_name: Some("snap.png".into()),
        chat_baton: None,
        chat_transcript_tail: None,
    };
    let ack = handle_give_item(&core, &ticket, 1, payload).await;
    assert!(matches!(ack, PeerHear::Ack { ok: true, .. }), "{ack:?}");
    let pages_dir = dir.path().join(crate::pages::FOLDER);
    let stored_html = crate::pages::read_html(&pages_dir, &item_id).unwrap();
    assert!(stored_html.contains(&format!("data:image/png;base64,{b64}")));
}

fn test_ticket() -> PeerTicket {
    PeerTicket {
        v: 1,
        key_id: String::new(),
        org: "org-1".into(),
        member: "mem-1".into(),
        member_name: "Alice".into(),
        from: "host-1".into(),
        to: "host-2".into(),
        issued_at: 1,
        expires_at: 9_999_999_999,
        signature: String::new(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn give_item_raises_immediate_ask_and_read_page_auto_settles_it() {
    let dir = tempfile::tempdir().unwrap();
    let core = Arc::new(Core::new(Default::default(), Some(dir.path())).unwrap());
    let mut policy = core.attention().policy();
    policy.quiet_hours_enabled = false;
    core.attention().set_policy(policy);
    core.harness()
        .mailbox
        .asks
        .teammates
        .allow_for_test("org-1", "mem-1");

    let item_id = "abcdef0123456789abcdef0123456789".to_owned();
    let payload = GiveItemPayload {
        item_id: item_id.clone(),
        project_key: String::new(),
        project_name: "demo".into(),
        kind: GiveItemKind::Artifact,
        title: "Auth flow audit".into(),
        note: Some("Check step 3".into()),
        html: "<html><body>hi</body></html>".into(),
        image_b64: None,
        image_name: None,
        chat_baton: None,
        chat_transcript_tail: None,
    };
    let ack = handle_give_item(&core, &test_ticket(), 1, payload).await;
    assert!(matches!(ack, PeerHear::Ack { ok: true, .. }), "{ack:?}");

    let calls = person_calls::shown(&core);
    let call = calls
        .iter()
        .find(|c| c.page.as_ref().is_some_and(|p| p.id == item_id))
        .expect("teammate share ask should be raised");
    assert_eq!(call.state, sikemux_view::calls::CallState::Open);
    assert_eq!(call.lane, sikemux_view::attention::AttentionLane::Immediate);
    assert!(call.asker.agent_id.is_empty());
    assert_eq!(call.asker.name, "Alice");
    assert_eq!(
        call.from_person.as_ref().map(|p| p.member.as_str()),
        Some("mem-1")
    );
    assert_eq!(call.from_note.as_deref(), Some("Check step 3"));
    assert_eq!(call.pick.as_deref(), Some("seen"));
    assert_eq!(
        person_calls::key_of(&core, &call.id).as_deref(),
        Some(format!("{}{item_id}", person_calls::TEAMMATE_SHARE).as_str())
    );
    assert!(core.attention().allows_push(call, 0, epoch_ms()));

    crate::server::harness::pages::read_page(
        &core,
        sikemux_calls::harness::PageParams::new(&item_id),
    )
    .await
    .unwrap();

    assert!(person_calls::open_call(&core, &call.id).is_none());
    let settled = person_calls::shown(&core)
        .into_iter()
        .find(|c| c.id == call.id)
        .expect("settled call should remain in recent history");
    assert_eq!(settled.state, sikemux_view::calls::CallState::Closed);
    assert_eq!(
        settled.outcome.as_ref().map(|o| o.result),
        Some(CallResult::Heard)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn give_item_seen_dismissal_and_undo_close_ask_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let core = Arc::new(Core::new(Default::default(), Some(dir.path())).unwrap());
    core.harness()
        .mailbox
        .asks
        .teammates
        .allow_for_test("org-1", "mem-1");

    let item_seen = "11111111111111111111111111111111".to_owned();
    let payload_seen = GiveItemPayload {
        item_id: item_seen.clone(),
        project_key: String::new(),
        project_name: "demo".into(),
        kind: GiveItemKind::Chat,
        title: "Debugging notes".into(),
        note: None,
        html: "<html><body>chat</body></html>".into(),
        image_b64: None,
        image_name: None,
        chat_baton: None,
        chat_transcript_tail: None,
    };
    let ack = handle_give_item(&core, &test_ticket(), 1, payload_seen).await;
    assert!(matches!(ack, PeerHear::Ack { ok: true, .. }), "{ack:?}");
    let call_id = person_calls::shown(&core)
        .into_iter()
        .find(|c| c.page.as_ref().is_some_and(|p| p.id == item_seen))
        .expect("share ask should be open")
        .id;

    person_calls::answer(
        &core,
        &AccessPeer::App,
        sikemux_view::calls::AnswerCallParams {
            id: call_id.clone(),
            option: Some("seen".to_owned()),
            ..Default::default()
        },
    )
    .await
    .expect("1-tap Seen should settle without error on empty agent_id");
    assert!(person_calls::open_call(&core, &call_id).is_none());

    let item_undo = "22222222222222222222222222222222".to_owned();
    let payload_undo = GiveItemPayload {
        item_id: item_undo.clone(),
        project_key: String::new(),
        project_name: "demo".into(),
        kind: GiveItemKind::Artifact,
        title: "Accidental share".into(),
        note: None,
        html: "<html><body>oops</body></html>".into(),
        image_b64: None,
        image_name: None,
        chat_baton: None,
        chat_transcript_tail: None,
    };
    let ack = handle_give_item(&core, &test_ticket(), 2, payload_undo).await;
    assert!(matches!(ack, PeerHear::Ack { ok: true, .. }), "{ack:?}");
    let undo_call_id = person_calls::shown(&core)
        .into_iter()
        .find(|c| c.page.as_ref().is_some_and(|p| p.id == item_undo))
        .expect("undo share ask should be open")
        .id;

    let cancel_ack = handle_cancel_given_item(&core, &test_ticket(), 3, item_undo.clone()).await;
    assert!(
        matches!(cancel_ack, PeerHear::Ack { ok: true, .. }),
        "{cancel_ack:?}"
    );
    assert!(person_calls::open_call(&core, &undo_call_id).is_none());
    let withdrawn = person_calls::shown(&core)
        .into_iter()
        .find(|c| c.id == undo_call_id)
        .expect("cancelled share ask should be settled");
    assert_eq!(withdrawn.state, sikemux_view::calls::CallState::Closed);
    assert_eq!(
        withdrawn.outcome.as_ref().map(|o| o.result),
        Some(CallResult::Withdrawn)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn work_request_trust_gate_triage_task_creation_and_done_ping() {
    use crate::server::board::{self, By, Changes};
    use crate::server::peer_work;
    use crate::server::workspace::{self, AddProjectParamsExt};
    use sikemux_accounts::peer::{WorkRequestMode, WorkRequestPayload, WorkRequestStatus};
    use sikemux_calls::board::CardStatus;
    use sikemux_calls::workspace::AddProjectParams;

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let proj = dir.path().join("pilot-space");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&proj).unwrap();

    let core = Arc::new(Core::new(Default::default(), Some(&data)).unwrap());
    let added = workspace::add_project(&core, AddProjectParams::at(proj.clone()))
        .await
        .unwrap();
    let folder = added.path.to_string_lossy().into_owned();

    let req_id = "33333333333333333333333333333333".to_owned();
    let payload = WorkRequestPayload {
        request_id: req_id.clone(),
        sender_host: "host-1".into(),
        project_key: String::new(),
        project_name: "Design".into(),
        title: "Polish onboarding card".into(),
        details: "Tighten spacing and add mobile preview".into(),
        from_agent: Some("@Chief".into()),
        pages: Vec::new(),
        files: vec!["onboarding.md".into()],
    };

    // First contact from an untrusted teammate must trigger handshake trust gate.
    let gated =
        peer_work::handle_work_request(&core, &test_ticket(), "host-1", 1, payload.clone()).await;
    match gated {
        PeerHear::Ack {
            ok: false,
            reason: Some(reason),
            ..
        } => assert!(is_pending_trust(&reason), "unexpected reason: {reason}"),
        other => panic!("expected pending trust refusal, got {other:?}"),
    }

    // Once trusted, WorkRequest lands in Story Deck with Research / Build / Discard choices.
    core.harness()
        .mailbox
        .asks
        .teammates
        .allow_for_test("org-1", "mem-1");
    let ack = peer_work::handle_work_request(&core, &test_ticket(), "host-1", 2, payload).await;
    assert!(matches!(ack, PeerHear::Ack { ok: true, .. }), "{ack:?}");

    let call = person_calls::shown(&core)
        .into_iter()
        .find(|c| {
            person_calls::key_of(&core, &c.id).as_deref()
                == Some(format!("{}{req_id}", person_calls::TEAMMATE_WORK_REQUEST).as_str())
        })
        .expect("work request Story Deck ask should be open");
    let option_ids: Vec<&str> = call.options.iter().map(|o| o.id.as_str()).collect();
    assert_eq!(option_ids, vec!["research", "build", "discard"]);

    // Answering Build creates a tracked board task and queues an Accepted · Build status ping.
    person_calls::answer(
        &core,
        &AccessPeer::App,
        sikemux_view::calls::AnswerCallParams {
            id: call.id.clone(),
            option: Some("build".to_owned()),
            note: Some("Starting today".to_owned()),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    let board_view = board::project_view(&core, &folder);
    assert_eq!(board_view.cards.len(), 1);
    let task_id = board_view.cards[0].id;
    assert_eq!(board_view.cards[0].title, "Polish onboarding card");
    assert!(board_view.cards[0].details.contains("Mode: Build"));

    let queued_after_accept = core
        .peer()
        .outbox
        .snapshot_for(Some("org-1"), Some("mem-1"));
    assert!(
        queued_after_accept.iter().any(|entry| matches!(
            &entry.payload,
            QueuedKind::WorkStatus { status }
                if status.request_id == req_id
                    && matches!(
                        status.status,
                        WorkRequestStatus::Accepted {
                            mode: WorkRequestMode::Build,
                            task_id: Some(tid),
                        } if tid == task_id
                    )
        )),
        "expected Accepted · Build status ping in outbox"
    );

    // Completing that tracked task triggers an automatic Done status ping back to requester.
    board::change_card(
        &core,
        &folder,
        &By::Person,
        task_id,
        Changes {
            status: Some(CardStatus::Done),
            result: Some("Shipped cleanly".into()),
            ..Changes::default()
        },
    )
    .unwrap();
    let mut queued_after_done = Vec::new();
    for _ in 0..100 {
        queued_after_done = core
            .peer()
            .outbox
            .snapshot_for(Some("org-1"), Some("mem-1"));
        if queued_after_done.iter().any(|entry| matches!(
            &entry.payload,
            QueuedKind::WorkStatus { status }
                if status.request_id == req_id
                    && matches!(status.status, WorkRequestStatus::Done { task_id: Some(tid) } if tid == task_id)
        )) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        queued_after_done.iter().any(|entry| matches!(
            &entry.payload,
            QueuedKind::WorkStatus { status }
                if status.request_id == req_id
                    && matches!(status.status, WorkRequestStatus::Done { task_id: Some(tid) } if tid == task_id)
        )),
        "expected Done status ping in outbox after task completion; got: {queued_after_done:?}"
    );

    // Discard closes with no new task and queues a Declined status ping.
    let discard_id = "44444444444444444444444444444444".to_owned();
    let discard_payload = WorkRequestPayload {
        request_id: discard_id.clone(),
        sender_host: "host-1".into(),
        project_key: String::new(),
        project_name: "Design".into(),
        title: "Out of scope idea".into(),
        details: String::new(),
        from_agent: None,
        pages: Vec::new(),
        files: Vec::new(),
    };
    let ack2 =
        peer_work::handle_work_request(&core, &test_ticket(), "host-1", 3, discard_payload).await;
    assert!(matches!(ack2, PeerHear::Ack { ok: true, .. }));
    let discard_call = person_calls::shown(&core)
        .into_iter()
        .find(|c| {
            person_calls::key_of(&core, &c.id).as_deref()
                == Some(format!("{}{discard_id}", person_calls::TEAMMATE_WORK_REQUEST).as_str())
        })
        .unwrap();
    person_calls::answer(
        &core,
        &AccessPeer::App,
        sikemux_view::calls::AnswerCallParams {
            id: discard_call.id.clone(),
            option: Some("discard".to_owned()),
            note: Some("Not this sprint".to_owned()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(board::project_view(&core, &folder).cards.len(), 1);
    let queued_after_discard = core
        .peer()
        .outbox
        .snapshot_for(Some("org-1"), Some("mem-1"));
    assert!(queued_after_discard.iter().any(|entry| matches!(
        &entry.payload,
        QueuedKind::WorkStatus { status }
            if status.request_id == discard_id && status.status == WorkRequestStatus::Declined
    )));
}

#[tokio::test(flavor = "multi_thread")]
async fn folderless_org_space_unblocks_discovery_and_org_routes_without_leaking_unshared_git_repos()
{
    use crate::accounts::protocol::{OrgShareList, ShareMember, ShareRegistry, SharedProject};
    use crate::server::workspace::{self, AddProjectParamsExt};
    use sikemux_calls::chief::OpenSpaceChiefParams;
    use sikemux_calls::workspace::{AddProjectParams, SpacesParams, UpdateProjectParams};
    use sikemux_git::remote::ProjectIdentities;
    use sikemux_view::device::{AccountInfo, AccountOrg, OrgRole};
    use sikemux_view::workspace::SpaceInfo;

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let unshared_repo = dir.path().join("local-secret-repo");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&unshared_repo).unwrap();

    let core = Arc::new(Core::new(Default::default(), Some(&data)).unwrap());
    core.account().stand_in(AccountInfo {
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
            id: "org-pilot".into(),
            name: "PilotOrg".into(),
            role: OrgRole::Admin,
            active: true,
            preview: false,
            hidden: false,
            logo: None,
        }],
    });
    workspace::set_spaces(
        &core,
        SpacesParams {
            spaces: vec![SpaceInfo {
                id: "space-org-org-pilot".into(),
                name: "PilotOrg".into(),
                icon: "building".into(),
                browser_profile: None,
                org_id: Some("org-pilot".into()),
                chief: None,
                overlap_spaces: Vec::new(),
            }],
        },
    )
    .unwrap();

    let space_home = crate::server::chief::ensure_space_home(
        &core,
        OpenSpaceChiefParams {
            space: "space-org-org-pilot".into(),
        },
    )
    .unwrap();
    let local_repo = workspace::add_project(&core, AddProjectParams::at(unshared_repo.clone()))
        .await
        .unwrap();
    workspace::update_project(
        &core,
        UpdateProjectParams::space(local_repo.id.clone(), Some("space-org-org-pilot".into())),
    )
    .unwrap();
    shares::set_identities(
        &core,
        &[(
            local_repo.path.clone(),
            Some(ProjectIdentities::Single(
                "github.com/personal/unshared".into(),
            )),
        )],
    );

    // Folderless org space resolves its active org for org AI routes; unshared git repo stays blocked (Decision #94).
    assert_eq!(
        shares::project_org(&core, Path::new(&space_home.path)).as_deref(),
        Some("org-pilot")
    );
    assert_eq!(shares::project_org(&core, &local_repo.path), None);

    // Org teammate with a registered host is discovered as Online in the folderless org space with zero shared git repo.
    peer::note_registry(
        &core,
        ShareRegistry {
            orgs: vec![OrgShareList {
                org: "org-pilot".into(),
                members: vec![
                    ShareMember {
                        id: "mem-me".into(),
                        name: "Kishore".into(),
                        image_url: None,
                        you: true,
                        online: Some(true),
                    },
                    ShareMember {
                        id: "mem-dushyant".into(),
                        name: "Dushyant".into(),
                        image_url: None,
                        you: false,
                        online: Some(true),
                    },
                ],
                shares: vec![SharedProject {
                    project: shares::org_space_key("org-pilot"),
                    member: "mem-dushyant".into(),
                    host: "host-dushyant".into(),
                }],
                mine: Vec::new(),
                allowed_repos: None,
                pending_repo_requests: None,
            }],
        },
    );
    let teammates = peer::teammates_of(&core, &space_home.path);
    assert_eq!(teammates.len(), 1);
    assert_eq!(teammates[0].person.name, "Dushyant");
    assert_eq!(teammates[0].status, TeammateStatus::Online);
}

#[test]
fn agent_peer_egress_refuses_private_taint_secrets_and_rate_bursts() {
    use crate::server::peer_work;

    let dir = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();

    // Private taint blocks outbound teammate sends.
    core.space()
        .taint()
        .mark_private("agent-tainted", "vault:personal");
    assert!(
        peer_work::check_agent_egress_and_rate_limit(&core, "agent-tainted", &["hello"]).is_err()
    );

    // Secret-like payload is refused.
    assert!(peer_work::check_agent_egress_and_rate_limit(
        &core,
        "agent-clean",
        &["sk-ant-api03-1234567890abcdef1234567890abcdef"]
    )
    .is_err());

    // Sliding-window rate limit allows up to 8 calls per agent and blocks the 9th.
    for _ in 0..8 {
        peer_work::check_agent_egress_and_rate_limit(&core, "agent-burst", &["mockup ready"])
            .expect("within per-agent limit");
    }
    assert!(
        peer_work::check_agent_egress_and_rate_limit(&core, "agent-burst", &["9th call"]).is_err()
    );
}
