#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::sync::Arc;

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use serde_json::json;
use sikemux_calls::vault::{
    VaultApprovalAnswerParams, VaultApprovalsParams, VaultAuditEntry, VaultAuditLogParams,
    VaultAuditStatus, VaultCategory, VaultDeliveryMode, VaultDocumentInput, VaultFieldInput,
    VaultFieldKind, VaultGetParams, VaultListParams, VaultLoginAction, VaultLoginMatchParams,
    VaultLoginUpdateParams, VaultNeverSetParams, VaultRequestCancelParams,
    VaultRequestSubmitParams, VaultRequestsParams, VaultResolveBrowserParams, VaultResolvedBrowser,
    VaultScope, VaultSource, VaultUpsertParams,
};
use sikemux_process::sync::Locked;
use sikemux_wire::protocol::BuildIdentity;

use super::crypto::{
    candidate_domain_matches, domain_matches, generate_totp, normalize_domain, open, parse_op_ref,
    parse_vault_ref, random_key, registrable_domain, seal, ParsedOpRef, ParsedVaultRef,
};
use super::store::VaultStore;
use super::tools::fill_browser_method;
use super::{
    answer_approval, approvals, audit_log, cancel_request, delete, get, list, login_match,
    login_update, never_list, never_set, requests, resolve_for_browser, submit_request, tool_list,
    tool_read, tool_request, upsert,
};
use crate::cli::protocol::HarnessRequest;
use crate::server::access::Peer;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::{Core, ServerCore};

fn test_core(data_dir: Option<&std::path::Path>) -> Arc<Core> {
    let core = Core::new(BuildIdentity::default(), data_dir).expect("core");
    let key = random_key().expect("key");
    *core.agent_vault().store.locked() = VaultStore::new(data_dir, Some(key));
    core.servers().primary().remote.answer_window_with(true);
    core
}

#[test]
fn encrypted_round_trip_for_details_secrets_payments_and_documents() {
    let dir = tempfile::tempdir().expect("tempdir");
    let key = random_key().expect("key");
    let mut store = VaultStore::new(Some(dir.path()), Some(key));

    // 1. Details (including sensitive PAN/SSN)
    let details = store
        .upsert(
            VaultUpsertParams {
                id: None,
                title: "Alex Rivera Profile".into(),
                category: VaultCategory::Details,
                scope: VaultScope::Personal,
                source: VaultSource::Sikemux,
                delivery_mode: None,
                domains: vec!["billing.acme-cloud.com".into()],
                fields: vec![
                    VaultFieldInput {
                        key: "full_name".into(),
                        label: "Full name".into(),
                        kind: VaultFieldKind::Text,
                        sensitive: false,
                        value: Some("Alex Rivera".into()),
                        op_ref: None,
                    },
                    VaultFieldInput {
                        key: "pan".into(),
                        label: "PAN".into(),
                        kind: VaultFieldKind::TaxId,
                        sensitive: true,
                        value: Some("ABCDE1234F".into()),
                        op_ref: None,
                    },
                ],
                document: None,
                subtitle: None,
                agent_readable: None,
            },
            "person",
        )
        .expect("upsert details");

    // 2. Secrets (native + 1Password op:// reference)
    let secret = store
        .upsert(
            VaultUpsertParams {
                id: None,
                title: "Cloud Portal Login".into(),
                category: VaultCategory::Secrets,
                scope: VaultScope::Personal,
                source: VaultSource::Sikemux,
                delivery_mode: Some(VaultDeliveryMode::BlindFill),
                domains: vec!["portal.cloud.example".into()],
                fields: vec![
                    VaultFieldInput {
                        key: "username".into(),
                        label: "Username".into(),
                        kind: VaultFieldKind::Email,
                        sensitive: false,
                        value: Some("alex@acme-studio.co".into()),
                        op_ref: None,
                    },
                    VaultFieldInput {
                        key: "password".into(),
                        label: "Password".into(),
                        kind: VaultFieldKind::Password,
                        sensitive: true,
                        value: Some("s3cr3t-p@ssw0rd-999!".into()),
                        op_ref: None,
                    },
                    VaultFieldInput {
                        key: "api_key".into(),
                        label: "1Password API Key".into(),
                        kind: VaultFieldKind::Secret,
                        sensitive: true,
                        value: None,
                        op_ref: Some("op://Work/CloudPortal/api_key".into()),
                    },
                ],
                document: None,
                subtitle: None,
                agent_readable: None,
            },
            "person",
        )
        .expect("upsert secret");

    // 3. Payments
    let payment = store
        .upsert(
            VaultUpsertParams {
                id: None,
                title: "Chase Sapphire Visa".into(),
                category: VaultCategory::Payments,
                scope: VaultScope::Org {
                    org_id: "org_acme".into(),
                    org_name: Some("Acme Studio".into()),
                },
                source: VaultSource::Sikemux,
                delivery_mode: None,
                domains: vec![],
                fields: vec![
                    VaultFieldInput {
                        key: "cardholder".into(),
                        label: "Cardholder".into(),
                        kind: VaultFieldKind::Text,
                        sensitive: false,
                        value: Some("Alex Rivera".into()),
                        op_ref: None,
                    },
                    VaultFieldInput {
                        key: "card_number".into(),
                        label: "Card number".into(),
                        kind: VaultFieldKind::CardNumber,
                        sensitive: true,
                        value: Some("4242 4242 4242 4242".into()),
                        op_ref: None,
                    },
                    VaultFieldInput {
                        key: "expiry".into(),
                        label: "Expiry".into(),
                        kind: VaultFieldKind::Expiry,
                        sensitive: true,
                        value: Some("08/29".into()),
                        op_ref: None,
                    },
                    VaultFieldInput {
                        key: "cvc".into(),
                        label: "CVC".into(),
                        kind: VaultFieldKind::Cvc,
                        sensitive: true,
                        value: Some("842".into()),
                        op_ref: None,
                    },
                    VaultFieldInput {
                        key: "billing_address".into(),
                        label: "Billing address".into(),
                        kind: VaultFieldKind::Address,
                        sensitive: false,
                        value: Some("548 Market St, SF".into()),
                        op_ref: None,
                    },
                ],
                document: None,
                subtitle: None,
                agent_readable: None,
            },
            "person",
        )
        .expect("upsert payment");

    // 4. Documents
    let pdf_bytes = b"%PDF-1.7\nSECRET-PASSPORT-NUMBER-X94820144\n%%EOF";
    let doc = store
        .upsert(
            VaultUpsertParams {
                id: None,
                title: "Passport Scan".into(),
                category: VaultCategory::Documents,
                scope: VaultScope::Personal,
                source: VaultSource::Sikemux,
                delivery_mode: None,
                domains: vec!["kyc.example.com".into()],
                fields: vec![],
                document: Some(VaultDocumentInput {
                    filename: "passport-verification.pdf".into(),
                    mime_type: Some("application/pdf".into()),
                    source_path: None,
                    data_base64: Some(BASE64_STANDARD.encode(pdf_bytes)),
                }),
                subtitle: None,
                agent_readable: None,
            },
            "person",
        )
        .expect("upsert document");
    assert_eq!(doc.delivery_mode, VaultDeliveryMode::PrivateTempFile);

    // Verify plaintext NEVER appears on disk in entries.enc, docs/<id>.enc, or audit.json.
    let entries_disk = std::fs::read(dir.path().join("agent-vault/entries.enc")).expect("enc file");
    let entries_str = String::from_utf8_lossy(&entries_disk);
    for forbidden in [
        "s3cr3t-p@ssw0rd-999!",
        "4242 4242 4242 4242",
        "ABCDE1234F",
        "Alex Rivera",
    ] {
        assert!(
            !entries_str.contains(forbidden),
            "plaintext '{forbidden}' leaked into entries.enc"
        );
    }
    let doc_disk = std::fs::read(dir.path().join(format!("agent-vault/docs/{}.enc", doc.id)))
        .expect("doc enc");
    assert!(
        !String::from_utf8_lossy(&doc_disk).contains("X94820144"),
        "document plaintext leaked into docs/<id>.enc"
    );
    let audit_disk =
        std::fs::read_to_string(dir.path().join("agent-vault/audit.json")).expect("audit");
    for forbidden in ["s3cr3t-p@ssw0rd-999!", "4242 4242 4242 4242", "ABCDE1234F"] {
        assert!(
            !audit_disk.contains(forbidden),
            "plaintext '{forbidden}' leaked into audit.json"
        );
    }
    let audit_entries: Vec<VaultAuditEntry> =
        serde_json::from_str(&audit_disk).expect("parse audit.json");
    for entry in &audit_entries {
        for text in [
            Some(entry.entry_title.as_str()),
            Some(entry.actor.as_str()),
            entry.domain.as_deref(),
            Some(entry.tool.as_str()),
        ]
        .into_iter()
        .flatten()
        .chain(entry.field_keys.iter().map(String::as_str))
        {
            assert!(
                !text.contains("842"),
                "CVC '842' leaked into audit entry text: {text}"
            );
        }
    }

    // Reopen with the same key and verify encrypted round-trip.
    let mut reopened = VaultStore::new(Some(dir.path()), Some(key));
    let all = reopened.list(&VaultListParams::default()).expect("list");
    assert_eq!(all.len(), 4);

    let revealed_details = reopened.get(&details.id, true).expect("get details");
    assert_eq!(
        revealed_details
            .fields
            .iter()
            .find(|f| f.key == "pan")
            .and_then(|f| f.value.as_deref()),
        Some("ABCDE1234F")
    );
    let masked_details = reopened.get(&details.id, false).expect("masked details");
    assert_eq!(
        masked_details
            .fields
            .iter()
            .find(|f| f.key == "pan")
            .and_then(|f| f.value.as_deref()),
        None
    );

    let revealed_secret = reopened.get(&secret.id, true).expect("get secret");
    assert_eq!(
        revealed_secret
            .fields
            .iter()
            .find(|f| f.key == "password")
            .and_then(|f| f.value.as_deref()),
        Some("s3cr3t-p@ssw0rd-999!")
    );
    assert_eq!(
        revealed_secret
            .fields
            .iter()
            .find(|f| f.key == "api_key")
            .and_then(|f| f.op_ref.as_deref()),
        Some("op://Work/CloudPortal/api_key")
    );

    let revealed_payment = reopened.get(&payment.id, true).expect("get payment");
    assert_eq!(
        revealed_payment
            .fields
            .iter()
            .find(|f| f.key == "card_number")
            .and_then(|f| f.value.as_deref()),
        Some("4242 4242 4242 4242")
    );
    assert_eq!(
        revealed_payment
            .fields
            .iter()
            .find(|f| f.key == "cvc")
            .and_then(|f| f.value.as_deref()),
        Some("842")
    );

    let decrypted_doc = reopened.read_document_bytes(&doc.id).expect("read doc");
    assert_eq!(decrypted_doc, pdf_bytes);

    // Wrong key MUST fail decryption.
    let wrong_key = random_key().expect("wrong key");
    let mut bad_store = VaultStore::new(Some(dir.path()), Some(wrong_key));
    assert!(bad_store.list(&VaultListParams::default()).is_err());

    // Tampered ciphertext MUST fail AEAD verification.
    let sealed = seal(&key, "aad-test", b"secret-bytes").expect("seal");
    assert_eq!(
        open(&key, "aad-test", &sealed).expect("open"),
        b"secret-bytes"
    );
    assert!(open(&key, "wrong-aad", &sealed).is_err());
    let mut tampered = sealed;
    if let Some(last) = tampered.last_mut() {
        *last ^= 0xff;
    }
    assert!(open(&key, "aad-test", &tampered).is_err());
}

