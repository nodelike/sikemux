//! Focused tests for Wave 3B Passive Cited SaaS Ingestion:
//! - Adapter normalization & citation mapping across ALL 6 connectors (Slack, Notion, HubSpot,
//!   Stripe, Google Drive, Gmail) + ACL boundary preservation.
//! - Real async incremental HTTP sync & cursor advancement via local mock HTTP server.
//! - Incremental cursor idempotency, deduplication, in-place updates, and rate-limit backoff.
//! - Unconditional `external_untrusted` taint preservation & prompt-smuggling Unicode stripping.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use hyper::body::Incoming;
use hyper::header::{HeaderValue, CONTENT_TYPE};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::json;
use tokio::net::TcpListener;

use crate::server::memory::research::{load_topic_card_by_topic_key_conn, TOPIC_CARD_KIND};
use crate::server::memory::sources::{get_source_conn, TrustClass};
use crate::server::memory::test_connection;

use super::adapters::gmail::{
    normalize_gmail_message, RawGmailBody, RawGmailHeader, RawGmailMsg, RawGmailPayload,
};
use super::adapters::google_drive::{normalize_drive_file, DriveFile, DriveOwner, DrivePermission};
use super::adapters::hubspot::{normalize_hubspot_object, HubSpotObject};
use super::adapters::notion::{normalize_notion_object, NotionObject};
use super::adapters::slack::{normalize_slack_thread, SlackChannel, SlackMessage};
use super::adapters::stripe::{normalize_stripe_object, scrub_stripe_sensitive};
use super::adapters::{adapter_for, parse_rfc3339_ms};
use super::store::{
    load_cursor_conn, load_resource_acl_conn, persist_sync_batch_conn, record_cursor_failure_conn,
    resolve_record_destination,
};
use super::types::{
    AclPolicy, AclScope, AdapterError, NormalizedSaasRecord, SaasCitation, SaasConnectorKind,
    SecretToken, SyncBatch, SyncContext,
};

fn base_ctx(connector: SaasConnectorKind) -> SyncContext {
    SyncContext {
        connector,
        account_id: format!("acct-{}", connector.as_str()),
        credential: SecretToken::new("test-token-redacted"),
        owner_principal: "user:alice".to_owned(),
        default_org_id: Some("acme".to_owned()),
        default_project_store_key: None,
        allow_project_binding: false,
        cursor: None,
        max_items: 25,
        #[cfg(test)]
        api_base_override: None,
        workspace_domain: Some("acme.com".to_owned()),
        allowed_shared_ids: Vec::new(),
    }
}

#[test]
fn slack_normalization_preserves_public_private_and_dm_acls() {
    let ctx = base_ctx(SaasConnectorKind::Slack);

    // 1. Public channel -> org scope with canonical URL & external_id.
    let pub_chan = SlackChannel {
        id: "C100".to_owned(),
        name: "launch-readiness".to_owned(),
        is_private: false,
        is_im: false,
        is_mpim: false,
        is_archived: false,
        user: None,
    };
    let root = SlackMessage {
        ts: "1735000100.123456".to_owned(),
        thread_ts: None,
        user: Some("U_ALICE".to_owned()),
        text: "Shipped Q4 readiness checklist for ACME".to_owned(),
        reply_count: 1,
        subtype: None,
    };
    let reply = SlackMessage {
        ts: "1735000200.654321".to_owned(),
        thread_ts: Some("1735000100.123456".to_owned()),
        user: Some("U_BOB".to_owned()),
        text: "Confirmed latency targets met".to_owned(),
        reply_count: 0,
        subtype: None,
    };
    let rec = normalize_slack_thread(&ctx, &pub_chan, &root, &[reply], &[]).expect("public rec");
    assert_eq!(rec.citation.connector, SaasConnectorKind::Slack);
    assert_eq!(rec.citation.external_id, "C100:1735000100.123456");
    assert_eq!(
        rec.citation.canonical_url,
        "https://acme.com/archives/C100/p1735000100123456"
    );
    assert_eq!(rec.acl.scope, AclScope::Org);
    assert!(rec.acl.principals.contains(&"org:acme".to_owned()));
    assert_eq!(rec.org_id.as_deref(), Some("acme"));

    // 2. Private channel -> NEVER org scope; explicit member principals only.
    let priv_chan = SlackChannel {
        id: "G200".to_owned(),
        name: "exec-comp".to_owned(),
        is_private: true,
        is_im: false,
        is_mpim: false,
        is_archived: false,
        user: None,
    };
    let priv_rec = normalize_slack_thread(
        &ctx,
        &priv_chan,
        &root,
        &[],
        &["U_ALICE".to_owned(), "U_CAROL".to_owned()],
    )
    .expect("private rec");
    assert_eq!(priv_rec.acl.scope, AclScope::Personal);
    assert_eq!(priv_rec.org_id, None);
    assert_eq!(priv_rec.target_store_key.as_deref(), Some("personal"));
    assert!(!priv_rec
        .acl
        .principals
        .iter()
        .any(|p| p.starts_with("org:")));
    assert!(priv_rec
        .acl
        .principals
        .contains(&"slack_user:u_carol".to_owned()));
    let (dest_sk, dest_org) = resolve_record_destination(&priv_rec).expect("dest");
    assert_eq!(dest_sk, "personal");
    assert_eq!(dest_org, None);

    // 3. Direct message -> strictly Personal owner-only, NEVER org scope.
    let dm_chan = SlackChannel {
        id: "D300".to_owned(),
        name: String::new(),
        is_private: true,
        is_im: true,
        is_mpim: false,
        is_archived: false,
        user: Some("U_BOB".to_owned()),
    };
    let dm_rec = normalize_slack_thread(&ctx, &dm_chan, &root, &[], &[]).expect("dm rec");
    assert_eq!(dm_rec.acl.scope, AclScope::Personal);
    assert_eq!(dm_rec.org_id, None);
    assert_eq!(dm_rec.acl.principals, vec!["user:alice".to_owned()]);
}

#[test]
fn notion_normalization_fails_closed_unless_explicitly_shared() {
    let ctx = base_ctx(SaasConnectorKind::Notion);

    let ws_page = NotionObject {
        id: "pg-ws-1".to_owned(),
        object: "page".to_owned(),
        url: Some("https://www.notion.so/acme/Runbook-pgws1".to_owned()),
        last_edited_time: Some("2026-12-20T10:15:00Z".to_owned()),
        archived: false,
        in_trash: false,
        parent: json!({ "type": "database_id", "database_id": "db-1" }),
        properties: json!({
            "Name": { "type": "title", "title": [{ "plain_text": "Incident Runbook" }] }
        }),
        title: vec![],
        public_url: None,
        is_private: None,
        visibility: None,
    };
    let blocks = vec![json!({
        "type": "paragraph",
        "paragraph": { "rich_text": [{ "plain_text": "Page oncall via PagerDuty." }] }
    })];

    // P0 #2 fail-closed: real Notion private pages often report `parent.type == "workspace"` or
    // `"page_id"` or `"database_id"`. Without an explicit allowlist or `public_url`, they MUST
    // stay strictly `Personal`!
    for parent in [
        json!({ "type": "workspace", "workspace": true }),
        json!({ "type": "page_id", "page_id": "pg-parent-priv" }),
        json!({ "type": "database_id", "database_id": "db-1" }),
    ] {
        let mut unshared = ws_page.clone();
        unshared.parent = parent;
        let rec = normalize_notion_object(&ctx, &unshared, &blocks).expect("unshared notion page");
        assert_eq!(rec.acl.scope, AclScope::Personal);
        assert_eq!(rec.org_id, None);
        assert_eq!(rec.acl.principals, vec!["user:alice".to_owned()]);
    }

    // Explicitly allowlisting `db-1` promotes pages under `db-1` to Org scope.
    let mut shared_ctx = ctx.clone();
    shared_ctx.allowed_shared_ids = vec!["db-1".to_owned()];
    let ws_rec = normalize_notion_object(&shared_ctx, &ws_page, &blocks).expect("ws page");
    assert_eq!(ws_rec.citation.connector, SaasConnectorKind::Notion);
    assert_eq!(ws_rec.citation.external_id, "pg-ws-1");
    assert_eq!(
        ws_rec.citation.canonical_url,
        "https://www.notion.so/acme/Runbook-pgws1"
    );
    assert_eq!(
        ws_rec.citation.updated_at_ms,
        parse_rfc3339_ms("2026-12-20T10:15:00Z").unwrap()
    );
    assert_eq!(ws_rec.acl.scope, AclScope::Org);
    assert!(ws_rec.acl.principals.contains(&"org:acme".to_owned()));

    // A page with a live `public_url` also promotes to Org scope.
    let mut pub_page = ws_page.clone();
    pub_page.id = "pg-pub-2".to_owned();
    pub_page.parent = json!({ "type": "workspace", "workspace": true });
    pub_page.public_url = Some("https://acme.notion.site/Public-Spec".to_owned());
    let pub_rec = normalize_notion_object(&ctx, &pub_page, &blocks).expect("pub page");
    assert_eq!(pub_rec.acl.scope, AclScope::Org);
    assert!(pub_rec.acl.principals.contains(&"org:acme".to_owned()));
}

