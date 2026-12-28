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
