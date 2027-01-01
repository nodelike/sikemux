use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use sikemux_calls::messages::MessageKind;
use sikemux_chat::server::chat::{
    Chat, ChatCommand, ChatEventKind, Delivery, Fault, Origin as ChatOrigin,
};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_wire::protocol::{ChatLaunch, ChatStart, PermissionMode};
use tokio::sync::mpsc;

use super::group::{
    self, format_digest, parse_group_spec, DigestKind, GroupBarrier, GroupMember,
    GroupMemberStatus, GroupPolicy, GroupSpec, MAX_GROUP_DIGEST_BYTES,
};
use super::mailbox::{Mailbox, Origin, Queued};
use super::reports::calm_reports;
use super::{from_person, settle};
use crate::cli::protocol::HarnessRequest;
use crate::server::board::verifier::GoalBudget;
use crate::server::board::{self, Adding, By};
use crate::server::chat_state::ChatParts;
use crate::server::names::{Starting, Worker};
use crate::server::parts::Parts;
use crate::server::questions;
use crate::server::serving::ServeCore;
use crate::server::spawn::{
    check_spawn_depth, is_read_only_worker, report_to_lead, Ending, DEFAULT_MAX_SPAWN_DEPTH,
    READ_ONLY_MAX_SPAWN_DEPTH,
};
use crate::server::swarm_safety;
use crate::server::workspace::{add_project, close_agent, AddProjectParams, AddProjectParamsExt};
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{Core, ServerCore};

struct LiveChat {
    chat: Arc<Chat>,
    queue: mpsc::UnboundedReceiver<ChatCommand>,
}

struct TestHarness {
    core: Arc<Core>,
    _dir: tempfile::TempDir,
    project_id: String,
    project_path: std::path::PathBuf,
    folder: String,
    chief: LiveChat,
    open_ids: Vec<String>,
}

async fn setup_core_and_chief() -> TestHarness {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).expect("create repo dir");
    let core = Core::new(Default::default(), Some(dir.path())).expect("core");
    let project = add_project(&core, AddProjectParams::at(repo))
        .await
        .expect("add project");
    let folder = project.path.to_string_lossy().into_owned();

    let draft = json!({
        "id": "chief",
        "provider": "antigravity",
        "project": project.id,
        "cwd": project.path,
        "title": "Chief",
        "permissionMode": "auto",
        "asleep": false,
        "model": "gemini-4-neon",
    });
    core.workspaces()
        .put_agent_draft(draft.as_object().cloned().expect("chief draft object"))
        .expect("chief draft");

    let open: HashSet<String> = ["chief".to_owned()].into_iter().collect();
    core.names().give(
        Starting {
            agent_id: "chief",
            project: folder.clone(),
            provider: Some("antigravity"),
            resume_id: None,
        },
        open,
    );
    core.names()
        .settle(["chief".to_owned()].into_iter().collect());

    let chief_launch = ChatLaunch {
        agent_id: "chief".into(),
        provider: "antigravity".into(),
        cwd: project.path.clone(),
        program: "/bin/false".into(),
        args: Vec::new(),
        env: Default::default(),
        mcp_servers: Vec::new(),
        resume_id: None,
        permission_mode: PermissionMode::Auto,
        model: Some("gemini-4-neon".into()),
        model_provider: None,
        effort: None,
        account: None,
        fallbacks: Vec::new(),
    };
    let chief_inserted = core
        .chats()
        .insert(&core, chief_launch, ChatOrigin::default(), None)
        .expect("insert chief");
    chief_inserted.chat.mark_ready(ChatStart {
        session_id: "ses-chief".into(),
        capabilities: json!({ "steering": true }),
        setup: json!({}),
    });
    let chief = LiveChat {
        chat: chief_inserted.chat,
        queue: chief_inserted.queue,
    };

    TestHarness {
        core,
        _dir: dir,
        project_id: project.id,
        project_path: project.path,
        folder,
        chief,
        open_ids: vec!["chief".to_owned()],
    }
}

impl TestHarness {
    fn seat_worker(
        &mut self,
        agent_id: &str,
        lead_id: &str,
        spec: Option<&GroupSpec>,
    ) -> (LiveChat, String) {
        let mut draft = json!({
            "id": agent_id,
            "provider": "antigravity",
            "project": self.project_id,
            "cwd": self.project_path,
            "title": agent_id,
            "permissionMode": "auto",
            "asleep": false,
            "lead": lead_id,
            "model": "gemini-4-neon",
        });
        if let Some(spec) = spec {
            draft
                .as_object_mut()
                .expect("worker draft object")
                .insert("group".into(), spec.id.clone().into());
        }
        self.core
            .workspaces()
            .put_agent_draft(draft.as_object().cloned().expect("worker draft object"))
            .expect("worker draft");

        self.open_ids.push(agent_id.to_owned());
        let open: HashSet<String> = self.open_ids.iter().cloned().collect();
        let session = format!("ses-{agent_id}");
        let name = self
            .core
            .names()
            .hire(
                Worker {
                    agent_id,
                    lead: lead_id,
                    project: None,
                    provider: "antigravity",
                    session: Some(&session),
                    reports: true,
                    task: None,
                },
                open.clone(),
            )
            .expect("hire worker")
            .name;
        self.core.names().settle(open);

        let launch = ChatLaunch {
            agent_id: agent_id.into(),
            provider: "antigravity".into(),
            cwd: self.project_path.clone(),
            program: "/bin/false".into(),
            args: Vec::new(),
            env: Default::default(),
            mcp_servers: Vec::new(),
            resume_id: None,
            permission_mode: PermissionMode::Auto,
            model: Some("gemini-4-neon".into()),
            model_provider: None,
            effort: None,
            account: None,
            fallbacks: Vec::new(),
        };
        let inserted = self
            .core
            .chats()
            .insert(&self.core, launch, ChatOrigin::default(), None)
            .expect("insert worker");
        inserted.chat.mark_ready(ChatStart {
            session_id: session,
            capabilities: json!({}),
            setup: json!({}),
        });
        if let Some(spec) = spec {
            group::register_member(&self.core, lead_id, agent_id, &name, spec);
        }
        (
            LiveChat {
                chat: inserted.chat,
                queue: inserted.queue,
            },
            name,
        )
    }
}

fn finish_worker_turn(core: &Arc<Core>, inserted: &LiveChat, text: &str) {
    inserted.chat.feed.emit(
        ChatEventKind::Prompt,
        json!({ "text": "Run assigned task" }),
    );
    inserted
        .chat
        .feed
        .emit(ChatEventKind::TurnStarted, json!({}));
    inserted.chat.feed.emit(
        ChatEventKind::SessionUpdate,
        json!({
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": text }
            }
        }),
    );
    inserted.chat.feed.emit(
        ChatEventKind::TurnCompleted,
        json!({ "stopReason": "end_turn" }),
    );
    report_to_lead(core, inserted.chat.agent_id(), Ending::Finished);
}

async fn wait_until_reported(core: &Arc<Core>, agent_id: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while core.harness().mailbox.reporting_until(agent_id).is_some() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for report_to_lead({agent_id}) to finish"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn recv_letter(inserted: &mut LiveChat, timeout: Duration) -> Option<String> {
    tokio::time::timeout(timeout, async {
        while let Some(cmd) = inserted.queue.recv().await {
            if let ChatCommand::Letter { text, reply, .. } = cmd {
                let _ = reply.send(Delivery::NewTurn);
                return text;
            }
        }
        panic!("command queue closed unexpectedly");
    })
    .await
    .ok()
}

