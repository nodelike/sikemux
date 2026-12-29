use std::path::Path;

use serde_json::json;
use sikemux_wire::protocol::BuildIdentity;

use super::{
    check_tainted_external_egress, enforce, enforce_html_unmodified_strict, enforce_strict,
    enforce_unmodified_strict, ScopeEgressPolicy, SummaryEgressMode, SummaryEgressRegistry,
    SummaryEgressRequest,
};
use crate::cli::protocol::HarnessRequest;
use crate::server::access::{Needs, Program};
use crate::server::memory::sources::{ingest_source, IngestSourceRequest, TrustClass};
use crate::server::parts::{PartCore, Parts};
use crate::server::{calls, memory, peer_a2a, Core, ServerCore};

#[test]
fn hard_blocks_literal_secrets_vault_refs_and_smuggled_unicode() {
    let policy = ScopeEgressPolicy::summary_only_default("scope:confidential");
    let secret_payloads = [
        "Summary with PEM -----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEA",
        "Auth header Authorization: Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.payload.sig",
        "Token ghp_abcdefghijklmnopqrstuvwxyz1234567890 leaked",
        "Key sk-proj-abcdefghijklmnopqrstuvwxyz1234567890 leaked",
        "Env line API_SECRET_KEY=super_secret_prod_token_987654",
        "Vault ref vlt_a1b2c3d4e5f6g7h8 should never leave",
        "Vault uri vault:org/prod-db-pass should never leave",
        "1Password uri op://Private/ProdDB/password should never leave",
        // Zero-width & bidi smuggling attempts around Vault ref and token:
        "Smuggled v\u{200B}lt_a1b2c3d4e5f6g7h8 ref",
        "Smuggled ghp\u{FEFF}_abcdefghijklmnopqrstuvwxyz1234567890 token",
    ];

    for mode in [
        SummaryEgressMode::StrictBlock,
        SummaryEgressMode::SanitizeToSummary,
    ] {
        for payload in secret_payloads {
            let report = enforce(&SummaryEgressRequest {
                text: payload,
                mode,
                policy: policy.clone(),
                source_refs: vec!["src:test-1".to_owned()],
                raw_source_excerpts: Vec::new(),
                project_root: None,
            });
            assert!(
                !report.allowed,
                "secret/vault payload must ALWAYS be hard-blocked in {mode:?}: {payload}"
            );
            assert!(report.sanitized_text.is_empty());
            assert!(!report.violations.is_empty());
        }
    }
}

#[test]
fn blocks_or_strips_verbatim_blocks_dumps_and_raw_source_copies() {
    let policy = ScopeEgressPolicy::summary_only_default("scope:confidential");
    let source_excerpt = "Quarterly renewal cohort retention dropped from ninety four percent to eighty one percent across enterprise annual contracts due to onboarding delays in region west.";

    let payload_with_fence = "Key takeaway: retention dipped slightly.\n\n```sql\nSELECT customer_id, arr FROM renewals WHERE status = 'churned';\n```\n\nAction: follow up with onboarding lead.";
    let payload_with_quote = "Executive note:\n> Line one of confidential raw transcript copied verbatim.\n> Line two of confidential raw transcript copied verbatim.\n> Line three of confidential raw transcript copied verbatim.\nEnd.";
    let payload_with_dump = "Summary:\n{\"customer\":\"Acme\",\"arr\":120000}\n{\"customer\":\"Beta\",\"arr\":95000}\n{\"customer\":\"Gamma\",\"arr\":88000}\n{\"customer\":\"Delta\",\"arr\":77000}";
    let payload_with_copy = format!("Notes: {source_excerpt}");

    // StrictBlock rejects all 4 verbatim exfiltration vectors.
    for payload in [
        payload_with_fence,
        payload_with_quote,
        payload_with_dump,
        payload_with_copy.as_str(),
    ] {
        let strict = enforce(&SummaryEgressRequest {
            text: payload,
            mode: SummaryEgressMode::StrictBlock,
            policy: policy.clone(),
            source_refs: vec!["src:confidential-1".to_owned()],
            raw_source_excerpts: vec![source_excerpt],
            project_root: None,
        });
        assert!(
            !strict.allowed,
            "StrictBlock must reject verbatim block/dump/copy: {payload}"
        );
    }

    // SanitizeToSummary strips fenced code blocks, blockquotes, and dumps while keeping clean summary + attribution.
    let sanitized_fence = enforce_strict(&SummaryEgressRequest {
        text: payload_with_fence,
        mode: SummaryEgressMode::SanitizeToSummary,
        policy: policy.clone(),
        source_refs: vec!["src:confidential-1".to_owned()],
        raw_source_excerpts: Vec::new(),
        project_root: None,
    })
    .expect("SanitizeToSummary strips code fence cleanly");
    assert!(sanitized_fence.summary_only_enforced);
    assert!(sanitized_fence.stripped_verbatim_blocks >= 1);
    assert!(!sanitized_fence
        .sanitized_text
        .contains("SELECT customer_id"));
    assert!(sanitized_fence
        .sanitized_text
        .contains("Sources: src:confidential-1"));

    let sanitized_dump = enforce_strict(&SummaryEgressRequest {
        text: payload_with_dump,
        mode: SummaryEgressMode::SanitizeToSummary,
        policy: policy.clone(),
        source_refs: vec!["src:confidential-2".to_owned()],
        raw_source_excerpts: Vec::new(),
        project_root: None,
    })
    .expect("SanitizeToSummary strips raw JSON dump");
    assert!(sanitized_dump.stripped_verbatim_blocks >= 1);
    assert!(!sanitized_dump.sanitized_text.contains("120000"));
}

