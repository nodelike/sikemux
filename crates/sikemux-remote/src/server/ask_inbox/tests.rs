use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use iroh::SecretKey;
use serde_json::{json, Value};
use sikemux_accounts::ask_inbox::{
    find_forbidden_plaintext_fields, AskInboxCloseReason, AskInboxConflictDetail,
    AskInboxConflictError, AskInboxCreateRequest, AskInboxItem, AskInboxKeySlot,
    AskInboxKeysUpsertRequest, AskInboxKeysUpsertResponse, AskInboxListQuery, AskInboxListResponse,
    AskInboxStatus, AskInboxTransitionRequest, ASK_INBOX_MAX_SLOTS_PER_REQUEST,
};
use sikemux_accounts::protocol::{
    Channel, Device, DeviceList, DeviceRole, ErrorCode, ErrorDetail, Platform,
};
use sikemux_crypto::pq::PqKeyPair;
use sikemux_crypto::random_key;
use sikemux_crypto::wrap::{wrap as wrap_v1_unauthenticated, x25519_public};
use sikemux_process::sync::Locked;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use crate::server::registry::{ServerContext, ServerEntry};

use super::client::{
    answer_cas, create_or_upsert, get, list, upsert_keys, AskInboxClientError,
    AskInboxCreateOutcome,
};
use super::crypto::{
    ask_dek_wrap_context, open_ask_answer, open_ask_body, seal_ask_answer, seal_create_request,
    unwrap_dek_for_device, wrap_dek_for_recipients, AskInboxAnswerPayload, AskInboxBodyPayload,
    AskInboxChoice, AskInboxRecipient, AskInboxScope, ASK_INBOX_PAYLOAD_VERSION,
};
use super::sweeper::{
    evaluate_ghost_hosts, resolve_sweeper_now_ms, sweep_ghost_hosts_on, GhostHostClockSource,
    GhostHostSweepPolicy, GhostHostTier, DEFAULT_MAX_CLOCK_DRIFT_MS,
};

fn sample_body(scope: &AskInboxScope) -> AskInboxBodyPayload {
    AskInboxBodyPayload {
        v: ASK_INBOX_PAYLOAD_VERSION,
        ask_id: scope.ask_id.clone(),
        server_id: scope.server_id.clone(),
        org_id: scope.org_id.clone(),
        origin_host_id: scope.origin_host_id.clone(),
        origin_agent_id: "agent-chief".to_owned(),
        agent_name: Some("Chief".to_owned()),
        project: Some("/workspace/billing".to_owned()),
        work_id: Some("#42".to_owned()),
        title: Some("Approve prod key rotation".to_owned()),
        question: "Rotate the production billing signing key now?".to_owned(),
        choices: vec![
            AskInboxChoice {
                label: "Approve rotation".to_owned(),
                detail: Some("Rotates immediately with dual-key grace".to_owned()),
            },
            AskInboxChoice {
                label: "Hold".to_owned(),
                detail: None,
            },
        ],
        pick: Some("Approve rotation".to_owned()),
        pages: vec!["page-plan-1".to_owned()],
        link: None,
        created_at_ms: 1_760_000_000_000,
        updated_at_ms: 1_760_000_000_000,
    }
}

fn item_from_create(
    user_id: &str,
    req: &AskInboxCreateRequest,
    version: i64,
    roles: &HashMap<String, DeviceRole>,
) -> AskInboxItem {
    let now = "2026-10-10T12:00:00.000Z".to_owned();
    AskInboxItem {
        ask_id: req.ask_id.clone(),
        user_id: user_id.to_owned(),
        origin_host_id: req.origin_host_id.clone(),
        origin_agent_id: req.origin_agent_id.clone(),
        org_id: req.org_id.clone(),
        version,
        status: req.status.unwrap_or(AskInboxStatus::Open),
        close_reason: None,
        snoozed_until: req.snoozed_until.clone(),
        expires_at: req
            .expires_at
            .clone()
            .unwrap_or_else(|| "2026-10-17T12:00:00.000Z".to_owned()),
        ciphertext: req.ciphertext.clone(),
        nonce: req.nonce.clone(),
        aad: req.aad.clone(),
        answer_ciphertext: None,
        answer_nonce: None,
        answer_aad: None,
        key_slots: req
            .key_slots
            .iter()
            .map(|slot| AskInboxKeySlot {
                recipient_device_id: slot.recipient_device_id.clone(),
                recipient_role: roles
                    .get(&slot.recipient_device_id)
                    .copied()
                    .unwrap_or(DeviceRole::Host),
                envelope_version: slot.envelope_version,
                wrapped_dek: slot.wrapped_dek.clone(),
                created_at: now.clone(),
                updated_at: now.clone(),
            })
            .collect(),
        answered_by_device_id: None,
        answered_at: None,
        created_at: now.clone(),
        updated_at: now,
    }
}

