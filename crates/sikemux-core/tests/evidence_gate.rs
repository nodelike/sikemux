use sha2::{Digest, Sha256};
use sikemux_core::server::evidence_gate::{
    is_eligible_evidence, project_compact_ledger, verify_citations, CitationFailureReason,
    EvidenceCitation, LedgerRole, ReceiptKind, ToolReceipt, LEDGER_BRIEF_BUDGET,
    LEDGER_EVIDENCE_BUDGET, LEDGER_TAIL_STEPS,
};

fn sha(input: &str) -> String {
    hex::encode(Sha256::digest(input.as_bytes()))
}

#[test]
fn integration_evidence_gate_validates_bindings_and_projects_bounded_ledger() {
    let test_sha = sha("cargo clippy + test green");
    let receipts = vec![
        ToolReceipt {
            step_id: 1,
            obs_id: "obs-1-skill".into(),
            agent_id: "agent-a".into(),
            turn_id: "turn-1".into(),
            tool_name: "skill_load".into(),
            kind: ReceiptKind::PassiveRead,
            exit_ok: true,
            artifact_or_output_sha256: sha("skill"),
            command_or_target: Some("rust".into()),
            commit_sha: None,
            brief_summary: "loaded skill".into(),
            recorded_at: 10,
        },
        ToolReceipt {
            step_id: 2,
            obs_id: "obs-2-fail".into(),
            agent_id: "agent-a".into(),
            turn_id: "turn-1".into(),
            tool_name: "process.start".into(),
            kind: ReceiptKind::Execution,
            exit_ok: false,
            artifact_or_output_sha256: sha("test failed"),
            command_or_target: Some("cargo test".into()),
            commit_sha: None,
            brief_summary: "1 test failed".into(),
            recorded_at: 20,
        },
        ToolReceipt {
            step_id: 3,
            obs_id: "obs-3-pass".into(),
            agent_id: "agent-a".into(),
            turn_id: "turn-1".into(),
            tool_name: "process.start".into(),
            kind: ReceiptKind::Execution,
            exit_ok: true,
            artifact_or_output_sha256: test_sha.clone(),
            command_or_target: Some("cargo test -p sikemux-core".into()),
            commit_sha: None,
            brief_summary: "all checks green".into(),
            recorded_at: 30,
        },
        ToolReceipt {
            step_id: 4,
            obs_id: "obs-4-commit".into(),
            agent_id: "agent-a".into(),
            turn_id: "turn-1".into(),
            tool_name: "git.commit".into(),
            kind: ReceiptKind::Mutation,
            exit_ok: true,
            artifact_or_output_sha256: sha("commit ok"),
            command_or_target: Some("Implement Track 2".into()),
            commit_sha: Some("0123456789abcdef0123456789abcdef01234567".into()),
            brief_summary: "committed Track 2".into(),
            recorded_at: 40,
        },
    ];

    assert!(!is_eligible_evidence(
        "skill_load",
        ReceiptKind::Execution,
        None
    ));
    assert!(is_eligible_evidence(
        "process.start",
        ReceiptKind::Execution,
        None
    ));

    // Reject failed exit + mismatched sha in one batch.
    let rejected = verify_citations(
        &receipts,
        &[
            EvidenceCitation {
                step_id: 2,
                obs_id: "obs-2-fail".into(),
                expected_sha256: None,
                expected_commit: None,
                expected_command: None,
                expected_tool: None,
            },
            EvidenceCitation {
                step_id: 3,
                obs_id: "obs-3-pass".into(),
                expected_sha256: Some(sha("wrong-output")),
                expected_commit: None,
                expected_command: None,
                expected_tool: None,
            },
        ],
        true,
    );
    assert!(!rejected.passed);
    assert_eq!(rejected.failures.len(), 2);
    assert!(matches!(
        rejected.failures[0].reason,
        CitationFailureReason::FailedExit { .. }
    ));
    assert!(matches!(
        rejected.failures[1].reason,
        CitationFailureReason::HashMismatch { .. }
    ));

    // Accept valid citations bound to SHA-256, command, and commit.
    let accepted = verify_citations(
        &receipts,
        &[
            EvidenceCitation {
                step_id: 3,
                obs_id: "obs-3-pass".into(),
                expected_sha256: Some(test_sha),
                expected_commit: None,
                expected_command: Some("cargo test -p sikemux-core".into()),
                expected_tool: Some("process.start".into()),
            },
            EvidenceCitation {
                step_id: 4,
                obs_id: "obs-4-commit".into(),
                expected_sha256: None,
                expected_commit: Some("0123456789ab".into()),
                expected_command: None,
                expected_tool: None,
            },
        ],
        true,
    );
    assert!(accepted.passed, "{}", accepted.refusal_message());
    assert_eq!(accepted.verified_count, 2);

    // Compact role-specific projection honors all three budgets.
    let ledger = project_compact_ledger(LedgerRole::Lead, &"Summary ".repeat(80), &receipts);
    assert!(ledger.brief.chars().count() <= LEDGER_BRIEF_BUDGET);
    assert!(ledger.evidence.chars().count() <= LEDGER_EVIDENCE_BUDGET);
    assert_eq!(ledger.tail_steps.len(), LEDGER_TAIL_STEPS);
    assert!(!ledger.evidence.contains("obs-1-skill"));
    assert!(ledger.evidence.contains("obs-4-commit"));
}