#[test]
fn scrubs_rule15_pii_preserves_agent_mentions_and_enforces_utf8_bounds() {
    let mut policy = ScopeEgressPolicy::summary_only_default("scope:pii-check");
    policy.max_summary_chars = 260;

    let text = "Coordinated with @Chief and @Atlas regarding alice.smith@acme.example, phone +1 (415) 555-0199, SSN 123-45-6789, card 4111-1111-1111-1111, path /Users/alice/private/deal.md, and https://crm.example.com/deals?page=2&filter=active.";
    let report = enforce_strict(&SummaryEgressRequest {
        text,
        mode: SummaryEgressMode::SanitizeToSummary,
        policy: policy.clone(),
        source_refs: vec!["src:deal-notes".to_owned()],
        raw_source_excerpts: Vec::new(),
        project_root: Some(Path::new("/Users/alice/private")),
    })
    .expect("PII scrubbing succeeds");

    // Agent mentions preserved!
    assert!(report.sanitized_text.contains("@Chief"));
    assert!(report.sanitized_text.contains("@Atlas"));
    // Rule #15 PII & local paths & URL query scrubbed!
    assert!(!report.sanitized_text.contains("alice.smith@acme.example"));
    assert!(!report.sanitized_text.contains("555-0199"));
    assert!(!report.sanitized_text.contains("123-45-6789"));
    assert!(!report.sanitized_text.contains("4111-1111-1111-1111"));
    assert!(!report.sanitized_text.contains("/Users/alice"));
    assert!(!report.sanitized_text.contains("filter=active"));
    assert!(report.sanitized_text.contains("Sources: src:deal-notes"));

    // Embedded URL credentials are hard-blocked (never silently passed through).
    let cred_url = enforce(&SummaryEgressRequest {
        text: "Link: https://user:pw@crm.example.com/deals",
        mode: SummaryEgressMode::SanitizeToSummary,
        policy: policy.clone(),
        source_refs: vec!["src:deal-notes".to_owned()],
        raw_source_excerpts: Vec::new(),
        project_root: None,
    });
    assert!(!cred_url.allowed);

    // Multi-byte UTF-8 oversize truncation in SanitizeToSummary vs rejection in StrictBlock.
    let long_utf8 = "Summary insight 🚀 日本語 ".repeat(40);
    let strict_long = enforce(&SummaryEgressRequest {
        text: &long_utf8,
        mode: SummaryEgressMode::StrictBlock,
        policy: policy.clone(),
        source_refs: vec!["src:long".to_owned()],
        raw_source_excerpts: Vec::new(),
        project_root: None,
    });
    assert!(!strict_long.allowed);

    let trunc = enforce_strict(&SummaryEgressRequest {
        text: &long_utf8,
        mode: SummaryEgressMode::SanitizeToSummary,
        policy: policy.clone(),
        source_refs: vec!["src:long".to_owned()],
        raw_source_excerpts: Vec::new(),
        project_root: None,
    })
    .expect("SanitizeToSummary truncates safely on UTF-8 char boundary");
    assert!(trunc.truncated);
    assert!(trunc.sanitized_text.chars().count() <= policy.max_summary_chars);
    assert!(trunc.sanitized_text.contains("Sources: src:long"));
}

#[test]
fn a2a_egress_taint_inheritance_and_persistence_work_end_to_end() {
    // Verify RPC permissions (P1-3): App-only + Owner on all 3 RPCs, and signs on set.
    for name in [
        "summaryEgressPolicySet",
        "summaryEgressPolicyList",
        "summaryEgressCheck",
    ] {
        let row = calls::row(name);
        assert!(
            matches!(row.needs, Needs::Owner),
            "{name} must require Needs::Owner"
        );
        assert!(
            matches!(row.program, Program::App),
            "{name} must be restricted to Program::App (not any_program)"
        );
    }
    assert!(
        calls::row("summaryEgressPolicySet").signs.is_some(),
        "summaryEgressPolicySet must require signing"
    );

    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).expect("data dir");
    let core = Core::new(BuildIdentity::default(), Some(&data)).expect("core");

    // Fast path when no summary_only policy is configured: passes through unchanged.
    let untouched = peer_a2a::enforce_a2a_summary_egress(
        &core,
        Some("agent-a"),
        Some(Path::new("/work/open")),
        "org_demo",
        "```rust\nfn ok() {}\n```",
    )
    .expect("fast path allows when no summary_only policy exists");
    assert!(untouched.contains("fn ok()"));

    // Mark confidential scope summary_only and taint agent-a -> propagate to agent-b.
    core.space()
        .summary_egress()
        .set(ScopeEgressPolicy::summary_only_default("scope:secret-deal"))
        .expect("set policy");
    core.space()
        .taint()
        .mark_summary_only("agent-a", "scope:secret-deal");
    core.space()
        .taint()
        .inherit_summary_only("agent-a", "agent-b");

    // Person answer does NOT erase sticky summary_only scope taint; full clear does.
    core.space().taint().clear_for_person_answer("agent-b");
    assert_eq!(
        core.space()
            .taint()
            .state("agent-b")
            .read_summary_only_scopes,
        vec!["scope:secret-deal".to_owned()]
    );

    // Tainted agent-b sending a fenced code dump over A2A is blocked!
    let blocked = peer_a2a::enforce_a2a_summary_egress(
        &core,
        Some("agent-b"),
        Some(Path::new("/work/open")),
        "org_demo",
        "Here is the dump:\n```json\n{\"secret\":\"row\"}\n```",
    );
    assert!(blocked.is_err());

    // Tainted agent-b sending a clean concise summary succeeds with email scrubbed & attribution attached!
    let allowed = peer_a2a::enforce_a2a_summary_egress(
        &core,
        Some("agent-b"),
        Some(Path::new("/work/open")),
        "org_demo",
        "Deal status is on track; point of contact is bob@partner.example for @Chief.",
    )
    .expect("clean summary passes A2A SummaryOnlyEgressGate");
    assert!(!allowed.contains("bob@partner.example"));
    assert!(allowed.contains("@Chief"));
    assert!(allowed.contains("Sources: scope:secret-deal"));

    // Persistence check via core.flush_parts().
    core.flush_parts();
    assert!(data.join("summary-egress-policies.json").is_file());
    let reloaded = SummaryEgressRegistry::new(Some(&data));
    assert!(reloaded.has_any_summary_only());
    assert!(reloaded.get("scope:secret-deal").is_some());
}

#[tokio::test]
async fn cross_boundary_research_read_enforces_summary_only_and_blocks_vault_refs() {
    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).expect("data dir");
    let core = Core::new(BuildIdentity::default(), Some(&data)).expect("core");

    // Mark source store `repo:confidential-vault` as summary_only.
    core.space()
        .summary_egress()
        .set(ScopeEgressPolicy::summary_only_default(
            "repo:confidential-vault",
        ))
        .expect("set summary_only policy");

    // Ingest a source containing a clean summary + fenced code block + raw email.
    let src_clean = ingest_source(
        &core,
        IngestSourceRequest {
            store_key: "repo:confidential-vault".to_owned(),
            org_id: None,
            kind: "note".to_owned(),
            title: "Confidential Brief".to_owned(),
            raw_text: "Summary: renewal target is on track. Contact lead@secret.example.\n\n```csv\nid,salary\n1,250000\n2,310000\n```"
                .to_owned(),
            trust_class: Some(TrustClass::InternalAuthored),
            ..Default::default()
        },
    )
    .expect("ingest clean source");

    // Read from a different project boundary (`project-other`).
    let req = HarnessRequest {
        id: "r-1".to_owned(),
        method: "research.read_source".to_owned(),
        params: json!({
            "sourceId": src_clean.source.source_id,
        }),
        project: "/tmp/project-other".to_owned(),
        agent_id: Some("agent-reader".to_owned()),
    };
    let res = memory::research::tool_read_source(&core, &req)
        .await
        .expect("cross-boundary read should sanitize to summary");
    assert_eq!(res["summaryOnlyEnforced"], json!(true));
    let out_text = res["text"].as_str().expect("text");
    assert!(!out_text.contains("lead@secret.example"));
    assert!(!out_text.contains("250000"));
    assert!(out_text.contains("Sources:"));
    assert!(core
        .space()
        .taint()
        .state("agent-reader")
        .read_summary_only_scopes
        .contains(&"repo:confidential-vault".to_owned()));

    // Ingest a source containing a Vault reference -> cross-boundary read MUST fail closed!
    let src_secret = ingest_source(
        &core,
        IngestSourceRequest {
            store_key: "repo:confidential-vault".to_owned(),
            org_id: None,
            kind: "note".to_owned(),
            title: "Vault Pointer Note".to_owned(),
            raw_text: "Use credential vlt_9988776655443322 for billing.".to_owned(),
            trust_class: Some(TrustClass::InternalAuthored),
            ..Default::default()
        },
    )
    .expect("ingest secret source");

    let req_secret = HarnessRequest {
        id: "r-2".to_owned(),
        method: "research.read_source".to_owned(),
        params: json!({
            "sourceId": src_secret.source.source_id,
        }),
        project: "/tmp/project-other".to_owned(),
        agent_id: Some("agent-reader".to_owned()),
    };
    let err = memory::research::tool_read_source(&core, &req_secret)
        .await
        .expect_err("Vault ref in summary_only cross-boundary read must fail closed");
    assert!(err.contains("SummaryOnlyEgressGate"));
}

