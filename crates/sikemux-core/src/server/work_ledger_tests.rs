use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;

use sikemux_accounts::work_ledger::find_forbidden_plaintext_fields;
use sikemux_crypto::work_ledger::{derive_work_ledger_key, WorkLedgerKey};
use sikemux_remote::server::work_ledger::MockWorkLedgerServer;
use sikemux_view::work::{WorkLifecycle, WorkState};

use super::{
    append_canonical_event, create_canonical_work, project_single_item, sync_item_and_events,
    sync_scope, update_canonical_work_cas, WorkActor, WorkLedger, WorkLedgerDecision,
    WorkLedgerEventBody, WorkLedgerEventKind, WorkLedgerItemBody, WorkLedgerKeyProvider,
    WorkLedgerStatus,
};
use crate::server::{CoreError, CoreResult};

struct TestScopeKeys {
    epochs: Mutex<BTreeMap<(String, u32), [u8; 32]>>,
    latest: Mutex<BTreeMap<String, u32>>,
    allowed: Mutex<BTreeMap<String, u32>>,
}

impl TestScopeKeys {
    fn new(scope_id: &str, epoch: u32, key_material: [u8; 32]) -> Self {
        let mut epochs = BTreeMap::new();
        epochs.insert((scope_id.to_owned(), epoch), key_material);
        let mut latest = BTreeMap::new();
        latest.insert(scope_id.to_owned(), epoch);
        let mut allowed = BTreeMap::new();
        allowed.insert(scope_id.to_owned(), epoch);
        Self {
            epochs: Mutex::new(epochs),
            latest: Mutex::new(latest),
            allowed: Mutex::new(allowed),
        }
    }

    fn rotate(&self, scope_id: &str, new_epoch: u32, new_material: [u8; 32], allow_self: bool) {
        self.epochs
            .lock()
            .unwrap()
            .insert((scope_id.to_owned(), new_epoch), new_material);
        self.latest
            .lock()
            .unwrap()
            .insert(scope_id.to_owned(), new_epoch);
        if allow_self {
            self.allowed
                .lock()
                .unwrap()
                .insert(scope_id.to_owned(), new_epoch);
        }
    }
}

impl WorkLedgerKeyProvider for TestScopeKeys {
    fn write_key<'a>(
        &'a self,
        scope_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = CoreResult<(u32, WorkLedgerKey)>> + Send + 'a>> {
        Box::pin(async move {
            let epoch = *self
                .latest
                .lock()
                .unwrap()
                .get(scope_id)
                .ok_or_else(|| CoreError::from("no epoch"))?;
            let max_allowed = self
                .allowed
                .lock()
                .unwrap()
                .get(scope_id)
                .copied()
                .unwrap_or(0);
            if epoch > max_allowed {
                return Err(CoreError::from("revoked: no wrap for current epoch"));
            }
            let mat = *self
                .epochs
                .lock()
                .unwrap()
                .get(&(scope_id.to_owned(), epoch))
                .ok_or_else(|| CoreError::from("missing key"))?;
            let key = derive_work_ledger_key(&mat, scope_id, epoch)
                .map_err(|e| CoreError::from(e.to_string()))?;
            Ok((epoch, key))
        })
    }

    fn read_key<'a>(
        &'a self,
        scope_id: &'a str,
        epoch: u32,
    ) -> Pin<Box<dyn Future<Output = CoreResult<WorkLedgerKey>> + Send + 'a>> {
        Box::pin(async move {
            let max_allowed = self
                .allowed
                .lock()
                .unwrap()
                .get(scope_id)
                .copied()
                .unwrap_or(0);
            if epoch > max_allowed {
                return Err(CoreError::from("revoked: cannot unwrap rotated epoch"));
            }
            let mat = *self
                .epochs
                .lock()
                .unwrap()
                .get(&(scope_id.to_owned(), epoch))
                .ok_or_else(|| CoreError::from("missing key"))?;
            derive_work_ledger_key(&mat, scope_id, epoch)
                .map_err(|e| CoreError::from(e.to_string()))
        })
    }
}

fn sample_body(scope_id: &str, title: &str) -> WorkLedgerItemBody {
    let alice = WorkActor {
        member_id: "user_alice".into(),
        name: "Alice".into(),
        agent: None,
    };
    let bob = WorkActor {
        member_id: "user_bob".into(),
        name: "Bob".into(),
        agent: None,
    };
    WorkLedgerItemBody {
        schema_version: 1,
        title: title.into(),
        summary: "Quarterly budget sign-off for Q3 vendor renewal".into(),
        status: WorkLedgerStatus::NeedsDecision,
        lifecycle: WorkLifecycle::Finite,
        scope_id: scope_id.into(),
        org_id: "org_acme".into(),
        project_key: None,
        project_name: Some("Finance Ops".into()),
        created_by: alice.clone(),
        owner: Some(bob.clone()),
        participants: vec![alice, bob],
        decisions: vec![WorkLedgerDecision {
            decision_id: "dec_1".into(),
            question: "Approve $42k renewal terms?".into(),
            title: Some("Vendor renewal".into()),
            options: vec!["Approve".into(), "Counter".into()],
            requested_by: WorkActor {
                member_id: "user_alice".into(),
                name: "Alice".into(),
                agent: None,
            },
            assigned_to_member: "user_bob".into(),
            state: "open".into(),
            answer_label: None,
            answer_note: None,
            answered_by: None,
            opened_at_ms: 1_700_000_000_000,
            answered_at_ms: None,
        }],
        deliverables: Vec::new(),
        files: Vec::new(),
        group: Some("Finance".into()),
        stage: Some("Review".into()),
        created_at_ms: 1_700_000_000_000,
        updated_at_ms: 1_700_000_000_000,
    }
}

