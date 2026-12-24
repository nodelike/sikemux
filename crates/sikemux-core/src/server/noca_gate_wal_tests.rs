//! End-to-end tests wiring `ToolWal` and `EvidenceLedger` through `Core` and `harness::dispatch`.

use std::sync::Arc;

use serde_json::json;
use sha2::{Digest, Sha256};
use sikemux_wire::protocol::BuildIdentity;

use crate::cli::protocol::HarnessRequest;
use crate::server::evidence_gate::{
    handoff_ledger_block, EvidenceCitation, LedgerRole, NewToolReceipt, ReceiptKind,
    EVIDENCE_LEDGER_HANDOFF_HEADING, LEDGER_BRIEF_BUDGET, LEDGER_EVIDENCE_BUDGET,
    LEDGER_TAIL_STEPS,
};
use crate::server::parts::Parts;
use crate::server::tool_wal::{reconciliation_context, WalStatus};
use crate::server::{harness, Core, ServerCore};

fn new_core(data_dir: &std::path::Path) -> Arc<Core> {
    Core::new(BuildIdentity::default(), Some(data_dir)).expect("build core")
}

#[tokio::test]
async fn dispatch_records_wal_for_side_effects_and_skips_read_only_calls() {
    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path().join("data");
    let project = dir.path().join("proj");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    let core = new_core(&data);

    core.inbox().started("agent-wal");
    let project_str = project.to_string_lossy().into_owned();

    // 1. Read-only `task.list` must settle in evidence ledger as PassiveRead and NOT write WAL.
    let list_req = HarnessRequest {
        id: "req-1".into(),
        project: project_str.clone(),
        agent_id: Some("agent-wal".into()),
        method: "task.list".into(),
        params: json!({}),
    };
    let list_res = harness::dispatch_for_test(&core, list_req).await;
    assert!(list_res.is_ok(), "task.list failed: {list_res:?}");

    let receipts = core.evidence_gate().receipts_for_agent("agent-wal");
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].tool_name, "task.list");
    assert_eq!(receipts[0].kind, ReceiptKind::PassiveRead);

    // 2. Side-effecting `task.add` writes WAL `in_flight` -> `settled` AND records Mutation receipt.
    let add_req = HarnessRequest {
        id: "req-2".into(),
        project: project_str.clone(),
        agent_id: Some("agent-wal".into()),
        method: "task.add".into(),
        params: json!({"title": "Verify proof gate"}),
    };
    let add_res = harness::dispatch_for_test(&core, add_req).await;
    assert!(add_res.is_ok(), "task.add failed: {add_res:?}");

    let receipts = core.evidence_gate().receipts_for_agent("agent-wal");
    assert_eq!(receipts.len(), 2);
    assert_eq!(receipts[1].tool_name, "task.add");
    assert_eq!(receipts[1].kind, ReceiptKind::Mutation);
    assert!(receipts[1].exit_ok);
}

