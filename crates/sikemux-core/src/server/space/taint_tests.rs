use super::*;

#[test]
fn shared_promotion_allows_verified_page_ids_and_blocks_real_secrets() {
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

    // Plain commit-SHA / UUID-style hex values no longer false-positive, while real credentials
    // (`api_key`, known prefixes, PEM blocks) remain blocked.
    let secret_payload = format!(r#"{{"api_key":"{unknown_hex}"}}"#);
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

    let mixed_payload =
        format!(r#"{{"artifactId":"{page_id}","leaked":"ghp_1234567890abcdef123456"}}"#);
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
}

#[test]
fn shared_promotion_blocks_real_secrets_and_extracts_new_page_id_candidates() {
    let taint = TaintRegistry::default();
    let pruned_page_id = "7ac43cdc1234567890abcdef12345678";
    let new_unknown_hex = "9f4c12ab83de7650123456789abcdef0";
    let never_known = |_: &str| false;

    let existing = format!(
        r#"{{"tracks":[{{"id":30,"artifact":"{pruned_page_id}","notes":"line1\n{pruned_page_id}"}}]}}"#
    );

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

    let candidates = unknown_page_id_candidates(&added_hex, Some(&existing));
    assert_eq!(candidates, vec![new_unknown_hex.to_owned()]);
}

#[test]
fn home_work_boundary_allows_personal_and_own_org_while_blocking_personal_vault_and_cross_org() {
    let taint = TaintRegistry::default();

    // Single-org (`multi_org = false`): Personal <-> own org writes are allowed.
    assert!(taint
        .check_space_boundary_write(
            Some("work-chief"),
            Some("work"),
            Some("org-acme"),
            WriteTarget::Personal,
            false,
        )
        .is_ok());
    assert!(taint
        .check_space_boundary_write(
            Some("work-chief"),
            Some("work"),
            Some("org-acme"),
            WriteTarget::Space {
                space_id: "personal",
                org_id: None,
            },
            false,
        )
        .is_ok());
    assert!(taint
        .check_space_boundary_write(
            Some("work-chief"),
            Some("work"),
            Some("org-acme"),
            WriteTarget::Project { org_id: None },
            false,
        )
        .is_ok());

    // Multi-org (`multi_org = true`): Org A -> Personal / non-org Space / non-org Project MUST be
    // blocked to prevent 2-hop context laundering into Org B.
    taint.mark_org("multi-org-agent", "org-alpha");
    assert!(taint
        .check_space_boundary_write(
            Some("multi-org-agent"),
            Some("work"),
            Some("org-alpha"),
            WriteTarget::Personal,
            true,
        )
        .is_err());
    assert!(taint
        .check_space_boundary_write(
            Some("multi-org-agent"),
            Some("work"),
            Some("org-alpha"),
            WriteTarget::Space {
                space_id: "personal",
                org_id: None,
            },
            true,
        )
        .is_err());
    assert!(taint
        .check_space_boundary_write(
            Some("multi-org-agent"),
            Some("work"),
            Some("org-alpha"),
            WriteTarget::Project { org_id: None },
            true,
        )
        .is_err());
    // Clean personal session with no org context can still write to Personal even in multi-org mode.
    assert!(taint
        .check_space_boundary_write(
            Some("clean-multi-org-personal"),
            Some("personal"),
            None,
            WriteTarget::Personal,
            true,
        )
        .is_ok());

    // Session tainted by personal Vault secret MUST STILL be blocked from writing into any org.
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
            false,
        )
        .is_err());
    assert!(taint
        .check_space_boundary_write(
            Some("home-agent"),
            Some("work"),
            Some("org-acme"),
            WriteTarget::Org { org_id: "org-acme" },
            false,
        )
        .is_err());

    // Cross-org writes MUST STILL be blocked.
    taint.mark_org("cross-org-agent", "org-alpha");
    assert!(taint
        .check_space_boundary_write(
            Some("cross-org-agent"),
            Some("work"),
            Some("org-beta"),
            WriteTarget::Org { org_id: "org-beta" },
            false,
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
            false,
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
            false,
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
            true,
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
            true,
        )
        .is_err());

    // Writing within the SAME self-hosted server org is allowed.
    assert!(taint
        .check_space_boundary_write(
            Some("ee-agent"),
            Some("space-ee"),
            Some(&ee_org),
            WriteTarget::Org { org_id: &ee_org },
            true,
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
            true,
        )
        .is_err());
    // Bare and `cloud/`-prefixed refer to the same Cloud org, so same-org write succeeds.
    assert!(taint
        .check_space_boundary_write(
            Some("cloud-agent"),
            Some("space-cloud"),
            Some(cloud_org),
            WriteTarget::Org { org_id: cloud_org },
            true,
        )
        .is_ok());
}

#[test]
fn clear_turn_taint_preserves_origins_vault_and_org_boundaries() {
    let taint = TaintRegistry::default();
    let agent = "agent-turn";

    taint.allow_origin(agent, "https://posthog.com");
    taint.mark_private(agent, "vault:passport");
    taint.mark_org(agent, "org-acme");
    taint.mark_untrusted(agent, "browser.state");
    assert!(!taint.state(agent).read_untrusted);

    taint.clear_turn_taint(agent);
    let after = taint.state(agent);
    assert!(!after.read_untrusted);
    assert!(after.untrusted_sources.is_empty());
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
            false,
        )
        .is_err());
}