#[test]
fn e2ee_ask_body_and_answer_roundtrip_and_aad_tamper_rejection() {
    let origin = SecretKey::generate();
    let phone = SecretKey::generate();
    let origin_key = origin.public().to_string();
    let phone_key = phone.public().to_string();

    let scope = AskInboxScope {
        server_id: "cloud".to_owned(),
        user_id: "user_alice".to_owned(),
        org_id: Some("org_acme".to_owned()),
        ask_id: "ask-rot-01".to_owned(),
        origin_host_id: origin_key.clone(),
    };
    let body = sample_body(&scope);
    let recipients = vec![
        AskInboxRecipient::ed25519(origin_key.clone()),
        AskInboxRecipient::ed25519(phone_key.clone()),
    ];

    let (dek, create_req) =
        seal_create_request(&origin, &scope, &body, &recipients, None, None).unwrap();

    // Verify serialized wire JSON has zero forbidden fields and zero plaintext leakage.
    let wire_json = serde_json::to_value(&create_req).unwrap();
    assert!(find_forbidden_plaintext_fields(&wire_json).is_empty());
    let wire_text = serde_json::to_string(&wire_json).unwrap();
    for secret in [
        "Approve prod key rotation",
        "Rotate the production billing signing key now?",
        "Approve rotation",
        "dual-key grace",
    ] {
        assert!(
            !wire_text.contains(secret),
            "wire body must not leak plaintext substring `{secret}`"
        );
    }

    let roles = HashMap::from([
        (origin_key.clone(), DeviceRole::Host),
        (phone_key.clone(), DeviceRole::Client),
    ]);
    let item = item_from_create("user_alice", &create_req, 1, &roles);
    let opened = open_ask_body(&dek, "cloud", &item).expect("valid body must decrypt");
    assert_eq!(opened, body);

    // Tampered ciphertext must fail.
    let mut bad_ct = item.clone();
    bad_ct.ciphertext.replace_range(0..4, "AAAA");
    assert!(open_ask_body(&dek, "cloud", &bad_ct).is_err());

    // Tampered AAD or cross-account / cross-org / cross-ask substitution must fail closed.
    let mut wrong_user = item.clone();
    wrong_user.user_id = "user_mallory".to_owned();
    assert!(open_ask_body(&dek, "cloud", &wrong_user).is_err());

    let mut wrong_org = item.clone();
    wrong_org.org_id = Some("org_other".to_owned());
    assert!(open_ask_body(&dek, "cloud", &wrong_org).is_err());

    let mut wrong_ask = item.clone();
    wrong_ask.ask_id = "ask-other-99".to_owned();
    assert!(open_ask_body(&dek, "cloud", &wrong_ask).is_err());

    // Cross-server replay must fail closed.
    assert!(open_ask_body(&dek, "ee.other.example", &item).is_err());

    // Answer sealing + verification + tamper rejection.
    let answer_payload = AskInboxAnswerPayload {
        v: ASK_INBOX_PAYLOAD_VERSION,
        ask_id: scope.ask_id.clone(),
        server_id: scope.server_id.clone(),
        org_id: scope.org_id.clone(),
        choice: Some("Approve rotation".to_owned()),
        answer: Some("Go ahead during the maintenance window.".to_owned()),
        answered_by_device_id: Some(phone_key.clone()),
        answered_at_ms: 1_760_000_010_000,
    };
    let sealed_answer =
        seal_ask_answer(&dek, &scope, 2, Some(&phone_key), &answer_payload).unwrap();
    assert!(!sealed_answer.ciphertext.contains("maintenance window"));

    let mut answered_item = item.clone();
    answered_item.version = 2;
    answered_item.status = AskInboxStatus::Answered;
    answered_item.answered_by_device_id = Some(phone_key.clone());
    answered_item.answer_ciphertext = Some(sealed_answer.ciphertext);
    answered_item.answer_nonce = Some(sealed_answer.nonce);
    answered_item.answer_aad = Some(sealed_answer.aad);

    let opened_answer = open_ask_answer(&dek, "cloud", &answered_item).unwrap();
    assert_eq!(opened_answer, answer_payload);

    // Substituting answered_by_device_id breaks canonical answer AAD.
    let mut wrong_actor = answered_item.clone();
    wrong_actor.answered_by_device_id = Some(origin_key);
    assert!(open_ask_answer(&dek, "cloud", &wrong_actor).is_err());

    // Cross-server answer replay fails closed.
    assert!(open_ask_answer(&dek, "ee.other.example", &answered_item).is_err());

    // P2-5: inner payload answered_by_device_id mismatch against outer item metadata fails closed.
    let mismatched_payload = AskInboxAnswerPayload {
        answered_by_device_id: Some(SecretKey::generate().public().to_string()),
        ..answer_payload
    };
    let sealed_mismatched =
        seal_ask_answer(&dek, &scope, 2, Some(&phone_key), &mismatched_payload).unwrap();
    let mut mismatched_item = answered_item;
    mismatched_item.answer_ciphertext = Some(sealed_mismatched.ciphertext);
    mismatched_item.answer_nonce = Some(sealed_mismatched.nonce);
    mismatched_item.answer_aad = Some(sealed_mismatched.aad);
    assert!(open_ask_answer(&dek, "cloud", &mismatched_item).is_err());
}