#[tokio::test]
async fn task_update_done_enforces_evidence_gate_when_citations_or_flag_supplied() {
    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path().join("data");
    let project = dir.path().join("proj");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    let core = new_core(&data);
    let project_str = project.to_string_lossy().into_owned();

    // Create a task via dispatch.
    let created = harness::dispatch_for_test(
        &core,
        HarnessRequest {
            id: "req-add".into(),
            project: project_str.clone(),
            agent_id: Some("agent-gate".into()),
            method: "task.add".into(),
            params: json!({"title": "Ship gated feature"}),
        },
    )
    .await
    .expect("task.add");
    let task_id = created["task"]
        .as_i64()
        .or_else(|| created["id"].as_i64())
        .or_else(|| created["task"]["id"].as_i64())
        .unwrap_or_else(|| panic!("task id missing from response: {created}"));

    // Record a real verification receipt and a non-evidence guide read.
    let output_sha = hex::encode(Sha256::digest(b"all 42 tests green"));
    let proof = core
        .evidence_gate()
        .record(NewToolReceipt {
            agent_id: "agent-gate".into(),
            turn_id: "turn-1".into(),
            tool_name: "process.start".into(),
            kind: ReceiptKind::Execution,
            exit_ok: true,
            artifact_or_output_sha256: output_sha.clone(),
            command_or_target: Some("cargo test -p sikemux-core".into()),
            commit_sha: None,
            brief_summary: "42 tests passed".into(),
            obs_id: Some("obs-cargo-test".into()),
        })
        .expect("record proof");
    let guide = core
        .evidence_gate()
        .record(NewToolReceipt {
            agent_id: "agent-gate".into(),
            turn_id: "turn-1".into(),
            tool_name: "guide".into(),
            kind: ReceiptKind::PassiveRead,
            exit_ok: true,
            artifact_or_output_sha256: hex::encode(Sha256::digest(b"guide")),
            command_or_target: None,
            commit_sha: None,
            brief_summary: "read guide".into(),
            obs_id: Some("obs-guide".into()),
        })
        .expect("record guide");

    // Fabricated citation MUST fail deterministically before updating task.
    let err = harness::dispatch_for_test(
        &core,
        HarnessRequest {
            id: "req-fake".into(),
            project: project_str.clone(),
            agent_id: Some("agent-gate".into()),
            method: "task.update".into(),
            params: json!({
                "task": task_id,
                "status": "done",
                "citations": [{"stepId": 999, "obsId": "obs-fabricated"}]
            }),
        },
    )
    .await
    .unwrap_err();
    assert!(err.contains("Evidence-citation gate rejected"), "{err}");
    assert!(err.contains("fabricated or unknown"), "{err}");

    // Citing a guide read MUST fail deterministically.
    let err = harness::dispatch_for_test(
        &core,
        HarnessRequest {
            id: "req-guide".into(),
            project: project_str.clone(),
            agent_id: Some("agent-gate".into()),
            method: "task.update".into(),
            params: json!({
                "task": task_id,
                "status": "done",
                "citations": [{"stepId": guide.step_id, "obsId": guide.obs_id}]
            }),
        },
    )
    .await
    .unwrap_err();
    assert!(err.contains("non-evidence call"), "{err}");

    // Valid citation with matching SHA-256 and command succeeds.
    let ok = harness::dispatch_for_test(
        &core,
        HarnessRequest {
            id: "req-valid".into(),
            project: project_str.clone(),
            agent_id: Some("agent-gate".into()),
            method: "task.update".into(),
            params: json!({
                "task": task_id,
                "status": "done",
                "citations": [EvidenceCitation {
                    step_id: proof.step_id,
                    obs_id: proof.obs_id.clone(),
                    expected_sha256: Some(output_sha),
                    expected_commit: None,
                    expected_command: Some("cargo test -p sikemux-core".into()),
                    expected_tool: Some("process.start".into()),
                }]
            }),
        },
    )
    .await;
    assert!(ok.is_ok(), "valid gated task.update should pass: {ok:?}");

    // Compact handoff ledger block renders within bounds.
    let handoff = handoff_ledger_block(
        &core,
        "agent-gate",
        LedgerRole::Handoff,
        &"Completed gated feature ".repeat(30),
    )
    .expect("handoff block");
    assert!(handoff.contains(EVIDENCE_LEDGER_HANDOFF_HEADING));
    assert!(handoff.contains("obs-cargo-test"));

    let projected = core.evidence_gate().project_for_agent(
        "agent-gate",
        LedgerRole::Reviewer,
        &"brief ".repeat(80),
    );
    assert!(projected.brief.chars().count() <= LEDGER_BRIEF_BUDGET);
    assert!(projected.evidence.chars().count() <= LEDGER_EVIDENCE_BUDGET);
    assert!(projected.tail_steps.len() <= LEDGER_TAIL_STEPS);
    assert!(!projected.evidence.contains("obs-guide"));
    assert!(projected.evidence.contains("obs-cargo-test"));

    // Gated `git.commit` (`land: true`) rejects fabricated citation before touching git.
    let land_err = harness::dispatch_for_test(
        &core,
        HarnessRequest {
            id: "req-land-fake".into(),
            project: project_str,
            agent_id: Some("agent-gate".into()),
            method: "git.commit".into(),
            params: json!({
                "land": true,
                "message": "ship without proof",
                "citations": [{"stepId": 404, "obsId": "obs-missing"}]
            }),
        },
    )
    .await
    .unwrap_err();
    assert!(
        land_err.contains("Evidence-citation gate rejected"),
        "{land_err}"
    );
}

#[test]
fn core_restart_surfaces_uncertain_wal_reconciliation_context_on_next_turn() {
    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();

    let call_id = {
        let core = new_core(&data);
        let id = core
            .tool_wal()
            .begin_in_flight(
                "agent-crash",
                "turn-99",
                "git.commit",
                &json!({"message": "land changes", "land": true}),
                None,
            )
            .expect("begin in_flight");
        assert_eq!(
            core.tool_wal().get(&id).unwrap().status,
            WalStatus::InFlight
        );
        id
    };

    // Daemon restarts cleanly from the same `data_dir`.
    let restarted = new_core(&data);
    assert_eq!(
        restarted.tool_wal().get(&call_id).unwrap().status,
        WalStatus::Uncertain
    );

    let ctx = reconciliation_context(&restarted, "agent-crash")
        .expect("reconciliation ChatContext must surface after restart");
    assert!(ctx.text.contains(&call_id));
    assert!(ctx.text.contains("DO NOT BLINDLY REPLAY"));
    assert!(ctx.text.contains("git.commit"));

    // Confirm delivery clears pending surfacing while preserving audit row.
    restarted
        .tool_wal()
        .confirm_directive_delivered("agent-crash", true);
    assert!(reconciliation_context(&restarted, "agent-crash").is_none());
}
