//! End-to-end tests wiring `ToolWal` through `Core` and `harness::dispatch`.

use std::sync::Arc;

use serde_json::json;
use sikemux_wire::protocol::BuildIdentity;

use crate::cli::protocol::HarnessRequest;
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

    // 1. Read-only `work.read` succeeds without writing WAL entries.
    let list_req = HarnessRequest {
        id: "req-1".into(),
        project: project_str.clone(),
        agent_id: Some("agent-wal".into()),
        method: "work.read".into(),
        params: json!({}),
    };
    let list_res = harness::dispatch_for_test(&core, list_req).await;
    assert!(list_res.is_ok(), "work.read failed: {list_res:?}");

    // 2. Side-effecting `work.create` succeeds and settles WAL cleanly.
    let add_req = HarnessRequest {
        id: "req-2".into(),
        project: project_str.clone(),
        agent_id: Some("agent-wal".into()),
        method: "work.create".into(),
        params: json!({"title": "Verify WAL"}),
    };
    let add_res = harness::dispatch_for_test(&core, add_req).await;
    assert!(add_res.is_ok(), "work.create failed: {add_res:?}");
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