#[test]
fn hubspot_normalization_strips_raw_email_and_preserves_citations() {
    let ctx = base_ctx(SaasConnectorKind::HubSpot);
    let mut props = BTreeMap::new();
    props.insert(
        "dealname".to_owned(),
        Some("Enterprise Renewal 2027".to_owned()),
    );
    props.insert("amount".to_owned(), Some("120000".to_owned()));
    props.insert("dealstage".to_owned(), Some("contractsent".to_owned()));
    props.insert("email".to_owned(), Some("buyer@secret.example".to_owned()));
    props.insert(
        "hs_email".to_owned(),
        Some("hs_secret@secret.example".to_owned()),
    );
    props.insert(
        "work_email".to_owned(),
        Some("work@secret.example".to_owned()),
    );
    props.insert("Email".to_owned(), Some("cap@secret.example".to_owned()));
    props.insert(
        "API_SECRET".to_owned(),
        Some("super-secret-value".to_owned()),
    );
    props.insert(
        "user_password".to_owned(),
        Some("hunter2-secret".to_owned()),
    );
    props.insert(
        "hs_lastmodifieddate".to_owned(),
        Some("2026-12-21T08:00:00Z".to_owned()),
    );
    let obj = HubSpotObject {
        id: "98765".to_owned(),
        properties: props,
        updated_at: Some("2026-12-21T08:00:00Z".to_owned()),
        url: None,
    };
    let rec = normalize_hubspot_object(&ctx, "deals", "0-3", &obj).expect("hubspot deal");
    assert_eq!(rec.citation.connector, SaasConnectorKind::HubSpot);
    assert_eq!(rec.citation.external_id, "deals:98765");
    assert!(rec.citation.canonical_url.contains("hubspot.com"));
    assert_eq!(rec.acl.scope, AclScope::Org);
    assert!(rec.acl.principals.contains(&"org:acme".to_owned()));
    // Rule #15 & P2 #13: case-insensitive email/secret/password properties must NOT leak.
    for forbidden in [
        "buyer@secret.example",
        "hs_secret@secret.example",
        "work@secret.example",
        "cap@secret.example",
        "super-secret-value",
        "hunter2-secret",
    ] {
        assert!(!rec.body_text.contains(forbidden), "leaked {forbidden}");
    }
}

#[test]
fn stripe_normalization_enforces_billing_acl_and_scrubs_secrets_and_card_pans() {
    let ctx = base_ctx(SaasConnectorKind::Stripe);
    // Construct synthetic secret-shaped fixtures dynamically so secret scanners do not flag tests.
    let fake_live_key = format!("sk_{}", "live_000000000000000000000000");
    let fake_unreferenced_key = format!("sk_{}", "live_111111111111111111111111");
    let fake_whsec = format!("whsec_{}", "000000000000000000000000");
    let fake_rk = format!("rk_{}", "test_000000000000000000000000");
    let invoice = json!({
        "id": "in_123456",
        "number": format!("INV-2026-0042 {fake_live_key}"),
        "status": "paid",
        "amount_due": 49900,
        "amount_paid": 49900,
        "currency": "usd",
        "created": 1735000000,
        "hosted_invoice_url": "https://invoice.stripe.com/i/acct_1/in_123456",
        "customer": format!("cus_globex card 4242-4242-4242-4242 {fake_whsec}"),
        "card_cvc": "999",
        "raw_secret_key": fake_unreferenced_key
    });
    let rec = normalize_stripe_object(&ctx, "invoices", &invoice).expect("stripe invoice");
    assert_eq!(rec.citation.connector, SaasConnectorKind::Stripe);
    assert_eq!(rec.citation.external_id, "invoices:in_123456");
    assert_eq!(
        rec.citation.canonical_url,
        "https://invoice.stripe.com/i/acct_1/in_123456"
    );
    assert_eq!(rec.acl.scope, AclScope::Org);
    // Strict billing-only principal: NEVER grants general `org:acme` wildcard!
    assert!(rec.acl.principals.contains(&"org:acme:billing".to_owned()));
    assert!(!rec.acl.principals.contains(&"org:acme".to_owned()));
    // Secret keys & raw card PANs MUST be scrubbed and non-whitelisted fields omitted.
    assert!(!rec.body_text.contains(&fake_live_key));
    assert!(!rec.body_text.contains(&fake_whsec));
    assert!(!rec.body_text.contains("4242-4242-4242-4242"));
    assert!(!rec.body_text.contains("card_cvc"));
    assert!(rec.body_text.contains("[REDACTED_STRIPE_SECRET]"));
    assert!(rec.body_text.contains("[REDACTED_CARD_NUMBER]"));

    let scrubbed = scrub_stripe_sensitive(&format!("{fake_rk} 5555 4444 3333 2222"));
    assert!(!scrubbed.contains(&fake_rk));
    assert!(!scrubbed.contains("5555"));
}

#[test]
fn google_drive_normalization_enforces_private_direct_and_domain_acls() {
    let ctx = base_ctx(SaasConnectorKind::GoogleDrive);

    // 1. Private file -> Personal owner-only.
    let priv_file = DriveFile {
        id: "drv-priv-1".to_owned(),
        name: "My 1:1 Notes".to_owned(),
        mime_type: "application/vnd.google-apps.document".to_owned(),
        modified_time: Some("2026-12-22T12:00:00Z".to_owned()),
        web_view_link: Some("https://docs.google.com/document/d/drv-priv-1/edit".to_owned()),
        shared: false,
        drive_id: None,
        description: None,
        owners: vec![DriveOwner {
            display_name: Some("Alice".to_owned()),
        }],
        permissions: vec![],
    };
    let rec_priv = normalize_drive_file(&ctx, &priv_file, Some("Private career notes")).unwrap();
    assert_eq!(rec_priv.acl.scope, AclScope::Personal);
    assert_eq!(rec_priv.org_id, None);
    assert_eq!(rec_priv.acl.principals, vec!["user:alice".to_owned()]);

    // 2. Direct user share -> still Personal (explicit user principals, NEVER org-wide).
    let mut direct_file = priv_file.clone();
    direct_file.id = "drv-dir-2".to_owned();
    direct_file.shared = true;
    direct_file.permissions = vec![DrivePermission {
        kind: "user".to_owned(),
        role: "reader".to_owned(),
        email_address: Some("Bob@Acme.com".to_owned()),
        domain: None,
    }];
    let rec_dir = normalize_drive_file(&ctx, &direct_file, Some("Direct doc")).unwrap();
    assert_eq!(rec_dir.acl.scope, AclScope::Personal);
    assert_eq!(rec_dir.org_id, None);
    assert!(rec_dir
        .acl
        .principals
        .contains(&"user:bob@acme.com".to_owned()));
    assert!(!rec_dir.acl.principals.iter().any(|p| p.starts_with("org:")));

    // 3. Domain share for UNRELATED external domain -> fail-closed Personal!
    let mut ext_domain = priv_file.clone();
    ext_domain.id = "drv-ext-3".to_owned();
    ext_domain.shared = true;
    ext_domain.permissions = vec![DrivePermission {
        kind: "domain".to_owned(),
        role: "reader".to_owned(),
        email_address: None,
        domain: Some("other-company.io".to_owned()),
    }];
    let rec_ext = normalize_drive_file(&ctx, &ext_domain, Some("External partner doc")).unwrap();
    assert_eq!(rec_ext.acl.scope, AclScope::Personal);
    assert_eq!(rec_ext.org_id, None);

    // 4. Domain share matching workspace_domain -> Org scope.
    let mut org_domain = priv_file.clone();
    org_domain.id = "drv-org-4".to_owned();
    org_domain.shared = true;
    org_domain.permissions = vec![DrivePermission {
        kind: "domain".to_owned(),
        role: "reader".to_owned(),
        email_address: None,
        domain: Some("acme.com".to_owned()),
    }];
    let rec_org = normalize_drive_file(&ctx, &org_domain, Some("Company handbook")).unwrap();
    assert_eq!(rec_org.acl.scope, AclScope::Org);
    assert_eq!(rec_org.org_id.as_deref(), Some("acme"));
    assert!(rec_org.acl.principals.contains(&"org:acme".to_owned()));

    // 5. P1 #4: When workspace_domain is None, domain share MUST fail closed to Personal!
    let mut ctx_no_domain = ctx.clone();
    ctx_no_domain.workspace_domain = None;
    let rec_no_dom =
        normalize_drive_file(&ctx_no_domain, &org_domain, Some("Partner domain doc")).unwrap();
    assert_eq!(rec_no_dom.acl.scope, AclScope::Personal);
    assert_eq!(rec_no_dom.org_id, None);

    // 6. P1 #4: Shared Drive (`drive_id`) MUST fail closed unless explicitly allowlisted!
    let mut shared_drive_file = priv_file.clone();
    shared_drive_file.id = "drv-sd-5".to_owned();
    shared_drive_file.drive_id = Some("0A-exec-drive".to_owned());
    let rec_sd_denied =
        normalize_drive_file(&ctx, &shared_drive_file, Some("Exec shared drive doc")).unwrap();
    assert_eq!(rec_sd_denied.acl.scope, AclScope::Personal);
    assert_eq!(rec_sd_denied.org_id, None);

    let mut ctx_sd_allow = ctx.clone();
    ctx_sd_allow.allowed_shared_ids = vec!["0A-exec-drive".to_owned()];
    let rec_sd_ok = normalize_drive_file(
        &ctx_sd_allow,
        &shared_drive_file,
        Some("Allowed shared drive"),
    )
    .unwrap();
    assert_eq!(rec_sd_ok.acl.scope, AclScope::Org);
    assert!(rec_sd_ok.acl.principals.contains(&"org:acme".to_owned()));
}

