use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use iroh::SecretKey;
use serde_json::{json, Value};
use sikemux_accounts::ask_inbox::{
    find_forbidden_plaintext_fields, AskInboxCloseReason, AskInboxConflictDetail,
    AskInboxConflictError, AskInboxCreateRequest, AskInboxItem, AskInboxKeySlot,
    AskInboxKeysUpsertRequest, AskInboxKeysUpsertResponse, AskInboxListResponse, AskInboxStatus,
    AskInboxTransitionRequest,
};
use sikemux_accounts::protocol::{
    Device, DeviceList, DeviceRole, ErrorCode, ErrorDetail, Platform,
};
use sikemux_process::sync::Locked;
use sikemux_remote::server::ask_inbox::{
    open_ask_body, seal_ask_answer, unwrap_dek_for_device, AskInboxAnswerPayload, AskInboxScope,
    ASK_INBOX_PAYLOAD_VERSION,
};
use sikemux_remote::server::registry::ServerEntry;
use sikemux_view::questions::QuestionChoice;
use sikemux_view::workspace::SpaceInfo;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use crate::server::parts::Parts;
use crate::server::questions::PersonAskSnapshot;
use crate::server::remote_state::RemoteParts;
use crate::server::workspace::{
    self, AddProjectParams, AddProjectParamsExt, SpacesParams, UpdateProjectParams,
};
use crate::server::{Core, ServerCore};

use super::{
    apply_remote_item, on_device_added, on_local_answered, publish_snapshot, reconcile_conflict,
    resolve_ask_target, sync_server, ReconcileOutcome,
};

#[derive(Default)]
struct MockPlaneState {
    user_id: String,
    devices: Vec<Device>,
    items: HashMap<String, AskInboxItem>,
    requests: Vec<(String, String, String)>,
}

async fn start_mock_plane(state: Arc<Mutex<MockPlaneState>>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let state = state.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(stream);
                let mut first = String::new();
                if reader.read_line(&mut first).await.unwrap_or(0) == 0 {
                    return;
                }
                let mut content_len = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                        break;
                    }
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        break;
                    }
                    if let Some((name, value)) = trimmed.split_once(':') {
                        if name.trim().eq_ignore_ascii_case("content-length") {
                            content_len = value.trim().parse().unwrap_or(0);
                        }
                    }
                }
                let mut body = vec![0u8; content_len];
                if content_len > 0 {
                    let _ = reader.read_exact(&mut body).await;
                }
                let body_str = String::from_utf8_lossy(&body).into_owned();
                let mut parts = first.split_whitespace();
                let method = parts.next().unwrap_or("").to_owned();
                let full_path = parts.next().unwrap_or("").to_owned();

                let (status, resp) = handle_plane_request(&state, &method, &full_path, &body_str);
                let status_line = match status {
                    200 => "200 OK",
                    201 => "201 Created",
                    404 => "404 Not Found",
                    409 => "409 Conflict",
                    _ => "400 Bad Request",
                };
                let http = format!(
                    "HTTP/1.1 {status_line}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    resp.len(),
                    resp
                );
                let _ = reader.into_inner().write_all(http.as_bytes()).await;
            });
        }
    });
    base
}

fn conflict_error_detail(message: &str) -> ErrorDetail {
    ErrorDetail {
        code: ErrorCode::Conflict,
        message: message.to_owned(),
        request_id: "req_test".to_owned(),
        reverify_within_minutes: None,
        org: None,
        retry_after_seconds: None,
        locked_until: None,
        lockout_reason: None,
    }
}