#[tokio::test]
async fn canonical_e2ee_work_converges_between_two_teammates_with_zero_server_plaintext() {
    let scope = "project:org_acme:proj_ops";
    let server = MockWorkLedgerServer::new();
    server.grant_scope(scope, 1, &["user_alice", "user_bob"]);
    let alice_api = server.client_for("user_alice", None);
    let bob_api = server.client_for("user_bob", None);

    let shared_secret = [0x42u8; 32];
    let alice_keys = TestScopeKeys::new(scope, 1, shared_secret);
    let bob_keys = TestScopeKeys::new(scope, 1, shared_secret);

    let alice_ledger = WorkLedger::new(None);
    let bob_ledger = WorkLedger::new(None);

    // Alice creates ONE canonical Work item.
    let created = create_canonical_work(
        &alice_api,
        &alice_keys,
        &alice_ledger,
        "cloud",
        scope,
        sample_body(scope, "Vendor Q3 renewal"),
    )
    .await
    .expect("create canonical work");

    // Verify server holds ZERO plaintext in both work_items and work_events.
    let raw_items = server.raw_items_snapshot();
    assert_eq!(raw_items.len(), 1);
    let raw_item = &raw_items[0];
    let raw_json = serde_json::to_value(raw_item).unwrap();
    assert!(find_forbidden_plaintext_fields(&raw_json).is_empty());
    assert!(!raw_item.ciphertext.contains("Vendor Q3 renewal"));
    assert!(!raw_item.ciphertext.contains("Approve $42k"));

    // Verify /v1/live sync receipt fired immediately for Bob.
    let bob_receipts = server.drain_live_receipts("user_bob");
    assert_eq!(bob_receipts.len(), 1);
    assert_eq!(bob_receipts[0].work_id, created.work_id);

    // Bob syncs the same scope -> sees the EXACT same canonical work_id (no split copy!).
    let bob_synced = sync_scope(&bob_api, &bob_keys, &bob_ledger, "cloud", scope)
        .await
        .expect("bob sync");
    assert_eq!(bob_synced.len(), 1);
    assert_eq!(bob_synced[0].work_id, created.work_id);
    assert_eq!(bob_synced[0].body.title, "Vendor Q3 renewal");
    assert_eq!(bob_synced[0].events.len(), 1);

    // Projection shows NeedsYou for Bob and WithOthers for Alice on the same item.
    let bob_proj = project_single_item(&bob_synced[0], Some("user_bob"), 1_700_000_010_000);
    let alice_proj = project_single_item(&created, Some("user_alice"), 1_700_000_010_000);
    assert_eq!(bob_proj.state, WorkState::NeedsYou);
    assert_eq!(alice_proj.state, WorkState::WithOthers);
    assert_eq!(bob_proj.id, alice_proj.id);

    // Bob answers the decision atomically via append_canonical_event + CAS item update.
    let answer_event = WorkLedgerEventBody {
        schema_version: 1,
        kind: WorkLedgerEventKind::DecisionAnswered,
        actor: WorkActor {
            member_id: "user_bob".into(),
            name: "Bob".into(),
            agent: None,
        },
        summary: "Approved renewal".into(),
        text: Some("Signed off with 10% volume discount".into()),
        status: Some(WorkLedgerStatus::Done),
        decision_id: Some("dec_1".into()),
        answer_label: Some("Approve".into()),
        answer_note: Some("Signed off with 10% volume discount".into()),
        deliverable: None,
        a2a_thread_id: None,
        a2a_to_agent: None,
        created_at_ms: 1_700_000_020_000,
    };
    let bob_after = append_canonical_event(
        &bob_api,
        &bob_keys,
        &bob_ledger,
        "cloud",
        &created.work_id,
        Some("evt_answer_1".into()),
        answer_event,
        Some(|body: &mut WorkLedgerItemBody| {
            body.status = WorkLedgerStatus::Done;
            if let Some(d) = body.decisions.first_mut() {
                d.state = "answered".into();
                d.answer_label = Some("Approve".into());
            }
        }),
    )
    .await
    .expect("bob answer");
    assert_eq!(bob_after.version, 2);

    // Alice syncs the receipt -> sees Bob's answer and Done status on the SAME work_id.
    let alice_after = sync_item_and_events(
        &alice_api,
        &alice_keys,
        &alice_ledger,
        "cloud",
        &created.work_id,
    )
    .await
    .expect("alice sync");
    assert_eq!(alice_after.version, 2);
    assert_eq!(alice_after.body.status, WorkLedgerStatus::Done);
    assert_eq!(alice_after.body.decisions[0].state, "answered");
    assert_eq!(
        alice_after.body.decisions[0].answer_label.as_deref(),
        Some("Approve")
    );
    assert_eq!(alice_after.events.len(), 2);
}