#[test]
fn gmail_normalization_stays_strictly_personal_unless_explicitly_project_bound() {
    use base64::Engine as _;

    let encoded_body = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode("Your annual cloud renewal is scheduled for Jan 15.");
    let msg = RawGmailMsg {
        id: "msg-900".to_owned(),
        thread_id: "thr-900".to_owned(),
        internal_date: Some("1735100000000".to_owned()),
        label_ids: vec!["INBOX".to_owned()],
        snippet: "Annual renewal".to_owned(),
        payload: Some(RawGmailPayload {
            mime_type: "text/plain".to_owned(),
            headers: vec![
                RawGmailHeader {
                    name: "Subject".to_owned(),
                    value: "Cloud Renewal Confirmation".to_owned(),
                },
                RawGmailHeader {
                    name: "From".to_owned(),
                    value: "Billing Team <billing@vendor.example>".to_owned(),
                },
            ],
            body: Some(RawGmailBody {
                data: Some(encoded_body),
            }),
            parts: vec![],
        }),
    };

    // Default: even with default_org_id = Some("acme"), Gmail MUST stay strictly Personal!
    let ctx_org = base_ctx(SaasConnectorKind::Gmail);
    let rec = normalize_gmail_message(&ctx_org, &msg).expect("gmail rec");
    assert_eq!(rec.citation.connector, SaasConnectorKind::Gmail);
    assert_eq!(rec.citation.external_id, "thr-900:msg-900");
    assert_eq!(
        rec.citation.canonical_url,
        "https://mail.google.com/mail/u/0/#all/thr-900"
    );
    assert_eq!(rec.acl.scope, AclScope::Personal);
    assert_eq!(rec.org_id, None);
    assert_eq!(rec.acl.principals, vec!["user:alice".to_owned()]);
    // Rule #15: raw email address stripped from author label.
    assert_eq!(rec.citation.author.as_deref(), Some("Billing Team"));

    // Explicit project binding: lands in Project scope ONLY when opted in.
    let mut ctx_proj = base_ctx(SaasConnectorKind::Gmail);
    ctx_proj.allow_project_binding = true;
    ctx_proj.default_project_store_key = Some("proj-renewals".to_owned());
    let rec_proj = normalize_gmail_message(&ctx_proj, &msg).expect("gmail proj rec");
    assert_eq!(rec_proj.acl.scope, AclScope::Project);
    assert_eq!(rec_proj.target_store_key.as_deref(), Some("proj-renewals"));
}

#[test]
fn incremental_sync_deduplicates_updates_in_place_and_preserves_taint_and_backoff() {
    let mut conn = test_connection();
    let now = 1_735_200_000_000u64;

    // Include prompt-smuggling zero-width & bidi override characters in body.
    let dirty_body = "Deploy plan\u{200B} approved\u{202E} for Q1\u{E0041} rollout.";
    let record_v1 = NormalizedSaasRecord {
        citation: SaasCitation {
            connector: SaasConnectorKind::Notion,
            account_id: "notion-acct-1".to_owned(),
            external_id: "page:pg-100".to_owned(),
            canonical_url: "https://www.notion.so/acme/Deploy-pg100".to_owned(),
            title: "Q1 Deploy Plan".to_owned(),
            author: Some("Alice".to_owned()),
            updated_at_ms: now,
        },
        kind: "notion_page".to_owned(),
        body_text: dirty_body.to_owned(),
        acl: AclPolicy::org("acme", ["user:alice".to_owned()]),
        target_store_key: None,
        org_id: Some("acme".to_owned()),
        topic_key: "notion-q1-deploy".to_owned(),
        topic_title: "Q1 Deploy Plan".to_owned(),
        triggers: vec!["deploy".to_owned()],
        summary_claim: Some("Q1 deploy plan approved".to_owned()),
        extra_metadata: json!({ "objectType": "page" }),
    };

    // Run 1: initial ingest.
    let batch1 = SyncBatch {
        records: vec![record_v1.clone()],
        next_cursor: Some("2026-12-20T00:00:00Z".to_owned()),
        has_more: false,
    };
    let (rep1, _) = persist_sync_batch_conn(
        &mut conn,
        SaasConnectorKind::Notion,
        "notion-acct-1",
        "org:acme:wide",
        Some("acme"),
        &batch1,
        now,
    )
    .expect("run 1");
    assert_eq!(rep1.ingested, 1);
    assert_eq!(rep1.updated, 0);
    assert_eq!(rep1.deduplicated, 0);
    assert_eq!(rep1.cards_linked, 1);

    let cursor = load_cursor_conn(
        &conn,
        SaasConnectorKind::Notion,
        "notion-acct-1",
        "org:acme:wide",
    )
    .expect("cursor query")
    .expect("cursor exists");
    assert_eq!(cursor.cursor.as_deref(), Some("2026-12-20T00:00:00Z"));
    assert_eq!(cursor.items_ingested, 1);

    // Verify source is unconditionally ExternalUntrusted and smuggling Unicode is stripped.
    let source_id: String = conn
        .query_row(
            "SELECT source_id FROM saas_ingested_items WHERE external_id = 'page:pg-100'",
            [],
            |r| r.get(0),
        )
        .expect("ingested item");
    let src = get_source_conn(&conn, &source_id, Some("acme"))
        .expect("get source")
        .expect("source exists");
    assert_eq!(src.summary.trust_class, TrustClass::ExternalUntrusted);
    assert!(!src.raw_text.contains('\u{200B}'));
    assert!(!src.raw_text.contains('\u{202E}'));
    assert!(!src.raw_text.contains('\u{E0041}'));
    assert!(src
        .raw_text
        .contains("Deploy plan approved for Q1 rollout."));

    let acl = load_resource_acl_conn(&conn, "source", &source_id)
        .expect("acl query")
        .expect("acl exists");
    assert_eq!(acl.policy.scope, AclScope::Org);
    assert!(acl.policy.principals.contains(&"org:acme".to_owned()));

    let card_v1 = load_topic_card_by_topic_key_conn(&conn, "org:acme:wide", "notion-q1-deploy")
        .expect("card query")
        .expect("card exists");
    assert_eq!(card_v1.version, 1);

    // Run 2: repeat exact same batch -> 100% deduplicated, zero redundant writes!
    let (rep2, touched2) = persist_sync_batch_conn(
        &mut conn,
        SaasConnectorKind::Notion,
        "notion-acct-1",
        "org:acme:wide",
        Some("acme"),
        &batch1,
        now + 5_000,
    )
    .expect("run 2");
    assert_eq!(rep2.ingested, 0);
    assert_eq!(rep2.updated, 0);
    assert_eq!(rep2.deduplicated, 1);
    assert_eq!(rep2.cards_linked, 0);
    assert!(touched2.is_empty());

    let source_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM sources", [], |r| r.get(0))
        .unwrap();
    assert_eq!(source_count, 1);
    let card_v1_again =
        load_topic_card_by_topic_key_conn(&conn, "org:acme:wide", "notion-q1-deploy")
            .unwrap()
            .unwrap();
    assert_eq!(card_v1_again.version, 1);

    // Run 3: updated content under same (connector, account_id, external_id) -> in-place update!
    let mut record_v2 = record_v1;
    record_v2.body_text = "Deploy plan updated with canary stage.".to_owned();
    record_v2.citation.updated_at_ms = now + 10_000;
    let batch2 = SyncBatch {
        records: vec![record_v2],
        next_cursor: Some("2026-12-20T01:00:00Z".to_owned()),
        has_more: false,
    };
    let (rep3, _) = persist_sync_batch_conn(
        &mut conn,
        SaasConnectorKind::Notion,
        "notion-acct-1",
        "org:acme:wide",
        Some("acme"),
        &batch2,
        now + 10_000,
    )
    .expect("run 3");
    assert_eq!(rep3.ingested, 0);
    assert_eq!(rep3.updated, 1);
    assert_eq!(rep3.deduplicated, 0);

    let source_count_after: i64 = conn
        .query_row("SELECT COUNT(*) FROM sources", [], |r| r.get(0))
        .unwrap();
    assert_eq!(source_count_after, 1);
    let src_v2 = get_source_conn(&conn, &source_id, Some("acme"))
        .unwrap()
        .unwrap();
    assert!(src_v2.raw_text.contains("canary stage"));

    // Verify ACL-boundary topic-card partitioning: a Stripe billing record using the same base
    // topic_key MUST NOT merge onto the broader `org:acme` card!
    let billing_rec = NormalizedSaasRecord {
        citation: SaasCitation {
            connector: SaasConnectorKind::Stripe,
            account_id: "stripe-1".to_owned(),
            external_id: "invoices:in_99".to_owned(),
            canonical_url: "https://dashboard.stripe.com/invoices/in_99".to_owned(),
            title: "Stripe Invoice in_99".to_owned(),
            author: None,
            updated_at_ms: now + 15_000,
        },
        kind: "stripe_invoices".to_owned(),
        body_text: "Invoice paid $10,000".to_owned(),
        acl: AclPolicy::new(
            AclScope::Org,
            ["org:acme:billing".to_owned(), "user:cfo".to_owned()],
        ),
        target_store_key: None,
        org_id: Some("acme".to_owned()),
        topic_key: "notion-q1-deploy".to_owned(),
        topic_title: "Billing Deploy Costs".to_owned(),
        triggers: vec!["billing".to_owned()],
        summary_claim: Some("Billing invoice in_99".to_owned()),
        extra_metadata: json!({}),
    };
    let (rep_bill, _) = persist_sync_batch_conn(
        &mut conn,
        SaasConnectorKind::Stripe,
        "stripe-1",
        "org:acme:billing",
        Some("acme"),
        &SyncBatch {
            records: vec![billing_rec],
            next_cursor: Some("1735200015".to_owned()),
            has_more: false,
        },
        now + 15_000,
    )
    .expect("billing persist");
    assert_eq!(rep_bill.ingested, 1);
    let wide_card_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM entries WHERE kind = ?1 AND key = 'org:acme:wide'",
            [TOPIC_CARD_KIND],
            |r| r.get(0),
        )
        .unwrap();
    let billing_card_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM entries WHERE kind = ?1 AND key = 'org:acme:billing'",
            [TOPIC_CARD_KIND],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        wide_card_count, 1,
        "billing citation must NOT land in org:acme:wide"
    );
    assert_eq!(
        billing_card_count, 1,
        "restricted billing citation must isolate into org:acme:billing"
    );

    // Verify rate-limit Retry-After backoff persistence.
    let next_allowed = record_cursor_failure_conn(
        &conn,
        SaasConnectorKind::Notion,
        "notion-acct-1",
        "org:acme:wide",
        Some("acme"),
        Some(120_000),
        "rate limited (429)",
        now + 20_000,
    )
    .expect("record failure");
    assert_eq!(next_allowed, now + 140_000);
    let failed_cur = load_cursor_conn(
        &conn,
        SaasConnectorKind::Notion,
        "notion-acct-1",
        "org:acme:wide",
    )
    .unwrap()
    .unwrap();
    assert_eq!(failed_cur.consecutive_errors, 1);
    assert_eq!(failed_cur.next_allowed_at, now + 140_000);
}