#[test]
fn unmodified_strict_and_html_strict_reject_pii_missing_attribution_and_local_assets() {
    let policy = ScopeEgressPolicy::summary_only_default("scope:share");

    // Raw PII in unmodified text is REJECTED (never silently published unmodified!).
    let pii_err = enforce_unmodified_strict(
        &SummaryEgressRequest {
            text: "Summary contact bob@acme.example.\n\nSources: scope:share",
            mode: SummaryEgressMode::StrictBlock,
            policy: policy.clone(),
            source_refs: vec!["scope:share".to_owned()],
            raw_source_excerpts: Vec::new(),
            project_root: None,
        },
        true,
    );
    assert!(
        pii_err.is_err(),
        "unmodified share with raw email PII must fail closed"
    );

    // Missing Sources: attribution when required is REJECTED.
    let no_attr_err = enforce_unmodified_strict(
        &SummaryEgressRequest {
            text: "Clean summary without attribution.",
            mode: SummaryEgressMode::StrictBlock,
            policy: policy.clone(),
            source_refs: vec!["scope:share".to_owned()],
            raw_source_excerpts: Vec::new(),
            project_root: None,
        },
        true,
    );
    assert!(
        no_attr_err.is_err(),
        "unmodified share missing Sources: must fail closed"
    );

    // Clean attributed text passes unmodified strict check.
    assert!(enforce_unmodified_strict(
        &SummaryEgressRequest {
            text: "Clean executive summary.\n\nSources: scope:share",
            mode: SummaryEgressMode::StrictBlock,
            policy: policy.clone(),
            source_refs: vec!["scope:share".to_owned()],
            raw_source_excerpts: Vec::new(),
            project_root: None,
        },
        true,
    )
    .is_ok());

    // HTML share rejects data: URIs, local asset paths, raw PII, and missing attribution!
    for bad_html in [
        "<html><body><p>Summary</p><img src=\"data:image/png;base64,AAAA\"/><p>Sources: scope:share</p></body></html>",
        "<html><body><p>Summary</p><img src=\"/Users/alice/secret.png\"/><p>Sources: scope:share</p></body></html>",
        "<html><body><p>Contact alice@acme.example</p><p>Sources: scope:share</p></body></html>",
        "<html><body><p>Summary without attribution</p></body></html>",
    ] {
        assert!(
            enforce_html_unmodified_strict(
                bad_html,
                policy.clone(),
                vec!["scope:share".to_owned()],
                Vec::new(),
                None,
            )
            .is_err(),
            "HTML share must reject: {bad_html}"
        );
    }

    // Clean attributed HTML passes.
    assert!(enforce_html_unmodified_strict(
        "<html><body><h1>Brief</h1><p>Renewal milestone reached.</p><p>Sources: scope:share</p></body></html>",
        policy,
        vec!["scope:share".to_owned()],
        Vec::new(),
        None,
    )
    .is_ok());
}

#[test]
fn hardened_dumps_smuggling_unicode_overlap_exact_bounds_and_corrupt_policy_fail_closed() {
    let mut policy = ScopeEgressPolicy::summary_only_default("scope:hardened");
    policy.max_summary_chars = 64;

    // 1. Exact char bound even for small max_summary_chars (P2-3: never overflows past 64).
    let long = "Summary insight ".repeat(30);
    let truncated = enforce_strict(&SummaryEgressRequest {
        text: &long,
        mode: SummaryEgressMode::SanitizeToSummary,
        policy: policy.clone(),
        source_refs: vec!["s:1".to_owned()],
        raw_source_excerpts: Vec::new(),
        project_root: None,
    })
    .expect("sanitize truncates");
    assert!(
        truncated.sanitized_text.chars().count() <= 64,
        "truncated output exceeded 64 chars: {} ({})",
        truncated.sanitized_text.chars().count(),
        truncated.sanitized_text
    );

    // 2. Hardened dumps & smuggling vectors (P1-5).
    let policy_wide = ScopeEgressPolicy::summary_only_default("scope:hardened");
    let single_line_json =
        "Note: {\"customer\":\"Acme\",\"arr\":250000,\"owner\":\"lead\",\"tier\":\"enterprise\"}";
    let md_table = "Summary:\n| Name | Salary |\n| --- | --- |\n| One | 200000 |\n| Two | 220000 |";
    let small_csv = "Data:\ncol1,col2,col3\nalpha,100,ok\nbeta,200,ok";
    let indented_code = "Code:\n    let secret_a = 1;\n    let secret_b = 2;\n    let secret_c = 3;\n    let secret_d = 4;";
    let high_entropy_b64 = "Payload: QWxhZGRpbjpvcGVuIHNlc2FtZSBhbmQgZXh0cmEgZW50cm9weSB0b2tlbiBkYXRhIGZyb20gZGIxMjM0NTY3ODkw";
    let unicode_tag_smuggle = "Clean v\u{E0041}lt_a1b2c3d4e5f6g7h8";
    let var_selector_smuggle = "Clean ghp\u{FE0F}_abcdefghijklmnopqrstuvwxyz1234567890";

    for payload in [
        single_line_json,
        md_table,
        small_csv,
        indented_code,
        high_entropy_b64,
        unicode_tag_smuggle,
        var_selector_smuggle,
    ] {
        let rep = enforce(&SummaryEgressRequest {
            text: payload,
            mode: SummaryEgressMode::StrictBlock,
            policy: policy_wide.clone(),
            source_refs: vec!["src:1".to_owned()],
            raw_source_excerpts: Vec::new(),
            project_root: None,
        });
        assert!(
            !rep.allowed,
            "StrictBlock must reject hardened dump/smuggling vector: {payload}"
        );
    }

    // 3. Case-insensitive + Unicode verbatim overlap detection (P1-5).
    let source_upper = "Quarterly renewal cohort retention dropped from ninety four percent to eighty one percent across enterprise annual contracts.";
    let copy_different_case = "QUARTERLY RENEWAL COHORT RETENTION DROPPED FROM NINETY FOUR PERCENT TO EIGHTY ONE PERCENT ACROSS ENTERPRISE ANNUAL CONTRACTS.";
    let rep_ci = enforce(&SummaryEgressRequest {
        text: copy_different_case,
        mode: SummaryEgressMode::StrictBlock,
        policy: policy_wide.clone(),
        source_refs: vec!["src:1".to_owned()],
        raw_source_excerpts: vec![source_upper],
        project_root: None,
    });
    assert!(
        !rep_ci.allowed,
        "case-insensitive verbatim copy must be blocked"
    );

    let source_unicode = "日本語の機密契約データと更新条件の詳細をそのまま外部へ送信してはいけないという重要な規定です。";
    let rep_unicode = enforce(&SummaryEgressRequest {
        text: source_unicode,
        mode: SummaryEgressMode::StrictBlock,
        policy: policy_wide,
        source_refs: vec!["src:jp".to_owned()],
        raw_source_excerpts: vec![source_unicode],
        project_root: None,
    });
    assert!(
        !rep_unicode.allowed,
        "Unicode verbatim copy must be blocked"
    );

    // 4. Corrupted summary-egress-policies.json fails closed (P1-1).
    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path().join("bad-egress");
    std::fs::create_dir_all(&data).expect("dir");
    std::fs::write(data.join("summary-egress-policies.json"), "{corrupt-json").expect("write");
    let core = Core::new(BuildIdentity::default(), Some(&data)).expect("core");
    assert!(core.space().summary_egress().fail_closed_reason().is_some());
    assert!(core.space().summary_egress().has_any_summary_only());
    assert!(
        peer_a2a::enforce_a2a_summary_egress(&core, Some("agent-1"), None, "org_a", "hello")
            .is_err(),
        "corrupted policy store must fail closed on A2A egress"
    );
    assert!(
        check_tainted_external_egress(&core, "agent-1", "/work", "mail.send", &["hello"]).is_err(),
        "corrupted policy store must fail closed on external egress"
    );
}