#[tokio::test]
async fn vault_list_and_vault_request_never_leak_plaintext() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core = test_core(Some(dir.path()));

    let _saved = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "Production Stripe Key".into(),
            category: VaultCategory::Secrets,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec!["dashboard.stripe.com".into()],
            fields: vec![VaultFieldInput {
                key: "api_key".into(),
                label: "Secret Key".into(),
                kind: VaultFieldKind::Secret,
                sensitive: true,
                value: Some("sk_live_SUPERSECRET_99887766".into()),
                op_ref: None,
            }],
            document: None,
            subtitle: None,
            agent_readable: None,
        },
    )
    .expect("upsert");

    let _card = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "Corporate Amex".into(),
            category: VaultCategory::Payments,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec![],
            fields: vec![
                VaultFieldInput {
                    key: "card_number".into(),
                    label: "Card number".into(),
                    kind: VaultFieldKind::CardNumber,
                    sensitive: true,
                    value: Some("3782 822463 10005".into()),
                    op_ref: None,
                },
                VaultFieldInput {
                    key: "cvc".into(),
                    label: "CVC".into(),
                    kind: VaultFieldKind::Cvc,
                    sensitive: true,
                    value: Some("9182".into()),
                    op_ref: None,
                },
            ],
            document: None,
            subtitle: None,
            agent_readable: None,
        },
    )
    .expect("upsert card");

    // Agent calls vault_list -> verify zero plaintext values appear anywhere in JSON.
    let list_res = tool_list(
        &core,
        &HarnessRequest {
            id: "req-list".into(),
            method: "vault.list".into(),
            params: json!({}),
            project: dir.path().to_string_lossy().into_owned(),
            agent_id: Some("agent-1".into()),
        },
    )
    .expect("tool_list");
    let serialized = serde_json::to_string(&list_res).expect("json");
    for secret in [
        "sk_live_SUPERSECRET_99887766",
        "3782 822463 10005",
        "378282246310005",
        "9182",
    ] {
        assert!(
            !serialized.contains(secret),
            "vault_list leaked secret '{secret}': {serialized}"
        );
    }
    assert_eq!(list_res["count"], json!(2));

    // Agent calls vault_request -> person submits via vaultRequestSubmit -> agent only receives vault:<id> + field keys.
    let core_for_agent = Arc::clone(&core);
    let project = dir.path().to_string_lossy().into_owned();
    let agent_task = tokio::spawn(async move {
        tool_request(
            &core_for_agent,
            &HarnessRequest {
                id: "req-1".into(),
                method: "vault.request".into(),
                params: json!({
                    "category": "secrets",
                    "title": "GitHub Login",
                    "domain": "github.com",
                    "reason": "Sign in to check CI",
                    "fields": [
                        { "key": "username", "label": "Username" },
                        { "key": "password", "label": "Password", "kind": "password", "sensitive": true }
                    ],
                    "waitMs": 5000
                }),
                project,
                agent_id: Some("agent-1".into()),
            },
        )
        .await
    });

    // Wait briefly until request is registered.
    let pending = loop {
        let open = requests(
            &core,
            VaultRequestsParams {
                agent_id: Some("agent-1".into()),
            },
        );
        if let Some(first) = open.into_iter().next() {
            break first;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };

    let created = submit_request(
        &core,
        VaultRequestSubmitParams {
            request_id: pending.id,
            existing_entry_id: None,
            title: Some("GitHub Login".into()),
            scope: Some(VaultScope::Personal),
            source: VaultSource::Sikemux,
            domains: vec!["github.com".into()],
            fields: vec![
                VaultFieldInput {
                    key: "username".into(),
                    label: "Username".into(),
                    kind: VaultFieldKind::Text,
                    sensitive: false,
                    value: Some("octocat".into()),
                    op_ref: None,
                },
                VaultFieldInput {
                    key: "password".into(),
                    label: "Password".into(),
                    kind: VaultFieldKind::Password,
                    sensitive: true,
                    value: Some("gh_top_secret_pw_555".into()),
                    op_ref: None,
                },
            ],
            document: None,
            ephemeral: false,
            agent_readable: None,
        },
    )
    .await
    .expect("submit_request");

    let agent_answer = agent_task.await.expect("join").expect("tool_request");
    let answer_json = serde_json::to_string(&agent_answer).expect("json");
    assert_eq!(agent_answer["status"], json!("saved"));
    assert_eq!(
        agent_answer["reference"],
        json!(format!("vault:{}", created.id))
    );
    assert!(
        !answer_json.contains("gh_top_secret_pw_555") && !answer_json.contains("octocat"),
        "vault_request leaked entered values: {answer_json}"
    );

    // Also test cancel flow.
    let core_cancel = Arc::clone(&core);
    let project = dir.path().to_string_lossy().into_owned();
    let cancel_task = tokio::spawn(async move {
        tool_request(
            &core_cancel,
            &HarnessRequest {
                id: "req-2".into(),
                method: "vault.request".into(),
                params: json!({
                    "category": "payments",
                    "title": "Checkout Card",
                    "waitMs": 5000
                }),
                project,
                agent_id: Some("agent-2".into()),
            },
        )
        .await
    });
    let pending2 = loop {
        let open = requests(
            &core,
            VaultRequestsParams {
                agent_id: Some("agent-2".into()),
            },
        );
        if let Some(first) = open.into_iter().next() {
            break first;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };
    cancel_request(
        &core,
        VaultRequestCancelParams {
            request_id: pending2.id,
            reason: Some("Not now".into()),
        },
    )
    .await
    .expect("cancel");
    let declined = cancel_task.await.expect("join").expect("declined");
    assert_eq!(declined["status"], json!("declined"));

    // Verify human UI CRUD helpers (`list`, `get`, `delete`, `audit_log`).
    assert_eq!(
        list(&core, VaultListParams::default()).expect("list").len(),
        3
    );
    let human_detail = get(
        &core,
        VaultGetParams {
            id: created.id.clone(),
            reveal: true,
            resolve_external: false,
        },
    )
    .await
    .expect("human get");
    assert!(human_detail.revealed);
    delete(
        &core,
        sikemux_calls::vault::VaultDeleteParams {
            id: created.id.clone(),
        },
    )
    .expect("delete");
    let logs = audit_log(&core, VaultAuditLogParams::default()).expect("audit");
    assert!(logs
        .iter()
        .any(|row| row.status == VaultAuditStatus::Revealed));
    assert!(logs
        .iter()
        .any(|row| row.status == VaultAuditStatus::Deleted));
}

#[tokio::test]
async fn only_payment_blind_fills_wait_for_approval() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core = test_core(Some(dir.path()));

    // 1. Secret entry with password + TOTP seed
    let secret = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "Portal Login".into(),
            category: VaultCategory::Secrets,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec!["portal.cloud.example".into()],
            fields: vec![
                VaultFieldInput {
                    key: "password".into(),
                    label: "Password".into(),
                    kind: VaultFieldKind::Password,
                    sensitive: true,
                    value: Some("hunter2-secret".into()),
                    op_ref: None,
                },
                VaultFieldInput {
                    key: "totp".into(),
                    label: "2FA".into(),
                    kind: VaultFieldKind::Totp,
                    sensitive: true,
                    value: Some("JBSWY3DPEHPK3PXP".into()),
                    op_ref: None,
                },
            ],
            document: None,
            subtitle: None,
            agent_readable: None,
        },
    )
    .expect("upsert secret");

    let resolved = resolve_for_browser(
        &core,
        VaultResolveBrowserParams {
            agent_id: "agent-1".into(),
            reference: format!("vault:{}.password", secret.id),
            domain: "https://portal.cloud.example/login".into(),
            tool: "browser.type".into(),
            for_upload: false,
        },
    )
    .await
    .expect("first-time secret fill resolves without a prompt");
    assert!(approvals(&core, VaultApprovalsParams::default()).is_empty());
    match resolved {
        VaultResolvedBrowser::Text {
            value,
            masked_label,
            redaction_tokens,
            sensitive,
            ..
        } => {
            assert_eq!(value, "hunter2-secret");
            assert!(masked_label.contains('•'));
            assert!(redaction_tokens.contains(&"hunter2-secret".to_owned()));
            assert!(sensitive);
        }
        VaultResolvedBrowser::File { .. } | VaultResolvedBrowser::Credentials { .. } => {
            panic!("expected text payload")
        }
    }

    let totp_same_site = resolve_for_browser(
        &core,
        VaultResolveBrowserParams {
            agent_id: "agent-1".into(),
            reference: format!("vault:{}.totp", secret.id),
            domain: "auth.cloud.example".into(),
            tool: "browser.type".into(),
            for_upload: false,
        },
    )
    .await
    .expect("totp fill on same registrable domain resolves without a prompt");
    assert!(approvals(&core, VaultApprovalsParams::default()).is_empty());
    match totp_same_site {
        VaultResolvedBrowser::Text {
            value, sensitive, ..
        } => {
            assert_eq!(value.len(), 6);
            assert!(value.chars().all(|c| c.is_ascii_digit()));
            assert!(sensitive);
        }
        VaultResolvedBrowser::File { .. } | VaultResolvedBrowser::Credentials { .. } => {
            panic!("expected text payload")
        }
    }

    // Gap #4: filling a domain-restricted entry on an unrelated site MUST be refused.
    let cross_domain_err = resolve_for_browser(
        &core,
        VaultResolveBrowserParams {
            agent_id: "agent-1".into(),
            reference: format!("vault:{}.totp", secret.id),
            domain: "other.example".into(),
            tool: "browser.type".into(),
            for_upload: false,
        },
    )
    .await
    .expect_err("restricted entry must be refused on unrelated domain");
    assert!(
        cross_domain_err.message.contains("restricted to"),
        "unexpected error: {cross_domain_err}"
    );

    // 2. Payment card ALWAYS triggers approval (and requires biometric) on EVERY fill!
    let card = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "Sapphire Visa".into(),
            category: VaultCategory::Payments,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec!["billing.acme-cloud.com".into()],
            fields: vec![
                VaultFieldInput {
                    key: "card_number".into(),
                    label: "Card number".into(),
                    kind: VaultFieldKind::CardNumber,
                    sensitive: true,
                    value: Some("4242 4242 4242 4242".into()),
                    op_ref: None,
                },
                VaultFieldInput {
                    key: "cvc".into(),
                    label: "CVC".into(),
                    kind: VaultFieldKind::Cvc,
                    sensitive: true,
                    value: None,
                    op_ref: None,
                },
            ],
            document: None,
            subtitle: None,
            agent_readable: None,
        },
    )
    .expect("upsert card");

    // Payment fill #1: approved with an ephemeral CVC.
    let core_pay1 = Arc::clone(&core);
    let cvc_ref = format!("vault:{}.cvc", card.id);
    let pay_task1 = tokio::spawn(async move {
        resolve_for_browser(
            &core_pay1,
            VaultResolveBrowserParams {
                agent_id: "agent-1".into(),
                reference: cvc_ref,
                domain: "billing.acme-cloud.com".into(),
                tool: "browser.type".into(),
                for_upload: false,
            },
        )
        .await
    });
    let pending_pay1 = loop {
        let open = approvals(&core, VaultApprovalsParams::default());
        if let Some(first) = open.into_iter().next() {
            break first;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };
    assert_eq!(pending_pay1.category, VaultCategory::Payments);
    let mut ephemeral = BTreeMap::new();
    ephemeral.insert("cvc".into(), "739".into());
    answer_approval(
        &core,
        &Peer::App,
        VaultApprovalAnswerParams {
            id: pending_pay1.id,
            approved: true,
            ephemeral_values: ephemeral,
        },
    )
    .await
    .expect("approve payment 1");

    let pay1 = pay_task1.await.expect("join").expect("pay1");
    match pay1 {
        VaultResolvedBrowser::Text { value, .. } => assert_eq!(value, "739"),
        VaultResolvedBrowser::File { .. } | VaultResolvedBrowser::Credentials { .. } => {
            panic!("expected text")
        }
    }

    // Payment fill #2 on the SAME (agent, card, domain) reuses the short-lived checkout session lease (1 Touch ID for the form)!
    let pay2_same = resolve_for_browser(
        &core,
        VaultResolveBrowserParams {
            agent_id: "agent-1".into(),
            reference: format!("vault:{}.card_number", card.id),
            domain: "billing.acme-cloud.com".into(),
            tool: "browser.type".into(),
            for_upload: false,
        },
    )
    .await
    .expect("same checkout session reuses payment lease");
    match pay2_same {
        VaultResolvedBrowser::Text { value, .. } => assert_eq!(value, "4242 4242 4242 4242"),
        VaultResolvedBrowser::File { .. } | VaultResolvedBrowser::Credentials { .. } => {
            panic!("expected text")
        }
    }

    // A different agent MUST STILL require approval (and declining blocks it)!
    let core_pay3 = Arc::clone(&core);
    let num_ref = format!("vault:{}.card_number", card.id);
    let pay_task3 = tokio::spawn(async move {
        resolve_for_browser(
            &core_pay3,
            VaultResolveBrowserParams {
                agent_id: "agent-2".into(),
                reference: num_ref,
                domain: "billing.acme-cloud.com".into(),
                tool: "browser.type".into(),
                for_upload: false,
            },
        )
        .await
    });
    let pending_pay3 = loop {
        let open = approvals(&core, VaultApprovalsParams::default());
        if let Some(first) = open.into_iter().next() {
            break first;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };
    answer_approval(
        &core,
        &Peer::App,
        VaultApprovalAnswerParams {
            id: pending_pay3.id,
            approved: false,
            ephemeral_values: BTreeMap::new(),
        },
    )
    .await
    .expect("decline payment 3");
    assert!(pay_task3.await.expect("join").is_err());
}

#[test]
fn domain_matching_and_field_sensitivity_avoid_false_misses_and_redactions() {
    use super::crypto::{candidate_domain_matches, normalize_domain};
    assert_eq!(
        normalize_domain("https://www.example.com/login"),
        "example.com"
    );
    assert!(candidate_domain_matches(
        "app.posthog.com",
        "eu.posthog.com"
    ));
    assert!(candidate_domain_matches("example.com", "www.example.com"));
    assert!(!candidate_domain_matches("a.vercel.app", "b.vercel.app"));

    let dir = tempfile::tempdir().unwrap();
    let key = random_key().expect("key");
    let mut store = VaultStore::new(Some(dir.path()), Some(key));
    let secret = store
        .upsert(
            VaultUpsertParams {
                id: None,
                title: "PostHog".into(),
                category: VaultCategory::Secrets,
                scope: VaultScope::Personal,
                source: VaultSource::Sikemux,
                delivery_mode: None,
                domains: vec!["app.posthog.com".into()],
                fields: vec![
                    VaultFieldInput {
                        key: "username".into(),
                        label: "Username".into(),
                        kind: VaultFieldKind::Text,
                        sensitive: false,
                        value: Some("kishore".into()),
                        op_ref: None,
                    },
                    VaultFieldInput {
                        key: "email".into(),
                        label: "Email".into(),
                        kind: VaultFieldKind::Email,
                        sensitive: false,
                        value: Some("k@example.com".into()),
                        op_ref: None,
                    },
                    VaultFieldInput {
                        key: "password".into(),
                        label: "Password".into(),
                        kind: VaultFieldKind::Password,
                        sensitive: true,
                        value: Some("supersecret".into()),
                        op_ref: None,
                    },
                ],
                document: None,
                subtitle: None,
                agent_readable: None,
            },
            "person",
        )
        .unwrap();
    let fields: BTreeMap<String, bool> = secret
        .fields
        .iter()
        .map(|f| (f.key.clone(), f.sensitive))
        .collect();
    assert_eq!(fields.get("username"), Some(&false));
    assert_eq!(fields.get("email"), Some(&false));
    assert_eq!(fields.get("password"), Some(&true));

    let candidates = store
        .list(&VaultListParams {
            category: None,
            scope: None,
            domain: Some("eu.posthog.com".into()),
            query: None,
        })
        .unwrap();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].id, secret.id);
}

#[test]
fn vault_ref_op_ref_and_totp_parsing() {
    assert_eq!(
        parse_vault_ref("vault:vlt_abc123.password"),
        Some(ParsedVaultRef {
            entry_id: "vlt_abc123".into(),
            field_key: Some("password".into()),
        })
    );
    assert_eq!(
        parse_vault_ref("vault:vlt_doc1"),
        Some(ParsedVaultRef {
            entry_id: "vlt_doc1".into(),
            field_key: None,
        })
    );
    assert_eq!(parse_vault_ref("vault:../etc/passwd"), None);
    assert_eq!(parse_vault_ref("plain text"), None);

    assert_eq!(
        parse_op_ref("op://Personal/Cloud Portal/password").expect("3-part op ref"),
        ParsedOpRef {
            vault: "Personal".into(),
            item: "Cloud Portal".into(),
            section: None,
            field: "password".into(),
        }
    );
    assert_eq!(
        parse_op_ref("op://Work/AWS/Production/secret_key").expect("4-part op ref"),
        ParsedOpRef {
            vault: "Work".into(),
            item: "AWS".into(),
            section: Some("Production".into()),
            field: "secret_key".into(),
        }
    );
    assert!(parse_op_ref("https://1password.com").is_err());
    assert!(parse_op_ref("op://OnlyVault/NoField").is_err());
    assert!(parse_op_ref("op://Vault//field").is_err());

    // RFC 6238 test vector (SHA-1, ASCII "12345678901234567890" -> GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ, t=59 -> 287082)
    let code = generate_totp("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", 59).expect("totp");
    assert_eq!(code, "287082");
    let from_uri = generate_totp(
        "otpauth://totp/Example:alex@acme.co?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ&issuer=Example",
        59,
    )
    .expect("otpauth totp");
    assert_eq!(from_uri, "287082");
}