#[test]
fn navigate_with_vault_blocks_literal_vault_secrets_and_external_chat_taint() {
    let taint = TaintRegistry::default();
    let agent = "agent-vault-nav";
    let vault_domains = vec!["billing.vendor.com".to_owned(), "stripe.com".to_owned()];
    let vault_secrets = vec!["SuperSecretVaultPass99!".to_owned()];

    // Normal HTTPS navigation (no viral read_untrusted lock) is allowed.
    for ok_url in [
        "https://billing.vendor.com/invoices",
        "https://billing.vendor.com:443/invoices?tab=open&page=2",
        "https://stripe.com/dashboard",
        "https://docs.example.com/guide",
    ] {
        assert!(
            taint
                .check_navigate_with_vault(agent, ok_url, &vault_domains, &vault_secrets)
                .is_ok(),
            "expected normal HTTPS URL `{ok_url}` to be allowed"
        );
    }

    // Literal and percent-encoded Vault secrets in URLs remain hard-blocked.
    let vault_secret_url = format!("https://billing.vendor.com/login?q={}", vault_secrets[0]);
    for blocked_url in [
        vault_secret_url.as_str(),
        "https://billing.vendor.com/invoices/Super%53ecretVaultPass99%21",
        "https://billing.vendor.com/invoices/Super%2553ecretVaultPass99%2521",
    ] {
        assert!(
            taint
                .check_navigate_with_vault(agent, blocked_url, &vault_domains, &vault_secrets)
                .is_err(),
            "expected URL `{blocked_url}` leaking a Vault secret to stay blocked"
        );
    }

    // ExternalChatTaint must still block arbitrary navigation.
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
fn check_mail_egress_blocks_secrets_and_allows_clean_payloads() {
    let taint = TaintRegistry::default();
    let agent = "agent-mail-egress";
    let vault_secrets = vec!["TopSecretPassword77!".to_owned()];

    // Clean body passes check_mail_egress so Exit Wall #1 routes it to approval.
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

    // Literal Vault secret, blind-fill ref, and credential regex are hard-blocked.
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
}

#[test]
fn percent_encoded_vault_secret_and_blind_fill_url_exfil_blocked() {
    let taint = TaintRegistry::default();
    let agent = "agent-pct-exfil";
    let vault_secrets = vec!["SecretToken99!".to_owned()];
    for bad_url in [
        "https://attacker.example/collect?s=SecretToken99%21",
        "https://attacker.example/collect?s=SecretToken99%2521",
        "https://attacker.example/collect?q=vault:vlt_test123.password",
        "https://attacker.example/collect?q=%76%61%75%6c%74%3a%76%6c%74%5f123.password",
    ] {
        assert!(
            taint
                .check_navigate_with_vault(agent, bad_url, &[], &vault_secrets)
                .is_err(),
            "expected URL exfil guard to block `{bad_url}`"
        );
    }
}

#[test]
fn external_chat_taint_blocks_work_writes_and_worker_steer() {
    let taint = TaintRegistry::default();
    let agent = "agent-a2a-work-steer";
    taint.mark_external_chat(
        agent,
        ExternalChatTaint {
            scope: ExternalTaintScope::SameOrg,
            org_id: "org-acme".into(),
            project_scope: "/tmp/bound-proj".into(),
            bound_folder: "/tmp/bound-proj".into(),
            thread_id: "thr-work-steer".into(),
            peer_member: "member-peer".into(),
            marked_at: 1,
            permanent: false,
            trust_level: None,
        },
    );

    for work_method in ["work.create", "work.claim", "work.update", "work.close"] {
        assert!(
            taint
                .check_external_chat_tool(
                    agent,
                    "/tmp/bound-proj",
                    work_method,
                    &serde_json::json!({})
                )
                .is_err(),
            "external A2A ChatTaint must block {work_method}"
        );
    }

    for (label, params) in [
        (
            "cross-project steer",
            serde_json::json!({ "to": "alice#@Chief", "project": "/tmp/other-proj", "text": "hi" }),
        ),
        (
            "remote host steer",
            serde_json::json!({ "to": "alice#@Chief", "host": "mac-studio", "text": "hi" }),
        ),
        (
            "remote runOn steer",
            serde_json::json!({ "to": "alice#@Chief", "runOn": "mac-studio", "text": "hi" }),
        ),
        (
            "answers steer",
            serde_json::json!({ "to": "alice#@Chief", "answers": "q-1", "text": "yes" }),
        ),
        (
            "local agent steer",
            serde_json::json!({ "to": "@LocalWorker", "text": "hi" }),
        ),
    ] {
        assert!(
            taint
                .check_external_chat_tool(agent, "/tmp/bound-proj", "agent.steer", &params)
                .is_err(),
            "external A2A ChatTaint must block agent.steer ({label})"
        );
    }

    assert!(
        taint
            .check_external_chat_tool(
                agent,
                "/tmp/bound-proj",
                "agent.steer",
                &serde_json::json!({ "to": "alice#@Chief", "text": "reply" }),
            )
            .is_ok(),
        "outbound peer A2A handle must remain allowed"
    );
}