fn spec(id: &str, policy: GroupPolicy, timeout_ms: u64) -> GroupSpec {
    GroupSpec {
        id: id.into(),
        policy,
        timeout_ms,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn group_barrier_coalesces_four_clean_completions_into_one_digest() {
    let mut h = setup_core_and_chief().await;
    let group_spec = spec("audit-4", GroupPolicy::BestEffort, 60_000);
    let (w1, n1) = h.seat_worker("w1", "chief", Some(&group_spec));
    let (w2, n2) = h.seat_worker("w2", "chief", Some(&group_spec));
    let (w3, n3) = h.seat_worker("w3", "chief", Some(&group_spec));
    let (w4, n4) = h.seat_worker("w4", "chief", Some(&group_spec));

    // Complete 1, 2, 3 cleanly — none should wake @Chief early.
    finish_worker_turn(&h.core, &w1, "Landed commit abc1234 fixing the parser.");
    finish_worker_turn(&h.core, &w2, "Reviewed module B, no issues found.");
    finish_worker_turn(&h.core, &w3, "Drafted migration notes in scratch.");

    assert!(
        recv_letter(&mut h.chief, Duration::from_millis(250))
            .await
            .is_none(),
        "lead must NOT wake before the 4th sibling settles"
    );
    assert!(group::is_in_active_group(&h.core, "w4"));

    // 4th sibling settles -> single consolidated wake <= 4 KB.
    finish_worker_turn(&h.core, &w4, "Benchmarks passed with +12% throughput.");

    let delivered = recv_letter(&mut h.chief, Duration::from_secs(3))
        .await
        .expect("lead must wake once all 4 siblings settle");
    assert!(
        delivered.contains("Group \"audit-4\" settled (4/4 done):"),
        "unexpected digest: {delivered}"
    );
    assert!(delivered.contains("| Agent | Status | Summary | Ref |"));
    assert!(delivered.contains(&format!("@{n1}")));
    assert!(delivered.contains(&format!("@{n2}")));
    assert!(delivered.contains(&format!("@{n3}")));
    assert!(delivered.contains(&format!("@{n4}")));
    assert!(!group::is_in_active_group(&h.core, "w4"));

    // Stress-test 4 KB bound directly on format_digest with 60 verbose members.
    let huge_barrier = GroupBarrier {
        group_id: "huge-group".into(),
        lead_id: "chief".into(),
        policy: GroupPolicy::BestEffort,
        created_at: 1,
        deadline_ms: 60_000,
        disarmed: true,
        pending_spawns: 0,
        generation: 0,
        members: (0..60)
            .map(|i| GroupMember {
                agent_id: format!("w-{i}"),
                name: format!("Worker{i}"),
                status: GroupMemberStatus::Done {
                    summary: "x".repeat(250),
                    ref_text: Some(format!("commit {i:07x}")),
                },
            })
            .collect(),
    };
    let digest = format_digest(&huge_barrier, &DigestKind::Settled);
    assert!(
        digest.len() <= MAX_GROUP_DIGEST_BYTES,
        "digest exceeded 4 KB: {} bytes",
        digest.len()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn group_barrier_best_effort_alerts_immediately_on_failure_and_keeps_barrier_armed() {
    let mut h = setup_core_and_chief().await;
    let group_spec = spec("best-effort-g", GroupPolicy::BestEffort, 60_000);
    let (_w1, n1) = h.seat_worker("w1", "chief", Some(&group_spec));
    let (w2, n2) = h.seat_worker("w2", "chief", Some(&group_spec));
    let (w3, n3) = h.seat_worker("w3", "chief", Some(&group_spec));

    // w1 fails with auth/gone -> immediate urgent alert wake while barrier stays armed for w2 & w3.
    report_to_lead(
        &h.core,
        "w1",
        Ending::Gone {
            reason: Some("Authentication required".into()),
            mid_turn: false,
            asked: false,
        },
    );

    let alert = recv_letter(&mut h.chief, Duration::from_secs(3))
        .await
        .expect("best_effort must wake lead immediately on failure");
    assert!(
        alert.contains(&format!(
            "[Group best-effort-g: @{n1} failed (Authentication required); 2/3 still running]"
        )),
        "unexpected alert: {alert}"
    );
    assert!(
        group::is_in_active_group(&h.core, "w2"),
        "barrier must remain armed for remaining siblings under best_effort"
    );

    // w2 finishes -> still held because w3 is active.
    finish_worker_turn(&h.core, &w2, "w2 done cleanly.");
    wait_until_reported(&h.core, "w2").await;
    assert!(
        recv_letter(&mut h.chief, Duration::from_millis(250))
            .await
            .is_none(),
        "w2 completion must stay held while w3 is still active"
    );

    // w3 finishes -> final consolidated digest emitted.
    finish_worker_turn(&h.core, &w3, "w3 done cleanly.");
    let digest = recv_letter(&mut h.chief, Duration::from_secs(3))
        .await
        .expect("final digest must fire once last sibling finishes");
    assert!(
        digest.contains("Group \"best-effort-g\" settled (2/3 done, 1 failed):"),
        "unexpected digest: {digest}"
    );
    assert!(digest.contains(&format!("| @{n1} | failed |")));
    assert!(digest.contains(&format!("| @{n2} | done |")));
    assert!(digest.contains(&format!("| @{n3} | done |")));
}

#[tokio::test(flavor = "multi_thread")]
async fn group_barrier_first_fail_flushes_immediately_and_disarms() {
    let mut h = setup_core_and_chief().await;
    let group_spec = spec("first-fail-g", GroupPolicy::FirstFail, 60_000);
    let (w1, n1) = h.seat_worker("w1", "chief", Some(&group_spec));
    let (w2, n2) = h.seat_worker("w2", "chief", Some(&group_spec));
    let (_w3, n3) = h.seat_worker("w3", "chief", Some(&group_spec));

    finish_worker_turn(&h.core, &w1, "Part 1 complete.");
    wait_until_reported(&h.core, "w1").await;
    assert!(recv_letter(&mut h.chief, Duration::from_millis(200))
        .await
        .is_none());

    // w2 hits usage limit -> immediate flush under first_fail.
    w2.chat.turn_failing(
        &json!({
            "message": "Usage limit reached. Please try again later.",
            "failure": { "kind": "limit" }
        }),
        Fault::Account,
    );
    report_to_lead(
        &h.core,
        "w2",
        Ending::Failed("Usage limit reached. Please try again later.".into()),
    );
    let digest = recv_letter(&mut h.chief, Duration::from_secs(3))
        .await
        .expect("first_fail must flush immediately on first failure");
    assert!(
        digest.contains("flushed early (policy: first_fail"),
        "unexpected digest: {digest}"
    );
    assert!(digest.contains(&format!("| @{n1} | done |")));
    assert!(digest.contains(&format!("| @{n2} | failed |")));
    assert!(digest.contains(&format!("| @{n3} | still_running |")));
    assert!(!group::is_in_active_group(&h.core, "w3"));
}

#[tokio::test(flavor = "multi_thread")]
async fn group_barrier_lead_ask_bypasses_immediately_while_person_ask_does_not_wake_lead() {
    let mut h = setup_core_and_chief().await;
    let group_spec = spec("ask-g", GroupPolicy::BestEffort, 60_000);
    let (w1, n1) = h.seat_worker("w1", "chief", Some(&group_spec));
    let (_w2, n2) = h.seat_worker("w2", "chief", Some(&group_spec));

    // 1. Lead-targeted ask (`Stage::Lead`) must bypass the barrier immediately so zero deadlock.
    let ask_req = HarnessRequest {
        id: "ask-1".into(),
        project: h.folder.clone(),
        agent_id: Some("w1".into()),
        method: "ask".into(),
        params: json!({
            "title": "API shape",
            "question": "Should we expose v1 or v2?",
        }),
    };
    let (reply, delivered_ask) = tokio::join!(
        questions::ask(&h.core, &ask_req),
        recv_letter(&mut h.chief, Duration::from_secs(3)),
    );
    let reply = reply.expect("lead ask");
    assert_eq!(reply["delivery"], "saved_and_notified");
    assert!(reply["next"]
        .as_str()
        .is_some_and(|next| next.contains("do_not_retry")));
    assert!(
        h.core.harness().questions.has_open_for_lead("w1"),
        "lead ask should be open at Stage::Lead"
    );
    let delivered_ask = delivered_ask.expect("lead-targeted ask must bypass barrier immediately");
    assert!(
        delivered_ask.contains("Should we expose v1 or v2?"),
        "expected lead question in letter: {delivered_ask}"
    );
    assert!(
        group::is_in_active_group(&h.core, "w1"),
        "barrier stays armed after lead ask"
    );

    // 2. Person-targeted ask (`Stage::Person`) must NOT wake the lead early, and counts as settled
    // once remaining siblings complete.
    questions::ask_for_dialog(
        &h.core,
        "w2",
        "dlg-person-1".into(),
        "Approve billing",
        "Confirm production deploy cost?",
        Vec::new(),
    )
    .expect("person dialog ask");
    assert!(
        recv_letter(&mut h.chief, Duration::from_millis(250))
            .await
            .is_none(),
        "person-targeted ask must NOT wake lead early while sibling w1 is still active"
    );

    // Clear w1's answered lead question and complete w1 cleanly -> barrier settles with 1 done + 1 awaiting_person_ask.
    h.core.harness().questions.clear_for("w1");
    finish_worker_turn(&h.core, &w1, "Implemented v2 API.");

    let digest = recv_letter(&mut h.chief, Duration::from_secs(3))
        .await
        .expect("barrier must release once remaining sibling finishes alongside AwaitingPersonAsk");
    assert!(
        digest.contains("1/2 done, 1 awaiting person"),
        "unexpected digest: {digest}"
    );
    assert!(digest.contains(&format!("| @{n1} | done |")));
    assert!(digest.contains(&format!("| @{n2} | awaiting_person_ask |")));
}

#[tokio::test(flavor = "multi_thread")]
async fn group_barrier_close_releases_without_timeout_and_timeout_emits_partial_digest() {
    let mut h = setup_core_and_chief().await;
    let group_spec = spec("close-g", GroupPolicy::BestEffort, 60_000);
    let (w1, _n1) = h.seat_worker("w1", "chief", Some(&group_spec));
    let (_w2, n2) = h.seat_worker("w2", "chief", Some(&group_spec));

    finish_worker_turn(&h.core, &w1, "Done cleanly.");
    wait_until_reported(&h.core, "w1").await;
    assert!(recv_letter(&mut h.chief, Duration::from_millis(200))
        .await
        .is_none());

    // Closing w2 via real workspace close_agent releases the barrier immediately without waiting for timeout.
    close_agent(&h.core, "w2".into()).expect("close w2");
    let digest = recv_letter(&mut h.chief, Duration::from_secs(3))
        .await
        .expect("closing last active sibling must release barrier immediately");
    assert!(
        digest.contains("1/2 done, 1 closed"),
        "unexpected digest: {digest}"
    );
    assert!(digest.contains(&format!("| @{n2} | closed |")));

    // Timeout expiry emits partial digest with done, still_running, failed, awaiting_person_ask.
    let timeout_spec = spec("timeout-g", GroupPolicy::BestEffort, 1_000);
    let (_t1, nt1) = h.seat_worker("t1", "chief", Some(&timeout_spec));
    let (_t2, nt2) = h.seat_worker("t2", "chief", Some(&timeout_spec));
    let (_t3, nt3) = h.seat_worker("t3", "chief", Some(&timeout_spec));
    let (_t4, nt4) = h.seat_worker("t4", "chief", Some(&timeout_spec));

    let _ = group::complete_member(&h.core, "t1", "Finished step 1".into(), None).await;
    // Drain the immediate best_effort alert from t3 concurrently with fail_member delivery.
    let _ = tokio::join!(
        group::fail_member(&h.core, "t3", "OOM".into(), None),
        recv_letter(&mut h.chief, Duration::from_secs(3)),
    );
    let _ = group::note_person_ask(&h.core, "t4", "Needs approval".into());

    // Force deadline into the past and run settle().
    h.core.harness().mailbox.change(|state| {
        let key = GroupBarrier::key("chief", "timeout-g");
        if let Some(b) = state.group_barriers.get_mut(&key) {
            b.deadline_ms = epoch_ms().saturating_sub(10);
        }
    });
    settle(&h.core);

    let partial = recv_letter(&mut h.chief, Duration::from_secs(3))
        .await
        .expect("expired barrier must emit partial digest");
    assert!(
        partial.contains(
            "Group \"timeout-g\" timed out (done: 1, still_running: 1, failed: 1, awaiting_person_ask: 1):"
        ),
        "unexpected partial digest: {partial}"
    );
    assert!(partial.contains(&format!("| @{nt1} | done |")));
    assert!(partial.contains(&format!("| @{nt2} | still_running |")));
    assert!(partial.contains(&format!("| @{nt3} | failed |")));
    assert!(partial.contains(&format!("| @{nt4} | awaiting_person_ask |")));
    assert!(!group::is_in_active_group(&h.core, "t2"));
}

#[tokio::test(flavor = "multi_thread")]
async fn group_barrier_person_wrote_prepends_compact_status_header_and_keeps_barrier_armed() {
    let mut h = setup_core_and_chief().await;
    let group_spec = spec("mid-wait-g", GroupPolicy::BestEffort, 60_000);
    let (w1, _n1) = h.seat_worker("w1", "chief", Some(&group_spec));
    let (_w2, _n2) = h.seat_worker("w2", "chief", Some(&group_spec));
    let (_w3, _n3) = h.seat_worker("w3", "chief", Some(&group_spec));

    finish_worker_turn(&h.core, &w1, "RAW_INTERNAL_SIBLING_OUTPUT_SHOULD_STAY_HELD");
    wait_until_reported(&h.core, "w1").await;
    assert!(recv_letter(&mut h.chief, Duration::from_millis(200))
        .await
        .is_none());

    // calm_reports returns the compact 1-line status header without draining the barrier or raw text.
    let ctx = calm_reports(&h.core, "chief").expect("compact status header");
    assert!(
        ctx.text.contains("[Group mid-wait-g: 1/3 done, 2 running]"),
        "missing status header in calm_reports: {}",
        ctx.text
    );
    assert!(!ctx
        .text
        .contains("RAW_INTERNAL_SIBLING_OUTPUT_SHOULD_STAY_HELD"));
    assert!(group::is_in_active_group(&h.core, "w2"));

    // from_person delivers the person's message with the 1-line status header while keeping barrier armed.
    from_person(&h.core, "chief", "Hey Chief, quick check".to_owned()).expect("from_person");
    settle(&h.core);
    let msg = recv_letter(&mut h.chief, Duration::from_secs(3))
        .await
        .expect("person message delivered immediately");
    assert!(
        msg.contains("[Group mid-wait-g: 1/3 done, 2 running]"),
        "missing status header in person message: {msg}"
    );
    assert!(msg.contains("Hey Chief, quick check"));
    assert!(!msg.contains("RAW_INTERNAL_SIBLING_OUTPUT_SHOULD_STAY_HELD"));
    assert!(group::is_in_active_group(&h.core, "w2"));
    assert!(group::is_in_active_group(&h.core, "w3"));
}

#[test]
fn group_barrier_and_origin_group_persist_across_mailbox_reload() {
    let dir = tempfile::tempdir().expect("tempdir");

    let mailbox = Mailbox::new(Some(dir.path()), |_| true);
    let key = GroupBarrier::key("chief", "persist-g");
    let empty_key = GroupBarrier::key("chief", "pre-register-only");
    mailbox.change(|state| {
        state.group_barriers.insert(
            key.clone(),
            GroupBarrier {
                group_id: "persist-g".into(),
                lead_id: "chief".into(),
                policy: GroupPolicy::FirstFail,
                created_at: 100,
                deadline_ms: 600_100,
                members: vec![
                    GroupMember {
                        agent_id: "w1".into(),
                        name: "Alpha".into(),
                        status: GroupMemberStatus::Done {
                            summary: "ok".into(),
                            ref_text: Some("abc1234".into()),
                        },
                    },
                    GroupMember {
                        agent_id: "w2".into(),
                        name: "Beta".into(),
                        status: GroupMemberStatus::Active,
                    },
                ],
                disarmed: false,
                pending_spawns: 3,
                generation: 5,
            },
        );
        state.group_barriers.insert(
            empty_key.clone(),
            GroupBarrier {
                group_id: "pre-register-only".into(),
                lead_id: "chief".into(),
                policy: GroupPolicy::FirstFail,
                created_at: 100,
                deadline_ms: 600_100,
                members: Vec::new(),
                disarmed: false,
                pending_spawns: 2,
                generation: 4,
            },
        );
    });
    mailbox.wait(
        "chief",
        Queued {
            text: "queued note".into(),
            origin: Some(Origin {
                from: "w1".into(),
                kind: MessageKind::Report,
                awaited: false,
                prompt_wake: false,
                calm: None,
                group: Some("persist-g".into()),
            }),
            mark: None,
            paths: Vec::new(),
            coalesce: None,
            delayed_since: None,
            coalesced: 0,
            after_turn: false,
        },
    );

    mailbox.flush();
    let reloaded = Mailbox::new(Some(dir.path()), |_| true);
    {
        let state = reloaded.state.locked();
        let barrier = state
            .group_barriers
            .get(&key)
            .expect("group barrier must survive restart");
        assert_eq!(barrier.group_id, "persist-g");
        assert_eq!(barrier.policy, GroupPolicy::FirstFail);
        assert_eq!(barrier.members.len(), 2);
        assert_eq!(
            barrier.pending_spawns, 0,
            "runtime pending_spawns must reset to 0 across restart"
        );
        assert_eq!(barrier.generation, 5);
        assert!(!barrier.disarmed);
        assert!(
            !state.group_barriers.contains_key(&empty_key),
            "empty pre-registration barrier must not survive restart as an orphan"
        );
        assert!(
            state.next_group_generation >= 5,
            "generation counter must resume above reloaded barriers"
        );
    }
    // Legacy persisted payload with an explicit pendingSpawns field must still load with 0.
    let legacy: GroupBarrier = serde_json::from_value(json!({
        "groupId": "legacy-g",
        "leadId": "chief",
        "policy": "first_fail",
        "createdAt": 100,
        "deadlineMs": 600_100,
        "members": [],
        "pendingSpawns": 4,
        "disarmed": false
    }))
    .expect("deserialize legacy barrier");
    assert_eq!(legacy.pending_spawns, 0);
    assert_eq!(legacy.generation, 0);
    let taken = reloaded.take("chief");
    assert_eq!(taken.len(), 1);
    assert_eq!(
        taken[0].origin.as_ref().and_then(|o| o.group.as_deref()),
        Some("persist-g")
    );

    // Parameter parsing validation.
    assert!(parse_group_spec(&json!({})).expect("empty group").is_none());
    assert!(parse_group_spec(&json!({"groupPolicy": "first_fail"})).is_err());
    assert!(parse_group_spec(&json!({"group": "ok", "groupPolicy": "bogus"})).is_err());
    assert!(parse_group_spec(&json!({"group": "ok", "groupTimeoutMs": 500})).is_err());
    let parsed = parse_group_spec(&json!({
        "group": "ok",
        "groupPolicy": "first_fail",
        "groupTimeoutMs": 30_000,
    }))
    .expect("valid group")
    .expect("present group");
    assert_eq!(parsed.id, "ok");
    assert_eq!(parsed.policy, GroupPolicy::FirstFail);
    assert_eq!(parsed.timeout_ms, 30_000);
}

#[test]
fn max_spawn_depth_guard_enforces_default_and_readonly_limits() {
    let core = Core::new(Default::default(), None).expect("core");
    let project = "/tmp/depth-test";
    let open = |ids: &[&str]| -> HashSet<String> { ids.iter().map(|s| (*s).to_owned()).collect() };

    // Chain: chief (depth 0) -> w1 (depth 1) -> w2 (depth 2) -> w3 (depth 3).
    core.names().give(
        Starting {
            agent_id: "chief",
            project: project.to_owned(),
            provider: Some("antigravity"),
            resume_id: None,
        },
        open(&["chief"]),
    );
    for (id, lead, ids) in [
        ("w1", "chief", &["chief", "w1"][..]),
        ("w2", "w1", &["chief", "w1", "w2"][..]),
        ("w3", "w2", &["chief", "w1", "w2", "w3"][..]),
    ] {
        core.names()
            .hire(
                Worker {
                    agent_id: id,
                    lead,
                    project: None,
                    provider: "antigravity",
                    session: None,
                    reports: true,
                    task: None,
                },
                open(ids),
            )
            .expect("hire");
    }

    assert_eq!(DEFAULT_MAX_SPAWN_DEPTH, 2);
    assert_eq!(READ_ONLY_MAX_SPAWN_DEPTH, 3);

    // Standard workers: depth 1 (from chief) and depth 2 (from w1) allowed; depth 3 (from w2) blocked.
    assert!(check_spawn_depth(&core, "chief", false).is_ok());
    assert!(check_spawn_depth(&core, "w1", false).is_ok());
    let err = check_spawn_depth(&core, "w2", false)
        .expect_err("depth 3 must be blocked for standard workers");
    assert!(err.contains("max_spawn_depth"), "unexpected error: {err}");

    // Read-only workers: depth 3 (from w2) allowed; depth 4 (from w3) blocked.
    assert!(check_spawn_depth(&core, "w2", true).is_ok());
    let err_ro = check_spawn_depth(&core, "w3", true)
        .expect_err("depth 4 must be blocked for read-only workers");
    assert!(
        err_ro.contains("max_spawn_depth"),
        "unexpected error: {err_ro}"
    );

    // Read-only classification helper checks.
    assert!(is_read_only_worker(&json!({"role": "verify"}), false));
    assert!(is_read_only_worker(&json!({"role": "research"}), false));
    assert!(!is_read_only_worker(&json!({"role": "verify"}), true));
    assert!(!is_read_only_worker(&json!({"role": "deep"}), false));
}

#[tokio::test(flavor = "multi_thread")]
async fn swarm_safety_tracks_per_work_spend_and_enforces_goal_budget() {
    let core = Core::new(Default::default(), None).expect("core");
    let dir = tempfile::tempdir().expect("tempdir");
    let project = add_project(&core, AddProjectParams::at(dir.path().to_path_buf()))
        .await
        .expect("add project");
    let folder = project.path.to_string_lossy().into_owned();

    // Create a root Work card and a child task under it.
    let (root_id, _) = board::add_card(
        &core,
        &folder,
        &By::Person,
        Adding {
            title: "Ship Phase 2".into(),
            ..Adding::default()
        },
        None,
    )
    .expect("add root work");
    let (child_id, _) = board::add_card(
        &core,
        &folder,
        &By::Person,
        Adding {
            title: "Build barrier".into(),
            parent: Some(root_id),
            ..Adding::default()
        },
        Some("worker-a"),
    )
    .expect("add child card");

    // Claiming/creating with holder binds worker-a to the root Work in swarm_safety.
    assert_eq!(
        swarm_safety::work_of_agent(&core, "worker-a"),
        Some((folder.clone(), root_id))
    );

    // Setting GoalBudget.max_usd mirrors the cap into swarm_safety via BoardAbove without lock inversion.
    board::verifier::set_budget(
        &core,
        &folder,
        child_id,
        GoalBudget {
            max_usd: Some(5.0),
            ..GoalBudget::default()
        },
    )
    .expect("set budget");

    // Bind a second worker to the same Work (as happens on sub-worker spawn).
    swarm_safety::bind_agent_work(&core, "worker-b", &folder, root_id, None);

    swarm_safety::record_estimated_cost(&core, "worker-a", &folder, 2.25);
    swarm_safety::record_estimated_cost(&core, "worker-b", &folder, 1.50);
    assert!((swarm_safety::work_spend_usd(&core, &folder, root_id) - 3.75).abs() < 1e-6);
    assert!(swarm_safety::check_work_budget(&core, &folder, root_id).is_ok());
    assert!(swarm_safety::check_agent_work_budget(&core, "worker-a").is_ok());

    // Push combined spend past $5.00 -> budget rejects new spawns for this Work.
    swarm_safety::record_estimated_cost(&core, "worker-b", &folder, 1.50);
    assert!((swarm_safety::work_spend_usd(&core, &folder, root_id) - 5.25).abs() < 1e-6);
    let err = swarm_safety::check_work_budget(&core, &folder, root_id)
        .expect_err("exhausted work budget must block spawn");
    assert!(
        err.contains("spend budget exhausted"),
        "unexpected error: {err}"
    );
    assert!(swarm_safety::check_agent_work_budget(&core, "worker-a").is_err());

    // Forgetting an agent drops its agent_work entry while preserving cumulative Work spend.
    swarm_safety::forget_agent(&core, "worker-a");
    assert_eq!(swarm_safety::work_of_agent(&core, "worker-a"), None);
    assert!((swarm_safety::work_spend_usd(&core, &folder, root_id) - 5.25).abs() < 1e-6);
    assert!(swarm_safety::check_work_budget(&core, &folder, root_id).is_err());

    // Raising the budget unblocks the Work immediately.
    board::verifier::set_budget(
        &core,
        &folder,
        root_id,
        GoalBudget {
            max_usd: Some(10.0),
            ..GoalBudget::default()
        },
    )
    .expect("raise budget");
    assert!(swarm_safety::check_work_budget(&core, &folder, root_id).is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn antigravity_completed_review_reports_with_auth_and_fail_prose_settle_as_done() {
    let mut h = setup_core_and_chief().await;
    let group_spec = spec("pr118-review", GroupPolicy::FirstFail, 60_000);
    let (r1, n1) = h.seat_worker("r1", "chief", Some(&group_spec));
    let (r2, n2) = h.seat_worker("r2", "chief", Some(&group_spec));
    let (r3, n3) = h.seat_worker("r3", "chief", Some(&group_spec));

    // Completed review reports mentioning auth/token/OAuth/401/auth required/SignInRequired/
    // REQUEST CHANGES/FAIL/blocker/failed/usage limit reached must never trigger false failure
    // alerts or early first_fail flushes.
    finish_worker_turn(
        &h.core,
        &r1,
        "### Reviewer 1 Report: Auth & OAuth Middleware\n\n\
         Verified `auth required` guard and OAuth token refresh path.\n\
         - Unauthenticated requests return HTTP 401 (`SignInRequired`).\n\
         - Token expiry check: PASS.\n\
         - Usage limit reached fallback copy: PASS.",
    );
    wait_until_reported(&h.core, "r1").await;
    assert!(
        recv_letter(&mut h.chief, Duration::from_millis(250))
            .await
            .is_none(),
        "completed review containing auth/token/401 prose must NOT trigger a failure alert or early flush"
    );

    finish_worker_turn(
        &h.core,
        &r2,
        "## Reviewer 2 Security Findings\n\n\
         - Blocker: missing OAuth token audience check on `/v1/admin`.\n\
         - Test `auth_rejects_expired_token`: FAIL (returns 200 instead of 401).\n\
         - Could not verify rate-limit header because staging was not configured.",
    );
    wait_until_reported(&h.core, "r2").await;
    assert!(
        recv_letter(&mut h.chief, Duration::from_millis(250))
            .await
            .is_none(),
        "completed review containing Blocker/FAIL/could not prose must NOT trigger a failure alert"
    );

    finish_worker_turn(
        &h.core,
        &r3,
        "### Verdict: REQUEST CHANGES\n\n\
         2 failed assertions in auth integration suite; authentication required middleware needs \
         a 401 test before merge.",
    );

    let digest = recv_letter(&mut h.chief, Duration::from_secs(3))
        .await
        .expect("barrier must settle once all 3 completed reviewers finish");
    assert!(
        digest.contains("Group \"pr118-review\" settled (3/3 done):"),
        "expected clean 3/3 done digest, got: {digest}"
    );
    assert!(
        !digest.contains("flushed early")
            && !digest.contains("| failed |")
            && !digest.contains("auth required:"),
        "completed review reports must never be classified as failed/auth-required: {digest}"
    );
    assert!(digest.contains(&format!("| @{n1} | done |")), "{digest}");
    assert!(digest.contains(&format!("| @{n2} | done |")), "{digest}");
    assert!(digest.contains(&format!("| @{n3} | done |")), "{digest}");
}

#[tokio::test(flavor = "multi_thread")]
async fn antigravity_real_auth_401_and_sign_in_required_turns_classify_as_auth_failure() {
    let mut h = setup_core_and_chief().await;

    // 1. best_effort: structured 401 / SignInRequired turn failure triggers immediate urgent alert
    //    with sign-in context while keeping the barrier armed for remaining siblings.
    let best_effort = spec("auth-best-effort", GroupPolicy::BestEffort, 60_000);
    let (w1, n1) = h.seat_worker("auth-w1", "chief", Some(&best_effort));
    let (w2, n2) = h.seat_worker("auth-w2", "chief", Some(&best_effort));

    w1.chat.turn_failing(
        &json!({
            "message": "HTTP 401 Unauthorized: SignInRequired",
            "failure": { "kind": "signIn" }
        }),
        Fault::Account,
    );
    report_to_lead(
        &h.core,
        "auth-w1",
        Ending::Failed("HTTP 401 Unauthorized: SignInRequired".into()),
    );

    let alert = recv_letter(&mut h.chief, Duration::from_secs(3))
        .await
        .expect("real 401 SignInRequired failure must emit immediate urgent alert");
    assert!(
        alert.contains(&format!(
            "[Group auth-best-effort: @{n1} failed (HTTP 401 Unauthorized: SignInRequired); 1/2 still running]"
        )),
        "unexpected auth failure alert: {alert}"
    );
    assert!(
        alert.contains("auto-failover=unavailable (sign-in required)"),
        "auth failure detail must carry sign-in failover context: {alert}"
    );

    finish_worker_turn(&h.core, &w2, "Review finished cleanly.");
    let digest = recv_letter(&mut h.chief, Duration::from_secs(3))
        .await
        .expect("final digest must fire once sibling finishes");
    assert!(
        digest.contains("Group \"auth-best-effort\" settled (1/2 done, 1 failed):"),
        "{digest}"
    );
    assert!(digest.contains(&format!("| @{n1} | failed |")), "{digest}");
    assert!(digest.contains(&format!("| @{n2} | done |")), "{digest}");

    // 2. first_fail: opaque structured FailureKind::SignIn prefixes `auth required:` and flushes.
    let first_fail = spec("auth-first-fail", GroupPolicy::FirstFail, 60_000);
    let (w3, n3) = h.seat_worker("auth-w3", "chief", Some(&first_fail));
    let (_w4, n4) = h.seat_worker("auth-w4", "chief", Some(&first_fail));

    w3.chat.turn_failing(
        &json!({
            "message": "session credentials expired",
            "failure": { "kind": "signIn" }
        }),
        Fault::Account,
    );
    report_to_lead(
        &h.core,
        "auth-w3",
        Ending::Failed("session credentials expired".into()),
    );

    let flushed = recv_letter(&mut h.chief, Duration::from_secs(3))
        .await
        .expect("structured SignIn failure must flush first_fail barrier immediately");
    assert!(
        flushed.contains("flushed early (policy: first_fail")
            && flushed.contains("auth required: session credentials expired"),
        "expected auth-required first_fail flush, got: {flushed}"
    );
    assert!(
        flushed.contains(&format!("| @{n3} | failed |")),
        "{flushed}"
    );
    assert!(
        flushed.contains(&format!("| @{n4} | still_running |")),
        "{flushed}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_grouped_workers_aggregate_through_from_host_into_one_digest() {
    let mut h = setup_core_and_chief().await;
    let group_spec = spec("remote-sweep", GroupPolicy::BestEffort, 60_000);

    // Seat two remote workers (tracked in hosts().team, not local workspaces/chats).
    for (id, name) in [("remote-w1", "Nova"), ("remote-w2", "Vega")] {
        h.core
            .hosts()
            .team
            .add(crate::server::hosts::team::Foreign {
                agent_id: id.to_owned(),
                host: "peer-1".to_owned(),
                role: crate::server::hosts::team::Role::Worker,
                project: h.folder.clone(),
                name: name.to_owned(),
                cli: "claude".to_owned(),
                parent: Some("chief".to_owned()),
                status: sikemux_wire::protocol::AgentStatus::Working,
                said: None,
                active_at: None,
                last_heard: None,
                repo: None,
                landed: None,
                landed_head: None,
                branch: None,
                remote_only: false,
                pending: None,
                permission_mode: None,
            });
        group::register_member(&h.core, "chief", id, name, &group_spec);
    }

    // Sweeping barriers must NOT prematurely mark live remote workers as Closed.
    let (flushed_early, _) = group::sweep_barriers(&h.core, |core, id| {
        core.workspaces().closed(id)
            && core.chats().get(id).is_none()
            && core.agent_session(id).is_none()
            && core.hosts().team.get(id).is_none()
            && !crate::server::swarm_safety::is_queued_agent(core, id)
    });
    assert!(
        flushed_early.is_empty(),
        "live remote workers must stay active during sweep"
    );

    // Remote worker 1 finishes via from_host: held in barrier (no early wake).
    let res1 = crate::server::messages::from_host(
        &h.core,
        Some("peer-1"),
        crate::server::messages::Carried {
            kind: MessageKind::Report,
            from_id: "remote-w1".to_owned(),
            from_name: "Nova".to_owned(),
            to: "chief".to_owned(),
            cli: "claude".to_owned(),
            text: "Finished its turn and wrote:\n\nChecked core module: 0 issues.".to_owned(),
            note: None,
            answered: None,
            question: None,
            run_on: None,
            from_boundary: None,
        },
        None,
    )
    .await
    .expect("from_host report 1");
    assert_eq!(res1["delivery"], "grouped");
    assert!(
        recv_letter(&mut h.chief, Duration::from_millis(80))
            .await
            .is_none(),
        "chief must not wake before sibling finishes"
    );

    // Remote worker 2 finishes via from_host: barrier settles and wakes chief once.
    // Drive `from_host` and `recv_letter` concurrently because `deliver` awaits the
    // `ChatCommand::Letter` reply channel answered by `recv_letter`.
    let core_for_report = h.core.clone();
    let report_fut = crate::server::messages::from_host(
        &core_for_report,
        Some("peer-1"),
        crate::server::messages::Carried {
            kind: MessageKind::Report,
            from_id: "remote-w2".to_owned(),
            from_name: "Vega".to_owned(),
            to: "chief".to_owned(),
            cli: "claude".to_owned(),
            text: "Finished its turn and wrote:\n\nChecked host module: all clean.".to_owned(),
            note: None,
            answered: None,
            question: None,
            run_on: None,
            from_boundary: None,
        },
        None,
    );
    let (res2, digest) = tokio::join!(
        report_fut,
        recv_letter(&mut h.chief, Duration::from_secs(3))
    );
    let res2 = res2.expect("from_host report 2");
    assert_eq!(res2["delivery"], "grouped");

    let digest =
        digest.expect("chief must receive consolidated digest once both remote workers finish");
    assert!(
        digest.contains("Group \"remote-sweep\" settled (2/2 done):"),
        "{digest}"
    );
    assert!(
        digest.contains("Checked core module: 0 issues."),
        "{digest}"
    );
    assert!(
        digest.contains("Checked host module: all clean."),
        "{digest}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn batch_pending_spawns_prevents_early_disarm_and_cleans_up_all_failed_batch() {
    let mut h = setup_core_and_chief().await;
    let group_spec = spec("race-batch", GroupPolicy::BestEffort, 60_000);

    // Reserve 2 reporting batch slots before either child registers.
    let mut slots = group::reserve_batch(&h.core, "chief", &group_spec, 2);
    let slot_fast = slots.pop();
    let slot_slow = slots.pop();

    // W1 registers (consuming its slot -> pending_spawns == 1) and settles immediately while W2
    // has not yet registered. The barrier MUST NOT disarm early or wake chief.
    group::register_member_with_slot(&h.core, "chief", "w-fast", "Fast", &group_spec, slot_fast);
    assert!(group::complete_member(&h.core, "w-fast", "fast done".into(), None).await);
    assert!(
        recv_letter(&mut h.chief, Duration::from_millis(80))
            .await
            .is_none(),
        "barrier must not flush early while pending_spawns > 0"
    );
    assert!(group::is_in_active_group_for_lead(
        &h.core, "chief", "w-fast"
    ));

    // W2 registers later (consuming its slot -> pending_spawns == 0); barrier stays armed until W2 completes.
    group::register_member_with_slot(&h.core, "chief", "w-slow", "Slow", &group_spec, slot_slow);
    assert!(
        recv_letter(&mut h.chief, Duration::from_millis(80))
            .await
            .is_none(),
        "barrier must stay armed while W2 is still active"
    );

    // W2 finishes: single consolidated digest arrives containing BOTH W1 and W2.
    let core_for_complete = h.core.clone();
    let complete_fut =
        group::complete_member(&core_for_complete, "w-slow", "slow done".into(), None);
    let (completed, digest) = tokio::join!(
        complete_fut,
        recv_letter(&mut h.chief, Duration::from_secs(3))
    );
    assert!(completed);
    let digest = digest.expect("chief receives single consolidated digest");
    assert!(
        digest.contains("Group \"race-batch\" settled (2/2 done):"),
        "{digest}"
    );
    assert!(digest.contains("fast done"), "{digest}");
    assert!(digest.contains("slow done"), "{digest}");

    // All-failed batch: reserving 2 slots and dropping both without registering cleans up
    // the barrier without leaving a zombie entry.
    let doomed_spec = spec("doomed-batch", GroupPolicy::BestEffort, 60_000);
    let doomed_slots = group::reserve_batch(&h.core, "chief", &doomed_spec, 2);
    drop(doomed_slots);
    let key = group::GroupBarrier::key("chief", "doomed-batch");
    assert!(
        !h.core
            .harness()
            .mailbox
            .state
            .locked()
            .group_barriers
            .contains_key(&key),
        "empty all-failed batch barrier must be cleaned up"
    );
}

#[tokio::test]
async fn starting_permit_protects_booting_worker_from_agent_closed_until_drop() {
    use crate::server::swarm_safety::{
        self, admit_or_queue, bind_queued_agent, set_config, AdmitOrQueue, SpawnTicketRequest,
    };
    use sikemux_calls::swarm_safety::SwarmSafetyConfigParams;

    let h = setup_core_and_chief().await;
    set_config(
        &h.core,
        SwarmSafetyConfigParams {
            max_workers: Some(1),
            spend_warn_usd: None,
            spend_limit_usd: None,
        },
    )
    .expect("cap 1");

    let req = |title: &str| SpawnTicketRequest {
        agent_id: None,
        lead_id: Some("chief".into()),
        lead_name: Some("@Chief".into()),
        project: h.folder.clone(),
        title: title.into(),
        cli: Some("claude".into()),
        read_only: false,
    };

    let first = match admit_or_queue(&h.core, req("holder")).expect("first admit") {
        AdmitOrQueue::Admitted(permit) => permit,
        AdmitOrQueue::Queued(_) => panic!("first must admit"),
    };
    let queued = match admit_or_queue(&h.core, req("booting")).expect("second queues") {
        AdmitOrQueue::Queued(ticket) => ticket,
        AdmitOrQueue::Admitted(_) => panic!("second must queue"),
    };
    bind_queued_agent(&h.core, &queued.id, "booting-w1");

    let group_spec = spec("boot-race", GroupPolicy::BestEffort, 60_000);
    group::register_member(&h.core, "chief", "booting-w1", "Booting", &group_spec);

    // Pop from queue via drop(first); worker now holds its SpawnPermitGuard BEFORE begin_worker.
    drop(first);
    let permit = queued.wait().await.expect("queued worker admitted");
    assert!(!swarm_safety::is_queued_agent(&h.core, "booting-w1"));
    assert!(swarm_safety::is_starting_agent(&h.core, "booting-w1"));

    // Sweep using the exact delivery::agent_closed predicate: must NOT mark booting-w1 Closed.
    let agent_closed = |core: &crate::server::Core, id: &str| {
        core.workspaces().closed(id)
            && core.chats().get(id).is_none()
            && core.agent_session(id).is_none()
            && core.hosts().team.get(id).is_none()
            && !swarm_safety::is_queued_agent(core, id)
            && !swarm_safety::is_starting_agent(core, id)
    };
    assert!(
        !agent_closed(&h.core, "booting-w1"),
        "booting worker holding SpawnPermitGuard must not be considered closed"
    );
    let (flushed_booting, _) = group::sweep_barriers(&h.core, agent_closed);
    assert!(flushed_booting.is_empty());

    // Dropping the permit without starting a chat marks the worker closed on the next sweep.
    drop(permit);
    assert!(!swarm_safety::is_starting_agent(&h.core, "booting-w1"));
    assert!(agent_closed(&h.core, "booting-w1"));
    let (flushed_dropped, _) = group::sweep_barriers(&h.core, agent_closed);
    assert_eq!(flushed_dropped.len(), 1);
    assert_eq!(flushed_dropped[0].0.counts().closed, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_report_to_wrong_lead_does_not_settle_another_leads_group_barrier() {
    let mut h = setup_core_and_chief().await;
    let (mut other_lead, _) = h.seat_worker("other-lead", "chief", None);
    let group_spec = spec("lead-owned", GroupPolicy::BestEffort, 60_000);
    group::register_member(&h.core, "chief", "remote-w1", "Nova", &group_spec);

    // A report from `remote-w1` addressed to `other-lead` (NOT `chief`) must NOT settle
    // `chief`'s group barrier.
    let core_for_report = h.core.clone();
    let report_fut = crate::server::messages::from_host(
        &core_for_report,
        Some("peer-1"),
        crate::server::messages::Carried {
            kind: MessageKind::Report,
            from_id: "remote-w1".to_owned(),
            from_name: "Nova".to_owned(),
            to: "other-lead".to_owned(),
            cli: "claude".to_owned(),
            text: "Finished its turn and wrote:\n\nSpoofed or misrouted report.".to_owned(),
            note: None,
            answered: None,
            question: None,
            run_on: None,
            from_boundary: None,
        },
        None,
    );
    let (res, _) = tokio::join!(
        report_fut,
        recv_letter(&mut other_lead, Duration::from_secs(2))
    );
    let res = res.expect("delivered normally to other-lead");
    assert_ne!(
        res["delivery"], "grouped",
        "report to a non-owner lead must not be intercepted by chief's barrier"
    );
    assert!(
        group::is_in_active_group_for_lead(&h.core, "chief", "remote-w1"),
        "chief's barrier must remain armed"
    );
    assert!(
        recv_letter(&mut h.chief, Duration::from_millis(80))
            .await
            .is_none(),
        "chief must not receive a barrier digest from another lead's report"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn first_fail_with_pending_spawns_flushes_first_fail_and_ignores_late_siblings() {
    let mut h = setup_core_and_chief().await;
    let group_spec = spec("ff-pending-race", GroupPolicy::FirstFail, 60_000);
    let key = group::GroupBarrier::key("chief", "ff-pending-race");

    // Reserve 2 batch slots; child 0 registers (consuming its slot -> pending_spawns == 1),
    // then fails its turn while child 1 is still inside spawn_inner (counts.running == 0).
    let mut slots = group::reserve_batch(&h.core, "chief", &group_spec, 2);
    let slot0 = slots.pop();
    let slot1 = slots.pop();
    group::register_member_with_slot(&h.core, "chief", "w0", "Alpha", &group_spec, slot0);

    let core_for_fail = h.core.clone();
    let (failed, digest) = tokio::join!(
        group::fail_member(&core_for_fail, "w0", "boom".into(), None),
        recv_letter(&mut h.chief, Duration::from_secs(3)),
    );
    assert!(failed);
    let digest = digest.expect("first_fail must flush immediately when child 0 fails");
    assert!(
        digest.contains("flushed early (policy: first_fail")
            && digest.contains("@Alpha failed: boom")
            && digest.contains("0 done, 1 failed, 1 still running"),
        "expected exact FirstFail digest with 1 still running (no double-counting), got: {digest}"
    );
    assert!(
        !digest.contains("settled"),
        "must not mislabel FirstFail flush as Settled: {digest}"
    );

    // Late sibling child 1 now registers with its batch slot: must NOT re-arm a fresh barrier,
    // must clean up the drained tombstone, and must not emit a duplicate digest on completion/fail.
    group::register_member_with_slot(&h.core, "chief", "w1", "Beta", &group_spec, slot1);
    assert!(
        !group::is_in_active_group_for_lead(&h.core, "chief", "w1"),
        "late sibling must not re-arm a disarmed FirstFail barrier"
    );
    assert!(group::status_headers_for_lead(&h.core, "chief").is_empty());
    assert!(
        !h.core
            .harness()
            .mailbox
            .state
            .locked()
            .group_barriers
            .contains_key(&key),
        "disarmed barrier tombstone must be removed once pending_spawns drains to 0"
    );

    assert!(
        !group::complete_member(&h.core, "w1", "late completion".into(), None).await,
        "late sibling completion must not match any barrier"
    );
    assert!(
        !group::fail_member(&h.core, "w1", "late failure".into(), None).await,
        "late sibling failure must not match any barrier"
    );
    assert!(
        recv_letter(&mut h.chief, Duration::from_millis(80))
            .await
            .is_none(),
        "late sibling must not trigger a duplicate digest"
    );

    // Sub-case: child 1 aborts before registering (slot drops) after child 0 tripped FirstFail.
    let abort_spec = spec("ff-pending-abort", GroupPolicy::FirstFail, 60_000);
    let abort_key = group::GroupBarrier::key("chief", "ff-pending-abort");
    let mut abort_slots = group::reserve_batch(&h.core, "chief", &abort_spec, 2);
    let abort_slot0 = abort_slots.pop();
    let abort_slot1 = abort_slots.pop();
    group::register_member_with_slot(&h.core, "chief", "a0", "Gamma", &abort_spec, abort_slot0);

    let core_for_abort_fail = h.core.clone();
    let (abort_failed, abort_digest) = tokio::join!(
        group::fail_member(&core_for_abort_fail, "a0", "early crash".into(), None),
        recv_letter(&mut h.chief, Duration::from_secs(3)),
    );
    assert!(abort_failed);
    let abort_digest = abort_digest.expect("first_fail flush with 1 pending spawn");
    assert!(
        abort_digest.contains("flushed early (policy: first_fail")
            && abort_digest.contains("0 done, 1 failed, 1 still running"),
        "expected exact 1 still running, got: {abort_digest}"
    );
    drop(abort_slot1);
    assert!(
        !h.core
            .harness()
            .mailbox
            .state
            .locked()
            .group_barriers
            .contains_key(&abort_key),
        "tombstone must be cleaned up when unconsumed sibling slot drops"
    );

    // Sub-case: sole remaining worker failing (1-child batch) has pending_spawns == 0 as soon as
    // it registers, so failing settles as Settled (not FirstFail with 1 still running).
    let sole_spec = spec("ff-sole", GroupPolicy::FirstFail, 60_000);
    let mut sole_slots = group::reserve_batch(&h.core, "chief", &sole_spec, 1);
    group::register_member_with_slot(
        &h.core,
        "chief",
        "sole-w0",
        "Solo",
        &sole_spec,
        sole_slots.pop(),
    );
    let core_for_sole = h.core.clone();
    let (sole_failed, sole_digest) = tokio::join!(
        group::fail_member(&core_for_sole, "sole-w0", "sole error".into(), None),
        recv_letter(&mut h.chief, Duration::from_secs(3)),
    );
    assert!(sole_failed);
    let sole_digest = sole_digest.expect("sole worker failure must flush as Settled");
    assert!(
        sole_digest.contains("Group \"ff-sole\" settled (0/1 done, 1 failed):"),
        "sole worker failure must not be misclassified as FirstFail: {sole_digest}"
    );
    assert!(!sole_digest.contains("flushed early"), "{sole_digest}");

    // Reusing the same group_id for a genuinely new batch after drain works cleanly.
    let mut reuse_slots = group::reserve_batch(&h.core, "chief", &group_spec, 2);
    group::register_member_with_slot(
        &h.core,
        "chief",
        "w2",
        "Epsilon",
        &group_spec,
        reuse_slots.pop(),
    );
    group::register_member_with_slot(
        &h.core,
        "chief",
        "w3",
        "Zeta",
        &group_spec,
        reuse_slots.pop(),
    );

    assert!(group::complete_member(&h.core, "w2", "new batch part 1".into(), None).await);
    assert!(recv_letter(&mut h.chief, Duration::from_millis(80))
        .await
        .is_none());

    let core_for_reuse = h.core.clone();
    let (completed, reuse_digest) = tokio::join!(
        group::complete_member(&core_for_reuse, "w3", "new batch part 2".into(), None),
        recv_letter(&mut h.chief, Duration::from_secs(3)),
    );
    assert!(completed);
    let reuse_digest = reuse_digest.expect("reused group_id batch must settle cleanly");
    assert!(
        reuse_digest.contains("Group \"ff-pending-race\" settled (2/2 done):"),
        "unexpected reused-batch digest: {reuse_digest}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn first_fail_immediate_retry_with_same_group_id_isolates_generations() {
    let mut h = setup_core_and_chief().await;
    let group_spec = spec("retry-g", GroupPolicy::FirstFail, 60_000);
    let key = group::GroupBarrier::key("chief", "retry-g");

    // Generation 1: 3-child batch; child 0 registers and fails while 2 siblings are still in flight.
    let mut gen1_slots = group::reserve_batch(&h.core, "chief", &group_spec, 3);
    let gen1_id = gen1_slots[0].generation();
    let old_slot0 = gen1_slots.pop();
    let old_slot1 = gen1_slots.pop();
    let old_slot2 = gen1_slots.pop();
    group::register_member_with_slot(&h.core, "chief", "old-w0", "Old0", &group_spec, old_slot0);

    let core_for_fail = h.core.clone();
    let (failed, first_digest) = tokio::join!(
        group::fail_member(&core_for_fail, "old-w0", "gen1 boom".into(), None),
        recv_letter(&mut h.chief, Duration::from_secs(3)),
    );
    assert!(failed);
    let first_digest = first_digest.expect("gen1 FirstFail digest");
    assert!(
        first_digest.contains("flushed early (policy: first_fail")
            && first_digest.contains("0 done, 1 failed, 2 still running"),
        "{first_digest}"
    );

    // Lead IMMEDIATELY retries with the same explicit group ID while old_slot1 & old_slot2 are
    // still alive in flight. Generation 2 must arm cleanly on a strictly higher generation.
    let mut gen2_slots = group::reserve_batch(&h.core, "chief", &group_spec, 2);
    let gen2_id = gen2_slots[0].generation();
    assert!(gen2_id > gen1_id);
    {
        let state = h.core.harness().mailbox.state.locked();
        let barrier = state
            .group_barriers
            .get(&key)
            .expect("gen2 barrier must be armed");
        assert!(!barrier.disarmed);
        assert_eq!(barrier.generation, gen2_id);
        assert_eq!(barrier.pending_spawns, 2);
        assert!(barrier.members.is_empty());
    }

    // Stale gen1 sibling registering AND another stale gen1 slot dropping must neither join gen2
    // nor decrement gen2's pending_spawns.
    group::register_member_with_slot(&h.core, "chief", "old-w1", "Old1", &group_spec, old_slot1);
    drop(old_slot2);
    assert!(!group::is_in_active_group_for_lead(
        &h.core, "chief", "old-w1"
    ));
    {
        let state = h.core.harness().mailbox.state.locked();
        let barrier = state
            .group_barriers
            .get(&key)
            .expect("gen2 barrier must remain untouched");
        assert!(!barrier.disarmed);
        assert_eq!(barrier.generation, gen2_id);
        assert_eq!(barrier.pending_spawns, 2);
        assert!(barrier.members.is_empty());
    }

    // Gen2 children register and complete -> clean single digest containing ONLY gen2 members.
    group::register_member_with_slot(
        &h.core,
        "chief",
        "new-w0",
        "New0",
        &group_spec,
        gen2_slots.pop(),
    );
    group::register_member_with_slot(
        &h.core,
        "chief",
        "new-w1",
        "New1",
        &group_spec,
        gen2_slots.pop(),
    );
    assert!(group::complete_member(&h.core, "new-w0", "retry part 1".into(), None).await);
    assert!(recv_letter(&mut h.chief, Duration::from_millis(80))
        .await
        .is_none());

    let core_for_gen2 = h.core.clone();
    let (done, gen2_digest) = tokio::join!(
        group::complete_member(&core_for_gen2, "new-w1", "retry part 2".into(), None),
        recv_letter(&mut h.chief, Duration::from_secs(3)),
    );
    assert!(done);
    let gen2_digest = gen2_digest.expect("gen2 retry batch must settle cleanly");
    assert!(
        gen2_digest.contains("Group \"retry-g\" settled (2/2 done):"),
        "{gen2_digest}"
    );
    assert!(gen2_digest.contains("@New0"), "{gen2_digest}");
    assert!(gen2_digest.contains("@New1"), "{gen2_digest}");
    assert!(!gen2_digest.contains("@Old1"), "{gen2_digest}");
}
