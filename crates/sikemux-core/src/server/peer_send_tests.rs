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