/// Starts a tiny loopback HTTP server that routes requests using `handler` and returns its base URL.
async fn spawn_mock_http<F>(handler: F) -> String
where
    F: Fn(&str, &str) -> (StatusCode, Vec<(&'static str, &'static str)>, String)
        + Send
        + Sync
        + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let handler = Arc::new(handler);
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let h = Arc::clone(&handler);
            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<Incoming>| {
                    let h = Arc::clone(&h);
                    async move {
                        let path = req.uri().path().to_owned();
                        let query = req.uri().query().unwrap_or_default().to_owned();
                        let (status, headers, body) = h(&path, &query);
                        let mut resp = Response::new(reqwest::Body::from(body));
                        *resp.status_mut() = status;
                        resp.headers_mut()
                            .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
                        for (k, v) in headers {
                            if let (Ok(name), Ok(val)) = (
                                hyper::header::HeaderName::from_bytes(k.as_bytes()),
                                HeaderValue::from_str(v),
                            ) {
                                resp.headers_mut().insert(name, val);
                            }
                        }
                        Ok::<_, std::convert::Infallible>(resp)
                    }
                });
                let _ = http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), svc)
                    .await;
            });
        }
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn all_six_adapters_execute_real_incremental_http_sync_and_handle_rate_limits() {
    use base64::Engine as _;

    let hit_counts: Arc<Mutex<HashMap<String, usize>>> = Arc::new(Mutex::new(HashMap::new()));
    let hit_counts_srv = Arc::clone(&hit_counts);
    let gmail_body_b64 =
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode("Invoice #881 due next Friday.");

    let base_url = spawn_mock_http(move |path, _query| {
        {
            let mut m = hit_counts_srv.lock().unwrap();
            *m.entry(path.to_owned()).or_insert(0) += 1;
        }
        match path {
            // Slack
            "/slack/conversations.list" => (
                StatusCode::OK,
                vec![],
                json!({
                    "ok": true,
                    "channels": [
                        { "id": "C1", "name": "general", "is_private": false, "is_im": false, "is_mpim": false, "is_archived": false },
                        { "id": "D1", "name": "", "is_private": true, "is_im": true, "is_mpim": false, "is_archived": false, "user": "U2" }
                    ]
                })
                .to_string(),
            ),
            "/slack/conversations.history" => (
                StatusCode::OK,
                vec![],
                json!({
                    "ok": true,
                    "messages": [
                        { "ts": "1735000001.000100", "user": "U1", "text": "Slack HTTP sync works", "reply_count": 0 }
                    ]
                })
                .to_string(),
            ),
            // Rate-limited Slack mock
            "/slack-429/conversations.list" => (
                StatusCode::TOO_MANY_REQUESTS,
                vec![("retry-after", "45")],
                json!({ "ok": false, "error": "ratelimited" }).to_string(),
            ),
            // Notion
            "/notion/search" => (
                StatusCode::OK,
                vec![],
                json!({
                    "results": [{
                        "id": "n-1",
                        "object": "page",
                        "url": "https://notion.so/n-1",
                        "last_edited_time": "2026-12-25T10:00:00Z",
                        "archived": false,
                        "in_trash": false,
                        "parent": { "type": "workspace", "workspace": true },
                        "properties": {
                            "Name": { "type": "title", "title": [{ "plain_text": "Architecture Spec" }] }
                        }
                    }],
                    "has_more": false
                })
                .to_string(),
            ),
            "/notion/blocks/n-1/children" => (
                StatusCode::OK,
                vec![],
                json!({
                    "results": [{
                        "type": "paragraph",
                        "paragraph": { "rich_text": [{ "plain_text": "Passive sync architecture." }] }
                    }]
                })
                .to_string(),
            ),
            // HubSpot
            "/hubspot/crm/v3/objects/companies/search" => (
                StatusCode::OK,
                vec![],
                json!({
                    "results": [{
                        "id": "comp-1",
                        "updatedAt": "2026-12-25T11:00:00Z",
                        "properties": { "name": "Initech", "domain": "initech.example", "hs_lastmodifieddate": "2026-12-25T11:00:00Z" }
                    }]
                })
                .to_string(),
            ),
            p if p.starts_with("/hubspot/crm/v3/objects/") => {
                (StatusCode::OK, vec![], json!({ "results": [] }).to_string())
            }
            // Stripe
            "/stripe/v1/invoices" => (
                StatusCode::OK,
                vec![],
                json!({
                    "data": [{
                        "id": "in_live_1",
                        "number": "INV-1",
                        "status": "paid",
                        "amount_paid": 25000,
                        "currency": "usd",
                        "created": 1735100000,
                        "hosted_invoice_url": "https://invoice.stripe.com/i/in_live_1"
                    }],
                    "has_more": false
                })
                .to_string(),
            ),
            p if p.starts_with("/stripe/v1/") => (
                StatusCode::OK,
                vec![],
                json!({ "data": [], "has_more": false }).to_string(),
            ),
            // Google Drive
            "/drive/files" => (
                StatusCode::OK,
                vec![],
                json!({
                    "files": [{
                        "id": "file-1",
                        "name": "Q1 Roadmap",
                        "mimeType": "application/vnd.google-apps.document",
                        "modifiedTime": "2026-12-25T12:00:00Z",
                        "webViewLink": "https://docs.google.com/document/d/file-1/edit",
                        "shared": false,
                        "owners": [{ "displayName": "Alice" }],
                        "permissions": []
                    }]
                })
                .to_string(),
            ),
            "/drive/files/file-1/export" => (
                StatusCode::OK,
                vec![],
                "Q1 Roadmap priorities: reliability and speed.".to_owned(),
            ),
            // Gmail
            "/gmail/profile" => (
                StatusCode::OK,
                vec![],
                json!({ "historyId": "9001" }).to_string(),
            ),
            "/gmail/messages" => (
                StatusCode::OK,
                vec![],
                json!({ "messages": [{ "id": "m-1" }] }).to_string(),
            ),
            "/gmail/messages/m-1" => (
                StatusCode::OK,
                vec![],
                json!({
                    "id": "m-1",
                    "threadId": "t-1",
                    "internalDate": "1735100500000",
                    "labelIds": ["INBOX"],
                    "snippet": "Invoice #881",
                    "payload": {
                        "mimeType": "text/plain",
                        "headers": [
                            { "name": "Subject", "value": "Invoice #881" },
                            { "name": "From", "value": "Acme Cloud <billing@acme-cloud.example>" }
                        ],
                        "body": { "data": gmail_body_b64 }
                    }
                })
                .to_string(),
            ),
            other => (
                StatusCode::NOT_FOUND,
                vec![],
                json!({ "error": format!("unmocked path {other}") }).to_string(),
            ),
        }
    })
    .await;

    let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
    let http = reqwest::Client::new();

    // 1. Slack
    let mut ctx = base_ctx(SaasConnectorKind::Slack);
    ctx.api_base_override = Some(format!("{base_url}/slack"));
    let batch = adapter_for(SaasConnectorKind::Slack)
        .fetch_incremental(&http, &ctx)
        .await
        .expect("slack sync");
    assert_eq!(batch.records.len(), 2);
    assert!(batch.next_cursor.is_some());
    assert!(batch
        .records
        .iter()
        .any(|r| r.acl.scope == AclScope::Org && r.citation.external_id.starts_with("C1:")));
    assert!(batch
        .records
        .iter()
        .any(|r| r.acl.scope == AclScope::Personal && r.citation.external_id.starts_with("D1:")));

    // Slack 429 rate-limit check
    ctx.api_base_override = Some(format!("{base_url}/slack-429"));
    let err = adapter_for(SaasConnectorKind::Slack)
        .fetch_incremental(&http, &ctx)
        .await
        .expect_err("must rate limit");
    match err {
        AdapterError::RateLimited { retry_after_ms, .. } => assert_eq!(retry_after_ms, 45_000),
        other => panic!("expected RateLimited, got {other:?}"),
    }

    // 2. Notion
    let mut ctx = base_ctx(SaasConnectorKind::Notion);
    ctx.api_base_override = Some(format!("{base_url}/notion"));
    let batch = adapter_for(SaasConnectorKind::Notion)
        .fetch_incremental(&http, &ctx)
        .await
        .expect("notion sync");
    assert_eq!(batch.records.len(), 1);
    // P0 #2: workspace-parent Notion page without allowlist fails closed to Personal.
    assert_eq!(batch.records[0].acl.scope, AclScope::Personal);
    assert!(batch
        .next_cursor
        .as_deref()
        .is_some_and(|c| c.contains("2026-12-25T10:00:00Z")));

    // 3. HubSpot
    let mut ctx = base_ctx(SaasConnectorKind::HubSpot);
    ctx.api_base_override = Some(format!("{base_url}/hubspot"));
    let batch = adapter_for(SaasConnectorKind::HubSpot)
        .fetch_incremental(&http, &ctx)
        .await
        .expect("hubspot sync");
    assert_eq!(batch.records.len(), 1);
    assert_eq!(batch.records[0].citation.external_id, "companies:comp-1");

    // 4. Stripe
    let mut ctx = base_ctx(SaasConnectorKind::Stripe);
    ctx.api_base_override = Some(format!("{base_url}/stripe"));
    let batch = adapter_for(SaasConnectorKind::Stripe)
        .fetch_incremental(&http, &ctx)
        .await
        .expect("stripe sync");
    assert_eq!(batch.records.len(), 1);
    assert_eq!(
        batch.records[0].target_store_key.as_deref(),
        Some("org:acme:billing")
    );
    assert!(batch.records[0]
        .acl
        .principals
        .contains(&"org:acme:billing".to_owned()));

    // 5. Google Drive
    let mut ctx = base_ctx(SaasConnectorKind::GoogleDrive);
    ctx.api_base_override = Some(format!("{base_url}/drive"));
    let batch = adapter_for(SaasConnectorKind::GoogleDrive)
        .fetch_incremental(&http, &ctx)
        .await
        .expect("drive sync");
    assert_eq!(batch.records.len(), 1);
    assert_eq!(batch.records[0].acl.scope, AclScope::Personal);
    assert!(batch.records[0].body_text.contains("reliability and speed"));

    // 6. Gmail
    let mut ctx = base_ctx(SaasConnectorKind::Gmail);
    ctx.api_base_override = Some(format!("{base_url}/gmail"));
    let batch = adapter_for(SaasConnectorKind::Gmail)
        .fetch_incremental(&http, &ctx)
        .await
        .expect("gmail sync");
    assert_eq!(batch.records.len(), 1);
    assert!(batch
        .next_cursor
        .as_deref()
        .is_some_and(|c| c.contains("9001")));
    assert_eq!(batch.records[0].acl.scope, AclScope::Personal);
}