fn handle_plane_request(
    state: &Arc<Mutex<MockPlaneState>>,
    method: &str,
    full_path: &str,
    body: &str,
) -> (u16, String) {
    let mut s = state.locked();
    s.requests
        .push((method.to_owned(), full_path.to_owned(), body.to_owned()));
    let (path, query) = full_path.split_once('?').unwrap_or((full_path, ""));
    let query_map: HashMap<String, String> = url::form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect();
    let roles: HashMap<String, DeviceRole> =
        s.devices.iter().map(|d| (d.key.clone(), d.role)).collect();
    let now = "2026-10-10T12:00:00.000Z".to_owned();

    if method == "GET" && path == "/v1/devices" {
        return (
            200,
            serde_json::to_string(&DeviceList {
                devices: s.devices.clone(),
            })
            .unwrap(),
        );
    }
    if method == "POST" && path == "/v1/ask-inbox" {
        let req: AskInboxCreateRequest = serde_json::from_str(body).unwrap();
        if let Some(existing) = s.items.get(&req.ask_id) {
            if req.expected_version != Some(existing.version) {
                let conflict = AskInboxConflictError {
                    error: conflict_error_detail("Version conflict"),
                    conflict: AskInboxConflictDetail {
                        ask_id: existing.ask_id.clone(),
                        expected_version: req.expected_version.unwrap_or(0),
                        current_version: existing.version,
                        current_status: existing.status,
                        close_reason: existing.close_reason,
                        answered_by_device_id: existing.answered_by_device_id.clone(),
                        answered_at: existing.answered_at.clone(),
                        updated_at: existing.updated_at.clone(),
                    },
                };
                return (409, serde_json::to_string(&conflict).unwrap());
            }
        }
        let item = AskInboxItem {
            ask_id: req.ask_id.clone(),
            user_id: s.user_id.clone(),
            origin_host_id: req.origin_host_id.clone(),
            origin_agent_id: req.origin_agent_id.clone(),
            org_id: req.org_id.clone(),
            version: 1,
            status: AskInboxStatus::Open,
            close_reason: None,
            snoozed_until: None,
            expires_at: req
                .expires_at
                .unwrap_or_else(|| "2026-10-17T12:00:00.000Z".to_owned()),
            ciphertext: req.ciphertext,
            nonce: req.nonce,
            aad: req.aad,
            answer_ciphertext: None,
            answer_nonce: None,
            answer_aad: None,
            key_slots: req
                .key_slots
                .into_iter()
                .map(|slot| AskInboxKeySlot {
                    recipient_role: roles
                        .get(&slot.recipient_device_id)
                        .copied()
                        .unwrap_or(DeviceRole::Host),
                    recipient_device_id: slot.recipient_device_id,
                    envelope_version: slot.envelope_version,
                    wrapped_dek: slot.wrapped_dek,
                    created_at: now.clone(),
                    updated_at: now.clone(),
                })
                .collect(),
            answered_by_device_id: None,
            answered_at: None,
            created_at: now.clone(),
            updated_at: now,
        };
        s.items.insert(item.ask_id.clone(), item.clone());
        return (201, serde_json::to_string(&item).unwrap());
    }
    if method == "GET" && path == "/v1/ask-inbox" {
        let filter_dev = query_map.get("deviceId").cloned();
        let items = s
            .items
            .values()
            .cloned()
            .map(|mut item| {
                if let Some(ref dev) = filter_dev {
                    item.key_slots
                        .retain(|slot| &slot.recipient_device_id == dev);
                }
                item
            })
            .collect();
        return (
            200,
            serde_json::to_string(&AskInboxListResponse {
                items,
                next_cursor: None,
                server_time: "2026-10-10T12:10:00.000Z".to_owned(),
            })
            .unwrap(),
        );
    }
    if let Some(rest) = path.strip_prefix("/v1/ask-inbox/") {
        if let Some(ask_id) = rest.strip_suffix("/keys") {
            if method == "POST" {
                let req: AskInboxKeysUpsertRequest = serde_json::from_str(body).unwrap();
                let Some(item) = s.items.get_mut(ask_id) else {
                    return (
                        404,
                        json!({ "error": { "code": "not_found", "message": "not found" } })
                            .to_string(),
                    );
                };
                let mut added = Vec::new();
                for slot in req.key_slots {
                    added.push(slot.recipient_device_id.clone());
                    item.key_slots.push(AskInboxKeySlot {
                        recipient_role: DeviceRole::Client,
                        recipient_device_id: slot.recipient_device_id,
                        envelope_version: slot.envelope_version,
                        wrapped_dek: slot.wrapped_dek,
                        created_at: now.clone(),
                        updated_at: now.clone(),
                    });
                }
                return (
                    200,
                    serde_json::to_string(&AskInboxKeysUpsertResponse {
                        ask_id: item.ask_id.clone(),
                        version: item.version,
                        added_device_ids: added,
                        updated_device_ids: Vec::new(),
                        key_slots: item.key_slots.clone(),
                    })
                    .unwrap(),
                );
            }
        } else if method == "GET" {
            let filter_dev = query_map.get("deviceId").cloned();
            let Some(mut item) = s.items.get(rest).cloned() else {
                return (
                    404,
                    json!({ "error": { "code": "not_found", "message": "not found" } }).to_string(),
                );
            };
            if let Some(ref dev) = filter_dev {
                item.key_slots
                    .retain(|slot| &slot.recipient_device_id == dev);
            }
            return (200, serde_json::to_string(&item).unwrap());
        } else if method == "PATCH" {
            let req: AskInboxTransitionRequest = serde_json::from_str(body).unwrap();
            let Some(item) = s.items.get_mut(rest) else {
                return (
                    404,
                    json!({ "error": { "code": "not_found", "message": "not found" } }).to_string(),
                );
            };
            if item.version != req.expected_version || item.status.is_terminal() {
                let conflict = AskInboxConflictError {
                    error: conflict_error_detail("CAS mismatch"),
                    conflict: AskInboxConflictDetail {
                        ask_id: item.ask_id.clone(),
                        expected_version: req.expected_version,
                        current_version: item.version,
                        current_status: item.status,
                        close_reason: item.close_reason,
                        answered_by_device_id: item.answered_by_device_id.clone(),
                        answered_at: item.answered_at.clone(),
                        updated_at: item.updated_at.clone(),
                    },
                };
                return (409, serde_json::to_string(&conflict).unwrap());
            }
            item.version += 1;
            if let Some(status) = req.status {
                item.status = status;
            }
            if let Some(reason) = req.close_reason {
                item.close_reason = Some(reason);
            }
            if let Some(ct) = req.answer_ciphertext {
                item.answer_ciphertext = Some(ct);
                item.answer_nonce = req.answer_nonce;
                item.answer_aad = req.answer_aad;
                item.answered_by_device_id = req.answered_by_device_id;
                item.answered_at = Some(now);
            }
            return (200, serde_json::to_string(item).unwrap());
        }
    }
    (
        404,
        json!({ "error": { "code": "not_found", "message": "unhandled" } }).to_string(),
    )
}