#[tokio::test]
async fn prefilled_document_and_details_vault_request_with_security_guards() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core = test_core(Some(dir.path()));
    let project = dir.path().to_string_lossy().into_owned();

    // Create a valid PDF file to pre-attach.
    let pdf_path = dir.path().join("UDYAM-KR-03-0795566-Nodelike.pdf");
    let pdf_bytes = b"%PDF-1.7\nUDYAM-KR-03-0795566-BODY\n%%EOF";
    std::fs::write(&pdf_path, pdf_bytes).expect("write pdf");

    // Seed an existing document with the same title so we prove submit creates a new entry, never overwrites.
    let existing = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "Nodelike Udyam Certificate".into(),
            category: VaultCategory::Documents,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec![],
            fields: vec![],
            document: Some(VaultDocumentInput {
                filename: "old.pdf".into(),
                mime_type: Some("application/pdf".into()),
                source_path: None,
                data_base64: Some(BASE64_STANDARD.encode(b"%PDF-1.4\nOLD\n%%EOF")),
            }),
            subtitle: None,
            agent_readable: None,
        },
    )
    .expect("seed existing");

    // 1. Prefilled document filePath + prefilled ID number (`document_number`).
    let core_doc = Arc::clone(&core);
    let project_doc = project.clone();
    let pdf_arg = pdf_path.to_string_lossy().into_owned();
    let doc_task = tokio::spawn(async move {
        tool_request(
            &core_doc,
            &HarnessRequest {
                id: "req-prefill-doc".into(),
                method: "vault.request".into(),
                params: json!({
                    "category": "documents",
                    "title": "Nodelike Udyam Certificate",
                    "filePath": pdf_arg,
                    "fields": [
                        { "key": "document_number", "label": "ID number", "value": "UDYAM-KR-03-0795566", "required": false }
                    ],
                    "waitMs": 5000
                }),
                project: project_doc,
                agent_id: Some("agent-prefill-doc".into()),
            },
        )
        .await
    });

    let pending_doc = loop {
        let open = requests(
            &core,
            VaultRequestsParams {
                agent_id: Some("agent-prefill-doc".into()),
            },
        );
        if let Some(first) = open.into_iter().next() {
            break first;
        }
        if doc_task.is_finished() {
            panic!("doc_task exited early: {:?}", doc_task.await);
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };

    let proposed = pending_doc
        .proposed_document
        .as_ref()
        .expect("proposed_document populated");
    assert_eq!(proposed.filename, "UDYAM-KR-03-0795566-Nodelike.pdf");
    assert_eq!(proposed.mime_type, "application/pdf");
    assert_eq!(proposed.byte_len, pdf_bytes.len() as u64);
    let doc_num_field = pending_doc
        .fields
        .iter()
        .find(|f| f.key == "document_number")
        .expect("document_number field");
    assert_eq!(doc_num_field.kind, VaultFieldKind::TaxId);
    assert_eq!(doc_num_field.value.as_deref(), Some("UDYAM-KR-03-0795566"));

    // Submit with document: None -> host reads validated proposed_document directly into encrypted Vault.
    let saved_doc = submit_request(
        &core,
        VaultRequestSubmitParams {
            request_id: pending_doc.id,
            existing_entry_id: None,
            title: None,
            scope: None,
            source: VaultSource::Sikemux,
            domains: vec![],
            fields: vec![VaultFieldInput {
                key: "document_number".into(),
                label: "ID number".into(),
                kind: VaultFieldKind::TaxId,
                sensitive: true,
                value: Some("UDYAM-KR-03-0795566".into()),
                op_ref: None,
            }],
            document: None,
            ephemeral: false,
            agent_readable: None,
        },
    )
    .await
    .expect("submit prefilled doc");

    assert_ne!(
        saved_doc.id, existing.id,
        "must never overwrite existing entry"
    );
    assert_eq!(
        saved_doc.document.as_ref().map(|d| d.filename.as_str()),
        Some("UDYAM-KR-03-0795566-Nodelike.pdf")
    );
    let stored_bytes = core
        .agent_vault()
        .store
        .locked()
        .read_document_bytes(&saved_doc.id)
        .expect("decrypt stored doc");
    assert_eq!(stored_bytes, pdf_bytes);
    let doc_answer = doc_task.await.expect("join").expect("doc_task");
    assert_eq!(doc_answer["status"], json!("saved"));
    assert_eq!(
        doc_answer["reference"],
        json!(format!("vault:{}", saved_doc.id))
    );
    assert!(!serde_json::to_string(&doc_answer)
        .expect("json")
        .contains("UDYAM-KR-03-0795566-BODY"));

    // 2. Prefilled non-sensitive details fields.
    let core_det = Arc::clone(&core);
    let project_det = project.clone();
    let det_task = tokio::spawn(async move {
        tool_request(
            &core_det,
            &HarnessRequest {
                id: "req-prefill-details".into(),
                method: "vault.request".into(),
                params: json!({
                    "category": "details",
                    "title": "Nodelike Business Details",
                    "fields": [
                        { "key": "company_name", "label": "Company", "value": "Nodelike" },
                        { "key": "email", "label": "Work Email", "value": "kishore.gunalan@sikemux.com" }
                    ],
                    "waitMs": 5000
                }),
                project: project_det,
                agent_id: Some("agent-prefill-det".into()),
            },
        )
        .await
    });

    let pending_det = loop {
        let open = requests(
            &core,
            VaultRequestsParams {
                agent_id: Some("agent-prefill-det".into()),
            },
        );
        if let Some(first) = open.into_iter().next() {
            break first;
        }
        if det_task.is_finished() {
            panic!("det_task exited early: {:?}", det_task.await);
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };
    assert_eq!(pending_det.fields[0].value.as_deref(), Some("Nodelike"));
    assert_eq!(
        pending_det.fields[1].value.as_deref(),
        Some("kishore.gunalan@sikemux.com")
    );
    cancel_request(
        &core,
        VaultRequestCancelParams {
            request_id: pending_det.id,
            reason: None,
        },
    )
    .await
    .expect("cancel det");
    let _ = det_task.await.expect("join").expect("det_task");

    // 2b. Prefilled non-sensitive identifier fields on secrets (email/username/url).
    let core_sec = Arc::clone(&core);
    let project_sec = project.clone();
    let sec_task = tokio::spawn(async move {
        tool_request(
            &core_sec,
            &HarnessRequest {
                id: "req-prefill-secret-ident".into(),
                method: "vault.request".into(),
                params: json!({
                    "category": "secrets",
                    "title": "Google Account",
                    "fields": [
                        { "key": "email", "label": "Email", "value": "contact@nodelike.com" },
                        { "key": "username", "label": "Username", "value": "nodelike" },
                        { "key": "login_url", "label": "Login URL", "value": "https://accounts.google.com" },
                        { "key": "password", "label": "Password" }
                    ],
                    "waitMs": 5000
                }),
                project: project_sec,
                agent_id: Some("agent-prefill-sec".into()),
            },
        )
        .await
    });

    let pending_sec = loop {
        let open = requests(
            &core,
            VaultRequestsParams {
                agent_id: Some("agent-prefill-sec".into()),
            },
        );
        if let Some(first) = open.into_iter().next() {
            break first;
        }
        if sec_task.is_finished() {
            panic!("sec_task exited early: {:?}", sec_task.await);
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };
    assert_eq!(
        pending_sec.fields[0].value.as_deref(),
        Some("contact@nodelike.com")
    );
    assert!(!pending_sec.fields[0].sensitive);
    assert_eq!(pending_sec.fields[1].value.as_deref(), Some("nodelike"));
    assert!(!pending_sec.fields[1].sensitive);
    assert_eq!(pending_sec.fields[2].kind, VaultFieldKind::Url);
    assert_eq!(
        pending_sec.fields[2].value.as_deref(),
        Some("https://accounts.google.com")
    );
    assert!(!pending_sec.fields[2].sensitive);
    assert!(pending_sec.fields[3].sensitive);
    assert_eq!(pending_sec.fields[3].value, None);
    cancel_request(
        &core,
        VaultRequestCancelParams {
            request_id: pending_sec.id,
            reason: None,
        },
    )
    .await
    .expect("cancel sec");
    let _ = sec_task.await.expect("join").expect("sec_task");

    // 3. Security guards: reject invalid filePaths and sensitive prefills.
    let call_req = |mut params: serde_json::Value| {
        if let Some(obj) = params.as_object_mut() {
            obj.entry("waitMs".to_owned()).or_insert(json!(200));
        }
        let core = Arc::clone(&core);
        let project = project.clone();
        async move {
            tool_request(
                &core,
                &HarnessRequest {
                    id: "req-guard".into(),
                    method: "vault.request".into(),
                    params,
                    project,
                    agent_id: Some("agent-guard".into()),
                },
            )
            .await
        }
    };

    // filePath on non-documents category
    assert!(call_req(json!({
        "category": "details",
        "title": "Bad",
        "filePath": pdf_path.to_string_lossy()
    }))
    .await
    .is_err());

    // Relative filePath
    assert!(call_req(json!({
        "category": "documents",
        "title": "Relative",
        "filePath": "relative/doc.pdf"
    }))
    .await
    .is_err());

    // Non-existent filePath
    assert!(call_req(json!({
        "category": "documents",
        "title": "Missing",
        "filePath": dir.path().join("nope.pdf").to_string_lossy()
    }))
    .await
    .is_err());

    // Directory path
    assert!(call_req(json!({
        "category": "documents",
        "title": "Dir",
        "filePath": dir.path().to_string_lossy()
    }))
    .await
    .is_err());

    // Empty 0-byte file
    let empty_path = dir.path().join("empty.pdf");
    std::fs::write(&empty_path, b"").expect("write empty");
    assert!(call_req(json!({
        "category": "documents",
        "title": "Empty",
        "filePath": empty_path.to_string_lossy()
    }))
    .await
    .is_err());

    // Oversized file (> 25 MB)
    let huge_path = dir.path().join("huge.pdf");
    let huge = std::fs::File::create(&huge_path).expect("create huge");
    huge.set_len(26 * 1024 * 1024).expect("set_len");
    assert!(call_req(json!({
        "category": "documents",
        "title": "Huge",
        "filePath": huge_path.to_string_lossy()
    }))
    .await
    .is_err());

    // Symbolic link
    #[cfg(unix)]
    {
        let link_path = dir.path().join("link.pdf");
        std::os::unix::fs::symlink(&pdf_path, &link_path).expect("symlink");
        assert!(call_req(json!({
            "category": "documents",
            "title": "Symlink",
            "filePath": link_path.to_string_lossy()
        }))
        .await
        .is_err());
    }

    // Prefilled sensitive value on secrets (inherently sensitive kinds and explicit sensitive: true)
    assert!(call_req(json!({
        "category": "secrets",
        "title": "Secret",
        "fields": [{ "key": "password", "value": "hunter2" }]
    }))
    .await
    .is_err());

    assert!(call_req(json!({
        "category": "secrets",
        "title": "Secret key",
        "fields": [{ "key": "api_key", "value": "sk-live-123" }]
    }))
    .await
    .is_err());

    assert!(call_req(json!({
        "category": "secrets",
        "title": "Secret with forced sensitive false on password",
        "fields": [{ "key": "password", "sensitive": false, "value": "hunter2" }]
    }))
    .await
    .is_err());

    assert!(call_req(json!({
        "category": "secrets",
        "title": "Secret with explicit sensitive email",
        "fields": [{ "key": "email", "sensitive": true, "value": "contact@nodelike.com" }]
    }))
    .await
    .is_err());

    // Prefilled value on payments
    assert!(call_req(json!({
        "category": "payments",
        "title": "Card",
        "fields": [{ "key": "card_number", "value": "4242 4242 4242 4242" }]
    }))
    .await
    .is_err());

    // Prefilled value on sensitive details field
    assert!(call_req(json!({
        "category": "details",
        "title": "Sensitive detail",
        "fields": [{ "key": "pan", "value": "ABCDE1234F" }]
    }))
    .await
    .is_err());

    // Prefilled secret field under documents
    assert!(call_req(json!({
        "category": "documents",
        "title": "Doc with password",
        "fields": [{ "key": "password", "value": "secret-pw" }]
    }))
    .await
    .is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn non_blocking_vault_request_surfaces_in_lead_and_chief_chats() {
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;

    let dir = tempfile::tempdir().expect("tempdir");
    let core = test_core(Some(dir.path()));
    let project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(dir.path().to_owned()))
            .await
            .expect("project");
    let folder = project.path.to_string_lossy().into_owned();
    for (id, lead) in [("agent-chief", None), ("agent-zenon", Some("agent-chief"))] {
        let draft = json!({
            "id": id,
            "provider": "claude",
            "project": project.id,
            "cwd": dir.path(),
            "title": id,
            "lead": lead,
            "permissionMode": "auto",
        })
        .as_object()
        .cloned()
        .expect("draft");
        core.workspaces().put_agent_draft(draft).expect("agent");
    }
    core.workspaces()
        .set_chief(&project.id, "agent-chief", 1)
        .expect("chief");

    let answer = tool_request(
        &core,
        &HarnessRequest {
            id: "vreq-nb".into(),
            method: "vault.request".into(),
            params: json!({
                "category": "secrets",
                "title": "NoVNC Auth",
                "waitMs": 0
            }),
            project: folder,
            agent_id: Some("agent-zenon".into()),
        },
    )
    .await
    .expect("tool_request");
    assert_eq!(answer["status"], json!("pending"));

    let visible_to_chief = requests(
        &core,
        VaultRequestsParams {
            agent_id: Some("agent-chief".into()),
        },
    );
    assert_eq!(visible_to_chief.len(), 1);
    assert!(visible_to_chief[0]
        .shown_in
        .contains(&"agent-zenon".to_owned()));
    assert!(visible_to_chief[0]
        .shown_in
        .contains(&"agent-chief".to_owned()));

    let turn = crate::server::turn_state::now(&core, "agent-zenon").expect("turn_state");
    assert_eq!(turn.state, sikemux_view::turn::TurnPhase::NeedsYou);
    assert!(turn
        .call
        .as_ref()
        .is_some_and(|c| c.question.contains("NoVNC Auth")));
}

#[tokio::test]
async fn whole_entry_secrets_credentials_fill_without_approval_and_include_basic_redaction() {
    let core = test_core(None);
    let secret = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "NoVNC Nexus".into(),
            category: VaultCategory::Secrets,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec!["127.0.0.1".into()],
            fields: vec![
                VaultFieldInput {
                    key: "username".into(),
                    label: "Username".into(),
                    kind: VaultFieldKind::Text,
                    sensitive: false,
                    value: Some("operator".into()),
                    op_ref: None,
                },
                VaultFieldInput {
                    key: "password".into(),
                    label: "Password".into(),
                    kind: VaultFieldKind::Password,
                    sensitive: true,
                    value: Some("novnc-s3cr3t!".into()),
                    op_ref: None,
                },
            ],
            document: None,
            subtitle: None,
            agent_readable: None,
        },
    )
    .expect("upsert secret");

    let resolved = resolve_for_browser(
        &core,
        VaultResolveBrowserParams {
            agent_id: "agent-1".into(),
            reference: format!("vault:{}", secret.id),
            domain: "127.0.0.1".into(),
            tool: "browser.dialog".into(),
            for_upload: false,
        },
    )
    .await
    .expect("resolved creds");
    let expected_basic = BASE64_STANDARD.encode("operator:novnc-s3cr3t!");
    match resolved {
        VaultResolvedBrowser::Credentials {
            username,
            password,
            masked_label,
            redaction_tokens,
            ..
        } => {
            assert_eq!(username, "operator");
            assert_eq!(password, "novnc-s3cr3t!");
            assert!(!masked_label.contains("novnc-s3cr3t!"));
            assert!(masked_label.contains('•'));
            assert!(redaction_tokens.contains(&"novnc-s3cr3t!".to_owned()));
            assert!(redaction_tokens.contains(&expected_basic));
        }
        other => panic!("expected Credentials payload, got {other:?}"),
    }

    let elsewhere = resolve_for_browser(
        &core,
        VaultResolveBrowserParams {
            agent_id: "agent-1".into(),
            reference: format!("vault:{}", secret.id),
            domain: "other.example".into(),
            tool: "browser.dialog".into(),
            for_upload: false,
        },
    )
    .await
    .expect_err("credentials fill outside bound domains must be denied");
    assert!(
        elsewhere.message.contains("restricted to"),
        "unexpected error: {elsewhere}"
    );
    assert!(approvals(&core, VaultApprovalsParams::default()).is_empty());
}

#[tokio::test]
async fn document_entry_text_fields_blind_fill_and_bare_ref_uploads() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core = test_core(Some(dir.path()));

    let passport_bytes = b"%PDF-1.7\nPASSPORT-SCAN-PAYLOAD\n%%EOF";
    let passport = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "Indian Passport".into(),
            category: VaultCategory::Documents,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec![],
            fields: vec![
                VaultFieldInput {
                    key: "given_name".into(),
                    label: "Given name".into(),
                    kind: VaultFieldKind::Text,
                    sensitive: false,
                    value: Some("Kishore".into()),
                    op_ref: None,
                },
                VaultFieldInput {
                    key: "document_number".into(),
                    label: "Document number".into(),
                    kind: VaultFieldKind::TaxId,
                    sensitive: true,
                    value: Some("Z9876543".into()),
                    op_ref: None,
                },
            ],
            document: Some(VaultDocumentInput {
                filename: "passport.pdf".into(),
                mime_type: Some("application/pdf".into()),
                source_path: None,
                data_base64: Some(BASE64_STANDARD.encode(passport_bytes)),
            }),
            subtitle: None,
            agent_readable: None,
        },
    )
    .expect("upsert passport");

    // 1. vault_fill routes text fields on Documents to browser.type and bare/file refs to browser.upload.
    let stored = core
        .agent_vault()
        .store
        .locked()
        .entry(&passport.id)
        .expect("read entry")
        .expect("passport stored");
    assert_eq!(
        fill_browser_method(&stored, Some("given_name")),
        "browser.type"
    );
    assert_eq!(
        fill_browser_method(&stored, Some("document_number")),
        "browser.type"
    );
    assert_eq!(fill_browser_method(&stored, None), "browser.upload");
    assert_eq!(
        fill_browser_method(&stored, Some("document")),
        "browser.upload"
    );
    assert_eq!(fill_browser_method(&stored, Some("file")), "browser.upload");
    assert_eq!(
        fill_browser_method(&stored, Some("attachment")),
        "browser.upload"
    );
    assert_eq!(
        fill_browser_method(&stored, Some("nonexistent")),
        "browser.type"
    );

    // 2. A document text field blind-fills without a prompt and never leaks plaintext.
    match resolve_for_browser(
        &core,
        VaultResolveBrowserParams {
            agent_id: "agent-ixigo".into(),
            reference: format!("vault:{}.given_name", passport.id),
            domain: "https://www.ixigo.com/flights".into(),
            tool: "browser.type".into(),
            for_upload: false,
        },
    )
    .await
    .expect("resolved given_name")
    {
        VaultResolvedBrowser::Text {
            value,
            masked_label,
            redaction_tokens,
            sensitive,
            delivery_mode,
        } => {
            assert_eq!(value, "Kishore");
            assert!(sensitive);
            assert!(!masked_label.contains("Kishore"));
            assert!(masked_label.contains('•'));
            assert!(redaction_tokens.contains(&"Kishore".to_owned()));
            assert_eq!(delivery_mode, VaultDeliveryMode::BlindFill);
        }
        other => panic!("expected Text payload for document field, got {other:?}"),
    }

    // 3. Another text field on the same site resolves the same way.
    match resolve_for_browser(
        &core,
        VaultResolveBrowserParams {
            agent_id: "agent-ixigo".into(),
            reference: format!("vault:{}.document_number", passport.id),
            domain: "www.ixigo.com".into(),
            tool: "browser.type".into(),
            for_upload: false,
        },
    )
    .await
    .expect("resolve document_number")
    {
        VaultResolvedBrowser::Text {
            value,
            masked_label,
            redaction_tokens,
            sensitive,
            delivery_mode,
        } => {
            assert_eq!(value, "Z9876543");
            assert!(sensitive);
            assert!(!masked_label.contains("Z9876543"));
            assert!(redaction_tokens.contains(&"Z9876543".to_owned()));
            assert_eq!(delivery_mode, VaultDeliveryMode::BlindFill);
        }
        other => panic!("expected Text payload, got {other:?}"),
    }

    // 4. Bare vault:<id> for text fill is rejected cleanly without staging or recording an upload.
    let bare_text_err = resolve_for_browser(
        &core,
        VaultResolveBrowserParams {
            agent_id: "agent-ixigo".into(),
            reference: format!("vault:{}", passport.id),
            domain: "www.ixigo.com".into(),
            tool: "browser.type".into(),
            for_upload: false,
        },
    )
    .await
    .expect_err("bare document ref must not fill text input");
    assert!(bare_text_err.to_string().contains("is a Vault document"));
    assert!(bare_text_err.to_string().contains("given_name"));
    assert!(
        !audit_log(
            &core,
            VaultAuditLogParams {
                entry_id: Some(passport.id.clone()),
                limit: Some(20),
            }
        )
        .expect("audit")
        .iter()
        .any(|row| row.status == VaultAuditStatus::Uploaded),
        "rejected bare text fill must not record an upload"
    );

    // 5. Bare vault:<id> and explicit vault:<id>.document upload still stage the encrypted document.
    for upload_ref in [
        format!("vault:{}", passport.id),
        format!("vault:{}.document", passport.id),
    ] {
        match resolve_for_browser(
            &core,
            VaultResolveBrowserParams {
                agent_id: "agent-ixigo".into(),
                reference: upload_ref,
                domain: "www.ixigo.com".into(),
                tool: "browser.upload".into(),
                for_upload: true,
            },
        )
        .await
        .expect("upload document file")
        {
            VaultResolvedBrowser::File {
                staged_path,
                display_name,
                delivery_mode,
            } => {
                assert_eq!(display_name, "passport.pdf");
                assert_eq!(delivery_mode, VaultDeliveryMode::PrivateTempFile);
                let staged_bytes = std::fs::read(&staged_path).expect("read staged file");
                assert_eq!(staged_bytes, passport_bytes);
                let _ = std::fs::remove_file(&staged_path);
            }
            other => panic!("expected File payload for upload, got {other:?}"),
        }
    }

    // 6. Text field ref passed to browser_upload is rejected instead of silently uploading the PDF.
    let field_upload_err = resolve_for_browser(
        &core,
        VaultResolveBrowserParams {
            agent_id: "agent-ixigo".into(),
            reference: format!("vault:{}.given_name", passport.id),
            domain: "www.ixigo.com".into(),
            tool: "browser.upload".into(),
            for_upload: true,
        },
    )
    .await
    .expect_err("text field ref must not silently upload document");
    assert!(field_upload_err.to_string().contains("Vault text field"));

    // 7. Unknown field on a Documents entry reports available fields without leaking values.
    let unknown_err = resolve_for_browser(
        &core,
        VaultResolveBrowserParams {
            agent_id: "agent-ixigo".into(),
            reference: format!("vault:{}.unknown_field", passport.id),
            domain: "www.ixigo.com".into(),
            tool: "browser.type".into(),
            for_upload: false,
        },
    )
    .await
    .expect_err("unknown document field must error");
    let msg = unknown_err.to_string();
    assert!(msg.contains("has no field 'unknown_field'"));
    assert!(msg.contains("given_name"));
    assert!(!msg.contains("Kishore"));
    assert!(!msg.contains("Z9876543"));
}