#[test]
fn cross_principal_identical_content_never_aliases_or_overwrites_acl() {
    let mut conn = test_connection();
    let now = 1_735_400_000_000u64;
    let identical_body = "Quarterly board deck revenue forecast 2027 — identical bytes.";

    let alice_rec = NormalizedSaasRecord {
        citation: SaasCitation {
            connector: SaasConnectorKind::Gmail,
            account_id: "gmail-alice".to_owned(),
            external_id: "thr-a:msg-a".to_owned(),
            canonical_url: "https://mail.google.com/mail/u/0/#all/thr-a".to_owned(),
            title: "Alice Deck".to_owned(),
            author: Some("Alice".to_owned()),
            updated_at_ms: now,
        },
        kind: "gmail_message".to_owned(),
        body_text: identical_body.to_owned(),
        acl: AclPolicy::personal("user:alice"),
        target_store_key: Some("personal".to_owned()),
        org_id: None,
        topic_key: "board-deck".to_owned(),
        topic_title: "Alice Board Deck".to_owned(),
        triggers: vec!["board".to_owned()],
        summary_claim: Some("Alice forecast".to_owned()),
        extra_metadata: json!({}),
    };

    let bob_rec = NormalizedSaasRecord {
        citation: SaasCitation {
            connector: SaasConnectorKind::Gmail,
            account_id: "gmail-bob".to_owned(),
            external_id: "thr-b:msg-b".to_owned(),
            canonical_url: "https://mail.google.com/mail/u/0/#all/thr-b".to_owned(),
            title: "Bob Deck".to_owned(),
            author: Some("Bob".to_owned()),
            updated_at_ms: now + 1000,
        },
        kind: "gmail_message".to_owned(),
        body_text: identical_body.to_owned(),
        acl: AclPolicy::personal("user:bob"),
        target_store_key: Some("personal".to_owned()),
        org_id: None,
        topic_key: "board-deck".to_owned(),
        topic_title: "Bob Board Deck".to_owned(),
        triggers: vec!["board".to_owned()],
        summary_claim: Some("Bob forecast".to_owned()),
        extra_metadata: json!({}),
    };

    persist_sync_batch_conn(
        &mut conn,
        SaasConnectorKind::Gmail,
        "gmail-alice",
        "personal",
        None,
        &SyncBatch {
            records: vec![alice_rec],
            next_cursor: Some("1".to_owned()),
            has_more: false,
        },
        now,
    )
    .expect("alice ingest");

    persist_sync_batch_conn(
        &mut conn,
        SaasConnectorKind::Gmail,
        "gmail-bob",
        "personal",
        None,
        &SyncBatch {
            records: vec![bob_rec],
            next_cursor: Some("1".to_owned()),
            has_more: false,
        },
        now + 1000,
    )
    .expect("bob ingest");

    let alice_sid: String = conn
        .query_row(
            "SELECT source_id FROM saas_ingested_items WHERE account_id = 'gmail-alice'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let bob_sid: String = conn
        .query_row(
            "SELECT source_id FROM saas_ingested_items WHERE account_id = 'gmail-bob'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_ne!(
        alice_sid, bob_sid,
        "identical bytes from two principals MUST NOT alias onto the same source_id"
    );

    let alice_acl = load_resource_acl_conn(&conn, "source", &alice_sid)
        .unwrap()
        .unwrap();
    let bob_acl = load_resource_acl_conn(&conn, "source", &bob_sid)
        .unwrap()
        .unwrap();
    assert_eq!(alice_acl.policy.principals, vec!["user:alice".to_owned()]);
    assert_eq!(bob_acl.policy.principals, vec!["user:bob".to_owned()]);
}

#[test]
fn acl_narrowing_on_resync_prunes_and_retires_stale_org_topic_card() {
    let mut conn = test_connection();
    let now = 1_735_410_000_000u64;

    let mut rec = NormalizedSaasRecord {
        citation: SaasCitation {
            connector: SaasConnectorKind::GoogleDrive,
            account_id: "drive-alice".to_owned(),
            external_id: "drv-narrow-1".to_owned(),
            canonical_url: "https://docs.google.com/document/d/drv-narrow-1/edit".to_owned(),
            title: "Org Budget Draft".to_owned(),
            author: Some("Alice".to_owned()),
            updated_at_ms: now,
        },
        kind: "google_drive_file".to_owned(),
        body_text: "Budget draft shared with org initially.".to_owned(),
        acl: AclPolicy::org("acme", ["user:alice".to_owned()]),
        target_store_key: None,
        org_id: Some("acme".to_owned()),
        topic_key: "drive-budget".to_owned(),
        topic_title: "Org Budget Draft".to_owned(),
        triggers: vec!["budget".to_owned()],
        summary_claim: Some("Budget draft v1".to_owned()),
        extra_metadata: json!({}),
    };

    persist_sync_batch_conn(
        &mut conn,
        SaasConnectorKind::GoogleDrive,
        "drive-alice",
        "org:acme:wide",
        Some("acme"),
        &SyncBatch {
            records: vec![rec.clone()],
            next_cursor: Some("c1".to_owned()),
            has_more: false,
        },
        now,
    )
    .expect("initial org ingest");
    assert!(
        load_topic_card_by_topic_key_conn(&conn, "org:acme:wide", "drive-budget")
            .unwrap()
            .is_some()
    );

    // Narrow ACL from org -> personal and re-sync same external_id.
    rec.acl = AclPolicy::personal("user:alice");
    rec.target_store_key = Some("personal".to_owned());
    rec.org_id = None;
    rec.citation.updated_at_ms = now + 5_000;

    persist_sync_batch_conn(
        &mut conn,
        SaasConnectorKind::GoogleDrive,
        "drive-alice",
        "personal",
        None,
        &SyncBatch {
            records: vec![rec],
            next_cursor: Some("c2".to_owned()),
            has_more: false,
        },
        now + 5_000,
    )
    .expect("narrowed resync");

    // Stale broader-ACL org card MUST be retired (deleted_at_ms set, claims/refs empty, ACL dropped)
    // so org callers can never find or read it!
    let org_card = load_topic_card_by_topic_key_conn(&conn, "org:acme:wide", "drive-budget")
        .unwrap()
        .expect("tombstone card row");
    assert!(
        org_card.deleted_at_ms.is_some(),
        "stale broader org card must be retired when ACL narrows"
    );
    assert!(org_card.source_refs.is_empty());
    assert!(org_card.claims.is_empty());
    assert!(
        load_resource_acl_conn(&conn, "topic_card", &org_card.card_id)
            .unwrap()
            .is_none()
    );
    let live_personal_cards: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM entries
             WHERE key = 'personal' AND kind = ?1 AND deleted_at_ms IS NULL",
            [TOPIC_CARD_KIND],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        live_personal_cards, 1,
        "new narrowed personal card must exist"
    );
}