#[test]
fn rejects_unauthenticated_v1_dek_downgrade_slot() {
    let origin = SecretKey::generate();
    let phone = SecretKey::generate();
    let origin_key = origin.public().to_string();
    let phone_key = phone.public().to_string();

    let scope = AskInboxScope {
        server_id: "ee.acme.example".to_owned(),
        user_id: "usr_downgrade".to_owned(),
        org_id: Some("org_acme".to_owned()),
        ask_id: "ask-v1-reject".to_owned(),
        origin_host_id: origin_key.clone(),
    };
    let body = sample_body(&scope);
    let (_, create_req) = seal_create_request(
        &origin,
        &scope,
        &body,
        &[AskInboxRecipient::ed25519(origin_key.clone())],
        None,
        None,
    )
    .unwrap();

    // Attacker / compromised server crafts an unauthenticated v1 slot for `phone`.
    let forged_dek = random_key().unwrap();
    let ctx_v1 = ask_dek_wrap_context(1, &scope, &phone_key).unwrap();
    let phone_x25519 = x25519_public(&phone_key).unwrap();
    let forged_v1 = wrap_v1_unauthenticated(&forged_dek, &phone_x25519, &ctx_v1).unwrap();

    let mut downgraded_item = item_from_create("usr_downgrade", &create_req, 1, &HashMap::new());
    downgraded_item.key_slots = vec![AskInboxKeySlot {
        recipient_device_id: phone_key,
        recipient_role: DeviceRole::Client,
        envelope_version: 1,
        wrapped_dek: forged_v1,
        created_at: downgraded_item.created_at.clone(),
        updated_at: downgraded_item.updated_at.clone(),
    }];

    // P0-1: unauthenticated v1 envelopes MUST fail closed.
    let err = unwrap_dek_for_device(
        &phone,
        None,
        "ee.acme.example",
        &downgraded_item,
        [origin_key.as_str()],
    )
    .unwrap_err();
    assert!(
        err.contains("v1"),
        "expected explicit v1 rejection error, got: {err}"
    );
}

#[test]
fn multi_device_slot_wrapping_v2_and_v3_authorized_vs_unauthorized() {
    let origin = SecretKey::generate();
    let phone = SecretKey::generate();
    let hybrid_host = SecretKey::generate();
    let hybrid_pq = PqKeyPair::generate().unwrap();
    let bystander = SecretKey::generate();
    let rogue_sender = SecretKey::generate();

    let origin_key = origin.public().to_string();
    let phone_key = phone.public().to_string();
    let hybrid_key = hybrid_host.public().to_string();

    let scope = AskInboxScope {
        server_id: "ee.acme.example".to_owned(),
        user_id: "usr_bob".to_owned(),
        org_id: Some("org_acme".to_owned()),
        ask_id: "ask-multi-02".to_owned(),
        origin_host_id: origin_key.clone(),
    };
    let body = sample_body(&scope);
    let recipients = vec![
        AskInboxRecipient::ed25519(origin_key.clone()),
        AskInboxRecipient::ed25519(phone_key.clone()),
        AskInboxRecipient::hybrid(hybrid_key.clone(), hybrid_pq.public().clone()),
        // Duplicate recipient should be deduplicated.
        AskInboxRecipient::ed25519(phone_key.clone()),
    ];

    let (dek, create_req) =
        seal_create_request(&origin, &scope, &body, &recipients, None, None).unwrap();
    assert_eq!(create_req.key_slots.len(), 3);
    assert_eq!(
        create_req
            .key_slots
            .iter()
            .map(|s| s.envelope_version)
            .collect::<Vec<_>>(),
        vec![2, 2, 3]
    );

    let item = item_from_create("usr_bob", &create_req, 1, &HashMap::new());
    let allowed = [origin_key.as_str()];

    // Every authorized recipient unwraps the exact same DEK and decrypts the ask body.
    let phone_dek = unwrap_dek_for_device(&phone, None, "ee.acme.example", &item, allowed).unwrap();
    assert_eq!(phone_dek, dek);
    assert_eq!(
        open_ask_body(&phone_dek, "ee.acme.example", &item).unwrap(),
        body
    );

    let hybrid_dek = unwrap_dek_for_device(
        &hybrid_host,
        Some(&hybrid_pq),
        "ee.acme.example",
        &item,
        allowed,
    )
    .unwrap();
    assert_eq!(hybrid_dek, dek);

    // Unauthorized/revoked bystander has no slot and cannot unwrap.
    assert!(unwrap_dek_for_device(&bystander, None, "ee.acme.example", &item, allowed).is_err());

    // Transplanting a slot onto a different server_id fails closed.
    assert!(unwrap_dek_for_device(&phone, None, "cloud", &item, allowed).is_err());

    // Rogue sender forging a v2 slot for `phone` fails sender authentication against `allowed`.
    let rogue_dek = random_key().unwrap();
    let rogue_slots = wrap_dek_for_recipients(
        &rogue_dek,
        &rogue_sender,
        &scope,
        &[AskInboxRecipient::ed25519(phone_key.clone())],
    )
    .unwrap();
    let mut forged_item = item.clone();
    forged_item.key_slots = vec![AskInboxKeySlot {
        recipient_device_id: phone_key,
        recipient_role: DeviceRole::Client,
        envelope_version: 2,
        wrapped_dek: rogue_slots.first().unwrap().wrapped_dek.clone(),
        created_at: item.created_at.clone(),
        updated_at: item.updated_at.clone(),
    }];
    assert!(unwrap_dek_for_device(&phone, None, "ee.acme.example", &forged_item, allowed).is_err());

    // Slot wrapping strictly caps at ASK_INBOX_MAX_SLOTS_PER_REQUEST (64).
    let many: Vec<AskInboxRecipient> = (0..80)
        .map(|_| AskInboxRecipient::ed25519(SecretKey::generate().public().to_string()))
        .collect();
    let capped = wrap_dek_for_recipients(&dek, &origin, &scope, &many).unwrap();
    assert_eq!(capped.len(), ASK_INBOX_MAX_SLOTS_PER_REQUEST);
}