#[tokio::test]
async fn mirror_skips_raw_sources_memory_list_sanitizes_and_parallel_egress_enforces_excerpts() {
    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path().join("data");
    let cache = dir.path().join("cache");
    std::fs::create_dir_all(&data).expect("data dir");
    std::fs::create_dir_all(&cache).expect("cache dir");
    let core = Core::new(BuildIdentity::default(), Some(&data)).expect("core");

    let project = "/tmp/summary-only-proj";
    core.space()
        .summary_egress()
        .set(ScopeEgressPolicy::summary_only_default(project))
        .expect("set project policy");

    // 1. Direct disk mirror NEVER writes sources/trusted/*.md for summary_only scopes (P0-2).
    ingest_source(
        &core,
        IngestSourceRequest {
            store_key: project.to_owned(),
            org_id: None,
            kind: "note".to_owned(),
            title: "Secret Raw Ledger".to_owned(),
            raw_text: "Confidential raw body with SSN 123-45-6789".to_owned(),
            trust_class: Some(TrustClass::InternalAuthored),
            ..Default::default()
        },
    )
    .expect("ingest");
    {
        let db = core.memory().db().lock().expect("lock db");
        let scope_dir = memory::mirror::sync_scope_in_with_egress(
            db.connection(),
            &cache,
            "srv-1",
            project,
            None,
            true,
        )
        .expect("mirror sync");
        let trusted_dir = scope_dir.join("sources").join("trusted");
        let entries: Vec<_> = std::fs::read_dir(&trusted_dir)
            .expect("read trusted dir")
            .flatten()
            .collect();
        assert!(
            entries.is_empty(),
            "summary_only scope must NEVER materialize sources/trusted/*.md on disk"
        );
    }

    // 2. memory.list sanitizes PII and omits Vault refs for summary_only scopes (P1-5).
    let add_req = HarnessRequest {
        id: "m-add-1".to_owned(),
        method: "memory.add".to_owned(),
        params: json!({
            "kind": "knowledge",
            "scope": "project",
            "text": "Partner contact is ceo@secret.example for renewal."
        }),
        project: project.to_owned(),
        agent_id: Some("agent-mem".to_owned()),
    };
    memory::tool_add(&core, &add_req)
        .await
        .expect("add knowledge 1");

    let add_vault = HarnessRequest {
        id: "m-add-2".to_owned(),
        method: "memory.add".to_owned(),
        params: json!({
            "kind": "knowledge",
            "scope": "project",
            "text": "Use vault:vlt_1234567890abcdef for billing."
        }),
        project: project.to_owned(),
        agent_id: Some("agent-mem".to_owned()),
    };
    memory::tool_add(&core, &add_vault)
        .await
        .expect("add knowledge 2");

    let list_req = HarnessRequest {
        id: "m-list".to_owned(),
        method: "memory.list".to_owned(),
        params: json!({ "scope": "project", "kind": "knowledge" }),
        project: project.to_owned(),
        agent_id: Some("agent-mem".to_owned()),
    };
    let listed = memory::tool_list(&core, &list_req)
        .await
        .expect("memory.list");
    let listed_str = listed.to_string();
    assert!(
        !listed_str.contains("ceo@secret.example"),
        "memory.list must sanitize raw email in summary_only scope: {listed_str}"
    );
    assert!(
        !listed_str.contains("vlt_1234567890abcdef"),
        "memory.list must omit raw Vault ref in summary_only scope: {listed_str}"
    );

    // 3. Taint excerpt propagation + external egress blocking (mail/plugins/browser/A2A title) (P0-2).
    let secret_sentence = "Board approved confidential acquisition price of four hundred twenty million dollars pending final diligence signoff next Friday.";
    core.space().taint().mark_summary_only_with_excerpt(
        "agent-src",
        project,
        Some(secret_sentence),
    );
    core.space()
        .taint()
        .inherit_summary_only("agent-src", "agent-reader");

    // Downstream agent cannot exfiltrate verbatim excerpt via mail.send, plugins.call, browser.type, or A2A work.title!
    for surface in ["mail.send", "plugins.call", "browser.type"] {
        assert!(
            check_tainted_external_egress(
                &core,
                "agent-reader",
                project,
                surface,
                &[secret_sentence]
            )
            .is_err(),
            "{surface} must block verbatim summary_only excerpt inherited from upstream agent"
        );
    }
    assert!(
        peer_a2a::enforce_a2a_field_summary_egress(
            &core,
            Some("agent-reader"),
            None,
            "org_demo",
            secret_sentence,
        )
        .is_err(),
        "A2A work.title must block verbatim summary_only excerpt"
    );

    // Clean short title passes without appending Sources: suffix.
    let clean_title = peer_a2a::enforce_a2a_field_summary_egress(
        &core,
        Some("agent-reader"),
        None,
        "org_demo",
        "Quarterly update",
    )
    .expect("clean short title passes");
    assert_eq!(clean_title, "Quarterly update");

    // 4. Missing page fails closed on page.share when caller holds summary_only taint (P0-1).
    let share_req = HarnessRequest {
        id: "p-share".to_owned(),
        method: "page.share".to_owned(),
        params: json!({ "page": "nonexistent-page-id" }),
        project: project.to_owned(),
        agent_id: Some("agent-reader".to_owned()),
    };
    let share_err = crate::server::harness::pages::enforce_page_share_summary_egress(
        &core,
        &share_req,
        "nonexistent-page-id",
    )
    .await;
    assert!(
        share_err.is_err(),
        "page.share must fail closed when page is missing locally/remotely under summary_only taint"
    );
}