#[tokio::test]
async fn cas_409_conflict_fetches_merges_and_converges_cleanly() {
    let scope = "org:org_acme";
    let server = MockWorkLedgerServer::new();
    server.grant_scope(scope, 1, &["user_alice", "user_bob"]);
    let alice_api = server.client_for("user_alice", None);
    let bob_api = server.client_for("user_bob", None);
    let keys = TestScopeKeys::new(scope, 1, [0x77u8; 32]);
    let alice_ledger = WorkLedger::new(None);
    let bob_ledger = WorkLedger::new(None);

    let created = create_canonical_work(
        &alice_api,
        &keys,
        &alice_ledger,
        "cloud",
        scope,
        sample_body(scope, "Launch checklist"),
    )
    .await
    .unwrap();
    let _ = sync_item_and_events(&bob_api, &keys, &bob_ledger, "cloud", &created.work_id)
        .await
        .unwrap();

    // Alice advances version 1 -> 2.
    let v2 = update_canonical_work_cas(
        &alice_api,
        &keys,
        &alice_ledger,
        "cloud",
        &created.work_id,
        |body| {
            body.stage = Some("Approved".into());
        },
    )
    .await
    .unwrap();
    assert_eq!(v2.version, 2);

    // Bob's local cache is still on version 1 -> first CAS gets 409, auto-fetches v2, preserves
    // Alice's `stage = Approved`, applies Bob's `files` update, and commits v3!
    let v3 = update_canonical_work_cas(
        &bob_api,
        &keys,
        &bob_ledger,
        "cloud",
        &created.work_id,
        |body| {
            body.files.push("q3-checklist.pdf".into());
        },
    )
    .await
    .unwrap();
    assert_eq!(v3.version, 3);
    assert_eq!(v3.body.stage.as_deref(), Some("Approved"));
    assert_eq!(v3.body.files, vec!["q3-checklist.pdf".to_owned()]);
}

#[tokio::test]
async fn scope_epoch_rotation_cryptographically_excludes_revoked_member() {
    let scope = "project:org_acme:proj_secret";
    let server = MockWorkLedgerServer::new();
    server.grant_scope(scope, 1, &["user_alice", "user_bob", "user_ex_member"]);
    let alice_api = server.client_for("user_alice", None);
    let revoked_api = server.client_for("user_ex_member", None);

    let alice_keys = TestScopeKeys::new(scope, 1, [0x11u8; 32]);
    let revoked_keys = TestScopeKeys::new(scope, 1, [0x11u8; 32]);
    let alice_ledger = WorkLedger::new(None);
    let revoked_ledger = WorkLedger::new(None);

    let created = create_canonical_work(
        &alice_api,
        &alice_keys,
        &alice_ledger,
        "cloud",
        scope,
        sample_body(scope, "Pre-rotation item"),
    )
    .await
    .unwrap();

    // Rotate epoch 1 -> 2, excluding `user_ex_member`.
    server.grant_scope(scope, 2, &["user_alice", "user_bob"]);
    server.revoke_member(scope, "user_ex_member");
    alice_keys.rotate(scope, 2, [0x22u8; 32], true);
    revoked_keys.rotate(scope, 2, [0x22u8; 32], false);

    let updated = update_canonical_work_cas(
        &alice_api,
        &alice_keys,
        &alice_ledger,
        "cloud",
        &created.work_id,
        |body| {
            body.summary = "Post-rotation confidential update".into();
        },
    )
    .await
    .unwrap();
    assert_eq!(updated.epoch, 2);

    // 1) Server RBAC denies the revoked member from fetching the item.
    let err = sync_item_and_events(
        &revoked_api,
        &revoked_keys,
        &revoked_ledger,
        "cloud",
        &created.work_id,
    )
    .await;
    assert!(
        err.is_err(),
        "revoked member must not fetch or decrypt epoch-2 Work Ledger items"
    );

    // 2) Even if the revoked member held the raw epoch-2 ciphertext, their epoch-1 key cannot decrypt it.
    let raw_v2 = server
        .raw_items_snapshot()
        .into_iter()
        .find(|it| it.work_id == created.work_id)
        .expect("epoch-2 item on server");
    let old_key = derive_work_ledger_key(&[0x11u8; 32], scope, 1).unwrap();
    let sealed_v2 = sikemux_crypto::work_ledger::SealedWorkPayload {
        ciphertext: raw_v2.ciphertext,
        nonce: raw_v2.nonce,
        aad: raw_v2.aad,
    };
    assert!(
        sikemux_crypto::work_ledger::open_work_item(
            &old_key,
            scope,
            2,
            &created.work_id,
            raw_v2.version,
            &sealed_v2,
        )
        .is_err(),
        "epoch-1 key must never decrypt epoch-2 Work Ledger ciphertext"
    );
}