fn host_device(key: &str, name: &str) -> Device {
    Device {
        key: key.to_owned(),
        role: DeviceRole::Host,
        name: name.to_owned(),
        platform: Platform::Macos,
        channel: None,
        created_at: "2026-10-01T00:00:00Z".to_owned(),
        last_seen_at: Some("2099-01-01T00:00:00Z".to_owned()),
    }
}

fn client_device(key: &str, name: &str) -> Device {
    Device {
        key: key.to_owned(),
        role: DeviceRole::Client,
        name: name.to_owned(),
        platform: Platform::Ios,
        channel: None,
        created_at: "2026-10-01T00:00:00Z".to_owned(),
        last_seen_at: Some("2099-01-01T00:00:00Z".to_owned()),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn ee_org_ask_routes_strictly_to_ee_server_and_never_hits_cloud() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let ee_proj = tmp.path().join("ee-proj");
    let personal_proj = tmp.path().join("personal-proj");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&ee_proj).unwrap();
    std::fs::create_dir_all(&personal_proj).unwrap();

    let cloud_host = SecretKey::generate();
    let ee_host = SecretKey::generate();
    let phone = SecretKey::generate();

    let cloud_state = Arc::new(Mutex::new(MockPlaneState {
        user_id: "usr_cloud".to_owned(),
        devices: vec![
            host_device(&cloud_host.public().to_string(), "Cloud Mac"),
            client_device(&phone.public().to_string(), "Personal Phone"),
        ],
        ..Default::default()
    }));
    let cloud_api = start_mock_plane(cloud_state.clone()).await;

    let ee_state = Arc::new(Mutex::new(MockPlaneState {
        user_id: "usr_ee".to_owned(),
        devices: vec![
            host_device(&ee_host.public().to_string(), "EE Mac"),
            client_device(&phone.public().to_string(), "Work Phone"),
        ],
        ..Default::default()
    }));
    let ee_api = start_mock_plane(ee_state.clone()).await;

    let core = Core::new(Default::default(), Some(&data)).unwrap();
    let cloud_server = core.servers().personal_default();
    cloud_server.remote.set_accounts_api(&cloud_api);
    cloud_server
        .remote
        .stand_in(cloud_host, Some("usr_cloud"), Vec::new());

    let ee_entry = ServerEntry::from_origin(&ee_api, None, None, false).unwrap();
    let ee_server = core.servers().add_or_update(ee_entry, false).unwrap();
    ee_server
        .remote
        .stand_in(ee_host, Some("usr_ee"), Vec::new());
    let ee_org = ee_server.canonical_org_id("org_swishx");

    workspace::set_spaces(
        &core,
        SpacesParams {
            spaces: vec![SpaceInfo {
                id: "sp-swishx".into(),
                name: "SwishX".into(),
                icon: "building".into(),
                browser_profile: None,
                org_id: Some(ee_org),
                chief: None,
                overlap_spaces: Vec::new(),
            }],
        },
    )
    .unwrap();

    let ee_info = workspace::add_project(&core, AddProjectParams::at(ee_proj.clone()))
        .await
        .unwrap();
    workspace::update_project(
        &core,
        UpdateProjectParams::space(ee_info.id, Some("sp-swishx".into())),
    )
    .unwrap();
    let _personal_info = workspace::add_project(&core, AddProjectParams::at(personal_proj.clone()))
        .await
        .unwrap();

    let ee_proj_str = ee_proj.to_string_lossy().into_owned();
    let personal_proj_str = personal_proj.to_string_lossy().into_owned();

    // 1. EE org ask MUST target EE ServerContext and NEVER touch Cloud.
    let ee_target = resolve_ask_target(&core, "agent-ee", &ee_proj_str)
        .expect("EE org ask must resolve to EE server");
    assert_eq!(ee_target.server.server_id, ee_server.server_id);
    assert_eq!(ee_target.raw_org_id.as_deref(), Some("org_swishx"));

    let ee_snap = PersonAskSnapshot {
        id: "ask-ee-secret-1".to_owned(),
        agent_id: "agent-ee".to_owned(),
        name: "SwishX Chief".to_owned(),
        project: ee_proj_str.clone(),
        work_id: Some("#101".to_owned()),
        header: Some("Confidential EE deployment".to_owned()),
        text: "Deploy proprietary SwishX ledger migration?".to_owned(),
        choices: vec![QuestionChoice {
            label: "Deploy".to_owned(),
            detail: None,
            picture: None,
            recommended: true,
        }],
        pages: Vec::new(),
        link: None,
        at: 1_760_000_000_000,
    };
    let ee_published = publish_snapshot(&core, &ee_target, &ee_snap)
        .await
        .unwrap()
        .expect("EE ask should publish");
    assert_eq!(ee_published.org_id.as_deref(), Some("org_swishx"));
    assert!(
        cloud_state.locked().requests.is_empty(),
        "EE org ask MUST NEVER hit Cloud!"
    );
    {
        let ee_s = ee_state.locked();
        let (_, _, raw_body) = ee_s
            .requests
            .iter()
            .find(|(m, p, _)| m == "POST" && p == "/v1/ask-inbox")
            .unwrap();
        let parsed: Value = serde_json::from_str(raw_body).unwrap();
        assert!(find_forbidden_plaintext_fields(&parsed).is_empty());
        assert!(!raw_body.contains("proprietary SwishX ledger"));
    }

    // 2. Personal ask routes to Cloud with org_id == None.
    let personal_target = resolve_ask_target(&core, "agent-personal", &personal_proj_str)
        .expect("personal ask must resolve to Cloud");
    assert_eq!(personal_target.server.server_id, cloud_server.server_id);
    assert_eq!(personal_target.raw_org_id, None);

    let personal_snap = PersonAskSnapshot {
        id: "ask-personal-1".to_owned(),
        agent_id: "agent-personal".to_owned(),
        name: "Personal Chief".to_owned(),
        project: personal_proj_str,
        work_id: None,
        header: Some("Weekend trip".to_owned()),
        text: "Book Saturday flight?".to_owned(),
        choices: Vec::new(),
        pages: Vec::new(),
        link: None,
        at: 1_760_000_001_000,
    };
    let personal_published = publish_snapshot(&core, &personal_target, &personal_snap)
        .await
        .unwrap()
        .expect("personal ask should publish");
    assert_eq!(personal_published.org_id, None);

    // 3. When EE server is signed out, EE org ask MUST fail closed (None), never fall back to Cloud!
    ee_server
        .remote
        .stand_in(SecretKey::generate(), None, Vec::new());
    assert!(
        resolve_ask_target(&core, "agent-ee", &ee_proj_str).is_none(),
        "signed-out EE org ask must fail closed and never fall back to Cloud"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn atomic_cas_409_simultaneous_answer_converges_without_duplicate_or_ghost_reopen() {
    let host_key = SecretKey::generate();
    let phone_key = SecretKey::generate();
    let host_id = host_key.public().to_string();
    let phone_id = phone_key.public().to_string();

    let plane_state = Arc::new(Mutex::new(MockPlaneState {
        user_id: "usr_cas".to_owned(),
        devices: vec![
            host_device(&host_id, "Host Mac"),
            client_device(&phone_id, "iPhone"),
        ],
        ..Default::default()
    }));
    let api = start_mock_plane(plane_state.clone()).await;

    let core = Core::new(Default::default(), None).unwrap();
    let server = core.servers().personal_default();
    server.remote.set_accounts_api(&api);
    server
        .remote
        .stand_in(host_key.clone(), Some("usr_cas"), Vec::new());

    // Register a real local open question (dialog-backed so answer delivery works without a live CLI process).
    let choices = vec![
        QuestionChoice {
            label: "Ship it".to_owned(),
            detail: None,
            picture: None,
            recommended: true,
        },
        QuestionChoice {
            label: "Wait".to_owned(),
            detail: None,
            picture: None,
            recommended: false,
        },
    ];
    core.harness().questions.push_test_person_dialog(
        "ask-cas-1",
        "agent-cas",
        "/tmp/cas-proj",
        "Ship release 2.1?",
        choices,
    );
    assert_eq!(core.harness().questions.for_person().len(), 1);
    let snap = core
        .harness()
        .questions
        .open_person_snapshots()
        .into_iter()
        .find(|s| s.id == "ask-cas-1")
        .unwrap();

    // Publish ask v1 to server.
    let target = resolve_ask_target(&core, "agent-cas", "/tmp/cas-proj").unwrap();
    let published = publish_snapshot(&core, &target, &snap)
        .await
        .unwrap()
        .expect("ask should publish");
    assert_eq!(published.version, 1);
    assert_eq!(
        core.harness().ask_inbox.tracked_version("ask-cas-1"),
        Some(1)
    );

    // Phone unwraps DEK from its slot and answers on server first (v1 -> v2).
    let phone_dek = unwrap_dek_for_device(
        &phone_key,
        None,
        server.server_id.as_str(),
        &published,
        [host_id.as_str()],
    )
    .unwrap();
    let opened_body = open_ask_body(&phone_dek, server.server_id.as_str(), &published).unwrap();
    assert_eq!(opened_body.question, "Ship release 2.1?");

    let scope = AskInboxScope {
        server_id: server.server_id.as_str().to_owned(),
        user_id: "usr_cas".to_owned(),
        org_id: None,
        ask_id: "ask-cas-1".to_owned(),
        origin_host_id: host_id.clone(),
    };
    let phone_answer = AskInboxAnswerPayload {
        v: ASK_INBOX_PAYLOAD_VERSION,
        ask_id: "ask-cas-1".to_owned(),
        server_id: server.server_id.as_str().to_owned(),
        org_id: None,
        choice: Some("Ship it".to_owned()),
        answer: Some("Approved from iPhone".to_owned()),
        answered_by_device_id: Some(phone_id.clone()),
        answered_at_ms: 1_760_000_020_000,
    };
    let sealed_phone_answer =
        seal_ask_answer(&phone_dek, &scope, 2, Some(&phone_id), &phone_answer).unwrap();

    // Update mock server state to simulate phone winning the v1 -> v2 CAS transition.
    {
        let mut s = plane_state.locked();
        let item = s.items.get_mut("ask-cas-1").unwrap();
        item.version = 2;
        item.status = AskInboxStatus::Answered;
        item.close_reason = Some(AskInboxCloseReason::UserAnswered);
        item.answer_ciphertext = Some(sealed_phone_answer.ciphertext);
        item.answer_nonce = Some(sealed_phone_answer.nonce);
        item.answer_aad = Some(sealed_phone_answer.aad);
        item.answered_by_device_id = Some(phone_id.clone());
        item.answered_at = Some("2026-10-10T12:01:00.000Z".to_owned());
    }

    // Host reconciles the 409 conflict: converges cleanly, settles ask, never duplicates or re-opens.
    let conflict = AskInboxConflictError {
        error: conflict_error_detail("CAS mismatch"),
        conflict: AskInboxConflictDetail {
            ask_id: "ask-cas-1".to_owned(),
            expected_version: 1,
            current_version: 2,
            current_status: AskInboxStatus::Answered,
            close_reason: Some(AskInboxCloseReason::UserAnswered),
            answered_by_device_id: Some(phone_id),
            answered_at: Some("2026-10-10T12:01:00.000Z".to_owned()),
            updated_at: "2026-10-10T12:01:00.000Z".to_owned(),
        },
    };
    let first_reconcile = reconcile_conflict(&core, &server, "ask-cas-1", &conflict)
        .await
        .unwrap();
    assert_eq!(first_reconcile, ReconcileOutcome::DeliveredAnswer);
    assert!(core.harness().ask_inbox.is_settled("ask-cas-1"));
    assert_eq!(core.harness().ask_inbox.tracked_version("ask-cas-1"), None);
    assert!(
        core.harness().questions.for_person().is_empty(),
        "winning remote answer must close the local open question"
    );

    // Duplicate delivery / reconnect catch-up MUST be a no-op (AlreadySettled).
    let second_reconcile = reconcile_conflict(&core, &server, "ask-cas-1", &conflict)
        .await
        .unwrap();
    assert_eq!(second_reconcile, ReconcileOutcome::AlreadySettled);

    // Attempting to re-publish the settled ask MUST NOT ghost-reopen it.
    let posts_before = plane_state
        .locked()
        .requests
        .iter()
        .filter(|(m, p, _)| m == "POST" && p == "/v1/ask-inbox")
        .count();
    assert!(publish_snapshot(&core, &target, &snap)
        .await
        .unwrap()
        .is_none());
    let posts_after = plane_state
        .locked()
        .requests
        .iter()
        .filter(|(m, p, _)| m == "POST" && p == "/v1/ask-inbox")
        .count();
    assert_eq!(
        posts_before, posts_after,
        "settled ask must never be re-published"
    );

    // Reverse race: local host answers first, then server reports simultaneous phone win via 409.
    let snap2 = PersonAskSnapshot {
        id: "ask-cas-2".to_owned(),
        ..snap.clone()
    };
    publish_snapshot(&core, &target, &snap2).await.unwrap();
    on_local_answered(
        &core,
        "ask-cas-2".to_owned(),
        Some("Wait".to_owned()),
        Some("Hold locally".to_owned()),
    );
    assert!(core.harness().ask_inbox.is_settled("ask-cas-2"));
    let server_item2 = plane_state.locked().items.get("ask-cas-2").unwrap().clone();
    assert_eq!(
        apply_remote_item(&core, &server, &server_item2).await,
        ReconcileOutcome::AlreadySettled
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn reconnect_sync_and_device_added_key_topup_end_to_end() {
    let host_key = SecretKey::generate();
    let phone_a = SecretKey::generate();
    let phone_b = SecretKey::generate();
    let host_id = host_key.public().to_string();
    let phone_a_id = phone_a.public().to_string();
    let phone_b_id = phone_b.public().to_string();

    let plane_state = Arc::new(Mutex::new(MockPlaneState {
        user_id: "usr_sync".to_owned(),
        devices: vec![
            host_device(&host_id, "Host Mac"),
            client_device(&phone_a_id, "Phone A"),
        ],
        ..Default::default()
    }));
    let api = start_mock_plane(plane_state.clone()).await;

    let core = Core::new(Default::default(), None).unwrap();
    let server = core.servers().personal_default();
    server.remote.set_accounts_api(&api);
    server
        .remote
        .stand_in(host_key, Some("usr_sync"), Vec::new());

    core.harness().questions.push_test_person_dialog(
        "ask-sync-1",
        "agent-sync",
        "/tmp/sync-proj",
        "Approve $500 cloud spend?",
        Vec::new(),
    );
    let snap = core
        .harness()
        .questions
        .open_person_snapshots()
        .into_iter()
        .find(|s| s.id == "ask-sync-1")
        .unwrap();
    let target = resolve_ask_target(&core, "agent-sync", "/tmp/sync-proj").unwrap();
    publish_snapshot(&core, &target, &snap).await.unwrap();

    // Newly joined Phone B gets a wrapped DEK slot via `on_device_added`.
    on_device_added(&core, server.server_id.clone(), phone_b_id.clone());
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let has_slot = plane_state
                .locked()
                .items
                .get("ask-sync-1")
                .is_some_and(|item| {
                    item.key_slots
                        .iter()
                        .any(|slot| slot.recipient_device_id == phone_b_id)
                });
            if has_slot {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Phone B should receive a topped-up DEK slot");

    let item = plane_state
        .locked()
        .items
        .get("ask-sync-1")
        .unwrap()
        .clone();
    let phone_b_dek = unwrap_dek_for_device(
        &phone_b,
        None,
        server.server_id.as_str(),
        &item,
        [host_id.as_str()],
    )
    .unwrap();
    let decrypted = open_ask_body(&phone_b_dek, server.server_id.as_str(), &item).unwrap();
    assert_eq!(decrypted.question, "Approve $500 cloud spend?");

    // Server marks ask expired (e.g. TTL expired while host slept) -> reconnect sync_server settles it.
    {
        let mut s = plane_state.locked();
        let item = s.items.get_mut("ask-sync-1").unwrap();
        item.version = 2;
        item.status = AskInboxStatus::Expired;
        item.close_reason = Some(AskInboxCloseReason::TtlExpired);
    }
    let outcomes = sync_server(&core, &server).await.unwrap();
    assert_eq!(
        outcomes,
        vec![("ask-sync-1".to_owned(), ReconcileOutcome::ClosedLocal)]
    );
    assert!(core.harness().ask_inbox.is_settled("ask-sync-1"));
    assert!(core.harness().questions.for_person().is_empty());
}