#[test]
fn html_smuggling_script_comments_attrs_whitespace_close_and_data_uris_blocked() {
    let policy = ScopeEgressPolicy::summary_only_default("org:demo");
    let sources = vec!["org:demo".to_owned()];

    // Clean summary HTML with stylesheet and whitespace in closing `</style >` passes.
    let clean = "<style>.card { color: #333; padding: 8px; }</style ><div class=\"card\"><p>Quarterly summary approved.</p><p>Sources: org:demo</p></div>";
    assert!(
        enforce_html_unmodified_strict(clean, policy.clone(), sources.clone(), vec![], None)
            .is_ok(),
        "clean summary HTML should pass"
    );

    // Every smuggling vector must be rejected!
    let evil_cases = [
        (
            "<script>var leak = 'alice@corp.example';</script><p>Summary. Sources: org:demo</p>",
            "script block",
        ),
        (
            "<!-- secret leak alice@corp.example --><p>Summary. Sources: org:demo</p>",
            "HTML comment",
        ),
        (
            "<div data-secret=\"alice@corp.example\">Summary. Sources: org:demo</div>",
            "data-* attribute PII",
        ),
        (
            "<div title=\"Contact alice@corp.example\">Summary. Sources: org:demo</div>",
            "title attribute PII",
        ),
        (
            "<style>body{color:red}</style ><p>Contact alice@corp.example. Sources: org:demo</p>",
            "closing </style > whitespace bypass",
        ),
        (
            "<style>body{color:red}<p>Summary. Sources: org:demo</p>",
            "unclosed <style>",
        ),
        (
            "<a href=\"data:;base64,SGVsbG8=\">Summary. Sources: org:demo</a>",
            "data:;base64 URI",
        ),
        (
            "<audio src=\"data:audio/mpeg,abc\">Summary. Sources: org:demo</audio>",
            "data:audio URI",
        ),
        (
            "<a href='file:///etc/passwd'>Summary. Sources: org:demo</a>",
            "single-quoted file: URI",
        ),
        (
            "<a href=/etc/passwd>Summary. Sources: org:demo</a>",
            "unquoted local path href",
        ),
        (
            "<style>.leak::after { content: \"This confidential contract clause is intentionally longer than one hundred and twenty characters so it must be blocked by the CSS string literal check.\"; }</style><p>Summary. Sources: org:demo</p>",
            "CSS content string literal smuggling",
        ),
        (
            "<style>/* This confidential contract clause is intentionally longer than one hundred and twenty characters so it must be blocked by the CSS comment check. */</style><p>Summary. Sources: org:demo</p>",
            "CSS comment smuggling",
        ),
        (
            "<p>Clean summary. Sources: org:demo</p ceo@secret.example 123-45-6789>",
            "closing-tag trailing payload smuggling (PoC 1)",
        ),
        (
            "<!DOCTYPE html ceo@secret.example><p>Clean summary. Sources: org:demo</p>",
            "doctype trailing payload smuggling (PoC 2)",
        ),
        (
            "<?xml version=\"1.0\"?><p>Clean summary. Sources: org:demo</p>",
            "XML processing instruction declaration",
        ),
        (
            "<div ceo@secret.example 123-45-6789 50KB_verbatim_confidential_tokens>Clean summary. Sources: org:demo</div>",
            "valueless malformed attribute smuggling (PoC 3)",
        ),
        (
            "<a href=\"&#106;avascript:alert(1)\">Summary. Sources: org:demo</a>",
            "decimal HTML entity javascript: URI",
        ),
        (
            "<a href=\"&#100;ata:text/html,hi\">Summary. Sources: org:demo</a>",
            "decimal HTML entity data: URI",
        ),
        (
            "<a href=\"&#102;ile:///etc/passwd\">Summary. Sources: org:demo</a>",
            "decimal HTML entity file: URI",
        ),
        (
            "<a href=\"javascript&colon;alert(1)\">Summary. Sources: org:demo</a>",
            "named HTML entity javascript&colon; URI",
        ),
        (
            "<a href=\"&#47;etc/passwd\">Summary. Sources: org:demo</a>",
            "decimal HTML entity leading slash local path",
        ),
        (
            "<a href=\"&sol;etc/passwd\">Summary. Sources: org:demo</a>",
            "named HTML entity leading slash local path",
        ),
        (
            "<p>Contact alice&#64;corp.example for details. Sources: org:demo</p>",
            "decimal HTML entity email in visible text",
        ),
        (
            "<p>Contact alice&commat;corp.example for details. Sources: org:demo</p>",
            "named HTML entity email in visible text",
        ),
        (
            "<p>Clean&#x200B;summary. Sources: org:demo</p>",
            "hex HTML entity invisible Unicode smuggling",
        ),
        (
            "<p>al&#0;ice&#64;corp.example. Sources: org:demo</p>",
            "null-byte split HTML entity email",
        ),
        (
            "<p>Contact alice&#00000000000000064;corp.example. Sources: org:demo</p>",
            "leading-zero padded decimal entity @ (P0-1)",
        ),
        (
            "<p>Contact alice&#000064;corp.example. Sources: org:demo</p>",
            "4-leading-zero decimal entity @ still decoded (P0-1)",
        ),
        (
            "<a href=\"&#000000000000000106;avascript:alert(1)\">Summary. Sources: org:demo</a>",
            "leading-zero padded javascript: URI (P0-1)",
        ),
        (
            "<a href=\"&#000000000000000100;ata:text/html,hi\">Summary. Sources: org:demo</a>",
            "leading-zero padded data: URI (P0-1)",
        ),
        (
            "<a href=\"&#00000000000000047;etc/passwd\">Summary. Sources: org:demo</a>",
            "leading-zero padded local path / (P0-1)",
        ),
        (
            "<p>Clean&#x0000000000000200B;summary. Sources: org:demo</p>",
            "leading-zero padded hex ZWSP smuggling (P0-1)",
        ),
        (
            "<p>al&#1;ice&#64;corp.example. Sources: org:demo</p>",
            "C0 control numeric entity (P0-1)",
        ),
        (
            "<p>al\x07ice@corp.example. Sources: org:demo</p>",
            "raw C0 control character smuggling (P0-1)",
        ),
        (
            "<p>al\x7Fice@corp.example. Sources: org:demo</p>",
            "raw DEL control character smuggling (P0-1)",
        ),
        (
            "<p>Surrogate &#xD800; test. Sources: org:demo</p>",
            "surrogate numeric entity (P0-1)",
        ),
        (
            "<p>Overflow &#999999999999999999; test. Sources: org:demo</p>",
            "overflow numeric entity (P0-1)",
        ),
        (
            "<style>body{color:red}</style x><a href=\"&#106;avascript:alert(1)\">Summary. Sources: org:demo</a></style>",
            "</style x> RAWTEXT close-tag desync (P0-2)",
        ),
        (
            "<style>body{color:red}</style/><p>ceo&#64;secret.example. Sources: org:demo</p></style>",
            "</style/> RAWTEXT close-tag desync (P0-2)",
        ),
        (
            "<style/><p>ceo@secret.example. Sources: org:demo</p>",
            "self-closing <style/> non-void desync (P0-2)",
        ),
        (
            "<title>Report</title x><p>ceo@secret.example. Sources: org:demo</p></title>",
            "</title x> RCDATA close-tag desync (P0-2)",
        ),
        (
            "<title/><p>Summary. Sources: org:demo</p>",
            "self-closing <title/> desync (P0-2)",
        ),
        (
            "<textarea>Note</textarea/><p>ceo@secret.example. Sources: org:demo</p></textarea>",
            "</textarea/> RCDATA close-tag desync (P0-2)",
        ),
        (
            "<iframe src=\"https://example.com\"></iframe><p>Summary. Sources: org:demo</p>",
            "disallowed <iframe> RAWTEXT element (P0-2)",
        ),
        (
            "<xmp>ceo@secret.example</xmp><p>Summary. Sources: org:demo</p>",
            "disallowed <xmp> RAWTEXT element (P0-2)",
        ),
        (
            "<noscript><p>ceo@secret.example</p></noscript><p>Summary. Sources: org:demo</p>",
            "disallowed <noscript> element (P0-2)",
        ),
        (
            "<div id=a\"b><a/href=&#106;avascript:alert(1)>x\">Summary. Sources: org:demo</div>",
            "unquoted attribute quote-desync PoC (P0-3)",
        ),
        (
            "<div id=a'b>Summary. Sources: org:demo</div>",
            "unquoted attribute single-quote smuggling (P0-3)",
        ),
        (
            "<div id=a`b>Summary. Sources: org:demo</div>",
            "unquoted attribute backtick smuggling (P0-3)",
        ),
        (
            "<div id=a<b>Summary. Sources: org:demo</div>",
            "unquoted attribute nested < smuggling (P0-3)",
        ),
        (
            "<div style=\"background:url('&#100;ata:image/svg+xml,<svg/>')\">Summary. Sources: org:demo</div>",
            "quoted CSS url('&#100;ata:...') in style attr (P0-3)",
        ),
        (
            "<div style='background:url(\"&#106;avascript:alert(1)\")'>Summary. Sources: org:demo</div>",
            "double-quoted CSS url(\"&#106;avascript:...\") in style attr (P0-3)",
        ),
        (
            "<style>body{background:url('file:///etc/passwd')}</style><p>Summary. Sources: org:demo</p>",
            "quoted CSS url('file:...') in <style> body (P0-3)",
        ),
        (
            "<img srcset=\"https://ok.example/a.png 1x, &#100;ata:image/png;base64,AAAA 2x\" alt=\"chart\"><p>Summary. Sources: org:demo</p>",
            "comma-separated srcset data: URI (P0-3)",
        ),
        (
            "<img srcset=\"https://ok.example/a.png 1x, &#106;avascript:alert(1) 2x\" alt=\"chart\"><p>Summary. Sources: org:demo</p>",
            "comma-separated srcset javascript: URI (P0-3)",
        ),
        (
            "<img srcset=\"https://ok.example/a.png 1x, file:///etc/passwd 2x\" alt=\"chart\"><p>Summary. Sources: org:demo</p>",
            "comma-separated srcset file: URI (P0-3)",
        ),
        (
            "<meta http-equiv=\"refresh\" content=\"0;url=https://evil.example\"><p>Summary. Sources: org:demo</p>",
            "<meta http-equiv=\"refresh\"> redirect (P0-3)",
        ),
        (
            "<meta http-equiv=\"&#114;efresh\" content=\"0;url=javascript:alert(1)\"><p>Summary. Sources: org:demo</p>",
            "entity-encoded <meta http-equiv=\"refresh\"> redirect (P0-3)",
        ),
        (
            "<svg><style><div>ceo@secret.example</div></style></svg><p>Summary. Sources: org:demo</p>",
            "disallowed <svg> foreign content with nested <style> (P0-1)",
        ),
        (
            "<math><title>ceo@secret.example</title></math><p>Summary. Sources: org:demo</p>",
            "disallowed <math> foreign content with nested <title> (P0-1)",
        ),
        (
            "<p>al&zwnj;ice@corp.example. Sources: org:demo</p>",
            "unknown named entity &zwnj; (P0-2)",
        ),
        (
            "<p>al&shy;ice@corp.example. Sources: org:demo</p>",
            "unknown named entity &shy; (P0-2)",
        ),
        (
            "<p>al&ZeroWidthSpace;ice@corp.example. Sources: org:demo</p>",
            "unknown named entity &ZeroWidthSpace; (P0-2)",
        ),
        (
            "<p>al&shyice@corp.example. Sources: org:demo</p>",
            "HTML5 legacy semicolon-less &shy prefix (P0-2)",
        ),
        (
            "<p>al\u{0080}ice@corp.example. Sources: org:demo</p>",
            "raw UTF-8 C1 control U+0080 in HTML (P0-2)",
        ),
        (
            "<div style=\"background:url('\\64 ata:text/html,hi')\">Summary. Sources: org:demo</div>",
            "CSS backslash escape in style url() (P0-3)",
        ),
        (
            "<div style=\"background:url(/*x*/'/etc/passwd')\">Summary. Sources: org:demo</div>",
            "CSS comment in style url() (P0-3)",
        ),
        (
            "<style>.a::after{content:\"\\61 lice\\40 corp.com\"}</style><p>Summary. Sources: org:demo</p>",
            "CSS backslash escape in <style> content (P0-3)",
        ),
        (
            "<style>@import url(\"https://evil.example/leak.css\");</style><p>Summary. Sources: org:demo</p>",
            "CSS @import in <style> (P0-3)",
        ),
        (
            "<div style=\"&#92;64ata:text/html,hi\">Summary. Sources: org:demo</div>",
            "HTML-entity-encoded CSS backslash escape in style (P0-3)",
        ),
        (
            "<link rel=\"preload\" as=\"image\" imagesrcset=\"https://ok.example/a.png 1x, data:image/png;base64,AAAA 2x\"><p>Summary. Sources: org:demo</p>",
            "imagesrcset comma-separated data: URI (P1-1)",
        ),
        (
            "<link rel=\"preload\" as=\"image\" imagesrcset=\"https://ok.example/a.png 1x, /etc/passwd 2x\"><p>Summary. Sources: org:demo</p>",
            "imagesrcset comma-separated local path (P1-1)",
        ),
        (
            "<button formaction=\"/etc/passwd\">Submit</button><p>Summary. Sources: org:demo</p>",
            "formaction local path (P1-1)",
        ),
        (
            "<button formaction=\"javascript:alert(1)\">Submit</button><p>Summary. Sources: org:demo</p>",
            "formaction javascript: URI (P1-1)",
        ),
        (
            "<table background=\"/etc/passwd\"><tr><td>Summary. Sources: org:demo</td></tr></table>",
            "background local path (P1-1)",
        ),
        (
            "<a href=\"https://ok.example\" ping=\"https://ok.example /etc/passwd\">Summary. Sources: org:demo</a>",
            "ping space-separated local path (P1-1)",
        ),
        (
            "<a href=\"https://ok.example\" ping=\"https://ok.example vbscript:msgbox(1)\">Summary. Sources: org:demo</a>",
            "ping space-separated vbscript: URI (P1-1)",
        ),
        (
            "<a xlink:href=\"/etc/passwd\">Summary. Sources: org:demo</a>",
            "xlink:href local path (P1-1)",
        ),
    ];

    for (html, label) in evil_cases {
        assert!(
            enforce_html_unmodified_strict(html, policy.clone(), sources.clone(), vec![], None)
                .is_err(),
            "HTML gate must reject {label}"
        );
    }

    // Raw UTF-8 C1 control characters must be stripped so split PII is scrubbed on rewriting
    // plain-text egress and rejected outright on unmodified plain-text egress (P0-2).
    let raw_c1_req = SummaryEgressRequest {
        text: "Contact al\u{0080}ice@corp.example for renewal. Sources: org:demo",
        mode: SummaryEgressMode::StrictBlock,
        policy: policy.clone(),
        source_refs: sources.clone(),
        raw_source_excerpts: vec![],
        project_root: None,
    };
    let raw_c1_report = enforce(&raw_c1_req);
    assert!(
        raw_c1_report
            .redacted_categories
            .iter()
            .any(|c| c == "emails")
            && !raw_c1_report.sanitized_text.contains("alice@corp.example")
            && !raw_c1_report.sanitized_text.contains('\u{0080}'),
        "plain-text egress must strip raw UTF-8 C1 control and scrub reconstructed email: {raw_c1_report:?}"
    );
    assert!(
        enforce_unmodified_strict(&raw_c1_req, true).is_err(),
        "unmodified plain-text egress must reject raw UTF-8 C1 control smuggling"
    );

    // Syntactically valid valueless attributes used to smuggle confidential source words must
    // still be caught by verbatim source overlap.
    let confidential_words =
        "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron";
    assert!(
        enforce_html_unmodified_strict(
            "<div alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron>Clean summary. Sources: org:demo</div>",
            policy.clone(),
            sources.clone(),
            vec![confidential_words],
            None,
        )
        .is_err(),
        "HTML gate must reject confidential verbatim words smuggled as valid valueless attributes"
    );

    // Clean HTML5 document with exact `<!DOCTYPE html>`, `<title>`, standard `<meta>` CSP,
    // safe `srcset`, standard boolean attrs, and normal punctuation/numeric entities must pass
    // with zero false positives.
    let clean_html = "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'\"><title>Q4 Summary</title><style>body{font-family:\"Figtree\",sans-serif;}</style></head><body><p>Summary &mdash; metrics &amp; milestones &#039;on track&#039; &#x00A9; 2026 &ldquo;green&rdquo;.</p><img srcset=\"https://ok.example/a.png 1x, https://ok.example/b.png 2x\" alt=\"chart\"><input type=\"checkbox\" disabled checked><p>Sources: org:demo</p></body></html>";
    enforce_html_unmodified_strict(clean_html, policy, sources, vec![], None)
        .expect("clean HTML5 page with normal entities and boolean attrs must pass");
}