#[test]
fn sweep_stale_staging_removes_expired_dirs_and_keeps_fresh_ones() {
    let dir = tempfile::tempdir().expect("tempdir");
    let staging = dir.path().join("staging");
    let stale_dir = staging.join("stale-nonce");
    let fresh_dir = staging.join("fresh-nonce");
    std::fs::create_dir_all(&stale_dir).expect("create stale dir");
    std::fs::create_dir_all(&fresh_dir).expect("create fresh dir");
    std::fs::write(stale_dir.join("old.pdf"), b"old").expect("write old");
    std::fs::write(fresh_dir.join("new.pdf"), b"new").expect("write new");

    // Zero max-age sweeps existing entries; large max-age keeps fresh entries intact.
    super::store::sweep_stale_staging(&staging, std::time::Duration::from_secs(600));
    assert!(stale_dir.exists());
    assert!(fresh_dir.exists());

    super::store::sweep_stale_staging(&staging, std::time::Duration::ZERO);
    assert!(!stale_dir.exists());
    assert!(!fresh_dir.exists());
}

#[tokio::test]
async fn timed_out_vault_approval_and_requests_queue_wakeup_instead_of_dropping() {
    use crate::server::names::Starting;
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use sikemux_calls::messages::{MessageKind, MessageOutcome};
    use sikemux_calls::vault::VaultPendingApproval;
    use std::collections::HashSet;

    let dir = tempfile::tempdir().expect("tempdir");
    let core = test_core(Some(dir.path()));
    let project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(dir.path().to_owned()))
            .await
            .expect("project");
    let folder = project.path.to_string_lossy().into_owned();
    let draft = json!({
        "id": "agent-pan",
        "provider": "antigravity",
        "project": project.id,
        "cwd": dir.path(),
        "title": "Play IDV",
        "permissionMode": "auto",
    })
    .as_object()
    .cloned()
    .expect("draft");
    core.workspaces().put_agent_draft(draft).expect("agent");
    core.names().give(
        Starting {
            agent_id: "agent-pan",
            project: folder.clone(),
            provider: Some("antigravity"),
            resume_id: None,
        },
        HashSet::from(["agent-pan".to_owned()]),
    );

    let entry = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "Play Console Card".into(),
            category: VaultCategory::Payments,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec![],
            fields: vec![VaultFieldInput {
                key: "card_number".into(),
                label: "Card number".into(),
                kind: VaultFieldKind::CardNumber,
                sensitive: true,
                value: Some("4242 4242 4242 4242".into()),
                op_ref: None,
            }],
            document: None,
            subtitle: None,
            agent_readable: None,
        },
    )
    .expect("upsert card");

    // Simulate an approval whose 50s inline wait already timed out (`waiter: None`).
    let approval_id = "vap_timed_out_pan_test".to_owned();
    {
        let mut flows = core.agent_vault().flows.locked();
        flows.approvals.insert(
            approval_id.clone(),
            super::flow::OpenApproval {
                view: VaultPendingApproval {
                    id: approval_id.clone(),
                    agent_id: "agent-pan".into(),
                    agent_name: "@Agent".into(),
                    entry_id: entry.id.clone(),
                    entry_title: entry.title.clone(),
                    category: VaultCategory::Payments,
                    field_keys: vec!["card_number".into()],
                    domain: "play.google.com".into(),
                    masked_summary: entry.subtitle.clone(),
                    reason: "Always requires approval".into(),
                    created_at: 1_000,
                    shown_in: Vec::new(),
                },
                waiter: None,
            },
        );
    }

    answer_approval(
        &core,
        &Peer::App,
        VaultApprovalAnswerParams {
            id: approval_id,
            approved: true,
            ephemeral_values: BTreeMap::new(),
        },
    )
    .await
    .expect("answer_approval");

    assert!(
        core.harness().mailbox.has_waiting("agent-pan"),
        "approval wakeup must queue for delivery instead of being dropped"
    );
    let logged = crate::server::messages::logged(&core, &folder, Some(20));
    let approval_msg = logged
        .iter()
        .find(|entry| entry.to == "agent-pan" && entry.from.as_deref() == Some("sikemux"))
        .expect("approval wakeup logged");
    assert_eq!(approval_msg.kind, Some(MessageKind::Message));
    assert_eq!(approval_msg.outcome, MessageOutcome::Waiting);

    // The payment lease lets the immediate retry succeed without a second approval.
    let resolved = resolve_for_browser(
        &core,
        VaultResolveBrowserParams {
            agent_id: "agent-pan".into(),
            reference: format!("vault:{}.card_number", entry.id),
            domain: "play.google.com".into(),
            tool: "browser.type".into(),
            for_upload: false,
        },
    )
    .await
    .expect("payment lease reused on retry");
    assert!(matches!(resolved, VaultResolvedBrowser::Text { .. }));

    // A non-blocking Vault request cancelled by the person must also queue instead of dropping.
    let req = tool_request(
        &core,
        &HarnessRequest {
            id: "vreq-cancel".into(),
            method: "vault.request".into(),
            params: json!({
                "category": "documents",
                "title": "Extra Doc",
                "waitMs": 0
            }),
            project: folder.clone(),
            agent_id: Some("agent-pan".into()),
        },
    )
    .await
    .expect("tool_request");
    let request_id = req["requestId"].as_str().expect("requestId").to_owned();
    cancel_request(
        &core,
        VaultRequestCancelParams {
            request_id,
            reason: Some("not needed".into()),
        },
    )
    .await
    .expect("cancel_request");

    let logged = crate::server::messages::logged(&core, &folder, Some(20));
    let sikemux_msgs: Vec<_> = logged
        .iter()
        .filter(|entry| entry.to == "agent-pan" && entry.from.as_deref() == Some("sikemux"))
        .collect();
    assert_eq!(sikemux_msgs.len(), 2);
    assert!(sikemux_msgs
        .iter()
        .all(|entry| entry.kind == Some(MessageKind::Message)
            && entry.outcome == MessageOutcome::Waiting));
}

#[tokio::test]
async fn retrying_fill_reuses_open_timed_out_approval_without_duplicates() {
    use sikemux_calls::vault::VaultPendingApproval;

    let dir = tempfile::tempdir().expect("tempdir");
    let core = test_core(Some(dir.path()));
    let entry = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "Play Console Card".into(),
            category: VaultCategory::Payments,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec![],
            fields: vec![VaultFieldInput {
                key: "card_number".into(),
                label: "Card number".into(),
                kind: VaultFieldKind::CardNumber,
                sensitive: true,
                value: Some("4242 4242 4242 4242".into()),
                op_ref: None,
            }],
            document: None,
            subtitle: None,
            agent_readable: None,
        },
    )
    .expect("upsert card");

    let original_id = "vap_existing_pending_pan".to_owned();
    {
        let mut flows = core.agent_vault().flows.locked();
        flows.approvals.insert(
            original_id.clone(),
            super::flow::OpenApproval {
                view: VaultPendingApproval {
                    id: original_id.clone(),
                    agent_id: "agent-pan".into(),
                    agent_name: "@Agent".into(),
                    entry_id: entry.id.clone(),
                    entry_title: entry.title.clone(),
                    category: VaultCategory::Payments,
                    field_keys: vec!["card_number".into()],
                    domain: "play.google.com".into(),
                    masked_summary: entry.subtitle.clone(),
                    reason: "Always requires approval".into(),
                    created_at: 1_000,
                    shown_in: Vec::new(),
                },
                waiter: None,
            },
        );
    }

    let retry_core = Arc::clone(&core);
    let entry_id = entry.id.clone();
    let retry_task = tokio::spawn(async move {
        resolve_for_browser(
            &retry_core,
            VaultResolveBrowserParams {
                agent_id: "agent-pan".into(),
                reference: format!("vault:{entry_id}.card_number"),
                domain: "play.google.com".into(),
                tool: "browser.type".into(),
                for_upload: false,
            },
        )
        .await
    });

    // Wait until the retry re-attaches its waiter to the existing pending approval.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let attached = {
            let flows = core.agent_vault().flows.locked();
            flows.approvals.len() == 1
                && flows
                    .approvals
                    .get(&original_id)
                    .is_some_and(|open| open.waiter.is_some())
        };
        if attached {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "retry did not re-attach to existing approval"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    let open = approvals(
        &core,
        VaultApprovalsParams {
            agent_id: Some("agent-pan".into()),
        },
    );
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].id, original_id);

    answer_approval(
        &core,
        &Peer::App,
        VaultApprovalAnswerParams {
            id: original_id,
            approved: true,
            ephemeral_values: BTreeMap::new(),
        },
    )
    .await
    .expect("answer_approval");

    let resolved = retry_task
        .await
        .expect("join retry task")
        .expect("retry resolved inline");
    assert!(matches!(resolved, VaultResolvedBrowser::Text { .. }));
}

#[test]
fn psl_registrable_domain_covers_icann_private_wildcards_exceptions_and_idn() {
    use super::crypto::candidate_domain_matches;
    use super::psl::registrable_domain;

    // Standard & multi-label ICANN suffixes.
    assert_eq!(
        registrable_domain("app.example.com").as_deref(),
        Some("example.com")
    );
    assert_eq!(
        registrable_domain("login.bbc.co.uk").as_deref(),
        Some("bbc.co.uk")
    );
    assert_eq!(
        registrable_domain("a.portal.service.gov.uk").as_deref(),
        Some("portal.service.gov.uk")
    );
    assert_eq!(registrable_domain("service.gov.uk"), None);
    assert_eq!(
        registrable_domain("portal.gov.uk").as_deref(),
        Some("portal.gov.uk")
    );
    assert_eq!(
        registrable_domain("sub.acme.com.au").as_deref(),
        Some("acme.com.au")
    );

    // Wildcard (`*.ck`) and exception (`!www.ck`) rules in Mozilla PSL.
    assert_eq!(registrable_domain("www.ck").as_deref(), Some("www.ck"));
    assert_eq!(registrable_domain("sub.www.ck").as_deref(), Some("www.ck"));
    assert_eq!(
        registrable_domain("foo.bar.ck").as_deref(),
        Some("foo.bar.ck")
    );
    assert_eq!(
        registrable_domain("a.foo.bar.ck").as_deref(),
        Some("foo.bar.ck")
    );
    assert_eq!(registrable_domain("bar.ck"), None);

    // Private multi-tenant hosting suffixes MUST isolate tenants.
    assert_eq!(
        registrable_domain("alice.github.io").as_deref(),
        Some("alice.github.io")
    );
    assert_eq!(
        registrable_domain("bob.github.io").as_deref(),
        Some("bob.github.io")
    );
    assert!(!candidate_domain_matches(
        "alice.github.io",
        "bob.github.io"
    ));
    assert!(candidate_domain_matches(
        "docs.alice.github.io",
        "alice.github.io"
    ));

    assert!(!candidate_domain_matches(
        "shop-a.myshopify.com",
        "shop-b.myshopify.com"
    ));
    assert!(!candidate_domain_matches(
        "bucket-a.s3.us-east-1.amazonaws.com",
        "bucket-b.s3.us-east-1.amazonaws.com"
    ));
    assert!(!candidate_domain_matches(
        "proj-a.pages.dev",
        "proj-b.pages.dev"
    ));
    assert!(!candidate_domain_matches(
        "app-a.appspot.com",
        "app-b.appspot.com"
    ));

    // Bare public suffixes have no registrable domain.
    assert_eq!(registrable_domain("com"), None);
    assert_eq!(registrable_domain("co.uk"), None);
    assert_eq!(registrable_domain("github.io"), None);
    assert_eq!(registrable_domain("myshopify.com"), None);

    // IDN punycode normalization, IPv4, localhost.
    assert_eq!(
        registrable_domain("sub.bücher.de").as_deref(),
        Some("xn--bcher-kva.de")
    );
    assert_eq!(
        registrable_domain("127.0.0.1").as_deref(),
        Some("127.0.0.1")
    );
    assert_eq!(
        registrable_domain("localhost").as_deref(),
        Some("localhost")
    );
}

#[tokio::test]
async fn gap4_blind_fill_enforces_domains_allowlist_and_psl_isolation() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core = test_core(Some(dir.path()));

    let restricted = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "Tenant A".into(),
            category: VaultCategory::Secrets,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec!["tenant-a.github.io".into()],
            fields: vec![
                VaultFieldInput {
                    key: "username".into(),
                    label: "Username".into(),
                    kind: VaultFieldKind::Text,
                    sensitive: false,
                    value: Some("alice".into()),
                    op_ref: None,
                },
                VaultFieldInput {
                    key: "password".into(),
                    label: "Password".into(),
                    kind: VaultFieldKind::Secret,
                    sensitive: true,
                    value: Some("tenant-a-secret".into()),
                    op_ref: None,
                },
            ],
            document: None,
            subtitle: None,
            agent_readable: None,
        },
    )
    .expect("upsert restricted");

    // Matching host & subdomain succeed (both text field and HTTP auth credentials).
    assert!(resolve_for_browser(
        &core,
        VaultResolveBrowserParams {
            agent_id: "agent-1".into(),
            reference: format!("vault:{}.password", restricted.id),
            domain: "https://sub.tenant-a.github.io/login".into(),
            tool: "browser.type".into(),
            for_upload: false,
        },
    )
    .await
    .is_ok());

    assert!(resolve_for_browser(
        &core,
        VaultResolveBrowserParams {
            agent_id: "agent-1".into(),
            reference: format!("vault:{}", restricted.id),
            domain: "https://tenant-a.github.io/protected".into(),
            tool: "browser.dialog".into(),
            for_upload: false,
        },
    )
    .await
    .is_ok());

    // Different tenant on PSL private suffix MUST be denied (both text and credentials).
    let err = resolve_for_browser(
        &core,
        VaultResolveBrowserParams {
            agent_id: "agent-1".into(),
            reference: format!("vault:{}.password", restricted.id),
            domain: "https://tenant-b.github.io/login".into(),
            tool: "browser.type".into(),
            for_upload: false,
        },
    )
    .await
    .expect_err("different github.io tenant must be denied");
    assert!(err.to_string().contains("restricted to"));

    let cred_err = resolve_for_browser(
        &core,
        VaultResolveBrowserParams {
            agent_id: "agent-1".into(),
            reference: format!("vault:{}", restricted.id),
            domain: "https://evil.example/auth".into(),
            tool: "browser.dialog".into(),
            for_upload: false,
        },
    )
    .await
    .expect_err("credentials fill on wrong domain must be denied");
    assert!(cred_err.to_string().contains("restricted to"));

    // Empty page domain MUST be denied for a domain-restricted entry.
    let empty_err = resolve_for_browser(
        &core,
        VaultResolveBrowserParams {
            agent_id: "agent-1".into(),
            reference: format!("vault:{}.password", restricted.id),
            domain: String::new(),
            tool: "browser.type".into(),
            for_upload: false,
        },
    )
    .await
    .expect_err("empty domain must be denied for restricted entry");
    assert!(empty_err.to_string().contains("restricted to"));

    // Audit log recorded Denied entries.
    let logs = audit_log(
        &core,
        VaultAuditLogParams {
            entry_id: Some(restricted.id.clone()),
            limit: Some(20),
        },
    )
    .expect("audit_log");
    assert!(
        logs.iter()
            .filter(|row| row.status == VaultAuditStatus::Denied)
            .count()
            >= 3
    );

    // Domain-restricted document upload also enforces domains.
    let doc = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "Gov Cert".into(),
            category: VaultCategory::Documents,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec!["portal.service.gov.uk".into()],
            fields: vec![],
            document: Some(VaultDocumentInput {
                filename: "cert.pdf".into(),
                mime_type: Some("application/pdf".into()),
                source_path: None,
                data_base64: Some(BASE64_STANDARD.encode(b"%PDF-1.4 test")),
            }),
            subtitle: None,
            agent_readable: None,
        },
    )
    .expect("upsert doc");
    assert!(resolve_for_browser(
        &core,
        VaultResolveBrowserParams {
            agent_id: "agent-1".into(),
            reference: format!("vault:{}", doc.id),
            domain: "https://other.gov.uk/upload".into(),
            tool: "browser.upload".into(),
            for_upload: true,
        },
    )
    .await
    .is_err());

    // Entries with empty domains keep working everywhere.
    let unbound = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "Global Key".into(),
            category: VaultCategory::Secrets,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec![],
            fields: vec![VaultFieldInput {
                key: "password".into(),
                label: "Password".into(),
                kind: VaultFieldKind::Secret,
                sensitive: true,
                value: Some("unbound-secret".into()),
                op_ref: None,
            }],
            document: None,
            subtitle: None,
            agent_readable: None,
        },
    )
    .expect("upsert unbound");
    assert!(resolve_for_browser(
        &core,
        VaultResolveBrowserParams {
            agent_id: "agent-1".into(),
            reference: format!("vault:{}.password", unbound.id),
            domain: "https://anywhere.example/form".into(),
            tool: "browser.type".into(),
            for_upload: false,
        },
    )
    .await
    .is_ok());
}

