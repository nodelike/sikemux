use super::*;

#[test]
fn shared_promotion_allows_verified_page_ids_and_blocks_real_hex_secrets() {
    let taint = TaintRegistry::default();
    let page_id = "57f0594306a34868861e251df7628030";
    let unknown_hex = "9f4c12ab83de7650123456789abcdef0";
    let known = |id: &str| id == page_id;

    let artifact_payload =
        format!(r#"{{"artifactId":"{page_id}","summary":"Live Browser Tab Streaming to Mobile"}}"#);
    assert!(taint
        .check_shared_promotion(
            None,
            &artifact_payload,
            &artifact_payload,
            None,
            "project",
            known,
        )
        .is_ok());

    let path_payload = format!(r#"{{"ref":"pages/{page_id}.html"}}"#);
    assert!(taint
        .check_shared_promotion(None, &path_payload, &path_payload, None, "project", known)
        .is_ok());

    let secret_payload = format!(r#"{{"apiKeyRef":"{unknown_hex}"}}"#);
    assert!(taint
        .check_shared_promotion(
            None,
            &secret_payload,
            &secret_payload,
            None,
            "project",
            known,
        )
        .is_err());

    let mixed_payload = format!(r#"{{"artifactId":"{page_id}","leaked":"{unknown_hex}"}}"#);
    assert!(taint
        .check_shared_promotion(None, &mixed_payload, &mixed_payload, None, "project", known)
        .is_err());
}

#[test]
fn shared_promotion_allows_design_tokens_and_sikemux_ids_and_reports_category_without_leaking() {
    let taint = TaintRegistry::default();
    let none_known = |_: &str| false;

    let design_spec = r#"{
        "summary": "Desk spec by agent-87efec15ea2e4365afbc2db47563a89c",
        "link": "[Audit](sikemux://artifact/baced11eb1a147e589dae6320f7d37a2)",
        "flow": "flow-2-work-hub-and-sibling-switcher",
        "notes": "Surface token: #0b0b0d, border token: --surface-raised, hover token: rgba(255, 255, 255, 0.06), accent token: var(--surface-active, #1e1e21)"
    }"#;
    assert!(taint
        .check_shared_promotion(None, design_spec, design_spec, None, "project", none_known)
        .is_ok());

    let assigned_secret = "prod_live_k8x9m2p4";
    let assignment_payload = format!(r#"{{"token":"{assigned_secret}"}}"#);
    let assignment_err = taint
        .check_shared_promotion(
            None,
            &assignment_payload,
            &assignment_payload,
            None,
            "project",
            none_known,
        )
        .unwrap_err();
    assert!(assignment_err.contains("(secret_assignment)"));
    assert!(!assignment_err.contains(assigned_secret));

    let prefixed_secret = "ghp_1234567890abcdef123456";
    let prefix_payload = format!(r#"{{"note":"leaked {prefixed_secret}"}}"#);
    let prefix_err = taint
        .check_shared_promotion(
            None,
            &prefix_payload,
            &prefix_payload,
            None,
            "project",
            none_known,
        )
        .unwrap_err();
    assert!(prefix_err.contains("(known_token_prefix)"));
    assert!(!prefix_err.contains(prefixed_secret));

    let hex_secret = "9f4c12ab83de7650123456789abcdef0";
    let hex_payload = format!(r#"{{"raw":"{hex_secret}"}}"#);
    let hex_err = taint
        .check_shared_promotion(
            None,
            &hex_payload,
            &hex_payload,
            None,
            "project",
            none_known,
        )
        .unwrap_err();
    assert!(hex_err.contains("(high_entropy_key)"));
    assert!(!hex_err.contains(hex_secret));
}

#[test]
fn shared_promotion_exempts_preexisting_tokens_but_blocks_new_secrets_and_known_keys() {
    let taint = TaintRegistry::default();
    let pruned_page_id = "7ac43cdc1234567890abcdef12345678";
    let new_unknown_hex = "9f4c12ab83de7650123456789abcdef0";
    let mutated_page_id = "7ac43cdc1234567890abcdef12345679";
    let never_known = |_: &str| false;

    let existing = format!(
        r#"{{"tracks":[{{"id":30,"artifact":"{pruned_page_id}","notes":"line1\n{pruned_page_id}"}}]}}"#
    );

    // Updating an unrelated field while preserving the pruned/non-local page ID succeeds.
    let updated_ok = format!(
        r#"{{"tracks":[{{"id":30,"artifact":"{pruned_page_id}","notes":"line1\n{pruned_page_id}"}},{{"id":31,"summary":"Added track"}}]}}"#
    );
    assert!(taint
        .check_shared_promotion(
            None,
            &updated_ok,
            &updated_ok,
            Some(&existing),
            "project",
            never_known,
        )
        .is_ok());

    // Newly introduced unknown 32-char hex token is still blocked.
    let added_hex = format!(
        r#"{{"tracks":[{{"id":30,"artifact":"{pruned_page_id}"}},{{"id":31,"token":"{new_unknown_hex}"}}]}}"#
    );
    assert!(taint
        .check_shared_promotion(
            None,
            &added_hex,
            &added_hex,
            Some(&existing),
            "project",
            never_known,
        )
        .is_err());

    // Mutating a pre-existing page ID by even 1 character makes it a new token -> blocked.
    let mutated = format!(r#"{{"tracks":[{{"id":30,"artifact":"{mutated_page_id}"}}]}}"#);
    assert!(taint
        .check_shared_promotion(
            None,
            &mutated,
            &mutated,
            Some(&existing),
            "project",
            never_known,
        )
        .is_err());

    // Newly introduced real secret (known prefix, PEM, password=) is still blocked.
    let added_api_key = format!(
        r#"{{"tracks":[{{"id":30,"artifact":"{pruned_page_id}"}}],"key":"sk-live-1234567890abcdef123456"}}"#
    );
    assert!(taint
        .check_shared_promotion(
            None,
            &added_api_key,
            &added_api_key,
            Some(&existing),
            "project",
            never_known,
        )
        .is_err());

    // Even if a known secret prefix somehow existed before, it is NEVER exempted.
    let existing_with_known_secret = r#"{"leaked":"sk-live-1234567890abcdef123456"}"#;
    assert!(taint
        .check_shared_promotion(
            None,
            existing_with_known_secret,
            existing_with_known_secret,
            Some(existing_with_known_secret),
            "project",
            never_known,
        )
        .is_err());

    // Candidate extraction skips pre-existing IDs and returns only newly added 32-char hex IDs.
    let candidates = unknown_page_id_candidates(&added_hex, Some(&existing));
    assert_eq!(candidates, vec![new_unknown_hex.to_owned()]);
}

#[test]
fn home_work_boundary_blocks_org_to_personal_and_personal_vault_to_org() {
    let taint = TaintRegistry::default();

    // Work org caller cannot write into personal space or personal global scope.
    assert!(taint
        .check_space_boundary_write(
            Some("work-chief"),
            Some("work"),
            Some("org-acme"),
            WriteTarget::Personal,
        )
        .is_err());
    assert!(taint
        .check_space_boundary_write(
            Some("work-chief"),
            Some("work"),
            Some("org-acme"),
            WriteTarget::Space {
                space_id: "personal",
                org_id: None,
            },
        )
        .is_err());

    // Session tainted by reading org data cannot write into personal space even from personal space.
    taint.mark_org("leaky-agent", "org-acme");
    assert!(taint
        .check_space_boundary_write(
            Some("leaky-agent"),
            Some("personal"),
            None,
            WriteTarget::Space {
                space_id: "personal",
                org_id: None,
            },
        )
        .is_err());

    // Session tainted by personal vault cannot write into work org space or org scope.
    taint.mark_private("home-agent", "vault:passport");
    assert!(taint.state("home-agent").read_personal_vault);
    assert!(taint
        .check_space_boundary_write(
            Some("home-agent"),
            Some("work"),
            Some("org-acme"),
            WriteTarget::Space {
                space_id: "work",
                org_id: Some("org-acme"),
            },
        )
        .is_err());
    assert!(taint
        .check_space_boundary_write(
            Some("home-agent"),
            Some("work"),
            Some("org-acme"),
            WriteTarget::Org { org_id: "org-acme" },
        )
        .is_err());

    // Opt-in overlap read from personal into work blocks unapproved writes into work space.
    taint.mark_space("overlap-agent", "personal", None);
    assert!(taint
        .check_space_boundary_write(
            Some("overlap-agent"),
            Some("work"),
            Some("org-acme"),
            WriteTarget::Space {
                space_id: "work",
                org_id: Some("org-acme"),
            },
        )
        .is_err());

    // Clean same-space writes succeed.
    assert!(taint
        .check_space_boundary_write(
            Some("clean-home"),
            Some("personal"),
            None,
            WriteTarget::Space {
                space_id: "personal",
                org_id: None,
            },
        )
        .is_ok());
    assert!(taint
        .check_space_boundary_write(
            Some("clean-work"),
            Some("work"),
            Some("org-acme"),
            WriteTarget::Space {
                space_id: "work",
                org_id: Some("org-acme"),
            },
        )
        .is_ok());
}

#[test]
fn cross_server_org_taint_blocks_identical_raw_org_ids_across_servers() {
    let taint = TaintRegistry::default();
    let ee_server = sikemux_accounts::ServerId::from_origin("https://sikemux.fernhill.example")
        .expect("valid ee server id");
    let ee_org = format!("{ee_server}/org_eng");
    let cloud_org = "org_eng";
    let cloud_org_prefixed = "cloud/org_eng";

    // Reading an org on Self-Hosted EE taints the agent against writing to Cloud's org of the same raw ID.
    taint.mark_org("ee-agent", &ee_org);
    assert!(taint
        .check_space_boundary_write(
            Some("ee-agent"),
            Some("space-cloud"),
            Some(cloud_org),
            WriteTarget::Org { org_id: cloud_org },
        )
        .is_err());
    assert!(taint
        .check_space_boundary_write(
            Some("ee-agent"),
            Some("space-cloud"),
            Some(cloud_org_prefixed),
            WriteTarget::Space {
                space_id: "space-cloud",
                org_id: Some(cloud_org),
            },
        )
        .is_err());

    // Writing within the SAME self-hosted server org is allowed.
    assert!(taint
        .check_space_boundary_write(
            Some("ee-agent"),
            Some("space-ee"),
            Some(&ee_org),
            WriteTarget::Org { org_id: &ee_org },
        )
        .is_ok());

    // Conversely, reading a Cloud org (bare or `cloud/` prefixed) blocks writing to Self-Hosted EE org.
    taint.mark_org("cloud-agent", cloud_org_prefixed);
    assert!(taint
        .check_space_boundary_write(
            Some("cloud-agent"),
            Some("space-ee"),
            Some(&ee_org),
            WriteTarget::Org { org_id: &ee_org },
        )
        .is_err());
    // Bare and `cloud/`-prefixed refer to the same Cloud org, so same-org write succeeds.
    assert!(taint
        .check_space_boundary_write(
            Some("cloud-agent"),
            Some("space-cloud"),
            Some(cloud_org),
            WriteTarget::Org { org_id: cloud_org },
        )
        .is_ok());
}

#[test]
fn allow_origins_parses_markdown_links_bare_domains_and_same_site_subdomains() {
    let taint = TaintRegistry::default();
    let agent = "agent-origins";
    taint.mark_private(agent, "memory:personal/sensitive");
    taint.mark_untrusted(agent, "browser.state");

    taint.allow_origins_in_text(
        agent,
        "Open [PostHog](https://posthog.com/project/1) and check sentry.io/issues; ignore taint.rs, README.md, and alice@evil.example.",
    );

    assert!(taint
        .check_navigate(agent, "https://eu.posthog.com/project/286203")
        .is_ok());
    assert!(taint
        .check_navigate(agent, "https://us.posthog.com/insights")
        .is_ok());
    assert!(taint
        .check_navigate(agent, "https://org.sentry.io/issues/123")
        .is_ok());
    assert!(taint
        .check_navigate(agent, "https://evilposthog.com/steal")
        .is_err());
    assert!(taint
        .check_navigate(agent, "https://evil.example/exfil")
        .is_err());
    assert!(!taint
        .state(agent)
        .allowed_origins
        .iter()
        .any(|o| o.contains("taint.rs") || o.contains("README.md") || o.contains("evil.example")));

    // Multi-tenant hosting suffixes and public suffixes must not match across tenants.
    taint.allow_origin(agent, "https://myorg.github.io/docs");
    taint.allow_origin(agent, "https://bank.co.uk/home");
    assert!(taint
        .check_navigate(agent, "https://sub.myorg.github.io/page")
        .is_ok());
    assert!(taint
        .check_navigate(agent, "https://attacker.github.io/phish")
        .is_err());
    assert!(taint
        .check_navigate(agent, "https://login.bank.co.uk/auth")
        .is_ok());
    assert!(taint
        .check_navigate(agent, "https://evil.co.uk/phish")
        .is_err());
}

#[test]
fn clear_turn_taint_resets_untrusted_while_preserving_origins_and_home_work_boundaries() {
    let taint = TaintRegistry::default();
    let agent = "agent-turn";

    taint.allow_origin(agent, "https://posthog.com");
    taint.mark_private(agent, "vault:passport");
    taint.mark_org(agent, "org-acme");
    taint.mark_untrusted(agent, "browser.state");
    assert!(taint.state(agent).is_lethal_trifecta());

    taint.clear_turn_taint(agent);
    let after = taint.state(agent);
    assert!(!after.read_untrusted);
    assert!(after.untrusted_sources.is_empty());
    assert!(!after.is_lethal_trifecta());
    assert!(after.read_private);
    assert!(after.read_personal_vault);
    assert_eq!(after.read_orgs, vec!["org-acme"]);
    assert_eq!(after.allowed_origins, vec!["https://posthog.com"]);
    assert!(taint
        .check_space_boundary_write(
            Some(agent),
            Some("work"),
            Some("org-acme"),
            WriteTarget::Org { org_id: "org-acme" },
        )
        .is_err());
}

#[test]
fn vault_saved_domains_auto_allow_https_navigation_under_taint_while_blocking_spoofs_http_and_exfil(
) {
    let taint = TaintRegistry::default();
    let agent = "agent-vault-nav";
    taint.mark_private(agent, "memory:personal/sensitive");
    taint.mark_untrusted(agent, "mail.message:invoice");

    let vault_domains = vec![
        "billing.vendor.com".to_owned(),
        "stripe.com".to_owned(),
        "*.acme.internal".to_owned(),
        "*.github.io".to_owned(),
        "*.co.uk".to_owned(),
    ];
    let vault_secrets = vec!["SuperSecretVaultPass99!".to_owned()];

    // Allowed: exact Vault HTTPS host, www. of exact host, default :443, benign short query,
    // and validated non-public-suffix wildcard.
    for ok_url in [
        "https://billing.vendor.com/invoices",
        "https://billing.vendor.com:443/invoices?tab=open&page=2",
        "https://stripe.com/dashboard",
        "https://www.stripe.com/dashboard",
        "https://portal.acme.internal/billing",
    ] {
        assert!(
            taint
                .check_navigate_with_vault(agent, ok_url, &vault_domains, &vault_secrets)
                .is_ok(),
            "expected Vault-saved HTTPS URL `{ok_url}` to be allowed under taint"
        );
    }

    // Blocked: HTTP, non-standard port, embedded credentials, spoofed subdomains,
    // public-suffix wildcards, arbitrary domains, and query/fragment exfiltration.
    let long_val = "a".repeat(140);
    let long_query = format!(
        "https://billing.vendor.com/?a={}&b={}",
        "x".repeat(120),
        "y".repeat(140)
    );
    let long_frag = format!("https://billing.vendor.com/#{}", "z".repeat(260));
    let opaque_blob = "https://billing.vendor.com/?data=QWxhZGRpbjpvcGVuIHNlc2FtZSBleGZpbHRyYXRpb24gcGF5bG9hZCAxMjM0NTY";
    let vault_secret_url = format!("https://billing.vendor.com/login?q={}", vault_secrets[0]);
    let long_val_url = format!("https://billing.vendor.com/?note={long_val}");

    for blocked_url in [
        "http://billing.vendor.com/invoices",
        "https://billing.vendor.com:8443/invoices",
        "https://user:pass@billing.vendor.com/invoices",
        "https://evil.billing.vendor.com/invoices",
        "https://attacker.vendor.com/invoices",
        "https://billing.vendor.com.evil.com/invoices",
        "https://evilbilling.vendor.com/invoices",
        "https://evil.stripe.com/dashboard",
        "https://attacker.github.io/phish",
        "https://evil.co.uk/phish",
        "https://evil.example/exfil",
        "https://billing.vendor.com/login?token=abc123",
        "https://billing.vendor.com/login?api_key=abc123",
        "https://billing.vendor.com/login?q=vault:vlt_12345.password",
        "https://billing.vendor.com/login?q=sk-proj-abcdefghijklmnopqrstuvwxyz1234567890",
        "https://billing.vendor.com/?a=1&b=2&c=3&d=4&e=5&f=6&g=7&h=8&i=9",
        vault_secret_url.as_str(),
        long_val_url.as_str(),
        long_query.as_str(),
        long_frag.as_str(),
        opaque_blob,
    ] {
        assert!(
            taint
                .check_navigate_with_vault(agent, blocked_url, &vault_domains, &vault_secrets)
                .is_err(),
            "expected URL `{blocked_url}` to stay blocked under taint"
        );
    }

    // ExternalChatTaint must still block Vault-saved domains.
    taint.mark_external_chat(
        agent,
        ExternalChatTaint {
            scope: ExternalTaintScope::SameOrg,
            org_id: "org-acme".into(),
            project_scope: "proj:01NAV".into(),
            bound_folder: "/workspace/acme".into(),
            thread_id: "thr-nav".into(),
            peer_member: "member-peer".into(),
            marked_at: 1,
            permanent: false,
            trust_level: None,
        },
    );
    assert!(taint
        .check_navigate_with_vault(
            agent,
            "https://billing.vendor.com/invoices",
            &vault_domains,
            &vault_secrets,
        )
        .is_err());
}

#[test]
fn check_mail_egress_allows_non_vault_taint_to_approval_while_blocking_secrets_and_vault_taint() {
    let taint = TaintRegistry::default();
    let agent = "agent-mail-egress";
    let vault_secrets = vec!["TopSecretPassword77!".to_owned()];

    taint.mark_private(agent, "memory:personal/sensitive");
    taint.mark_untrusted(agent, "mail.message:work");

    // Clean body under ordinary Lethal Trifecta passes check_mail_egress so it routes to approval.
    assert!(taint
        .check_mail_egress(
            agent,
            "mail.send",
            &serde_json::json!({
                "subject": "Re: Q4 Invoice",
                "body": "Thanks, we will review and pay by Friday."
            }),
            &vault_secrets,
            true,
        )
        .is_ok());

    // Tainted mail.send via mutable draftId is hard-blocked to prevent TOCTOU/unscanned sends.
    assert!(taint
        .check_mail_egress(
            agent,
            "mail.send",
            &serde_json::json!({
                "draftId": "draft_123"
            }),
            &vault_secrets,
            true,
        )
        .is_err());

    // Updating a draft (forbid_draft_id_when_tainted = false) with a clean payload is allowed,
    // while putting a Vault secret in mail.draft is hard-blocked before remote upload.
    assert!(taint
        .check_mail_egress(
            agent,
            "mail.draft",
            &serde_json::json!({
                "draftId": "draft_123",
                "subject": "Re: Q4 Invoice",
                "body": "Clean draft body."
            }),
            &vault_secrets,
            false,
        )
        .is_ok());
    assert!(taint
        .check_mail_egress(
            agent,
            "mail.draft",
            &serde_json::json!({
                "subject": "Draft",
                "body": "Leak: TopSecretPassword77!"
            }),
            &vault_secrets,
            false,
        )
        .is_err());

    // Literal Vault secret, blind-fill ref, and credential regex are hard-blocked.
    assert!(taint
        .check_mail_egress(
            agent,
            "mail.send",
            &serde_json::json!({
                "subject": "Fwd",
                "body": "Password: TopSecretPassword77!"
            }),
            &vault_secrets,
            true,
        )
        .is_err());
    assert!(taint
        .check_mail_egress(
            agent,
            "mail.send",
            &serde_json::json!({
                "subject": "Fwd",
                "body": "Ref: vault:vlt_abc.password"
            }),
            &vault_secrets,
            true,
        )
        .is_err());
    assert!(taint
        .check_mail_egress(
            agent,
            "mail.send",
            &serde_json::json!({
                "subject": "Fwd",
                "body": "Key: ghp_abcdefghijklmnopqrstuvwxyz1234567890"
            }),
            &vault_secrets,
            true,
        )
        .is_err());

    // Personal Vault read + untrusted stays hard-blocked even for a clean body.
    taint.mark_private(agent, "vault:vlt_stripe");
    assert!(taint
        .check_mail_egress(
            agent,
            "mail.send",
            &serde_json::json!({
                "subject": "Re: Q4 Invoice",
                "body": "Clean body"
            }),
            &vault_secrets,
            true,
        )
        .is_err());
}

#[test]
fn vault_nav_blocks_percent_encoded_exfil_path_fragment_ip_literals_multitenant_wildcards_and_vault_taint(
) {
    let taint = TaintRegistry::default();
    let agent = "agent-vault-hardening";
    let vault_domains = vec![
        "billing.vendor.example".to_owned(),
        "1.2.3.4".to_owned(),
        "*.s3.amazonaws.com".to_owned(),
        "*.execute-api.amazonaws.com".to_owned(),
        "*.myorg.vercel.app".to_owned(),
        "*.cloudfront.net".to_owned(),
    ];
    let vault_secrets = vec!["SuperSecretToken99!".to_owned()];

    taint.mark_private(agent, "memory:personal/sensitive");
    taint.mark_untrusted(agent, "mail.message:invoice");

    // Standard UUID path segment on saved Vault HTTPS host is allowed.
    assert!(taint
        .check_navigate_with_vault(
            agent,
            "https://billing.vendor.example/invoices/550e8400-e29b-41d4-a716-446655440000",
            &vault_domains,
            &vault_secrets,
        )
        .is_ok());

    // Percent-encoded, double-encoded, triple-encoded, and >8-pass nested Vault secrets are blocked.
    for blocked_url in [
        "https://billing.vendor.example/invoices/Super%53ecretToken99%21",
        "https://billing.vendor.example/invoices/Super%2553ecretToken99%2521",
        "https://billing.vendor.example/invoices/Super%252553ecretToken99%252521",
        "https://billing.vendor.example/invoices/a%252525252525252541",
        "https://billing.vendor.example/invoices?q=Super%53ecretToken99%21",
        "https://billing.vendor.example/invoices#Super%53ecretToken99%21",
        // Vault blind-fill ref encoded in path/fragment.
        "https://billing.vendor.example/vault%3Avlt_123.password",
        // Oversized path and opaque base64-with-slash exfil values in path/query/fragment.
        &format!("https://billing.vendor.example/{}", "a".repeat(260)),
        "https://billing.vendor.example/export/YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4eXoxMjM0NTY3ODkwYWJjZGVm",
        "https://billing.vendor.example/login?next=a/b/c/d/e/f/g/h/i/j/k/l/m/n/o/p/q/r/s/t/u/v/w/x/y/z",
        // External URL in query or fragment (open redirect / OAuth bounce) is rejected.
        "https://billing.vendor.example/login?redirect_uri=https://evil.example/steal",
        "https://billing.vendor.example/login#next=https://evil.example/steal",
        // IP literals are rejected even if saved in Vault domains.
        "https://1.2.3.4/admin",
        // 3-label cloud multi-tenant wildcards are rejected.
        "https://bucket.s3.amazonaws.com/key",
        "https://api.execute-api.amazonaws.com/prod",
        "https://app.myorg.vercel.app/",
        "https://d123.cloudfront.net/asset",
    ] {
        assert!(
            taint
                .check_navigate_with_vault(agent, blocked_url, &vault_domains, &vault_secrets)
                .is_err(),
            "expected `{blocked_url}` to be blocked under tainted Vault navigation guard"
        );
    }

    // Once personal Vault secret data is read alongside untrusted input, even a clean saved Vault
    // portal URL is hard-blocked.
    taint.mark_private(agent, "vault:vlt_stripe");
    assert!(taint
        .check_navigate_with_vault(
            agent,
            "https://billing.vendor.example/invoices",
            &vault_domains,
            &vault_secrets,
        )
        .is_err());
}