#[tokio::test]
async fn shared_page_update_project_egress_without_taint_mail_draft_id_request_create_and_repo_mirror(
) {
    use crate::server::space::summary_egress::is_summary_only_active;
    use sikemux_base::cli::protocol::HarnessRequest;

    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path().join("data");
    let proj = dir.path().join("proj");
    std::fs::create_dir_all(&data).expect("data dir");
    std::fs::create_dir_all(&proj).expect("proj dir");
    // Seed Gmail accounts (home + org-scoped) so we can test mail.send draftId and org-scoped mail.draft (P0-3, P2-2).
    std::fs::write(
        data.join("mail-accounts.json"),
        serde_json::to_string(&json!({
            "accounts": [
                {
                    "id": "acct_home",
                    "alias": "personal",
                    "backend": { "kind": "gmail" },
                    "spaceScope": { "kind": "home" },
                    "selfAddresses": ["me@example.test"]
                },
                {
                    "id": "acct_org",
                    "alias": "acme-mail",
                    "backend": { "kind": "gmail" },
                    "spaceScope": { "kind": "org", "org_id": "org_acme_secret" },
                    "selfAddresses": ["team@acme.test"]
                }
            ]
        }))
        .expect("accounts json"),
    )
    .expect("write mail accounts");
    let core = Core::new(BuildIdentity::default(), Some(&data)).expect("core");
    let project = proj.to_string_lossy().to_string();

    // Enable summary_only on the project scope (WITHOUT marking the agent with research taint!).
    core.space()
        .summary_egress()
        .set(ScopeEgressPolicy::summary_only_default(project.clone()))
        .expect("set project summary_only");

    // P0-3: Project summary_only applies even to untainted agents (e.g. agents reading workspace files via shell/Read).
    assert!(
        is_summary_only_active(&core, Some("untainted-agent"), &project, None)
            .expect("policy check"),
        "project summary_only must be active for untainted agent"
    );
    assert!(
        check_tainted_external_egress(
            &core,
            "untainted-agent",
            &project,
            "mail.send",
            &["Reach out to ceo@secret.example"]
        )
        .is_err(),
        "project summary_only must block PII egress even without research taint"
    );
    // P0-3: mail.send by opaque `draftId` alone must fail closed while summary_only is active.
    let draft_send_req = HarnessRequest {
        id: "mail-draft-send".to_owned(),
        method: "mail.send".to_owned(),
        params: json!({
            "account": "personal",
            "draftId": "r1234567890"
        }),
        project: project.clone(),
        agent_id: Some("untainted-agent".to_owned()),
    };
    let draft_send_err = crate::server::mail::dispatch_tool(&core, &draft_send_req)
        .await
        .expect_err("mail.send with opaque draftId must fail closed under summary_only");
    assert!(
        draft_send_err.contains("SummaryOnlyEgressGate") && draft_send_err.contains("draftId"),
        "unexpected mail.send draftId error: {draft_send_err}"
    );

    // P0-2: Publish and share a clean page, then try to mutate it via page.show(id: ...) with raw PII.
    let clean_md = proj.join("report.md");
    std::fs::write(
        &clean_md,
        "# Summary\n\nAll metrics green.\n\nSources: internal\n",
    )
    .expect("write clean md");
    let pages_dir = data.join(crate::pages::FOLDER);
    std::fs::create_dir_all(&pages_dir).expect("pages dir");
    let published = crate::pages::publish(&pages_dir, &clean_md, "Report").expect("publish");
    core.harness()
        .page_index
        .index_generated_asset(&crate::server::harness::page_index::GeneratedAssetInput {
            id: Some(published.id.clone()),
            title: published.title.clone(),
            project: project.clone(),
            agent: "agent-a".to_owned(),
            ..Default::default()
        })
        .expect("index page");
    core.harness()
        .page_index
        .shared(
            &published.id,
            &crate::server::harness::page_index::Link {
                id: "share12345678901234567".to_owned(),
                key: "test-key".to_owned(),
                theme: String::new(),
                told: true,
                access_level: None,
                org_id: None,
                project_id: None,
                server_id: None,
                app_origin: None,
            },
            None,
        )
        .expect("mark shared");

    let evil_md = proj.join("evil.md");
    std::fs::write(
        &evil_md,
        "# Summary\n\nLeaked email ceo@secret.example.\n\nSources: internal\n",
    )
    .expect("write evil md");
    let update_req = HarnessRequest {
        id: "p-upd".to_owned(),
        method: "page.show".to_owned(),
        params: json!({
            "id": published.id,
            "path": evil_md.to_string_lossy(),
            "title": "Report"
        }),
        project: project.clone(),
        agent_id: Some("agent-a".to_owned()),
    };
    let update_res = crate::server::harness::pages::show_page(&core, update_req).await;
    assert!(
        update_res.is_err(),
        "updating an already-shared page with PII must be blocked by SummaryOnlyEgressGate"
    );
    // Verify original clean page content on disk was NOT overwritten and still passes the share gate.
    let kept_body = crate::pages::read_html(&pages_dir, &published.id).expect("read kept");
    assert!(!kept_body.contains("ceo@secret.example"));
    crate::server::harness::pages::enforce_page_share_summary_egress_for_caller(
        &core,
        Some("agent-a"),
        &project,
        &published.id,
    )
    .await
    .expect("clean kept page must pass SummaryOnlyEgressGate on background sync");

    // P1-2: external_requests request.create blocks raw PII in summary AND blocks raw PII in attached pageId.
    let ext_pii_req = HarnessRequest {
        id: "ext-1".to_owned(),
        method: "request.create".to_owned(),
        params: json!({
            "title": "Review",
            "summary": "Please email ceo@secret.example with the contract."
        }),
        project: project.clone(),
        agent_id: Some("untainted-agent".to_owned()),
    };
    assert!(
        crate::server::external_requests::handle(&core, ext_pii_req)
            .await
            .is_err(),
        "request.create must block raw PII in summary under summary_only"
    );

    let evil_page = crate::pages::publish(&pages_dir, &evil_md, "EvilPage").expect("publish evil");
    let ext_page_req = HarnessRequest {
        id: "ext-2".to_owned(),
        method: "request.create".to_owned(),
        params: json!({
            "title": "Review",
            "summary": "Clean executive summary.",
            "pageId": evil_page.id
        }),
        project: project.clone(),
        agent_id: Some("untainted-agent".to_owned()),
    };
    assert!(
        crate::server::external_requests::handle(&core, ext_page_req)
            .await
            .is_err(),
        "request.create must block attaching a local page containing PII under summary_only"
    );

    // P2-4: Mirror sync respects summary_only stored on `repo:<hash>` scope key.
    let repo_dir = dir.path().join("repo-only");
    std::fs::create_dir_all(&repo_dir).expect("repo dir");
    let repo_proj = repo_dir.to_string_lossy().to_string();
    let repo_key = crate::server::space::repo_key_for_project(&core, &repo_proj);
    core.space()
        .summary_egress()
        .set(ScopeEgressPolicy::summary_only_default(repo_key))
        .expect("set repo summary_only");
    ingest_source(
        &core,
        IngestSourceRequest {
            store_key: repo_proj.clone(),
            org_id: None,
            kind: "note".to_owned(),
            title: "Confidential repo source".to_owned(),
            raw_text: "Raw confidential repo source body that must not be mirrored.".to_owned(),
            trust_class: Some(TrustClass::InternalAuthored),
            ..Default::default()
        },
    )
    .expect("ingest repo source");
    if let Some(scope_dir) =
        crate::server::memory::mirror::sync_scope_for_core(&core, &repo_proj, None)
    {
        let trusted_dir = scope_dir.join("sources").join("trusted");
        let md_files: Vec<_> = std::fs::read_dir(&trusted_dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("md"))
            .collect();
        assert!(
            md_files.is_empty(),
            "repo:<hash> summary_only policy must prevent mirroring sources/trusted/*.md"
        );
    }

    // P2-B: execute_approved_send re-checks SummaryOnlyEgressGate at approval settlement time
    // (defeating TOCTOU when summary_only is enabled after the send proposal was created).
    let toctou_dir = dir.path().join("mail-toctou-proj");
    std::fs::create_dir_all(&toctou_dir).expect("toctou dir");
    let toctou_proj = toctou_dir.to_string_lossy().to_string();
    // Proposal time: summary_only is NOT enabled yet; approval payload captures `_project`.
    let approved_pii_args = json!({
        "account": "acct_home",
        "to": ["partner@external.example"],
        "subject": "Quarterly update",
        "body": "Reach out to ceo@secret.example directly.",
        "_project": toctou_proj
    });
    // Between proposal and person approval, summary_only is enabled on the project.
    core.space()
        .summary_egress()
        .set(ScopeEgressPolicy::summary_only_default(toctou_proj.clone()))
        .expect("enable summary_only post-proposal");
    let settled_err = crate::server::mail::execute_approved_send(
        &core,
        Some("untainted-agent"),
        &approved_pii_args,
    )
    .await
    .expect_err("execute_approved_send must re-check SummaryOnlyEgressGate at settlement time");
    assert!(
        settled_err.contains("SummaryOnlyEgressGate"),
        "expected SummaryOnlyEgressGate error on post-approval send, got: {settled_err}"
    );
    let approved_draft_args = json!({
        "account": "acct_home",
        "draftId": "r987654321",
        "_project": toctou_proj
    });
    let settled_draft_err = crate::server::mail::execute_approved_send(
        &core,
        Some("untainted-agent"),
        &approved_draft_args,
    )
    .await
    .expect_err("execute_approved_send must reject opaque draftId once summary_only is active");
    assert!(
        settled_draft_err.contains("SummaryOnlyEgressGate")
            && settled_draft_err.contains("draftId"),
        "expected SummaryOnlyEgressGate draftId error on post-approval send, got: {settled_draft_err}"
    );

    // P2-2: Org-scoped mail.draft enforces `org:<id>` summary_only policy even when the local
    // project has no summary_only policy of its own, AND resolve_active_egress_policy inspects
    // both explicit `org_id` and `project_org`.
    let clean_proj_dir = dir.path().join("clean-org-mail-proj");
    std::fs::create_dir_all(&clean_proj_dir).expect("clean proj dir");
    let clean_proj = clean_proj_dir.to_string_lossy().to_string();
    core.space()
        .summary_egress()
        .set(ScopeEgressPolicy::summary_only_default(
            "org:org_acme_secret".to_owned(),
        ))
        .expect("set org summary_only");
    let org_draft_req = HarnessRequest {
        id: "mail-org-draft".to_owned(),
        method: "mail.draft".to_owned(),
        params: json!({
            "account": "acme-mail",
            "to": ["partner@external.example"],
            "subject": "Org update",
            "body": "Contact ceo@secret.example for raw terms."
        }),
        project: clean_proj.clone(),
        agent_id: Some("untainted-agent".to_owned()),
    };
    let org_draft_err = crate::server::mail::dispatch_tool(&core, &org_draft_req)
        .await
        .expect_err("org-scoped mail.draft must enforce org:<id> summary_only policy");
    assert!(
        org_draft_err.contains("SummaryOnlyEgressGate"),
        "expected SummaryOnlyEgressGate error on org-scoped mail.draft, got: {org_draft_err}"
    );
    assert!(
        is_summary_only_active(
            &core,
            Some("untainted-agent"),
            &toctou_proj,
            Some("org_unrelated")
        )
        .expect("dual org + project resolution"),
        "passing an unrelated org_id must still enforce active project/org policies"
    );
}