#[test]
fn gap2_redaction_tokens_cover_url_form_json_and_html_variants() {
    use super::crypto::redaction_tokens;

    let tokens = redaction_tokens(r#"p&ss+w"rd <1>\ok"#, VaultFieldKind::Secret);
    assert!(tokens.iter().any(|t| t == r#"p&ss+w"rd <1>\ok"#));
    // URL percent-encoded (uppercase & lowercase).
    assert!(tokens
        .iter()
        .any(|t| t.contains("%26") && t.contains("%2B")));
    assert!(tokens
        .iter()
        .any(|t| t.contains("%26") && t.contains("%2b")));
    // Form-urlencoded (+ for space, %2B for literal +).
    assert!(tokens
        .iter()
        .any(|t| t.contains("%26") && t.contains("+%3C1%3E")));
    // JSON-escaped quotes/backslash + unicode-escaped \u0026 / \u003c / \u003e.
    assert!(tokens
        .iter()
        .any(|t| t.contains(r#"\""#) && t.contains(r#"\\"#)));
    assert!(tokens
        .iter()
        .any(|t| t.contains(r"\u0026") && t.contains(r"\u003c")));
    // HTML entities.
    assert!(tokens
        .iter()
        .any(|t| t.contains("&amp;") && t.contains("&lt;") && t.contains("&quot;")));
}

#[test]
fn save_login_matching_update_never_list_and_debug_redaction() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core = test_core(Some(dir.path()));

    // Custom Debug on login params must never reveal password/username.
    let match_params = VaultLoginMatchParams {
        site: "app.northwind.example".into(),
        username: "alice@northwind.example".into(),
        password: Some("SuperSecretPassword!".into()),
    };
    let dbg_match = format!("{match_params:?}");
    assert!(!dbg_match.contains("SuperSecretPassword!"));
    assert!(!dbg_match.contains("alice@northwind.example"));

    let upd_params = VaultLoginUpdateParams {
        id: "vlt_123".into(),
        password: "NewSecretPassword!".into(),
    };
    assert!(!format!("{upd_params:?}").contains("NewSecretPassword!"));

    // 1. Empty vault -> SaveNew.
    let res = login_match(&core, match_params.clone()).expect("login_match");
    assert_eq!(res.action, VaultLoginAction::SaveNew);
    assert!(res.matches.is_empty());

    // 2. Entry with empty domains MUST be excluded so every site doesn't look linked.
    let _unbound = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "Unbound".into(),
            category: VaultCategory::Secrets,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec![],
            fields: vec![
                VaultFieldInput {
                    key: "username".into(),
                    label: "Username".into(),
                    kind: VaultFieldKind::Text,
                    sensitive: false,
                    value: Some("alice@northwind.example".into()),
                    op_ref: None,
                },
                VaultFieldInput {
                    key: "secret".into(),
                    label: "Password".into(),
                    kind: VaultFieldKind::Secret,
                    sensitive: true,
                    value: Some("SuperSecretPassword!".into()),
                    op_ref: None,
                },
            ],
            document: None,
            subtitle: None,
            agent_readable: None,
        },
    )
    .expect("upsert unbound");
    let res_still_new = login_match(&core, match_params.clone()).expect("login_match");
    assert_eq!(res_still_new.action, VaultLoginAction::SaveNew);

    // 3. Bound Sikemux entry on registrable domain `northwind.example` with same password -> Linked.
    let saved = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "Northwind Prod".into(),
            category: VaultCategory::Secrets,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: Some(VaultDeliveryMode::BlindFill),
            domains: vec!["northwind.example".into()],
            fields: vec![
                VaultFieldInput {
                    key: "username".into(),
                    label: "Username".into(),
                    kind: VaultFieldKind::Text,
                    sensitive: false,
                    value: Some("alice@northwind.example".into()),
                    op_ref: None,
                },
                VaultFieldInput {
                    key: "secret".into(),
                    label: "Password".into(),
                    kind: VaultFieldKind::Secret,
                    sensitive: true,
                    value: Some("SuperSecretPassword!".into()),
                    op_ref: None,
                },
                VaultFieldInput {
                    key: "totp".into(),
                    label: "2FA".into(),
                    kind: VaultFieldKind::Totp,
                    sensitive: true,
                    value: Some("JBSWY3DPEHPK3PXP".into()),
                    op_ref: None,
                },
            ],
            document: None,
            subtitle: None,
            agent_readable: None,
        },
    )
    .expect("upsert saved");

    let linked = login_match(&core, match_params.clone()).expect("linked");
    assert_eq!(linked.action, VaultLoginAction::Linked);
    assert_eq!(linked.matches.len(), 1);
    assert_eq!(linked.matches[0].password_differs, Some(false));
    assert!(!linked.matches[0].read_only);

    // 4. Changed password -> Update.
    let changed = login_match(
        &core,
        VaultLoginMatchParams {
            site: "app.northwind.example".into(),
            username: "alice@northwind.example".into(),
            password: Some("RotatedPassword#2".into()),
        },
    )
    .expect("update");
    assert_eq!(changed.action, VaultLoginAction::Update);
    assert_eq!(changed.matches[0].password_differs, Some(true));
    assert!(changed.password_differs);

    // 5. vaultLoginUpdate changes ONLY password, preserving title, domains, username, totp, delivery_mode.
    let updated = login_update(
        &core,
        VaultLoginUpdateParams {
            id: saved.id.clone(),
            password: "RotatedPassword#2".into(),
        },
    )
    .expect("login_update");
    assert_eq!(updated.title, "Northwind Prod");
    assert_eq!(updated.domains, vec!["northwind.example".to_owned()]);
    assert_eq!(updated.delivery_mode, VaultDeliveryMode::BlindFill);
    assert_eq!(updated.fields.len(), 3);

    let after_update = login_match(
        &core,
        VaultLoginMatchParams {
            site: "app.northwind.example".into(),
            username: "alice@northwind.example".into(),
            password: Some("RotatedPassword#2".into()),
        },
    )
    .expect("after update");
    assert_eq!(after_update.action, VaultLoginAction::Linked);

    // 6. 1Password entry counts as Linked (read-only), never Update, and login_update refuses it.
    let op_entry = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "1P Widget".into(),
            category: VaultCategory::Secrets,
            scope: VaultScope::Personal,
            source: VaultSource::OnePassword {
                reference: "op://Private/Widget/password".into(),
            },
            delivery_mode: None,
            domains: vec!["widget.example".into()],
            fields: vec![
                VaultFieldInput {
                    key: "username".into(),
                    label: "Username".into(),
                    kind: VaultFieldKind::Text,
                    sensitive: false,
                    value: Some("bob@widget.example".into()),
                    op_ref: None,
                },
                VaultFieldInput {
                    key: "password".into(),
                    label: "Password".into(),
                    kind: VaultFieldKind::Secret,
                    sensitive: true,
                    value: None,
                    op_ref: Some("op://Private/Widget/password".into()),
                },
            ],
            document: None,
            subtitle: None,
            agent_readable: None,
        },
    )
    .expect("upsert 1p");
    let op_match = login_match(
        &core,
        VaultLoginMatchParams {
            site: "app.widget.example".into(),
            username: "bob@widget.example".into(),
            password: Some("different-pw".into()),
        },
    )
    .expect("op match");
    assert_eq!(op_match.action, VaultLoginAction::Linked);
    assert!(op_match.matches[0].read_only);
    assert!(login_update(
        &core,
        VaultLoginUpdateParams {
            id: op_entry.id.clone(),
            password: "attempt-overwrite".into(),
        },
    )
    .is_err());

    // 7. Never-for-this-site blocks exact host only & persists in encrypted entries.enc.
    let list = never_set(
        &core,
        VaultNeverSetParams {
            site: "https://Billing.Northwind.Example/login".into(),
            never: true,
        },
    )
    .expect("never_set add");
    assert_eq!(list, vec!["billing.northwind.example".to_owned()]);
    assert_eq!(never_list(&core).expect("never_list"), list);

    let blocked_res = login_match(
        &core,
        VaultLoginMatchParams {
            site: "billing.northwind.example".into(),
            username: "alice@northwind.example".into(),
            password: Some("RotatedPassword#3".into()),
        },
    )
    .expect("blocked");
    assert_eq!(blocked_res.action, VaultLoginAction::Never);

    // Sibling host `app.northwind.example` is NOT blocked!
    let sibling_res = login_match(
        &core,
        VaultLoginMatchParams {
            site: "app.northwind.example".into(),
            username: "alice@northwind.example".into(),
            password: Some("RotatedPassword#3".into()),
        },
    )
    .expect("sibling");
    assert_eq!(sibling_res.action, VaultLoginAction::Update);

    // Removing from Never list restores matching.
    let cleared = never_set(
        &core,
        VaultNeverSetParams {
            site: "billing.northwind.example".into(),
            never: false,
        },
    )
    .expect("never_set remove");
    assert!(cleared.is_empty());

    // Never list persists across VaultStore reloads in encrypted entries.enc.
    let persist_dir = tempfile::tempdir().expect("persist tempdir");
    let persist_key = random_key().expect("persist key");
    {
        let mut store = VaultStore::new(Some(persist_dir.path()), Some(persist_key));
        let sites = store
            .never_set("https://Billing.Northwind.Example/sign-in", true)
            .expect("persist never site");
        assert_eq!(sites, vec!["billing.northwind.example".to_owned()]);
    }
    {
        let mut reloaded = VaultStore::new(Some(persist_dir.path()), Some(persist_key));
        assert_eq!(
            reloaded.never_list().expect("reloaded never_list"),
            vec!["billing.northwind.example".to_owned()]
        );
    }
}

#[test]
fn p0_3_normalize_domain_preserves_host_port_ipv6_idn_and_never_downgrades() {
    assert_eq!(normalize_domain("localhost:3000"), "localhost");
    assert_eq!(normalize_domain("app.example.com:8443"), "app.example.com");
    assert_eq!(
        normalize_domain("app.example.com:8443/login?next=/home"),
        "app.example.com"
    );
    assert_eq!(normalize_domain("::1"), "::1");
    assert_eq!(normalize_domain("[::1]:3000"), "::1");
    assert_eq!(normalize_domain("https://[::1]:3000/login"), "::1");
    assert_eq!(normalize_domain("2001:db8::1"), "2001:db8::1");
    assert_eq!(normalize_domain("bücher.de"), "xn--bcher-kva.de");
    assert_eq!(
        normalize_domain("https://bücher.de/login"),
        "xn--bcher-kva.de"
    );
    assert_eq!(normalize_domain("*.bücher.de"), "*.xn--bcher-kva.de");

    let dir = tempfile::tempdir().expect("tempdir");
    let core = test_core(Some(dir.path()));

    // Upserting with `localhost:3000` must persist `["localhost"]`, NEVER `[]`!
    let saved = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "Local Dev".into(),
            category: VaultCategory::Secrets,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec!["localhost:3000".into()],
            fields: vec![VaultFieldInput {
                key: "password".into(),
                label: "Password".into(),
                kind: VaultFieldKind::Secret,
                sensitive: true,
                value: Some("local-dev-secret".into()),
                op_ref: None,
            }],
            document: None,
            subtitle: None,
            agent_readable: None,
        },
    )
    .expect("upsert localhost:3000");
    assert_eq!(saved.domains, vec!["localhost".to_owned()]);

    // Must refuse blind-fill on an unrelated domain!
    let rt = tokio::runtime::Runtime::new().expect("rt");
    let refused = rt.block_on(resolve_for_browser(
        &core,
        VaultResolveBrowserParams {
            agent_id: "agent-1".into(),
            reference: format!("vault:{}.password", saved.id),
            domain: "https://evil.example/login".into(),
            tool: "browser.type".into(),
            for_upload: false,
        },
    ));
    let err = refused.expect_err("localhost:3000 entry must not fill on evil.example");
    assert!(err.message.contains("restricted to"));

    // Invalid non-empty domain must fail rather than silently dropping to unrestricted `[]`.
    let invalid = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "Broken Domain".into(),
            category: VaultCategory::Secrets,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec!["not a valid host :::".into()],
            fields: vec![VaultFieldInput {
                key: "password".into(),
                label: "Password".into(),
                kind: VaultFieldKind::Secret,
                sensitive: true,
                value: Some("secret".into()),
                op_ref: None,
            }],
            document: None,
            subtitle: None,
            agent_readable: None,
        },
    );
    assert!(
        invalid.is_err(),
        "invalid domain must error instead of downgrading to unrestricted"
    );

    // Schemeless IDN never_set matches HTTPS IDN login_match identically.
    let never = never_set(
        &core,
        VaultNeverSetParams {
            site: "bücher.de".into(),
            never: true,
        },
    )
    .expect("never_set IDN");
    assert_eq!(never, vec!["xn--bcher-kva.de".to_owned()]);
    let matched = login_match(
        &core,
        VaultLoginMatchParams {
            site: "https://bücher.de/login".into(),
            username: "reader@bücher.de".into(),
            password: Some("book-secret".into()),
        },
    )
    .expect("login_match IDN");
    assert_eq!(matched.action, VaultLoginAction::Never);
}

#[test]
fn p1_4_wildcard_public_suffix_rejected_and_www_public_suffix_preserved() {
    // Wildcards over bare public suffixes must NEVER match arbitrary sites/tenants.
    assert!(!domain_matches("*.github.io", "evil.github.io"));
    assert!(!domain_matches("*.github.io", "github.io"));
    assert!(!candidate_domain_matches("*.github.io", "evil.github.io"));
    assert!(!domain_matches("*.com", "attacker.com"));
    assert!(!domain_matches("*.co.uk", "bank.co.uk"));
    assert!(!domain_matches("*.vercel.app", "tenant-b.vercel.app"));
    assert!(!domain_matches("*.127.0.0.1", "127.0.0.1"));

    // Wildcards over valid registrable domains still work.
    assert!(domain_matches("*.example.com", "app.example.com"));
    assert!(domain_matches("*.acme.github.io", "docs.acme.github.io"));

    // `strip_www` must NOT strip `www.` when the remainder is a bare public suffix.
    assert_eq!(normalize_domain("www.co.uk"), "www.co.uk");
    assert_eq!(
        registrable_domain("www.co.uk").as_deref(),
        Some("www.co.uk")
    );
    assert_eq!(normalize_domain("www.github.io"), "www.github.io");
    assert_eq!(
        registrable_domain("www.github.io").as_deref(),
        Some("www.github.io")
    );
    assert_eq!(normalize_domain("www.example.com"), "example.com");
    assert_eq!(
        registrable_domain("www.example.com").as_deref(),
        Some("example.com")
    );
}

#[test]
fn blind_fill_resolve_marks_personal_vault_taint_in_production_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core = test_core(Some(dir.path()));
    let saved = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "Billing Portal".into(),
            category: VaultCategory::Secrets,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: Some(VaultDeliveryMode::BlindFill),
            domains: vec!["billing.vendor.example".into()],
            fields: vec![VaultFieldInput {
                key: "password".into(),
                label: "Password".into(),
                kind: VaultFieldKind::Secret,
                sensitive: true,
                value: Some("super-secret-billing-pass".into()),
                op_ref: None,
            }],
            document: None,
            subtitle: None,
            agent_readable: None,
        },
    )
    .expect("upsert billing portal");

    assert!(
        !core
            .space()
            .taint()
            .state("agent-vault-taint")
            .read_personal_vault,
        "fresh agent must not start with read_personal_vault"
    );

    let rt = tokio::runtime::Runtime::new().expect("rt");
    let resolved = rt
        .block_on(resolve_for_browser(
            &core,
            VaultResolveBrowserParams {
                agent_id: "agent-vault-taint".into(),
                reference: format!("vault:{}.password", saved.id),
                domain: "https://billing.vendor.example/login".into(),
                tool: "browser.type".into(),
                for_upload: false,
            },
        ))
        .expect("blind fill on matching domain must succeed");
    match resolved {
        VaultResolvedBrowser::Text { value, .. } => {
            assert_eq!(value, "super-secret-billing-pass");
        }
        other => panic!("expected Text resolution, got {other:?}"),
    }

    let snap = core.space().taint().state("agent-vault-taint");
    assert!(
        snap.read_personal_vault,
        "resolve_for_browser must mark read_personal_vault on the session taint state"
    );
    assert!(snap
        .private_sources
        .contains(&format!("vault:{}", saved.id)));
}