#[derive(Default)]
struct MockAskInboxState {
    user_id: String,
    devices: Vec<Device>,
    deleted_devices: Vec<String>,
    items: HashMap<String, AskInboxItem>,
    raw_requests: Vec<(String, String, String)>,
}

async fn start_mock_ask_server(state: Arc<Mutex<MockAskInboxState>>) -> String {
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
                let path = parts.next().unwrap_or("").to_owned();

                let (status, resp_body) = handle_mock_request(&state, &method, &path, &body_str);
                let status_line = match status {
                    200 => "200 OK",
                    201 => "201 Created",
                    204 => "204 No Content",
                    404 => "404 Not Found",
                    409 => "409 Conflict",
                    _ => "400 Bad Request",
                };
                let http = format!(
                    "HTTP/1.1 {status_line}\r\ndate: Sat, 10 Oct 2026 12:00:00 GMT\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    resp_body.len(),
                    resp_body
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

fn handle_mock_request(
    state: &Arc<Mutex<MockAskInboxState>>,
    method: &str,
    full_path: &str,
    body: &str,
) -> (u16, String) {
    let mut s = state.locked();
    s.raw_requests
        .push((method.to_owned(), full_path.to_owned(), body.to_owned()));

    let (path, query) = full_path.split_once('?').unwrap_or((full_path, ""));
    let query_map: HashMap<String, String> = url::form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect();
    let roles: HashMap<String, DeviceRole> =
        s.devices.iter().map(|d| (d.key.clone(), d.role)).collect();

    if method == "GET" && path == "/v1/devices" {
        let list = DeviceList {
            devices: s.devices.clone(),
        };
        return (200, serde_json::to_string(&list).unwrap());
    }
    if method == "DELETE" && path.starts_with("/v1/devices/") {
        let key = path.trim_start_matches("/v1/devices/").to_owned();
        s.devices.retain(|d| d.key != key);
        s.deleted_devices.push(key);
        return (200, json!({ "removed": true }).to_string());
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
            let updated = item_from_create(&s.user_id, &req, existing.version + 1, &roles);
            s.items.insert(updated.ask_id.clone(), updated.clone());
            return (200, serde_json::to_string(&updated).unwrap());
        }
        let created = item_from_create(&s.user_id, &req, 1, &roles);
        s.items.insert(created.ask_id.clone(), created.clone());
        return (201, serde_json::to_string(&created).unwrap());
    }
    if method == "GET" && path == "/v1/ask-inbox" {
        let filter_device = query_map.get("deviceId").cloned();
        let items: Vec<AskInboxItem> = s
            .items
            .values()
            .cloned()
            .map(|mut item| {
                if let Some(ref dev) = filter_device {
                    item.key_slots
                        .retain(|slot| &slot.recipient_device_id == dev);
                }
                item
            })
            .collect();
        let resp = AskInboxListResponse {
            items,
            next_cursor: None,
            server_time: "2026-10-10T12:05:00.000Z".to_owned(),
        };
        return (200, serde_json::to_string(&resp).unwrap());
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
                let mut updated = Vec::new();
                for slot in req.key_slots {
                    if let Some(existing) = item
                        .key_slots
                        .iter_mut()
                        .find(|s| s.recipient_device_id == slot.recipient_device_id)
                    {
                        existing.envelope_version = slot.envelope_version;
                        existing.wrapped_dek = slot.wrapped_dek;
                        updated.push(slot.recipient_device_id);
                    } else {
                        added.push(slot.recipient_device_id.clone());
                        item.key_slots.push(AskInboxKeySlot {
                            recipient_role: roles
                                .get(&slot.recipient_device_id)
                                .copied()
                                .unwrap_or(DeviceRole::Client),
                            recipient_device_id: slot.recipient_device_id,
                            envelope_version: slot.envelope_version,
                            wrapped_dek: slot.wrapped_dek,
                            created_at: item.created_at.clone(),
                            updated_at: item.updated_at.clone(),
                        });
                    }
                }
                let resp = AskInboxKeysUpsertResponse {
                    ask_id: item.ask_id.clone(),
                    version: item.version,
                    added_device_ids: added,
                    updated_device_ids: updated,
                    key_slots: item.key_slots.clone(),
                };
                return (200, serde_json::to_string(&resp).unwrap());
            }
        } else if method == "GET" {
            let filter_device = query_map.get("deviceId").cloned();
            let Some(mut item) = s.items.get(rest).cloned() else {
                return (
                    404,
                    json!({ "error": { "code": "not_found", "message": "not found" } }).to_string(),
                );
            };
            if let Some(ref dev) = filter_device {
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
                item.answered_at = Some("2026-10-10T12:02:00.000Z".to_owned());
            }
            return (200, serde_json::to_string(item).unwrap());
        }
    }
    (
        404,
        json!({ "error": { "code": "not_found", "message": "unhandled" } }).to_string(),
    )
}

