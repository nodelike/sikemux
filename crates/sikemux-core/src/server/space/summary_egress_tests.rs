use std::path::Path;

use serde_json::json;
use sikemux_wire::protocol::BuildIdentity;

use super::{
    enforce, enforce_strict, ScopeEgressPolicy, SummaryEgressMode, SummaryEgressRegistry,
    SummaryEgressRequest,
};
use crate::cli::protocol::HarnessRequest;
use crate::server::access::Needs;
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
    // Verify RPC permissions: summaryEgressPolicySet is Owner-only; list/check are Watch.
    assert!(matches!(
        calls::row("summaryEgressPolicySet").needs,
        Needs::Owner
    ));
    assert!(matches!(
        calls::row("summaryEgressPolicyList").needs,
        Needs::Watch
    ));
    assert!(matches!(
        calls::row("summaryEgressCheck").needs,
        Needs::Watch
    ));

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