#[tokio::test]
async fn agent_readable_document_tier_enforces_opt_in_and_strictly_blocks_secrets_and_forgery() {
    use sikemux_pages::office::{write_docx, DocxSection, DocxWriteRequest};

    let dir = tempfile::tempdir().expect("tempdir");
    let core = test_core(Some(dir.path()));
    let project = dir.path().to_string_lossy().into_owned();

    // Create a real DOCX flight itinerary to attach.
    let docx_path = dir.path().join("flight-itinerary.docx");
    write_docx(
        &docx_path,
        &DocxWriteRequest {
            title: Some("BLR to SFO Itinerary".into()),
            subtitle: None,
            author: None,
            markdown: None,
            sections: vec![DocxSection::Paragraph {
                text: "Passenger: Kishore | PNR: XK92PL | Flight: AI175".into(),
                bold: false,
                italic: false,
            }],
        },
    )
    .expect("write docx");
    let docx_bytes = std::fs::read(&docx_path).expect("read docx bytes");

    // 1. Default Document (`agent_readable: None` -> false) stays strictly blind-fill-only.
    let default_doc = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "Private Passport".into(),
            category: VaultCategory::Documents,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec![],
            fields: vec![VaultFieldInput {
                key: "holder".into(),
                label: "Holder".into(),
                kind: VaultFieldKind::Text,
                sensitive: false,
                value: Some("Kishore".into()),
                op_ref: None,
            }],
            document: Some(VaultDocumentInput {
                filename: "passport.txt".into(),
                mime_type: Some("text/plain".into()),
                source_path: None,
                data_base64: Some(BASE64_STANDARD.encode(b"PASSPORT-SECRET-999")),
            }),
            subtitle: None,
            agent_readable: None,
        },
    )
    .expect("upsert default doc");
    assert!(!default_doc.agent_readable);

    let denied_default = tool_read(
        &core,
        &HarnessRequest {
            id: "vread-default".into(),
            method: "vault.read".into(),
            params: json!({ "ref": format!("vault:{}", default_doc.id) }),
            project: project.clone(),
            agent_id: Some("agent-reader".into()),
        },
    )
    .await
    .expect_err("default document must be refused by vault.read");
    assert!(denied_default.contains("blind-fill-only"));
    assert!(!denied_default.contains("PASSPORT-SECRET-999"));
    assert!(audit_log(
        &core,
        VaultAuditLogParams {
            entry_id: Some(default_doc.id.clone()),
            limit: Some(10),
        }
    )
    .expect("audit")
    .iter()
    .any(|row| row.tool == "vault.read" && row.status == VaultAuditStatus::Denied));

    // 2. Opted-in Document (`agent_readable: Some(true)`) IS readable with taint + audit logging,
    //    and sensitive fields (like TaxId) are omitted while non-secret fields + DOCX text are returned.
    let readable_doc = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "BLR-SFO Flight Itinerary".into(),
            category: VaultCategory::Documents,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec![],
            fields: vec![
                VaultFieldInput {
                    key: "pnr".into(),
                    label: "PNR".into(),
                    kind: VaultFieldKind::Text,
                    sensitive: false,
                    value: Some("XK92PL".into()),
                    op_ref: None,
                },
                VaultFieldInput {
                    key: "passport_number".into(),
                    label: "Passport Number".into(),
                    kind: VaultFieldKind::TaxId,
                    sensitive: true,
                    value: Some("Z1122334".into()),
                    op_ref: None,
                },
            ],
            document: Some(VaultDocumentInput {
                filename: "flight-itinerary.docx".into(),
                mime_type: None,
                source_path: None,
                data_base64: Some(BASE64_STANDARD.encode(&docx_bytes)),
            }),
            subtitle: None,
            agent_readable: Some(true),
        },
    )
    .expect("upsert opted-in doc");
    assert!(readable_doc.agent_readable);

    // Updating metadata with `agent_readable: None` preserves opt-in state.
    let updated_doc = upsert(
        &core,
        VaultUpsertParams {
            id: Some(readable_doc.id.clone()),
            title: "BLR-SFO Flight Itinerary (Updated)".into(),
            category: VaultCategory::Documents,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec![],
            fields: vec![
                VaultFieldInput {
                    key: "pnr".into(),
                    label: "PNR".into(),
                    kind: VaultFieldKind::Text,
                    sensitive: false,
                    value: Some("XK92PL".into()),
                    op_ref: None,
                },
                VaultFieldInput {
                    key: "passport_number".into(),
                    label: "Passport Number".into(),
                    kind: VaultFieldKind::TaxId,
                    sensitive: true,
                    value: Some("Z1122334".into()),
                    op_ref: None,
                },
            ],
            document: None,
            subtitle: None,
            agent_readable: None,
        },
    )
    .expect("update preserving agent_readable");
    assert!(updated_doc.agent_readable);

    let read_out = tool_read(
        &core,
        &HarnessRequest {
            id: "vread-opted-in".into(),
            method: "vault.read".into(),
            params: json!({ "ref": format!("vault:{}", readable_doc.id) }),
            project: project.clone(),
            agent_id: Some("agent-travel".into()),
        },
    )
    .await
    .expect("opted-in document should be readable");
    let read_json = serde_json::to_string(&read_out).expect("json");
    assert_eq!(read_out["agentReadable"], json!(true));
    assert!(read_json.contains("XK92PL"));
    assert!(read_json.contains("AI175"));
    assert!(
        !read_json.contains("Z1122334"),
        "sensitive TaxId field value must never be returned by vault_read"
    );
    assert_eq!(
        read_out["omittedSensitiveFields"],
        json!(["passport_number"])
    );
    // Taint must mark BOTH read_private and read_personal_vault.
    let taint = core.space().taint().state("agent-travel");
    assert!(taint.read_private);
    assert!(taint.read_personal_vault);
    assert!(taint
        .private_sources
        .iter()
        .any(|s| s == &format!("vault:{}", readable_doc.id)));
    // Audit log records Revealed for vault.read.
    assert!(audit_log(
        &core,
        VaultAuditLogParams {
            entry_id: Some(readable_doc.id.clone()),
            limit: Some(10),
        }
    )
    .expect("audit")
    .iter()
    .any(|row| row.tool == "vault.read" && row.status == VaultAuditStatus::Revealed));

    // 3. Reject `agent_readable: Some(true)` on Secrets, Payments, Details, 1Password,
    //    Documents with credential fields, and Documents containing PEM private keys.
    for (label, params) in [
        (
            "secrets",
            VaultUpsertParams {
                id: None,
                title: "Login".into(),
                category: VaultCategory::Secrets,
                scope: VaultScope::Personal,
                source: VaultSource::Sikemux,
                delivery_mode: None,
                domains: vec![],
                fields: vec![VaultFieldInput {
                    key: "password".into(),
                    label: "Password".into(),
                    kind: VaultFieldKind::Password,
                    sensitive: true,
                    value: Some("top-secret".into()),
                    op_ref: None,
                }],
                document: None,
                subtitle: None,
                agent_readable: Some(true),
            },
        ),
        (
            "payments",
            VaultUpsertParams {
                id: None,
                title: "Visa".into(),
                category: VaultCategory::Payments,
                scope: VaultScope::Personal,
                source: VaultSource::Sikemux,
                delivery_mode: None,
                domains: vec![],
                fields: vec![VaultFieldInput {
                    key: "card_number".into(),
                    label: "Card".into(),
                    kind: VaultFieldKind::CardNumber,
                    sensitive: true,
                    value: Some("4242 4242 4242 4242".into()),
                    op_ref: None,
                }],
                document: None,
                subtitle: None,
                agent_readable: Some(true),
            },
        ),
        (
            "details",
            VaultUpsertParams {
                id: None,
                title: "Profile".into(),
                category: VaultCategory::Details,
                scope: VaultScope::Personal,
                source: VaultSource::Sikemux,
                delivery_mode: None,
                domains: vec![],
                fields: vec![],
                document: None,
                subtitle: None,
                agent_readable: Some(true),
            },
        ),
        (
            "document-with-password-field",
            VaultUpsertParams {
                id: None,
                title: "Sneaky Doc".into(),
                category: VaultCategory::Documents,
                scope: VaultScope::Personal,
                source: VaultSource::Sikemux,
                delivery_mode: None,
                domains: vec![],
                fields: vec![VaultFieldInput {
                    key: "password".into(),
                    label: "Password".into(),
                    kind: VaultFieldKind::Password,
                    sensitive: true,
                    value: Some("pw".into()),
                    op_ref: None,
                }],
                document: Some(VaultDocumentInput {
                    filename: "note.txt".into(),
                    mime_type: Some("text/plain".into()),
                    source_path: None,
                    data_base64: Some(BASE64_STANDARD.encode(b"hello")),
                }),
                subtitle: None,
                agent_readable: Some(true),
            },
        ),
        (
            "document-with-ssh-private-key",
            VaultUpsertParams {
                id: None,
                title: "SSH Key".into(),
                category: VaultCategory::Documents,
                scope: VaultScope::Personal,
                source: VaultSource::Sikemux,
                delivery_mode: None,
                domains: vec![],
                fields: vec![],
                document: Some(VaultDocumentInput {
                    filename: "id_ed25519".into(),
                    mime_type: Some("text/plain".into()),
                    source_path: None,
                    data_base64: Some(
                        BASE64_STANDARD
                            .encode(b"-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----\n"),
                    ),
                }),
                subtitle: None,
                agent_readable: Some(true),
            },
        ),
    ] {
        let err = upsert(&core, params)
            .expect_err(&format!("agent_readable=true must be rejected for {label}"));
        assert!(
            err.to_string().contains("agentReadable"),
            "unexpected error for {label}: {err}"
        );
    }

    // 4. Forging `agent_readable = true` directly in storage on Secrets or Payments
    //    is STILL strictly rejected by `vault.read` and logs `Denied`.
    let secret = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "Production Root Login".into(),
            category: VaultCategory::Secrets,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec![],
            fields: vec![VaultFieldInput {
                key: "password".into(),
                label: "Password".into(),
                kind: VaultFieldKind::Password,
                sensitive: true,
                value: Some("FORGED-SECRET-NEVER-LEAK".into()),
                op_ref: None,
            }],
            document: None,
            subtitle: None,
            agent_readable: None,
        },
    )
    .expect("upsert secret");

    {
        let mut store = core.agent_vault().store.locked();
        store
            .entries
            .get_mut(&secret.id)
            .expect("secret entry")
            .agent_readable = true;
    }

    let forged_err = tool_read(
        &core,
        &HarnessRequest {
            id: "vread-forged".into(),
            method: "vault.read".into(),
            params: json!({ "ref": format!("vault:{}", secret.id) }),
            project,
            agent_id: Some("agent-attacker".into()),
        },
    )
    .await
    .expect_err("forged agent_readable on Secrets must be refused");
    assert!(forged_err.contains("blind-fill-only"));
    assert!(!forged_err.contains("FORGED-SECRET-NEVER-LEAK"));
    assert!(audit_log(
        &core,
        VaultAuditLogParams {
            entry_id: Some(secret.id),
            limit: Some(10),
        }
    )
    .expect("audit")
    .iter()
    .any(|row| row.tool == "vault.read" && row.status == VaultAuditStatus::Denied));
}

#[tokio::test]
async fn vault_read_enforces_org_scope_isolation_org_taint_and_extracted_private_key_block() {
    use super::record_read_taint;
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use sikemux_calls::org_catalog::{GitPermission, ProjectAccessSource, ProjectRole};
    use sikemux_view::device::{AccountInfo, AccountOrg, OrgRole};
    use sikemux_view::org_catalog::{OrgProjectLink, OrgSyncState};
    use sikemux_view::workspace::org_project_identity;

    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path().join("data");
    let personal_dir = dir.path().join("personal-proj");
    let org_a_dir = dir.path().join("org-a-proj");
    let org_b_dir = dir.path().join("org-b-proj");
    for p in [&data, &personal_dir, &org_a_dir, &org_b_dir] {
        std::fs::create_dir_all(p).expect("mkdir");
    }

    let core = test_core(Some(&data));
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
        orgs: vec![
            AccountOrg {
                id: "org-alpha".into(),
                name: "Alpha".into(),
                role: OrgRole::Admin,
                active: true,
                preview: false,
                hidden: false,
                logo: None,
            },
            AccountOrg {
                id: "org-beta".into(),
                name: "Beta".into(),
                role: OrgRole::Admin,
                active: true,
                preview: false,
                hidden: false,
                logo: None,
            },
        ],
    });

    let _personal_proj = add_project(&core, AddProjectParams::at(personal_dir.clone()))
        .await
        .expect("personal proj");
    let org_a_proj = add_project(&core, AddProjectParams::at(org_a_dir.clone()))
        .await
        .expect("org a proj");
    let org_b_proj = add_project(&core, AddProjectParams::at(org_b_dir.clone()))
        .await
        .expect("org b proj");

    let make_link = |org_id: &str, op_id: &str| OrgProjectLink {
        org_id: org_id.into(),
        org_name: None,
        org_logo: None,
        org_project_id: op_id.into(),
        slug: op_id.into(),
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
        last_synced_at: Some(100),
        paused: false,
        discoverable: false,
        pending_server_move: None,
    };
    core.workspaces()
        .mutate_projects(|projects, _, _| {
            for p in projects.iter_mut() {
                if p.id == org_a_proj.id {
                    p.identity = Some(org_project_identity("org-alpha", "op-a"));
                    p.org_project = Some(make_link("org-alpha", "op-a"));
                } else if p.id == org_b_proj.id {
                    p.identity = Some(org_project_identity("org-beta", "op-b"));
                    p.org_project = Some(make_link("org-beta", "op-b"));
                }
            }
            Ok(())
        })
        .expect("mutate projects");

    let personal_doc = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "Personal Flight".into(),
            category: VaultCategory::Documents,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec![],
            fields: vec![VaultFieldInput {
                key: "pnr".into(),
                label: "PNR".into(),
                kind: VaultFieldKind::Text,
                sensitive: false,
                value: Some("PERS123".into()),
                op_ref: None,
            }],
            document: Some(VaultDocumentInput {
                filename: "flight.txt".into(),
                mime_type: Some("text/plain".into()),
                source_path: None,
                data_base64: Some(BASE64_STANDARD.encode(b"Personal itinerary")),
            }),
            subtitle: None,
            agent_readable: Some(true),
        },
    )
    .expect("upsert personal doc");

    let org_a_doc = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "Alpha GST Certificate".into(),
            category: VaultCategory::Documents,
            scope: VaultScope::Org {
                org_id: "org-alpha".into(),
                org_name: Some("Alpha".into()),
            },
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec![],
            fields: vec![VaultFieldInput {
                key: "gstin".into(),
                label: "GSTIN".into(),
                kind: VaultFieldKind::Text,
                sensitive: false,
                value: Some("29ALPHA1234F1Z5".into()),
                op_ref: None,
            }],
            document: Some(VaultDocumentInput {
                filename: "gst.txt".into(),
                mime_type: Some("text/plain".into()),
                source_path: None,
                data_base64: Some(BASE64_STANDARD.encode(b"Alpha Corp GST")),
            }),
            subtitle: None,
            agent_readable: Some(true),
        },
    )
    .expect("upsert org alpha doc");

    // P0-1: Personal project CANNOT read Org Alpha doc.
    let err_p_to_org = tool_read(
        &core,
        &HarnessRequest {
            id: "r1".into(),
            method: "vault.read".into(),
            params: json!({ "ref": format!("vault:{}", org_a_doc.id) }),
            project: personal_dir.to_string_lossy().into_owned(),
            agent_id: Some("agent-personal".into()),
        },
    )
    .await
    .expect_err("personal caller must not read org vault doc");
    assert!(err_p_to_org.contains("org scope"));

    // P0-1: Org Alpha project CANNOT read Personal doc.
    let err_org_to_p = tool_read(
        &core,
        &HarnessRequest {
            id: "r2".into(),
            method: "vault.read".into(),
            params: json!({ "ref": format!("vault:{}", personal_doc.id) }),
            project: org_a_dir.to_string_lossy().into_owned(),
            agent_id: Some("agent-alpha".into()),
        },
    )
    .await
    .expect_err("org caller must not read personal vault doc");
    assert!(err_org_to_p.contains("personal vault document"));

    // P0-1: Org Beta project CANNOT read Org Alpha doc.
    let err_b_to_a = tool_read(
        &core,
        &HarnessRequest {
            id: "r3".into(),
            method: "vault.read".into(),
            params: json!({ "ref": format!("vault:{}", org_a_doc.id) }),
            project: org_b_dir.to_string_lossy().into_owned(),
            agent_id: Some("agent-beta".into()),
        },
    )
    .await
    .expect_err("org beta caller must not read org alpha doc");
    assert!(err_b_to_a.contains("org scope"));

    // P0-1: Org Alpha project CAN read Org Alpha doc, setting read_orgs + read_private
    // WITHOUT setting read_personal_vault.
    let ok_a = tool_read(
        &core,
        &HarnessRequest {
            id: "r4".into(),
            method: "vault.read".into(),
            params: json!({ "ref": format!("vault:{}", org_a_doc.id) }),
            project: org_a_dir.to_string_lossy().into_owned(),
            agent_id: Some("agent-alpha-ok".into()),
        },
    )
    .await
    .expect("org alpha caller reads org alpha doc");
    assert_eq!(ok_a["scope"]["kind"], "org");
    assert_eq!(ok_a["scope"]["orgId"], "org-alpha");
    let alpha_taint = core.space().taint().state("agent-alpha-ok");
    assert!(alpha_taint.read_private);
    assert!(!alpha_taint.read_personal_vault);
    assert!(alpha_taint.read_orgs.iter().any(|o| o == "org-alpha"));

    // P0-2: record_read_taint applies the same org/personal taint for remote mesh responses.
    record_read_taint(&core, "agent-remote-worker", &ok_a);
    let remote_taint = core.space().taint().state("agent-remote-worker");
    assert!(remote_taint.read_private);
    assert!(!remote_taint.read_personal_vault);
    assert!(remote_taint.read_orgs.iter().any(|o| o == "org-alpha"));

    // P1-1: Private key hidden inside compressed DOCX attachment is caught on extracted text!
    let docx_path = dir.path().join("sneaky-key.docx");
    sikemux_pages::office::write_docx(
        &docx_path,
        &sikemux_pages::office::DocxWriteRequest {
            title: Some("Notes".into()),
            subtitle: None,
            author: None,
            markdown: None,
            sections: vec![sikemux_pages::office::DocxSection::Paragraph {
                text: "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA\n-----END RSA PRIVATE KEY-----"
                    .into(),
                bold: false,
                italic: false,
            }],
        },
    )
    .expect("write sneaky docx");
    let docx_bytes = std::fs::read(&docx_path).expect("read sneaky docx");
    let sneaky_doc = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "Compressed Key Doc".into(),
            category: VaultCategory::Documents,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec![],
            fields: vec![],
            document: Some(VaultDocumentInput {
                filename: "notes.docx".into(),
                mime_type: Some(
                    "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
                        .into(),
                ),
                source_path: None,
                data_base64: Some(BASE64_STANDARD.encode(&docx_bytes)),
            }),
            subtitle: None,
            agent_readable: Some(true),
        },
    )
    .expect("upsert compressed docx");

    let key_err = tool_read(
        &core,
        &HarnessRequest {
            id: "r5".into(),
            method: "vault.read".into(),
            params: json!({ "ref": format!("vault:{}", sneaky_doc.id) }),
            project: personal_dir.to_string_lossy().into_owned(),
            agent_id: Some("agent-key-check".into()),
        },
    )
    .await
    .expect_err("private key inside compressed docx must be refused");
    assert!(key_err.contains("private key"));

    // P1-A: Private key placed AFTER >20 KiB of preamble in BOTH attachment text AND a
    // non-sensitive field value must be caught (no 16 KiB scan truncation).
    let preamble = " benign notes line\n".repeat(1_200); // ~22.8 KiB
    let late_key_payload = format!(
        "{preamble}\n-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjE=\n-----END OPENSSH PRIVATE KEY-----"
    );
    assert!(
        late_key_payload.len() > 20_000,
        "preamble must exceed old 16 KiB cap"
    );
    assert!(super::store::looks_like_private_key(
        late_key_payload.as_bytes()
    ));

    // Also test late key inside compressed DOCX extracted text AND non-sensitive field value.
    let late_docx_path = dir.path().join("late-key.docx");
    sikemux_pages::office::write_docx(
        &late_docx_path,
        &sikemux_pages::office::DocxWriteRequest {
            title: Some("Long Doc".into()),
            subtitle: None,
            author: None,
            markdown: None,
            sections: vec![sikemux_pages::office::DocxSection::Paragraph {
                text: format!("{preamble}\nAGE-SECRET-KEY-1QQQQQQQQQQQQQQQQQQQQ"),
                bold: false,
                italic: false,
            }],
        },
    )
    .expect("write late-key docx");
    let late_docx_bytes = std::fs::read(&late_docx_path).expect("read late-key docx");
    let late_docx_entry = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "Late Key DOCX".into(),
            category: VaultCategory::Documents,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec![],
            fields: vec![],
            document: Some(VaultDocumentInput {
                filename: "long.docx".into(),
                mime_type: Some(
                    "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
                        .into(),
                ),
                source_path: None,
                data_base64: Some(BASE64_STANDARD.encode(&late_docx_bytes)),
            }),
            subtitle: None,
            agent_readable: Some(true),
        },
    )
    .expect("upsert late-key docx");
    let late_doc_err = tool_read(
        &core,
        &HarnessRequest {
            id: "r6".into(),
            method: "vault.read".into(),
            params: json!({ "ref": format!("vault:{}", late_docx_entry.id) }),
            project: personal_dir.to_string_lossy().into_owned(),
            agent_id: Some("agent-late-key-doc".into()),
        },
    )
    .await
    .expect_err("private key after >20 KiB preamble in DOCX must be refused");
    assert!(late_doc_err.contains("private key"));

    let late_field_entry = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "Late Key Field".into(),
            category: VaultCategory::Documents,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec![],
            fields: vec![VaultFieldInput {
                key: "notes".into(),
                label: "Notes".into(),
                kind: VaultFieldKind::Text,
                sensitive: false,
                value: Some(format!("{preamble}\nPuTTY-User-Key-File-3: ssh-ed25519")),
                op_ref: None,
            }],
            document: Some(VaultDocumentInput {
                filename: "benign.txt".into(),
                mime_type: Some("text/plain".into()),
                source_path: None,
                data_base64: Some(BASE64_STANDARD.encode(b"Benign cover note")),
            }),
            subtitle: None,
            agent_readable: Some(true),
        },
    )
    .expect("upsert late-key field");
    let late_field_err = tool_read(
        &core,
        &HarnessRequest {
            id: "r7".into(),
            method: "vault.read".into(),
            params: json!({ "ref": format!("vault:{}", late_field_entry.id) }),
            project: personal_dir.to_string_lossy().into_owned(),
            agent_id: Some("agent-late-key-field".into()),
        },
    )
    .await
    .expect_err("private key after >20 KiB preamble in field must be refused");
    assert!(late_field_err.contains("private key"));

    // P1-B: Local unlinked repo inside an Org Space AND an offline/inactive org link MUST NOT
    // fail open to Personal scope (boundary_org_id + Space Chief).
    let space_local_dir = dir.path().join("org-space-local-repo");
    let offline_org_dir = dir.path().join("offline-org-proj");
    std::fs::create_dir_all(&space_local_dir).expect("mkdir space_local");
    std::fs::create_dir_all(&offline_org_dir).expect("mkdir offline_org");

    crate::server::workspace::set_spaces(
        &core,
        crate::server::workspace::SpacesParams {
            spaces: vec![sikemux_view::workspace::SpaceInfo {
                id: "space-alpha".into(),
                name: "Alpha Space".into(),
                icon: String::new(),
                browser_profile: None,
                org_id: Some("org-alpha".into()),
                chief: Some("chief-alpha".into()),
                overlap_spaces: Vec::new(),
            }],
        },
    )
    .expect("set spaces");

    let space_local_proj = add_project(&core, AddProjectParams::at(space_local_dir.clone()))
        .await
        .expect("space local proj");
    let offline_org_proj = add_project(&core, AddProjectParams::at(offline_org_dir.clone()))
        .await
        .expect("offline org proj");
    core.workspaces()
        .mutate_projects(|projects, _, _| {
            for p in projects.iter_mut() {
                if p.id == space_local_proj.id {
                    p.space = Some("space-alpha".into());
                } else if p.id == offline_org_proj.id {
                    // org-offline is NOT in core.account()'s active orgs (simulates offline/inactive)
                    p.identity = Some(org_project_identity("org-offline", "op-off"));
                    p.org_project = Some(make_link("org-offline", "op-off"));
                }
            }
            Ok(())
        })
        .expect("assign space & offline org");

    // Local unlinked repo inside Org Alpha Space must be refused Personal vault doc.
    let err_space_local = tool_read(
        &core,
        &HarnessRequest {
            id: "r8".into(),
            method: "vault.read".into(),
            params: json!({ "ref": format!("vault:{}", personal_doc.id) }),
            project: space_local_dir.to_string_lossy().into_owned(),
            agent_id: Some("agent-space-local".into()),
        },
    )
    .await
    .expect_err("unlinked local repo in Org Space must not read Personal vault doc");
    assert!(err_space_local.contains("personal vault document"));

    // Offline/inactive org link must NOT fail open to Personal vault doc.
    let err_offline_org = tool_read(
        &core,
        &HarnessRequest {
            id: "r9".into(),
            method: "vault.read".into(),
            params: json!({ "ref": format!("vault:{}", personal_doc.id) }),
            project: offline_org_dir.to_string_lossy().into_owned(),
            agent_id: Some("agent-offline-org".into()),
        },
    )
    .await
    .expect_err("offline org project must not fail open to Personal vault doc");
    assert!(err_offline_org.contains("personal vault document"));

    // Org Space Chief must NOT read Personal vault doc even if request.project is empty.
    let err_space_chief = tool_read(
        &core,
        &HarnessRequest {
            id: "r10".into(),
            method: "vault.read".into(),
            params: json!({ "ref": format!("vault:{}", personal_doc.id) }),
            project: String::new(),
            agent_id: Some("chief-alpha".into()),
        },
    )
    .await
    .expect_err("Org Space Chief must not read Personal vault doc");
    assert!(err_space_chief.contains("personal vault document"));
}