#[tokio::test]
async fn local_wire_http_client_zero_plaintext_and_atomic_cas_conflict() {
    let host_key = SecretKey::generate();
    let phone_key = SecretKey::generate();
    let new_phone_key = SecretKey::generate();
    let host_id = host_key.public().to_string();
    let phone_id = phone_key.public().to_string();
    let new_phone_id = new_phone_key.public().to_string();

    let mock_state = Arc::new(Mutex::new(MockAskInboxState {
        user_id: "user_wire".to_owned(),
        devices: vec![
            Device {
                key: host_id.clone(),
                role: DeviceRole::Host,
                name: "Primary Mac".to_owned(),
                platform: Platform::Macos,
                channel: None,
                created_at: "2026-10-01T00:00:00Z".to_owned(),
                last_seen_at: Some("2026-10-10T11:59:00Z".to_owned()),
            },
            Device {
                key: phone_id.clone(),
                role: DeviceRole::Client,
                name: "iPhone".to_owned(),
                platform: Platform::Ios,
                channel: None,
                created_at: "2026-10-01T00:00:00Z".to_owned(),
                last_seen_at: Some("2026-10-10T11:55:00Z".to_owned()),
            },
        ],
        ..Default::default()
    }));
    let base = start_mock_ask_server(mock_state.clone()).await;

    let entry = ServerEntry::from_origin(&base, None, None, false).unwrap();
    let server = ServerContext::new(entry, None).unwrap();
    server
        .remote
        .stand_in(host_key.clone(), Some("user_wire"), Vec::new());

    let scope = AskInboxScope {
        server_id: server.server_id.as_str().to_owned(),
        user_id: "user_wire".to_owned(),
        org_id: None,
        ask_id: "ask-wire-1".to_owned(),
        origin_host_id: host_id.clone(),
    };
    let body = sample_body(&scope);
    let (dek, create_req) = seal_create_request(
        &host_key,
        &scope,
        &body,
        &[
            AskInboxRecipient::ed25519(host_id.clone()),
            AskInboxRecipient::ed25519(phone_id.clone()),
        ],
        None,
        None,
    )
    .unwrap();

    let created = create_or_upsert(&server, &create_req).await.unwrap();
    assert!(matches!(created, AskInboxCreateOutcome::Created(_)));
    assert_eq!(created.item().version, 1);

    // Inspect exact HTTP body bytes received on the wire: zero plaintext allowed.
    {
        let s = mock_state.locked();
        let (_, _, raw_body) = s
            .raw_requests
            .iter()
            .find(|(m, p, _)| m == "POST" && p == "/v1/ask-inbox")
            .unwrap();
        let parsed: Value = serde_json::from_str(raw_body).unwrap();
        assert!(find_forbidden_plaintext_fields(&parsed).is_empty());
        assert!(!raw_body.contains("Rotate the production billing signing key now?"));
        assert!(!raw_body.contains("Approve prod key rotation"));
    }

    // List with requestedDeviceId sends `deviceId=` query param and filters returned slots.
    let listed = list(
        &server,
        &AskInboxListQuery {
            requested_device_id: Some(phone_id.clone()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(listed.items.len(), 1);
    let listed_item = listed.items.first().unwrap();
    assert_eq!(listed_item.key_slots.len(), 1);
    assert_eq!(
        listed_item.key_slots.first().unwrap().recipient_device_id,
        phone_id
    );

    // Upsert a DEK slot for a newly joined phone and verify it can decrypt the ask.
    let extra_slots = wrap_dek_for_recipients(
        &dek,
        &host_key,
        &scope,
        &[AskInboxRecipient::ed25519(new_phone_id.clone())],
    )
    .unwrap();
    let upserted = upsert_keys(
        &server,
        "ask-wire-1",
        &AskInboxKeysUpsertRequest {
            key_slots: extra_slots,
        },
    )
    .await
    .unwrap();
    assert_eq!(upserted.added_device_ids, vec![new_phone_id.clone()]);

    let fetched = get(&server, "ask-wire-1", Some(&new_phone_id))
        .await
        .unwrap();
    let unwrapped = unwrap_dek_for_device(
        &new_phone_key,
        None,
        server.server_id.as_str(),
        &fetched,
        [host_id.as_str()],
    )
    .unwrap();
    assert_eq!(unwrapped, dek);

    // Atomic CAS answer #1 wins (v1 -> v2).
    let ans1 = AskInboxAnswerPayload {
        v: ASK_INBOX_PAYLOAD_VERSION,
        ask_id: scope.ask_id.clone(),
        server_id: scope.server_id.clone(),
        org_id: None,
        choice: Some("Approve rotation".to_owned()),
        answer: None,
        answered_by_device_id: Some(phone_id.clone()),
        answered_at_ms: 1_760_000_050_000,
    };
    let sealed1 = seal_ask_answer(&dek, &scope, 2, Some(&phone_id), &ans1).unwrap();
    let won = answer_cas(
        &server,
        "ask-wire-1",
        1,
        sealed1.ciphertext,
        sealed1.nonce,
        sealed1.aad,
        Some(phone_id.clone()),
    )
    .await
    .unwrap();
    assert_eq!(won.version, 2);
    assert_eq!(won.status, AskInboxStatus::Answered);
    assert_eq!(won.close_reason, Some(AskInboxCloseReason::UserAnswered));

    // Simultaneous answer #2 at stale expected_version=1 gets structured 409 Conflict.
    let ans2 = AskInboxAnswerPayload {
        v: ASK_INBOX_PAYLOAD_VERSION,
        ask_id: scope.ask_id.clone(),
        server_id: scope.server_id.clone(),
        org_id: None,
        choice: Some("Hold".to_owned()),
        answer: None,
        answered_by_device_id: Some(host_id.clone()),
        answered_at_ms: 1_760_000_051_000,
    };
    let sealed2 = seal_ask_answer(&dek, &scope, 2, Some(&host_id), &ans2).unwrap();
    let err = answer_cas(
        &server,
        "ask-wire-1",
        1,
        sealed2.ciphertext,
        sealed2.nonce,
        sealed2.aad,
        Some(host_id),
    )
    .await
    .unwrap_err();
    match err {
        AskInboxClientError::Conflict(conflict) => {
            assert_eq!(conflict.conflict.ask_id, "ask-wire-1");
            assert_eq!(conflict.conflict.expected_version, 1);
            assert_eq!(conflict.conflict.current_version, 2);
            assert_eq!(conflict.conflict.current_status, AskInboxStatus::Answered);
            assert_eq!(conflict.conflict.answered_by_device_id, Some(phone_id));
        }
        other => panic!("expected Conflict, got {other:?}"),
    }
}

fn device_entry(
    key: &str,
    role: DeviceRole,
    name: &str,
    platform: Platform,
    channel: Option<Channel>,
    created_at: &str,
    last_seen_at: Option<&str>,
) -> Device {
    Device {
        key: key.to_owned(),
        role,
        name: name.to_owned(),
        platform,
        channel,
        created_at: created_at.to_owned(),
        last_seen_at: last_seen_at.map(str::to_owned),
    }
}

#[test]
fn three_tier_ghost_host_sweeper_classifier_and_slot_hygiene() {
    let own_key = SecretKey::generate().public().to_string();
    let active_mac = SecretKey::generate().public().to_string();
    let live_linux = SecretKey::generate().public().to_string();
    let phone_ios = SecretKey::generate().public().to_string();
    let revoked_host = SecretKey::generate().public().to_string();
    let dup_old_mac = SecretKey::generate().public().to_string();
    let diff_channel_mac = SecretKey::generate().public().to_string();
    let recent_same_name_mac = SecretKey::generate().public().to_string();
    let malformed_created_mac = SecretKey::generate().public().to_string();
    let shared_studio_a = SecretKey::generate().public().to_string();
    let shared_studio_b = SecretKey::generate().public().to_string();
    let stale_laptop = SecretKey::generate().public().to_string();
    let abandoned_host = SecretKey::generate().public().to_string();
    let never_seen_ghost = SecretKey::generate().public().to_string();
    let fresh_host = SecretKey::generate().public().to_string();

    // Reference "now": 2026-10-10T12:00:00Z
    let now_ms = sikemux_accounts::live::parse_rfc3339("2026-10-10T12:00:00Z").unwrap();

    let devices = vec![
        device_entry(
            &own_key,
            DeviceRole::Host,
            "Work MacBook",
            Platform::Macos,
            Some(Channel::Stable),
            "2026-10-05T00:00:00Z",
            Some("2026-10-10T11:55:00Z"),
        ),
        device_entry(
            &active_mac,
            DeviceRole::Host,
            "Home Studio",
            Platform::Macos,
            Some(Channel::Stable),
            "2026-09-01T00:00:00Z",
            Some("2026-10-10T10:00:00Z"),
        ),
        device_entry(
            &live_linux,
            DeviceRole::Host,
            "Build Shed",
            Platform::Linux,
            Some(Channel::Stable),
            "2026-08-01T00:00:00Z",
            Some("2026-09-20T00:00:00Z"),
        ),
        // Old client device (45 days): standing phone MUST NEVER be classified as ghost host.
        device_entry(
            &phone_ios,
            DeviceRole::Client,
            "iPhone 16 Pro",
            Platform::Ios,
            None,
            "2026-07-01T00:00:00Z",
            Some("2026-08-25T00:00:00Z"),
        ),
        device_entry(
            &revoked_host,
            DeviceRole::Host,
            "Revoked Box",
            Platform::Linux,
            Some(Channel::Stable),
            "2026-10-01T00:00:00Z",
            Some("2026-10-10T11:00:00Z"),
        ),
        // Tier 1 duplicate ghost: exact same (name, platform, channel) as `own_key`, older
        // created_at, offline >= 7d (9 days).
        device_entry(
            &dup_old_mac,
            DeviceRole::Host,
            "  work   macbook ",
            Platform::Macos,
            Some(Channel::Stable),
            "2026-09-10T00:00:00Z",
            Some("2026-10-01T10:00:00Z"),
        ),
        // Different channel (`Nightly` vs `Stable`) with same name/platform, offline 9 days:
        // MUST NOT collide as Tier 1 duplicate (classified as Tier 2 stale instead).
        device_entry(
            &diff_channel_mac,
            DeviceRole::Host,
            "Work MacBook",
            Platform::Macos,
            Some(Channel::Nightly),
            "2026-09-10T00:00:00Z",
            Some("2026-10-01T10:00:00Z"),
        ),
        // Same (name, platform, channel) offline only 48h (< 7d duplicate_grace_ms):
        // excluded from DEK slots via Tier 2, NOT prematurely flagged as Tier 1 duplicate.
        device_entry(
            &recent_same_name_mac,
            DeviceRole::Host,
            "Work MacBook",
            Platform::Macos,
            Some(Channel::Stable),
            "2026-09-10T00:00:00Z",
            Some("2026-10-08T10:00:00Z"),
        ),
        // Malformed created_at on same-name host offline 9 days: MUST NOT fail open as created=0
        // Tier 1 duplicate (falls through to Tier 2 stale based on valid last_seen_at).
        device_entry(
            &malformed_created_mac,
            DeviceRole::Host,
            "Work MacBook",
            Platform::Macos,
            Some(Channel::Stable),
            "not-a-valid-timestamp",
            Some("2026-10-01T10:00:00Z"),
        ),
        // Two active hosts sharing a name: multi-host setup must preserve BOTH.
        device_entry(
            &shared_studio_a,
            DeviceRole::Host,
            "Shared Studio",
            Platform::Macos,
            Some(Channel::Stable),
            "2026-09-01T00:00:00Z",
            Some("2026-10-10T11:30:00Z"),
        ),
        device_entry(
            &shared_studio_b,
            DeviceRole::Host,
            "Shared Studio",
            Platform::Macos,
            Some(Channel::Stable),
            "2026-10-01T00:00:00Z",
            Some("2026-10-10T11:45:00Z"),
        ),
        // Tier 2 stale offline host (5 days): skip slots, do NOT flag for retirement.
        device_entry(
            &stale_laptop,
            DeviceRole::Host,
            "Travel Laptop",
            Platform::Macos,
            Some(Channel::Stable),
            "2026-09-01T00:00:00Z",
            Some("2026-10-05T10:00:00Z"),
        ),
        // Tier 3 abandoned ghost host (35 days offline): skip slots + advisory retire list.
        device_entry(
            &abandoned_host,
            DeviceRole::Host,
            "Old VM",
            Platform::Linux,
            Some(Channel::Stable),
            "2026-07-01T00:00:00Z",
            Some("2026-09-05T00:00:00Z"),
        ),
        // Tier 3 never-seen ghost host (created 10 days ago, never checked in): skip slots + advisory retire.
        device_entry(
            &never_seen_ghost,
            DeviceRole::Host,
            "Failed Setup",
            Platform::Linux,
            Some(Channel::Dev),
            "2026-09-30T00:00:00Z",
            None,
        ),
        // Freshly registered host (created 2h ago, first heartbeat pending): keep Active.
        device_entry(
            &fresh_host,
            DeviceRole::Host,
            "New Shed",
            Platform::Linux,
            Some(Channel::Stable),
            "2026-10-10T10:00:00Z",
            None,
        ),
    ];

    let live_hosts = HashSet::from([live_linux.clone()]);
    let revoked = HashSet::from([revoked_host.clone()]);
    let plan = evaluate_ghost_hosts(
        &devices,
        &own_key,
        &live_hosts,
        &revoked,
        Some(now_ms),
        GhostHostSweepPolicy::default(),
    );
    assert!(!plan.degraded);

    let tier_of = |key: &str| {
        plan.decisions
            .iter()
            .find(|d| d.key == key)
            .map(|d| d.tier.clone())
            .unwrap()
    };

    assert_eq!(tier_of(&own_key), GhostHostTier::Active);
    assert_eq!(tier_of(&active_mac), GhostHostTier::Active);
    assert_eq!(tier_of(&live_linux), GhostHostTier::Active);
    assert_eq!(tier_of(&phone_ios), GhostHostTier::Active);
    assert_eq!(tier_of(&shared_studio_a), GhostHostTier::Active);
    assert_eq!(tier_of(&shared_studio_b), GhostHostTier::Active);
    assert_eq!(tier_of(&fresh_host), GhostHostTier::Active);
    assert_eq!(tier_of(&revoked_host), GhostHostTier::Tier1Revoked);
    assert_eq!(
        tier_of(&dup_old_mac),
        GhostHostTier::Tier1DuplicateGhost {
            superseded_by: own_key.clone()
        }
    );
    assert_eq!(tier_of(&diff_channel_mac), GhostHostTier::Tier2StaleOffline);
    assert_eq!(
        tier_of(&recent_same_name_mac),
        GhostHostTier::Tier2StaleOffline
    );
    assert_eq!(
        tier_of(&malformed_created_mac),
        GhostHostTier::Tier2StaleOffline
    );
    assert_eq!(tier_of(&stale_laptop), GhostHostTier::Tier2StaleOffline);
    assert_eq!(tier_of(&abandoned_host), GhostHostTier::Tier3AbandonedGhost);
    assert_eq!(
        tier_of(&never_seen_ghost),
        GhostHostTier::Tier3AbandonedGhost
    );

    assert_eq!(
        plan.retire_hosts,
        vec![
            dup_old_mac.clone(),
            abandoned_host.clone(),
            never_seen_ghost.clone()
        ]
    );
    assert!(plan.stale_hosts.contains(&stale_laptop));
    assert!(plan.stale_hosts.contains(&diff_channel_mac));
    assert!(plan.stale_hosts.contains(&recent_same_name_mac));
    assert!(plan.stale_hosts.contains(&malformed_created_mac));

    // DEK slots include own host first, standing client, and active hosts; strictly skip revoked/ghost/stale hosts.
    assert_eq!(plan.slot_recipient_keys.first(), Some(&own_key));
    assert!(plan.slot_recipient_keys.contains(&phone_ios));
    assert!(plan.slot_recipient_keys.contains(&active_mac));
    assert!(plan.slot_recipient_keys.contains(&live_linux));
    assert!(plan.slot_recipient_keys.contains(&shared_studio_a));
    assert!(plan.slot_recipient_keys.contains(&shared_studio_b));
    assert!(plan.slot_recipient_keys.contains(&fresh_host));
    for excluded in [
        &revoked_host,
        &dup_old_mac,
        &diff_channel_mac,
        &recent_same_name_mac,
        &malformed_created_mac,
        &stale_laptop,
        &abandoned_host,
        &never_seen_ghost,
    ] {
        assert!(
            !plan.slot_recipient_keys.contains(excluded),
            "excluded host {excluded} must not receive a wrapped DEK slot"
        );
    }

    // P1-4: missing own_host_key in device roster MUST fail closed.
    let without_own: Vec<Device> = devices
        .iter()
        .filter(|d| d.key != own_key)
        .cloned()
        .collect();
    let degraded_roster = evaluate_ghost_hosts(
        &without_own,
        &own_key,
        &live_hosts,
        &revoked,
        Some(now_ms),
        GhostHostSweepPolicy::default(),
    );
    assert!(degraded_roster.degraded);
    assert!(degraded_roster.retire_hosts.is_empty());
    assert!(degraded_roster.stale_hosts.is_empty());
    assert!(degraded_roster.revoked_devices.contains(&revoked_host));

    // P1-4: missing server clock MUST fail closed (no unchecked local wall clock).
    let (missing_ts, missing_src) = resolve_sweeper_now_ms(None, None, now_ms);
    assert_eq!(missing_ts, None);
    assert_eq!(missing_src, GhostHostClockSource::UnavailableFailClosed);
    let degraded_clock = evaluate_ghost_hosts(
        &devices,
        &own_key,
        &live_hosts,
        &revoked,
        missing_ts,
        GhostHostSweepPolicy::default(),
    );
    assert!(degraded_clock.degraded);
    assert!(degraded_clock.retire_hosts.is_empty());
    assert!(degraded_clock.stale_hosts.is_empty());

    // P1-4: forward-skewed local wall clock (+60 days) is clamped to cached server_time + drift cap.
    let skewed_local = now_ms + 60 * 24 * 60 * 60 * 1000;
    let (bounded_ts, bounded_src) = resolve_sweeper_now_ms(None, Some(now_ms), skewed_local);
    assert_eq!(bounded_src, GhostHostClockSource::ServerBoundedLocal);
    assert_eq!(bounded_ts, Some(now_ms + DEFAULT_MAX_CLOCK_DRIFT_MS));
}

#[tokio::test]
async fn local_wire_sweep_ghost_hosts_is_non_destructive_and_uses_server_date() {
    let own_secret = SecretKey::generate();
    let own_key = own_secret.public().to_string();
    let active_key = SecretKey::generate().public().to_string();
    let phone_key = SecretKey::generate().public().to_string();
    let stale_key = SecretKey::generate().public().to_string();
    let ghost_key = SecretKey::generate().public().to_string();

    // Mock server sends HTTP Date: Sat, 10 Oct 2026 12:00:00 GMT.
    let mock_state = Arc::new(Mutex::new(MockAskInboxState {
        user_id: "user_sweep".to_owned(),
        devices: vec![
            device_entry(
                &own_key,
                DeviceRole::Host,
                "My Mac",
                Platform::Macos,
                Some(Channel::Stable),
                "2026-01-01T00:00:00Z",
                Some("2026-10-10T11:55:00Z"),
            ),
            device_entry(
                &active_key,
                DeviceRole::Host,
                "Second Mac",
                Platform::Macos,
                Some(Channel::Stable),
                "2026-01-01T00:00:00Z",
                Some("2026-10-10T11:00:00Z"),
            ),
            device_entry(
                &phone_key,
                DeviceRole::Client,
                "Phone",
                Platform::Ios,
                None,
                "2025-01-01T00:00:00Z",
                Some("2025-01-02T00:00:00Z"),
            ),
            device_entry(
                &stale_key,
                DeviceRole::Host,
                "Live Peer",
                Platform::Linux,
                Some(Channel::Stable),
                "2025-01-01T00:00:00Z",
                Some("2025-01-02T00:00:00Z"),
            ),
            device_entry(
                &ghost_key,
                DeviceRole::Host,
                "Ghost VM",
                Platform::Linux,
                Some(Channel::Stable),
                "2025-01-01T00:00:00Z",
                Some("2025-01-02T00:00:00Z"),
            ),
        ],
        ..Default::default()
    }));
    let base = start_mock_ask_server(mock_state.clone()).await;

    let entry = ServerEntry::from_origin(&base, None, None, false).unwrap();
    let server = ServerContext::new(entry, None).unwrap();
    server
        .remote
        .stand_in(own_secret, Some("user_sweep"), Vec::new());

    // `stale_key` is live-linked so it MUST stay Active even though its last_seen is old.
    let live_hosts = HashSet::from([stale_key.clone()]);
    let report = sweep_ghost_hosts_on(&server, &live_hosts, None, GhostHostSweepPolicy::default())
        .await
        .unwrap();

    assert_eq!(report.clock_source, GhostHostClockSource::ServerTime);
    assert!(!report.plan.degraded);
    assert_eq!(report.plan.retire_hosts, vec![ghost_key.clone()]);
    assert!(!report.plan.slot_recipient_keys.contains(&ghost_key));
    assert!(report.plan.slot_recipient_keys.contains(&own_key));
    assert!(report.plan.slot_recipient_keys.contains(&active_key));
    assert!(report.plan.slot_recipient_keys.contains(&phone_key));
    assert!(report.plan.slot_recipient_keys.contains(&stale_key));

    // P0-2: background sweeper MUST NEVER call destructive DELETE /v1/devices/:key!
    assert!(
        mock_state.locked().deleted_devices.is_empty(),
        "background sweeper must never call DELETE /v1/devices/:key"
    );
}