#[test]
fn delete_source_archived_collision_rekey_and_atomic_rollback_behave_cleanly() {
    use crate::server::memory::sources::delete_source_conn;
    use crate::server::memory::test_db;

    let mut db = test_db();
    let now = 1_735_420_000_000u64;

    let rec = NormalizedSaasRecord {
        citation: SaasCitation {
            connector: SaasConnectorKind::Slack,
            account_id: "slack-1".to_owned(),
            external_id: "C1:1735000010.0001".to_owned(),
            canonical_url: "https://acme.slack.com/archives/C1/p17350000100001".to_owned(),
            title: "Slack Thread".to_owned(),
            author: Some("U1".to_owned()),
            updated_at_ms: now,
        },
        kind: "slack_thread".to_owned(),
        body_text: "Original thread text for delete and rekey test.".to_owned(),
        acl: AclPolicy::new(AclScope::Project, ["user:alice".to_owned()]),
        target_store_key: Some("proj-old".to_owned()),
        org_id: Some("old-org".to_owned()),
        topic_key: "slack-c1".to_owned(),
        topic_title: "Slack C1".to_owned(),
        triggers: vec!["slack".to_owned()],
        summary_claim: Some("Thread summary".to_owned()),
        extra_metadata: json!({}),
    };

    persist_sync_batch_conn(
        db.connection_mut(),
        SaasConnectorKind::Slack,
        "slack-1",
        "proj-old",
        Some("old-org"),
        &SyncBatch {
            records: vec![rec.clone()],
            next_cursor: Some("cur-1".to_owned()),
            has_more: false,
        },
        now,
    )
    .expect("ingest");

    // 1. P1 #7: rekey_store updates org_id on v5 tables.
    db.rekey_store("proj-old", "proj-new", Some(Some("new-org")))
        .expect("rekey");
    let rekeyed_org: Option<String> = db
        .connection()
        .query_row(
            "SELECT org_id FROM saas_sync_cursors WHERE connector = 'slack' AND account_id = 'slack-1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rekeyed_org.as_deref(), Some("new-org"));
    let rekeyed_item_org: Option<String> = db
        .connection()
        .query_row(
            "SELECT org_id FROM saas_ingested_items WHERE external_id = 'C1:1735000010.0001'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rekeyed_item_org.as_deref(), Some("new-org"));

    // 2. P2 #11: Archiving the source row allows clean re-ingestion of identical content!
    let sid: String = db
        .connection()
        .query_row(
            "SELECT source_id FROM saas_ingested_items WHERE external_id = 'C1:1735000010.0001'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    db.connection()
        .execute(
            "UPDATE sources SET archived_at = ?2 WHERE source_id = ?1",
            rusqlite::params![sid, (now + 1_000) as i64],
        )
        .unwrap();
    let mut reingest = rec.clone();
    reingest.acl = AclPolicy::new(AclScope::Project, ["user:alice".to_owned()]);
    reingest.target_store_key = Some("proj-new".to_owned());
    reingest.org_id = Some("new-org".to_owned());
    persist_sync_batch_conn(
        db.connection_mut(),
        SaasConnectorKind::Slack,
        "slack-1",
        "proj-new",
        Some("new-org"),
        &SyncBatch {
            records: vec![reingest.clone()],
            next_cursor: Some("cur-2".to_owned()),
            has_more: false,
        },
        now + 2_000,
    )
    .expect("archived source recovery must succeed");

    let new_sid: String = db
        .connection()
        .query_row(
            "SELECT source_id FROM saas_ingested_items WHERE external_id = 'C1:1735000010.0001'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_ne!(new_sid, sid);

    // 3. P1 #7: delete_source_conn cleans up saas_ingested_items & research_acls.
    let deleted =
        delete_source_conn(db.connection_mut(), &new_sid, Some("new-org")).expect("delete");
    assert!(deleted);
    let remaining_items: i64 = db
        .connection()
        .query_row(
            "SELECT COUNT(*) FROM saas_ingested_items WHERE source_id = ?1",
            [&new_sid],
            |r| r.get(0),
        )
        .unwrap();
    let remaining_acls: i64 = db
        .connection()
        .query_row(
            "SELECT COUNT(*) FROM research_acls WHERE resource_kind = 'source' AND resource_id = ?1",
            [&new_sid],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(remaining_items, 0);
    assert_eq!(remaining_acls, 0);

    // 4. P2 #11: Atomic batch rollback — failing 2nd record leaves ZERO rows from 1st record!
    let mut bad_rec = reingest.clone();
    bad_rec.citation.external_id = "C1:bad".to_owned();
    bad_rec.acl = AclPolicy {
        scope: AclScope::Org,
        principals: vec![], // invalid empty principals -> resolve_record_destination fails
    };
    let mut good_rec = reingest;
    good_rec.citation.external_id = "C1:good-must-rollback".to_owned();
    let err = persist_sync_batch_conn(
        db.connection_mut(),
        SaasConnectorKind::Slack,
        "slack-1",
        "proj-new",
        Some("new-org"),
        &SyncBatch {
            records: vec![good_rec, bad_rec],
            next_cursor: Some("cur-rolled-back".to_owned()),
            has_more: false,
        },
        now + 3_000,
    );
    assert!(err.is_err());
    let rolled_back_items: i64 = db
        .connection()
        .query_row(
            "SELECT COUNT(*) FROM saas_ingested_items WHERE external_id = 'C1:good-must-rollback'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        rolled_back_items, 0,
        "failed batch must roll back atomically"
    );
    let cur = load_cursor_conn(
        db.connection(),
        SaasConnectorKind::Slack,
        "slack-1",
        "proj-new",
    )
    .unwrap()
    .unwrap();
    assert_eq!(cur.cursor.as_deref(), Some("cur-2"));
}

#[tokio::test]
async fn adapter_cursors_do_not_advance_past_partial_pages_or_subfetch_errors() {
    use base64::Engine as _;

    let gmail_body_b64 =
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode("Valid message body.");

    let base_url = spawn_mock_http(move |path, _query| match path {
        // Stripe: invoices returns has_more = true with 2 items, subscriptions has 1 item
        "/stripe-partial/v1/invoices" => (
            StatusCode::OK,
            vec![],
            json!({
                "data": [
                    { "id": "in_2", "number": "INV-2", "status": "paid", "created": 1735200000 },
                    { "id": "in_1", "number": "INV-1", "status": "paid", "created": 1735100000 }
                ],
                "has_more": true
            })
            .to_string(),
        ),
        "/stripe-partial/v1/subscriptions" => (
            StatusCode::OK,
            vec![],
            json!({
                "data": [{ "id": "sub_1", "status": "active", "created": 1735150000 }],
                "has_more": false
            })
            .to_string(),
        ),
        p if p.starts_with("/stripe-partial/v1/") => (
            StatusCode::OK,
            vec![],
            json!({ "data": [], "has_more": false }).to_string(),
        ),
        // Gmail: page 1 has nextPageToken + one deleted 404 message and one valid message
        "/gmail-partial/profile" => (
            StatusCode::OK,
            vec![],
            json!({ "historyId": "5000" }).to_string(),
        ),
        "/gmail-partial/messages" => (
            StatusCode::OK,
            vec![],
            json!({
                "messages": [{ "id": "m-deleted" }, { "id": "m-ok" }],
                "nextPageToken": "page-tok-2"
            })
            .to_string(),
        ),
        "/gmail-partial/messages/m-deleted" => (
            StatusCode::NOT_FOUND,
            vec![],
            json!({ "error": { "code": 404, "message": "Not Found" } }).to_string(),
        ),
        "/gmail-partial/messages/m-ok" => (
            StatusCode::OK,
            vec![],
            json!({
                "id": "m-ok",
                "threadId": "t-ok",
                "internalDate": "1735100500000",
                "labelIds": ["INBOX"],
                "snippet": "Valid",
                "payload": {
                    "mimeType": "text/plain",
                    "headers": [{ "name": "Subject", "value": "Valid Subject" }],
                    "body": { "data": gmail_body_b64 }
                }
            })
            .to_string(),
        ),
        // Google Drive: export returns 500 -> must fail transiently, NOT swallow & advance cursor!
        "/drive-err/files" => (
            StatusCode::OK,
            vec![],
            json!({
                "files": [{
                    "id": "file-err",
                    "name": "Doc",
                    "mimeType": "application/vnd.google-apps.document",
                    "modifiedTime": "2026-12-25T12:00:00Z",
                    "shared": false,
                    "owners": [],
                    "permissions": []
                }]
            })
            .to_string(),
        ),
        "/drive-err/files/file-err/export" => (
            StatusCode::INTERNAL_SERVER_ERROR,
            vec![],
            "upstream failure".to_owned(),
        ),
        // Notion: blocks.children returns 500 -> must fail transiently!
        "/notion-err/search" => (
            StatusCode::OK,
            vec![],
            json!({
                "results": [{
                    "id": "n-err",
                    "object": "page",
                    "url": "https://notion.so/n-err",
                    "last_edited_time": "2026-12-25T10:00:00Z",
                    "archived": false,
                    "in_trash": false,
                    "parent": { "type": "workspace", "workspace": true },
                    "properties": {
                        "Name": { "type": "title", "title": [{ "plain_text": "Spec" }] }
                    }
                }],
                "has_more": false
            })
            .to_string(),
        ),
        "/notion-err/blocks/n-err/children" => (
            StatusCode::INTERNAL_SERVER_ERROR,
            vec![],
            "notion error".to_owned(),
        ),
        other => (
            StatusCode::NOT_FOUND,
            vec![],
            json!({ "error": format!("unmocked {other}") }).to_string(),
        ),
    })
    .await;

    let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
    let http = reqwest::Client::new();

    // 1. Stripe partial pagination: max_items=1 stops during `invoices`, preserves starting_after,
    //    and does NOT advance watermark_sec for `invoices` or `subscriptions`!
    let mut ctx = base_ctx(SaasConnectorKind::Stripe);
    ctx.max_items = 1;
    ctx.api_base_override = Some(format!("{base_url}/stripe-partial"));
    let batch = adapter_for(SaasConnectorKind::Stripe)
        .fetch_incremental(&http, &ctx)
        .await
        .expect("stripe partial");
    assert!(batch.has_more);
    assert_eq!(batch.records.len(), 1);
    let cur: serde_json::Value =
        serde_json::from_str(batch.next_cursor.as_deref().unwrap()).unwrap();
    assert_eq!(cur["startResourceIdx"], 1);
    assert_eq!(cur["resources"]["invoices"]["watermarkSec"], 0);
    assert_eq!(cur["resources"]["invoices"]["startingAfter"], "in_2");
    assert_eq!(
        cur["resources"]["invoices"]["pendingHighWaterSec"],
        1735200000
    );
    assert!(cur["resources"].get("subscriptions").is_none());

    // 2. Gmail: skips 404 deleted message AND preserves nextPageToken without advancing historyId!
    let mut ctx = base_ctx(SaasConnectorKind::Gmail);
    ctx.api_base_override = Some(format!("{base_url}/gmail-partial"));
    let batch = adapter_for(SaasConnectorKind::Gmail)
        .fetch_incremental(&http, &ctx)
        .await
        .expect("gmail partial with 404 skip");
    assert_eq!(batch.records.len(), 1);
    assert!(batch.has_more);
    let cur: serde_json::Value =
        serde_json::from_str(batch.next_cursor.as_deref().unwrap()).unwrap();
    assert_eq!(cur["pageToken"], "page-tok-2");
    assert_eq!(cur["pendingHistoryId"], "5000");
    assert!(cur["historyId"].is_null());

    // 3. Drive export 500 -> returns Transient error (never silently advances cursor).
    let mut ctx = base_ctx(SaasConnectorKind::GoogleDrive);
    ctx.api_base_override = Some(format!("{base_url}/drive-err"));
    let err = adapter_for(SaasConnectorKind::GoogleDrive)
        .fetch_incremental(&http, &ctx)
        .await
        .expect_err("drive export 500 must error");
    assert!(matches!(err, AdapterError::Transient(_)));

    // 4. Notion blocks.children 500 -> returns Transient error.
    let mut ctx = base_ctx(SaasConnectorKind::Notion);
    ctx.api_base_override = Some(format!("{base_url}/notion-err"));
    let err = adapter_for(SaasConnectorKind::Notion)
        .fetch_incremental(&http, &ctx)
        .await
        .expect_err("notion blocks 500 must error");
    assert!(matches!(err, AdapterError::Transient(_)));
}

#[tokio::test]
async fn gmail_history_overflow_drains_without_dropping_or_looping() {
    use base64::Engine as _;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let body_b64 =
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode("Overflow message body.");
    let single_page_history_calls = Arc::new(AtomicUsize::new(0));
    let multi_page_history_calls = Arc::new(AtomicUsize::new(0));
    let single_calls = single_page_history_calls.clone();
    let multi_calls = multi_page_history_calls.clone();

    let base_url = spawn_mock_http(move |path, query| {
        let make_msg = |id: &str| {
            json!({
                "id": id,
                "threadId": format!("t-{id}"),
                "internalDate": "1735100500000",
                "labelIds": ["INBOX"],
                "snippet": format!("Msg {id}"),
                "payload": {
                    "mimeType": "text/plain",
                    "headers": [{ "name": "Subject", "value": format!("Invoice {id}") }],
                    "body": { "data": body_b64 }
                }
            })
            .to_string()
        };

        match path {
            // Scenario A: single history.list page (nextPageToken = None) returns 3 added messages
            // while max_items = 2.
            "/gmail-single/history" => {
                single_calls.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::OK,
                    vec![],
                    json!({
                        "historyId": "200",
                        "history": [{
                            "messagesAdded": [
                                { "message": { "id": "m1" } },
                                { "message": { "id": "m2" } },
                                { "message": { "id": "m3" } }
                            ]
                        }]
                    })
                    .to_string(),
                )
            }
            p if p.starts_with("/gmail-single/messages/") => {
                let id = p.trim_start_matches("/gmail-single/messages/");
                (StatusCode::OK, vec![], make_msg(id))
            }
            // Scenario B: page 1 returns 3 added messages + nextPageToken = "p2"; page 2 returns m4.
            "/gmail-multi/history" => {
                multi_calls.fetch_add(1, Ordering::SeqCst);
                if query.contains("pageToken=p2") {
                    (
                        StatusCode::OK,
                        vec![],
                        json!({
                            "historyId": "300",
                            "history": [{
                                "messagesAdded": [
                                    { "message": { "id": "m4" } }
                                ]
                            }]
                        })
                        .to_string(),
                    )
                } else {
                    (
                        StatusCode::OK,
                        vec![],
                        json!({
                            "historyId": "250",
                            "nextPageToken": "p2",
                            "history": [{
                                "messagesAdded": [
                                    { "message": { "id": "m1" } },
                                    { "message": { "id": "m2" } },
                                    { "message": { "id": "m3" } }
                                ]
                            }]
                        })
                        .to_string(),
                    )
                }
            }
            p if p.starts_with("/gmail-multi/messages/") => {
                let id = p.trim_start_matches("/gmail-multi/messages/");
                (StatusCode::OK, vec![], make_msg(id))
            }
            other => (
                StatusCode::NOT_FOUND,
                vec![],
                json!({ "error": format!("unmocked {other}") }).to_string(),
            ),
        }
    })
    .await;

    let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
    let http = reqwest::Client::new();

    // --- Scenario A: nextPageToken == None with overflow ---
    let mut ctx = base_ctx(SaasConnectorKind::Gmail);
    ctx.max_items = 2;
    ctx.cursor = Some(json!({ "mode": "history", "historyId": "100" }).to_string());
    ctx.api_base_override = Some(format!("{base_url}/gmail-single"));

    let b1 = adapter_for(SaasConnectorKind::Gmail)
        .fetch_incremental(&http, &ctx)
        .await
        .expect("gmail single overflow sync 1");
    assert!(b1.has_more);
    assert_eq!(
        b1.records
            .iter()
            .map(|r| r.citation.external_id.as_str())
            .collect::<Vec<_>>(),
        vec!["t-m1:m1", "t-m2:m2"]
    );
    let c1: serde_json::Value = serde_json::from_str(b1.next_cursor.as_deref().unwrap()).unwrap();
    assert_eq!(c1["historyId"], "100");
    assert_eq!(c1["pendingHistoryId"], "200");
    assert_eq!(c1["pendingMsgIds"], json!(["m3"]));
    assert!(c1.get("pageToken").is_none());

    // Sync 2 drains m3 WITHOUT calling history.list again and promotes historyId to "200".
    ctx.cursor = b1.next_cursor;
    let b2 = adapter_for(SaasConnectorKind::Gmail)
        .fetch_incremental(&http, &ctx)
        .await
        .expect("gmail single overflow sync 2");
    assert!(!b2.has_more);
    assert_eq!(
        b2.records
            .iter()
            .map(|r| r.citation.external_id.as_str())
            .collect::<Vec<_>>(),
        vec!["t-m3:m3"]
    );
    assert_eq!(
        single_page_history_calls.load(Ordering::SeqCst),
        1,
        "draining overflow must not re-call history.list in an infinite loop"
    );
    let c2: serde_json::Value = serde_json::from_str(b2.next_cursor.as_deref().unwrap()).unwrap();
    assert_eq!(c2["historyId"], "200");
    assert!(c2.get("pendingHistoryId").is_none());
    assert!(c2.get("pendingMsgIds").is_none());

    // --- Scenario B: nextPageToken == Some("p2") with overflow ---
    let mut ctx = base_ctx(SaasConnectorKind::Gmail);
    ctx.max_items = 2;
    ctx.cursor = Some(json!({ "mode": "history", "historyId": "100" }).to_string());
    ctx.api_base_override = Some(format!("{base_url}/gmail-multi"));

    let m1 = adapter_for(SaasConnectorKind::Gmail)
        .fetch_incremental(&http, &ctx)
        .await
        .expect("gmail multi overflow sync 1");
    assert!(m1.has_more);
    assert_eq!(
        m1.records
            .iter()
            .map(|r| r.citation.external_id.as_str())
            .collect::<Vec<_>>(),
        vec!["t-m1:m1", "t-m2:m2"]
    );
    let mc1: serde_json::Value = serde_json::from_str(m1.next_cursor.as_deref().unwrap()).unwrap();
    assert_eq!(mc1["historyId"], "100");
    assert_eq!(mc1["pageToken"], "p2");
    assert_eq!(mc1["pendingMsgIds"], json!(["m3"]));

    // Sync 2 drains m3 before calling pageToken=p2.
    ctx.cursor = m1.next_cursor;
    let m2 = adapter_for(SaasConnectorKind::Gmail)
        .fetch_incremental(&http, &ctx)
        .await
        .expect("gmail multi overflow sync 2");
    assert!(m2.has_more);
    assert_eq!(
        m2.records
            .iter()
            .map(|r| r.citation.external_id.as_str())
            .collect::<Vec<_>>(),
        vec!["t-m3:m3"]
    );
    assert_eq!(multi_page_history_calls.load(Ordering::SeqCst), 1);
    let mc2: serde_json::Value = serde_json::from_str(m2.next_cursor.as_deref().unwrap()).unwrap();
    assert_eq!(mc2["historyId"], "100");
    assert_eq!(mc2["pageToken"], "p2");
    assert!(mc2.get("pendingMsgIds").is_none());

    // Sync 3 fetches pageToken=p2 -> m4 and finally promotes historyId to "300".
    ctx.cursor = m2.next_cursor;
    let m3 = adapter_for(SaasConnectorKind::Gmail)
        .fetch_incremental(&http, &ctx)
        .await
        .expect("gmail multi overflow sync 3");
    assert!(!m3.has_more);
    assert_eq!(
        m3.records
            .iter()
            .map(|r| r.citation.external_id.as_str())
            .collect::<Vec<_>>(),
        vec!["t-m4:m4"]
    );
    assert_eq!(multi_page_history_calls.load(Ordering::SeqCst), 2);
    let mc3: serde_json::Value = serde_json::from_str(m3.next_cursor.as_deref().unwrap()).unwrap();
    assert_eq!(mc3["historyId"], "300");
    assert!(mc3.get("pageToken").is_none());
    assert!(mc3.get("pendingHistoryId").is_none());
}

#[tokio::test]
async fn hubspot_and_stripe_rotate_resources_without_boundary_starvation() {
    let base_url = spawn_mock_http(move |path, _query| match path {
        // HubSpot: all 4 object types return a record at the exact same boundary timestamp
        // (simulating inclusive GTE returning boundary items on repeat polls).
        "/hs/crm/v3/objects/companies/search" => (
            StatusCode::OK,
            vec![],
            json!({
                "results": [{
                    "id": "co-1",
                    "updatedAt": "2026-12-25T10:00:00Z",
                    "properties": { "name": "Acme", "hs_lastmodifieddate": "2026-12-25T10:00:00Z" }
                }]
            })
            .to_string(),
        ),
        "/hs/crm/v3/objects/deals/search" => (
            StatusCode::OK,
            vec![],
            json!({
                "results": [{
                    "id": "dl-1",
                    "updatedAt": "2026-12-25T10:00:00Z",
                    "properties": { "dealname": "Renewal", "hs_lastmodifieddate": "2026-12-25T10:00:00Z" }
                }]
            })
            .to_string(),
        ),
        "/hs/crm/v3/objects/contacts/search" => (
            StatusCode::OK,
            vec![],
            json!({
                "results": [{
                    "id": "ct-1",
                    "updatedAt": "2026-12-25T10:00:00Z",
                    "properties": { "firstname": "Jane", "lastname": "Doe", "hs_lastmodifieddate": "2026-12-25T10:00:00Z" }
                }]
            })
            .to_string(),
        ),
        "/hs/crm/v3/objects/tickets/search" => (
            StatusCode::OK,
            vec![],
            json!({
                "results": [{
                    "id": "tk-1",
                    "updatedAt": "2026-12-25T10:00:00Z",
                    "properties": { "subject": "Onboarding", "hs_lastmodifieddate": "2026-12-25T10:00:00Z" }
                }]
            })
            .to_string(),
        ),
        // Stripe: all 4 resources return an item at the exact same `created` second.
        "/st/v1/invoices" => (
            StatusCode::OK,
            vec![],
            json!({
                "data": [{ "id": "in_1", "number": "INV-1", "status": "paid", "created": 1735200000 }],
                "has_more": false
            })
            .to_string(),
        ),
        "/st/v1/subscriptions" => (
            StatusCode::OK,
            vec![],
            json!({
                "data": [{ "id": "sub_1", "status": "active", "created": 1735200000 }],
                "has_more": false
            })
            .to_string(),
        ),
        "/st/v1/customers" => (
            StatusCode::OK,
            vec![],
            json!({
                "data": [{ "id": "cus_1", "name": "Acme", "created": 1735200000 }],
                "has_more": false
            })
            .to_string(),
        ),
        "/st/v1/disputes" => (
            StatusCode::OK,
            vec![],
            json!({
                "data": [{ "id": "dp_1", "status": "won", "reason": "general", "created": 1735200000 }],
                "has_more": false
            })
            .to_string(),
        ),
        other => (
            StatusCode::NOT_FOUND,
            vec![],
            json!({ "error": format!("unmocked {other}") }).to_string(),
        ),
    })
    .await;

    let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
    let http = reqwest::Client::new();

    // HubSpot with max_items = 1: 4 polls must visit all 4 object types without starvation,
    // and poll 5 must skip already-seen boundary items and settle with 0 records & has_more = false.
    let mut hs_ctx = base_ctx(SaasConnectorKind::HubSpot);
    hs_ctx.max_items = 1;
    hs_ctx.api_base_override = Some(format!("{base_url}/hs"));
    let mut hs_seen = Vec::new();
    for _ in 0..4 {
        let b = adapter_for(SaasConnectorKind::HubSpot)
            .fetch_incremental(&http, &hs_ctx)
            .await
            .expect("hubspot rotating poll");
        assert_eq!(b.records.len(), 1);
        hs_seen.push(b.records[0].citation.external_id.clone());
        hs_ctx.cursor = b.next_cursor;
    }
    assert_eq!(
        hs_seen,
        vec![
            "companies:co-1",
            "deals:dl-1",
            "contacts:ct-1",
            "tickets:tk-1"
        ]
    );
    let hs_steady = adapter_for(SaasConnectorKind::HubSpot)
        .fetch_incremental(&http, &hs_ctx)
        .await
        .expect("hubspot steady poll");
    assert!(hs_steady.records.is_empty());
    assert!(!hs_steady.has_more);

    // Stripe with max_items = 1: 4 polls must visit all 4 resources without starvation,
    // and poll 5 must skip already-seen boundary items and settle with 0 records & has_more = false.
    let mut st_ctx = base_ctx(SaasConnectorKind::Stripe);
    st_ctx.max_items = 1;
    st_ctx.api_base_override = Some(format!("{base_url}/st"));
    let mut st_seen = Vec::new();
    for _ in 0..4 {
        let b = adapter_for(SaasConnectorKind::Stripe)
            .fetch_incremental(&http, &st_ctx)
            .await
            .expect("stripe rotating poll");
        assert_eq!(b.records.len(), 1);
        st_seen.push(b.records[0].citation.external_id.clone());
        st_ctx.cursor = b.next_cursor;
    }
    assert_eq!(
        st_seen,
        vec![
            "invoices:in_1",
            "subscriptions:sub_1",
            "customers:cus_1",
            "disputes:dp_1"
        ]
    );
    let st_steady = adapter_for(SaasConnectorKind::Stripe)
        .fetch_incremental(&http, &st_ctx)
        .await
        .expect("stripe steady poll");
    assert!(st_steady.records.is_empty());
    assert!(!st_steady.has_more);
}