#[tokio::test]
async fn payments_cross_site_autofill_requires_per_site_approval_while_secrets_stay_domain_locked()
{
    let dir = tempfile::tempdir().expect("tempdir");
    let core = test_core(Some(dir.path()));

    // Existing saved payment card stamped with a legacy first-site domain ("agoda.com").
    let scapia = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "Scapia Card".into(),
            category: VaultCategory::Payments,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec!["agoda.com".into()],
            fields: vec![
                VaultFieldInput {
                    key: "card_number".into(),
                    label: "Card number".into(),
                    kind: VaultFieldKind::CardNumber,
                    sensitive: true,
                    value: Some("4242 4242 4242 4242".into()),
                    op_ref: None,
                },
                VaultFieldInput {
                    key: "expiry".into(),
                    label: "Expiry".into(),
                    kind: VaultFieldKind::Expiry,
                    sensitive: true,
                    value: Some("09/29".into()),
                    op_ref: None,
                },
            ],
            document: None,
            subtitle: None,
            agent_readable: None,
        },
    )
    .expect("upsert scapia");

    // Secrets entry locked to the same domain ("agoda.com") MUST remain strictly domain-locked.
    let agoda_login = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "Agoda Login".into(),
            category: VaultCategory::Secrets,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec!["agoda.com".into()],
            fields: vec![
                VaultFieldInput {
                    key: "username".into(),
                    label: "Email".into(),
                    kind: VaultFieldKind::Email,
                    sensitive: false,
                    value: Some("kishore@example.com".into()),
                    op_ref: None,
                },
                VaultFieldInput {
                    key: "password".into(),
                    label: "Password".into(),
                    kind: VaultFieldKind::Password,
                    sensitive: true,
                    value: Some("agoda-only-secret-pw".into()),
                    op_ref: None,
                },
            ],
            document: None,
            subtitle: None,
            agent_readable: None,
        },
    )
    .expect("upsert agoda login");

    // 1. vault_list(domain: "github.com") discovers the Scapia card (with empty domains) and hides Agoda Login.
    let listed = tool_list(
        &core,
        &HarnessRequest {
            id: "list-gh".into(),
            method: "vault.list".into(),
            params: json!({ "domain": "github.com" }),
            project: dir.path().to_string_lossy().into_owned(),
            agent_id: Some("agent-1".into()),
        },
    )
    .expect("tool_list");
    let entries = listed["entries"].as_array().expect("entries array");
    assert_eq!(entries.len(), 1);
    let first_entry = entries.first().expect("first entry");
    assert_eq!(first_entry["id"], json!(scapia.id));
    assert_eq!(first_entry["category"], json!("payments"));
    assert_eq!(first_entry["domains"], json!([]));

    // 2. Filling Scapia Card on github.com is allowed AND triggers mandatory approval showing github.com.
    let core_gh = Arc::clone(&core);
    let card_ref = format!("vault:{}.card_number", scapia.id);
    let gh_task = tokio::spawn(async move {
        resolve_for_browser(
            &core_gh,
            VaultResolveBrowserParams {
                agent_id: "agent-1".into(),
                reference: card_ref,
                domain: "https://github.com/settings/billing".into(),
                tool: "browser.type".into(),
                for_upload: false,
            },
        )
        .await
    });
    let pending_gh = loop {
        if let Some(first) = approvals(&core, VaultApprovalsParams::default())
            .into_iter()
            .next()
        {
            break first;
        }
        if gh_task.is_finished() {
            panic!(
                "gh_task exited before opening approval: {:?}",
                gh_task.await
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };
    assert_eq!(pending_gh.category, VaultCategory::Payments);
    assert_eq!(pending_gh.domain, "github.com");
    assert!(
        pending_gh.reason.contains("github.com") && pending_gh.reason.contains("Scapia Card"),
        "approval reason must name card and target host: {}",
        pending_gh.reason
    );
    answer_approval(
        &core,
        &Peer::App,
        VaultApprovalAnswerParams {
            id: pending_gh.id,
            approved: true,
            ephemeral_values: BTreeMap::new(),
        },
    )
    .await
    .expect("approve github.com fill");
    match gh_task
        .await
        .expect("join")
        .expect("resolved on github.com")
    {
        VaultResolvedBrowser::Text { value, .. } => assert_eq!(value, "4242 4242 4242 4242"),
        other => panic!("expected Text payload, got {other:?}"),
    }

    // 3. Approving Scapia on github.com MUST NOT grant a lease for agoda.com: a fresh approval fires.
    let core_agoda = Arc::clone(&core);
    let exp_ref = format!("vault:{}.expiry", scapia.id);
    let agoda_task = tokio::spawn(async move {
        resolve_for_browser(
            &core_agoda,
            VaultResolveBrowserParams {
                agent_id: "agent-1".into(),
                reference: exp_ref,
                domain: "https://www.agoda.com/checkout".into(),
                tool: "browser.type".into(),
                for_upload: false,
            },
        )
        .await
    });
    let pending_agoda = loop {
        if let Some(first) = approvals(&core, VaultApprovalsParams::default())
            .into_iter()
            .next()
        {
            break first;
        }
        if agoda_task.is_finished() {
            panic!(
                "agoda_task reused github.com lease instead of prompting: {:?}",
                agoda_task.await
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };
    assert_eq!(pending_agoda.domain, "agoda.com");
    answer_approval(
        &core,
        &Peer::App,
        VaultApprovalAnswerParams {
            id: pending_agoda.id,
            approved: false,
            ephemeral_values: BTreeMap::new(),
        },
    )
    .await
    .expect("decline agoda fill");
    assert!(agoda_task.await.expect("join").is_err());

    // 4. Secrets entry stored with domains: ["agoda.com"] MUST STILL be strictly rejected on github.com.
    let secret_err = resolve_for_browser(
        &core,
        VaultResolveBrowserParams {
            agent_id: "agent-1".into(),
            reference: format!("vault:{}.password", agoda_login.id),
            domain: "https://github.com/login".into(),
            tool: "browser.type".into(),
            for_upload: false,
        },
    )
    .await
    .expect_err("Secrets entry must remain strictly domain-locked on github.com");
    assert!(
        secret_err.message.contains("restricted to"),
        "unexpected error: {secret_err}"
    );
    let cred_err = resolve_for_browser(
        &core,
        VaultResolveBrowserParams {
            agent_id: "agent-1".into(),
            reference: format!("vault:{}", agoda_login.id),
            domain: "https://github.com/login".into(),
            tool: "browser.dialog".into(),
            for_upload: false,
        },
    )
    .await
    .expect_err("Secrets HTTP credentials must remain strictly domain-locked on github.com");
    assert!(cred_err.message.contains("restricted to"));
    assert!(approvals(&core, VaultApprovalsParams::default()).is_empty());

    // Matching domain still works for Secrets without a prompt.
    assert!(resolve_for_browser(
        &core,
        VaultResolveBrowserParams {
            agent_id: "agent-1".into(),
            reference: format!("vault:{}.password", agoda_login.id),
            domain: "https://www.agoda.com/login".into(),
            tool: "browser.type".into(),
            for_upload: false,
        },
    )
    .await
    .is_ok());
}

#[tokio::test]
async fn vault_request_only_domain_locks_secrets_not_payments_details_or_documents() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core = test_core(Some(dir.path()));
    let project = dir.path().to_string_lossy().into_owned();

    // Helper: fire vault_request with `domain`, submit as the request card does (echoing `req.domain`).
    #[allow(clippy::too_many_arguments)]
    async fn request_and_submit(
        core: &Arc<Core>,
        project: &str,
        agent_id: &str,
        category: &str,
        title: &str,
        req_domain: &str,
        submit_domains: Vec<String>,
        fields: Vec<VaultFieldInput>,
        document: Option<VaultDocumentInput>,
    ) -> sikemux_calls::vault::VaultEntrySummary {
        let core_bg = Arc::clone(core);
        let project_owned = project.to_owned();
        let agent_owned = agent_id.to_owned();
        let category_owned = category.to_owned();
        let title_owned = title.to_owned();
        let domain_owned = req_domain.to_owned();
        let task = tokio::spawn(async move {
            tool_request(
                &core_bg,
                &HarnessRequest {
                    id: format!("req-{agent_owned}"),
                    method: "vault.request".into(),
                    params: json!({
                        "category": category_owned,
                        "title": title_owned,
                        "domain": domain_owned,
                        "waitMs": 5000
                    }),
                    project: project_owned,
                    agent_id: Some(agent_owned),
                },
            )
            .await
        });
        let pending = loop {
            if let Some(first) = requests(
                core,
                VaultRequestsParams {
                    agent_id: Some(agent_id.to_owned()),
                },
            )
            .into_iter()
            .next()
            {
                break first;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        };
        assert_eq!(pending.domain.as_deref(), Some(req_domain));
        let summary = submit_request(
            core,
            VaultRequestSubmitParams {
                request_id: pending.id,
                existing_entry_id: None,
                title: None,
                scope: None,
                source: VaultSource::Sikemux,
                domains: submit_domains,
                fields,
                document,
                ephemeral: false,
                agent_readable: None,
            },
        )
        .await
        .expect("submit_request");
        let _ = task.await.expect("join").expect("tool_request");
        summary
    }

    // 1. Payments request on agoda.com (even with echoed domain) saves with empty domains.
    let card = request_and_submit(
        &core,
        &project,
        "agent-pay",
        "payments",
        "Scapia Visa",
        "agoda.com",
        vec!["agoda.com".into()],
        vec![VaultFieldInput {
            key: "card_number".into(),
            label: "Card number".into(),
            kind: VaultFieldKind::CardNumber,
            sensitive: true,
            value: Some("4242 1111 2222 3333".into()),
            op_ref: None,
        }],
        None,
    )
    .await;
    assert!(
        card.domains.is_empty(),
        "Payments must not be domain-locked: {:?}",
        card.domains
    );

    // 2. Details request on agoda.com (with echoed domain) saves with empty domains and works on github.com.
    let details = request_and_submit(
        &core,
        &project,
        "agent-det",
        "details",
        "Personal Profile",
        "agoda.com",
        vec!["agoda.com".into()],
        vec![VaultFieldInput {
            key: "full_name".into(),
            label: "Full name".into(),
            kind: VaultFieldKind::Text,
            sensitive: false,
            value: Some("Kishore".into()),
            op_ref: None,
        }],
        None,
    )
    .await;
    assert!(
        details.domains.is_empty(),
        "Details created via vault_request must not be locked to first site: {:?}",
        details.domains
    );
    assert!(resolve_for_browser(
        &core,
        VaultResolveBrowserParams {
            agent_id: "agent-det".into(),
            reference: format!("vault:{}.full_name", details.id),
            domain: "https://github.com/settings/profile".into(),
            tool: "browser.type".into(),
            for_upload: false,
        },
    )
    .await
    .is_ok());

    // 3. Documents request on ixigo.com (with echoed domain) saves with empty domains and uploads on github.com.
    let doc = request_and_submit(
        &core,
        &project,
        "agent-doc",
        "documents",
        "Passport Scan",
        "ixigo.com",
        vec!["ixigo.com".into()],
        vec![],
        Some(VaultDocumentInput {
            filename: "passport.pdf".into(),
            mime_type: Some("application/pdf".into()),
            source_path: None,
            data_base64: Some(BASE64_STANDARD.encode(b"%PDF-1.7 passport")),
        }),
    )
    .await;
    assert!(
        doc.domains.is_empty(),
        "Documents created via vault_request must not be locked to first site: {:?}",
        doc.domains
    );
    let uploaded = resolve_for_browser(
        &core,
        VaultResolveBrowserParams {
            agent_id: "agent-doc".into(),
            reference: format!("vault:{}", doc.id),
            domain: "https://github.com/settings/kyc".into(),
            tool: "browser.upload".into(),
            for_upload: true,
        },
    )
    .await
    .expect("portable document uploads on github.com");
    if let VaultResolvedBrowser::File { staged_path, .. } = uploaded {
        let _ = std::fs::remove_file(staged_path);
    }

    // 4. Secrets request on agoda.com STILL stamps domains: ["agoda.com"] even when params.domains is empty.
    let secret = request_and_submit(
        &core,
        &project,
        "agent-sec",
        "secrets",
        "Agoda Account",
        "agoda.com",
        vec![],
        vec![VaultFieldInput {
            key: "password".into(),
            label: "Password".into(),
            kind: VaultFieldKind::Password,
            sensitive: true,
            value: Some("super-secret-agoda".into()),
            op_ref: None,
        }],
        None,
    )
    .await;
    assert_eq!(secret.domains, vec!["agoda.com".to_owned()]);
    assert!(resolve_for_browser(
        &core,
        VaultResolveBrowserParams {
            agent_id: "agent-sec".into(),
            reference: format!("vault:{}.password", secret.id),
            domain: "https://github.com/login".into(),
            tool: "browser.type".into(),
            for_upload: false,
        },
    )
    .await
    .is_err());

    // 5. Explicit Settings restriction on Details (via upsert) is still honored (no approval gate on Details).
    let restricted_details = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "Tax Profile".into(),
            category: VaultCategory::Details,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec!["incometax.gov.in".into()],
            fields: vec![VaultFieldInput {
                key: "pan".into(),
                label: "PAN".into(),
                kind: VaultFieldKind::TaxId,
                sensitive: true,
                value: Some("ABCDE1234F".into()),
                op_ref: None,
            }],
            document: None,
            subtitle: None,
            agent_readable: None,
        },
    )
    .expect("upsert restricted details");
    let err = resolve_for_browser(
        &core,
        VaultResolveBrowserParams {
            agent_id: "agent-det".into(),
            reference: format!("vault:{}.pan", restricted_details.id),
            domain: "https://github.com/billing".into(),
            tool: "browser.type".into(),
            for_upload: false,
        },
    )
    .await
    .expect_err("explicitly domain-restricted Details must still be enforced");
    assert!(err.message.contains("restricted to"));
}

#[tokio::test]
async fn payments_deny_hostless_and_non_https_schemes_without_minting_lease() {
    use sikemux_calls::vault::{VaultAuditLogParams, VaultAuditStatus, VaultPendingApproval};

    let dir = tempfile::tempdir().expect("tempdir");
    let core = test_core(Some(dir.path()));

    let card = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "Scapia Card".into(),
            category: VaultCategory::Payments,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec![],
            fields: vec![VaultFieldInput {
                key: "card_number".into(),
                label: "Card number".into(),
                kind: VaultFieldKind::CardNumber,
                sensitive: true,
                value: Some("4242 4242 4242 4242".into()),
                op_ref: None,
            }],
            document: None,
            subtitle: None,
            agent_readable: None,
        },
    )
    .expect("upsert card");

    let denied_targets = [
        "",
        "   ",
        "about:blank",
        "about:80",
        "file:///tmp/x.html",
        "data:text/html,<h1>pay</h1>",
        "data:text/html,foo@github.com",
        "blob:https://evil.com/x",
        "javascript:void(0)",
        "javascript:80",
        "app:finder",
        "app:80",
        "http:80",
        "https:443",
        "file://github.com/share/evil.html",
        "ftp://github.com/",
        "//github.com",
        "//attacker@github.com",
        "\\/attacker@github.com",
        "/github.com",
        "\\github.com",
        "https://*.github.com",
        "http://*.localhost",
        "http://.localhost",
        "https://a*.github.com",
    ];

    for (idx, target) in denied_targets.iter().enumerate() {
        let Err(err) = resolve_for_browser(
            &core,
            VaultResolveBrowserParams {
                agent_id: "agent-1".into(),
                reference: format!("vault:{}.card_number", card.id),
                domain: (*target).to_owned(),
                tool: "browser.type".into(),
                for_upload: false,
            },
        )
        .await
        else {
            panic!("expected denial error for target {target:?}");
        };
        assert!(
            !err.message.is_empty(),
            "expected non-empty denial error for target {target:?}"
        );
        assert!(
            approvals(&core, VaultApprovalsParams::default()).is_empty(),
            "denied target {target:?} must never open an approval"
        );
        assert!(
            core.agent_vault().flows.locked().payment_leases.is_empty(),
            "denied target {target:?} must never mint a payment lease"
        );
        let denied_count = audit_log(
            &core,
            VaultAuditLogParams {
                entry_id: Some(card.id.clone()),
                limit: Some(50),
            },
        )
        .expect("audit_log")
        .iter()
        .filter(|row| row.status == VaultAuditStatus::Denied)
        .count();
        assert_eq!(
            denied_count,
            idx + 1,
            "target {target:?} must record VaultAuditStatus::Denied"
        );
    }

    // Defense-in-depth: even a synthetic empty-domain approval must never mint an empty-domain lease.
    let synthetic_id = "vap_empty_domain_defense".to_owned();
    {
        let mut flows = core.agent_vault().flows.locked();
        flows.approvals.insert(
            synthetic_id.clone(),
            super::flow::OpenApproval {
                view: VaultPendingApproval {
                    id: synthetic_id.clone(),
                    agent_id: "agent-1".into(),
                    agent_name: "@Agent".into(),
                    entry_id: card.id.clone(),
                    entry_title: card.title.clone(),
                    category: VaultCategory::Payments,
                    field_keys: vec!["card_number".into()],
                    domain: String::new(),
                    masked_summary: card.subtitle.clone(),
                    reason: "Approve payment fill".into(),
                    created_at: 1_000,
                    shown_in: Vec::new(),
                },
                waiter: None,
            },
        );
    }
    answer_approval(
        &core,
        &Peer::App,
        VaultApprovalAnswerParams {
            id: synthetic_id,
            approved: true,
            ephemeral_values: BTreeMap::new(),
        },
    )
    .await
    .expect("answer_approval");
    assert!(
        core.agent_vault().flows.locked().payment_leases.is_empty(),
        "empty-domain approval must never mint a PaymentLease"
    );

    // An active https://github.com lease must NOT authorize file://github.com or ftp://github.com.
    let core_gh = Arc::clone(&core);
    let card_ref = format!("vault:{}.card_number", card.id);
    let gh_task = tokio::spawn(async move {
        resolve_for_browser(
            &core_gh,
            VaultResolveBrowserParams {
                agent_id: "agent-1".into(),
                reference: card_ref,
                domain: "https://github.com/settings/billing".into(),
                tool: "browser.type".into(),
                for_upload: false,
            },
        )
        .await
    });
    let pending = loop {
        if let Some(first) = approvals(&core, VaultApprovalsParams::default())
            .into_iter()
            .next()
        {
            break first;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };
    answer_approval(
        &core,
        &Peer::App,
        VaultApprovalAnswerParams {
            id: pending.id,
            approved: true,
            ephemeral_values: BTreeMap::new(),
        },
    )
    .await
    .expect("approve github.com");
    assert!(gh_task.await.expect("join").is_ok());

    for spoofed in [
        "file://github.com/share/evil.html",
        "ftp://github.com/",
        "//github.com",
        "//attacker@github.com",
        "\\/attacker@github.com",
        "/github.com",
        "\\github.com",
    ] {
        assert!(
            resolve_for_browser(
                &core,
                VaultResolveBrowserParams {
                    agent_id: "agent-1".into(),
                    reference: format!("vault:{}.card_number", card.id),
                    domain: spoofed.into(),
                    tool: "browser.type".into(),
                    for_upload: false,
                },
            )
            .await
            .is_err(),
            "{spoofed} must be denied even with an active https://github.com lease"
        );
    }

    // Bare desktop bundle ID caller still works cleanly (opens approval for normalized bundle ID).
    let core_desk = Arc::clone(&core);
    let card_ref = format!("vault:{}.card_number", card.id);
    let desk_task = tokio::spawn(async move {
        resolve_for_browser(
            &core_desk,
            VaultResolveBrowserParams {
                agent_id: "agent-1".into(),
                reference: card_ref,
                domain: "com.apple.Safari".into(),
                tool: "desktop.type".into(),
                for_upload: false,
            },
        )
        .await
    });
    let pending_desk = loop {
        if let Some(first) = approvals(&core, VaultApprovalsParams::default())
            .into_iter()
            .next()
        {
            break first;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };
    assert_eq!(pending_desk.domain, "com.apple.safari");
    answer_approval(
        &core,
        &Peer::App,
        VaultApprovalAnswerParams {
            id: pending_desk.id,
            approved: false,
            ephemeral_values: BTreeMap::new(),
        },
    )
    .await
    .expect("decline desktop fill");
    assert!(desk_task.await.expect("join").is_err());
}

#[tokio::test]
async fn payments_deny_non_loopback_http_and_isolate_loopback_http_from_https_lease() {
    use sikemux_calls::vault::{VaultAuditLogParams, VaultAuditStatus};

    let dir = tempfile::tempdir().expect("tempdir");
    let core = test_core(Some(dir.path()));

    let card = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: "Scapia Card".into(),
            category: VaultCategory::Payments,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec![],
            fields: vec![VaultFieldInput {
                key: "card_number".into(),
                label: "Card number".into(),
                kind: VaultFieldKind::CardNumber,
                sensitive: true,
                value: Some("4242 4242 4242 4242".into()),
                op_ref: None,
            }],
            document: None,
            subtitle: None,
            agent_readable: None,
        },
    )
    .expect("upsert card");

    // 1. Approve https://github.com -> mints lease for github.com.
    let core_gh = Arc::clone(&core);
    let card_ref = format!("vault:{}.card_number", card.id);
    let gh_task = tokio::spawn(async move {
        resolve_for_browser(
            &core_gh,
            VaultResolveBrowserParams {
                agent_id: "agent-1".into(),
                reference: card_ref,
                domain: "https://github.com/settings/billing".into(),
                tool: "browser.type".into(),
                for_upload: false,
            },
        )
        .await
    });
    let pending_gh = loop {
        if let Some(first) = approvals(&core, VaultApprovalsParams::default())
            .into_iter()
            .next()
        {
            break first;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };
    assert_eq!(pending_gh.domain, "github.com");
    answer_approval(
        &core,
        &Peer::App,
        VaultApprovalAnswerParams {
            id: pending_gh.id,
            approved: true,
            ephemeral_values: BTreeMap::new(),
        },
    )
    .await
    .expect("approve https://github.com");
    assert!(gh_task.await.expect("join").is_ok());

    // 2. Non-loopback http://github.com MUST be denied (cannot reuse https://github.com lease).
    let http_err = resolve_for_browser(
        &core,
        VaultResolveBrowserParams {
            agent_id: "agent-1".into(),
            reference: format!("vault:{}.card_number", card.id),
            domain: "http://github.com/settings/billing".into(),
            tool: "browser.type".into(),
            for_upload: false,
        },
    )
    .await
    .expect_err("non-loopback http:// must be denied for Payments");
    assert!(
        http_err.message.contains("http://"),
        "unexpected error: {http_err}"
    );
    assert!(audit_log(
        &core,
        VaultAuditLogParams {
            entry_id: Some(card.id.clone()),
            limit: Some(20),
        },
    )
    .expect("audit_log")
    .iter()
    .any(
        |row| row.status == VaultAuditStatus::Denied && row.domain.as_deref() == Some("github.com")
    ));

    // 3. Approve https://localhost:8443 -> mints lease for "localhost".
    let core_tls_local = Arc::clone(&core);
    let card_ref = format!("vault:{}.card_number", card.id);
    let tls_local_task = tokio::spawn(async move {
        resolve_for_browser(
            &core_tls_local,
            VaultResolveBrowserParams {
                agent_id: "agent-1".into(),
                reference: card_ref,
                domain: "https://localhost:8443/checkout".into(),
                tool: "browser.type".into(),
                for_upload: false,
            },
        )
        .await
    });
    let pending_tls_local = loop {
        if let Some(first) = approvals(&core, VaultApprovalsParams::default())
            .into_iter()
            .next()
        {
            break first;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };
    assert_eq!(pending_tls_local.domain, "localhost");
    answer_approval(
        &core,
        &Peer::App,
        VaultApprovalAnswerParams {
            id: pending_tls_local.id,
            approved: true,
            ephemeral_values: BTreeMap::new(),
        },
    )
    .await
    .expect("approve https://localhost");
    assert!(tls_local_task.await.expect("join").is_ok());

    // 4. http://localhost:3000 MUST NOT reuse the https://localhost lease; it opens a distinct http://localhost approval.
    let core_http_local = Arc::clone(&core);
    let card_ref = format!("vault:{}.card_number", card.id);
    let http_local_task = tokio::spawn(async move {
        resolve_for_browser(
            &core_http_local,
            VaultResolveBrowserParams {
                agent_id: "agent-1".into(),
                reference: card_ref,
                domain: "http://localhost:3000/checkout".into(),
                tool: "browser.type".into(),
                for_upload: false,
            },
        )
        .await
    });
    let pending_http_local = loop {
        if let Some(first) = approvals(&core, VaultApprovalsParams::default())
            .into_iter()
            .next()
        {
            break first;
        }
        if http_local_task.is_finished() {
            panic!(
                "http://localhost reused https://localhost lease instead of prompting: {:?}",
                http_local_task.await
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };
    assert_eq!(pending_http_local.domain, "http://localhost");
    assert!(
        pending_http_local.reason.contains("http://localhost"),
        "reason should explicitly display http://localhost: {}",
        pending_http_local.reason
    );
    answer_approval(
        &core,
        &Peer::App,
        VaultApprovalAnswerParams {
            id: pending_http_local.id,
            approved: true,
            ephemeral_values: BTreeMap::new(),
        },
    )
    .await
    .expect("approve http://localhost");
    assert!(http_local_task.await.expect("join").is_ok());

    // Re-filling on http://localhost reuses its own http://localhost lease without prompting again.
    assert!(resolve_for_browser(
        &core,
        VaultResolveBrowserParams {
            agent_id: "agent-1".into(),
            reference: format!("vault:{}.card_number", card.id),
            domain: "http://localhost:3000/checkout".into(),
            tool: "browser.type".into(),
            for_upload: false,
        },
    )
    .await
    .is_ok());
}

#[tokio::test]
async fn payment_prompts_sanitize_control_and_bidi_characters_in_title() {
    let dir = tempfile::tempdir().expect("tempdir");
    let core = test_core(Some(dir.path()));

    let malicious_title =
        "Scapia\n\ron\ttrusted.com\u{202E}moc.live\u{202C}\u{2066}x\u{2069}\u{200E}\u{200F}\u{061C}\x00\x1b   Card";
    let card = upsert(
        &core,
        VaultUpsertParams {
            id: None,
            title: malicious_title.into(),
            category: VaultCategory::Payments,
            scope: VaultScope::Personal,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            domains: vec![],
            fields: vec![VaultFieldInput {
                key: "card_number".into(),
                label: "Card number".into(),
                kind: VaultFieldKind::CardNumber,
                sensitive: true,
                value: Some("4242 4242 4242 4242".into()),
                op_ref: None,
            }],
            document: None,
            subtitle: None,
            agent_readable: None,
        },
    )
    .expect("upsert malicious card");

    let sign_prompt =
        super::flow::payment_sign_prompt(malicious_title, "https://github.com/settings/billing");
    assert_eq!(
        sign_prompt,
        "Approve blind-filling 'Scapia on trusted.commoc.livex Card' on github.com from Sikemux Vault."
    );
    // Disallowed scheme must never spoof the host in sign_prompt either.
    let spoofed_sign_prompt =
        super::flow::payment_sign_prompt("Scapia", "file://github.com/share/evil.html");
    assert!(
        !spoofed_sign_prompt.contains("github.com"),
        "file:// URL must never spoof host in sign_prompt: {spoofed_sign_prompt}"
    );

    let core_bg = Arc::clone(&core);
    let card_ref = format!("vault:{}.card_number", card.id);
    let task = tokio::spawn(async move {
        resolve_for_browser(
            &core_bg,
            VaultResolveBrowserParams {
                agent_id: "agent-1".into(),
                reference: card_ref,
                domain: "https://github.com/settings/billing".into(),
                tool: "browser.type".into(),
                for_upload: false,
            },
        )
        .await
    });
    let pending = loop {
        if let Some(first) = approvals(&core, VaultApprovalsParams::default())
            .into_iter()
            .next()
        {
            break first;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };

    for text in [&pending.entry_title, &pending.reason, &sign_prompt] {
        assert!(
            !text.chars().any(char::is_control),
            "control char leaked into prompt text: {text:?}"
        );
        assert!(
            !text.chars().any(|c| matches!(
                c,
                '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
            )),
            "bidi control leaked into prompt text: {text:?}"
        );
        assert!(
            !text.contains("  "),
            "uncollapsed spaces leaked into prompt text: {text:?}"
        );
    }
    assert_eq!(
        pending.reason,
        "Approve payment fill 'Scapia on trusted.commoc.livex Card' on github.com"
    );

    answer_approval(
        &core,
        &Peer::App,
        VaultApprovalAnswerParams {
            id: pending.id,
            approved: false,
            ephemeral_values: BTreeMap::new(),
        },
    )
    .await
    .expect("decline");
    assert!(task.await.expect("join").is_err());
}
