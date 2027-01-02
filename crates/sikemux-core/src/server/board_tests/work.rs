use std::collections::HashSet;

use serde_json::json;
use sikemux_board::server::board::work::{work_stream, WorkExternalTrigger, WorkFoldContext};
use sikemux_board::server::board::{
    add_card, change_card, claim_card, Adding, AddingExt, By, CardStatus, Changes,
};
use sikemux_calls::work::WorkCheckExternalParams;
use sikemux_view::attention::AttentionLane;
use sikemux_view::calls::{CallAsker, CallForwarded, CallOption, CallPage, CallState, PersonCall};
use sikemux_view::proof::{ProofBadge, ProofKind, ProofState, RiskTier};
use sikemux_view::task_list::{TaskOf, TaskRow, TaskSection, TeammateTask};
use sikemux_view::teammates::Teammate;
use sikemux_view::work::{
    is_done_today, BatonHop, ExternalBlocker, QuietRadarCounts, WorkState, WorkTrustTier,
    MS_PER_DAY,
};

use crate::server::workspace_state::WorkspaceParts;
use crate::server::{task_list, work, Core, ServerCore};
use sikemux_process::sync::Locked;

const PROJECT: &str = "/project";
const DAY_100: u64 = 100 * MS_PER_DAY + 3_600_000;

fn sample_call(id: &str, agent_id: &str, title: &str, raised_at: u64) -> PersonCall {
    PersonCall {
        id: id.to_owned(),
        project: PROJECT.to_owned(),
        title: Some(title.to_owned()),
        asker: CallAsker {
            agent_id: agent_id.to_owned(),
            name: "Helper".to_owned(),
            cli: "codex".to_owned(),
            chief: false,
        },
        joined: Vec::new(),
        about: None,
        from_person: None,
        from_note: None,
        forwarded: None,
        returned_by: None,
        page: None,
        more_pages: Vec::new(),
        shown_in: Vec::new(),
        link: None,
        tab: None,
        front: None,
        question: "Approve the drafted change?".to_owned(),
        headline: "Ready for approval".to_owned(),
        context: None,
        assumption: None,
        options: vec![
            CallOption {
                id: "approve".to_owned(),
                label: "Approve".to_owned(),
                detail: Some("Send to production".to_owned()),
                picture: None,
            },
            CallOption {
                id: "revise".to_owned(),
                label: "Revise".to_owned(),
                detail: None,
                picture: None,
            },
        ],
        pick: Some("approve".to_owned()),
        against: None,
        evidence: Vec::new(),
        opened: Vec::new(),
        action: None,
        brief: None,
        place: None,
        can_hand_back: true,
        multi: false,
        raised_at,
        state: CallState::Open,
        snoozed_until: None,
        answer: None,
        outcome: None,
        proof: None,
        lane: AttentionLane::Immediate,
        deck_release_at: None,
        outbound_hold: false,
        work: None,
        task_id: None,
        work_id: None,
        org_project_request: None,
        approval_preview: None,
        updating: None,
        replied_version: None,
        updated_at: None,
    }
}

#[test]
fn folds_all_five_work_states_baton_order_and_quiet_radar_counts() {
    let core = Core::new(Default::default(), None).unwrap();
    core.names().pin(HashSet::from([
        "helper-needs-you".to_owned(),
        "helper-running".to_owned(),
        "helper-blocked".to_owned(),
        "helper-done".to_owned(),
    ]));

    // 1. NeedsYou card linked to an open call with inline 1-tap actions and artifacts.
    let (needs_you_id, _) = add_card(
        &core,
        PROJECT,
        &By::Person,
        Adding {
            title: "Renew enterprise vendor contract".to_owned(),
            group: Some("Legal Desk".to_owned()),
            stage: Some("Redline".to_owned()),
            trust_tier: WorkTrustTier::Production,
            ..Adding::default()
        },
        Some("helper-needs-you"),
    )
    .unwrap();
    let mut needs_you_call = sample_call(
        "call-contract",
        "helper-needs-you",
        "Renew enterprise vendor contract",
        DAY_100 - 10_000,
    );
    needs_you_call.page = Some(CallPage {
        id: "art-contract-diff".to_owned(),
        title: "Redline summary".to_owned(),
        version: None,
        updated_at: None,
    });
    needs_you_call.more_pages.push(CallPage {
        id: "art-pricing-sheet".to_owned(),
        title: "Pricing sheet".to_owned(),
        version: None,
        updated_at: None,
    });
    needs_you_call.proof = Some(ProofBadge {
        state: ProofState::Verified,
        tier: RiskTier::Standard,
        kind: ProofKind::ProjectCheck,
        label: "Clause checklist passed (4/4)".to_owned(),
        passed: 4,
        failed: 0,
        ran_at: DAY_100 - 15_000,
        commit: None,
        receipt_id: None,
    });

    // 2. Running card actively moving with custom group/stage.
    let (running_id, _) = add_card(
        &core,
        PROJECT,
        &By::Person,
        Adding {
            title: "Draft quarterly partner brief".to_owned(),
            details: "Compiling Q4 metrics and partner highlights".to_owned(),
            group: Some("Partner Ops".to_owned()),
            stage: Some("Drafting".to_owned()),
            trust_tier: WorkTrustTier::Internal,
            ..Adding::default()
        },
        Some("helper-running"),
    )
    .unwrap();

    // 3. BlockedExternal card waiting on an external party / check.
    let (blocked_id, _) = add_card(
        &core,
        PROJECT,
        &By::Person,
        Adding {
            title: "Wait for registrar DNS propagation".to_owned(),
            group: Some("Infra".to_owned()),
            stage: Some("Propagation".to_owned()),
            trust_tier: WorkTrustTier::Production,
            external_blocker: Some(ExternalBlocker {
                label: "Waiting on registrar DNS check".to_owned(),
                since: DAY_100 - 600_000,
                can_check_now: true,
                next_check_at: Some(DAY_100 + 300_000),
                last_checked_at: None,
                trigger_id: Some(77),
                source_hint: Some("dns".to_owned()),
                external_party: None,
                domain: None,
                icon_key: None,
            }),
            ..Adding::default()
        },
        Some("helper-blocked"),
    )
    .unwrap();

    // 4. Done today card.
    let (done_id, _) = add_card(
        &core,
        PROJECT,
        &By::Person,
        Adding {
            title: "Reset workspace billing credits".to_owned(),
            ..Adding::default()
        },
        Some("helper-done"),
    )
    .unwrap();
    change_card(
        &core,
        PROJECT,
        &By::Agent("helper-done".to_owned()),
        done_id,
        Changes {
            status: Some(CardStatus::Done),
            result: Some("Credits reset and invoice verified".to_owned()),
            ..Changes::default()
        },
    )
    .unwrap();

    // 5. WithOthers via forwarded call AND shared teammate task.
    let mut forwarded_call = sample_call(
        "call-forwarded",
        "helper-standalone",
        "Sign off on launch copy",
        DAY_100 - 30_000,
    );
    forwarded_call.forwarded = Some(CallForwarded {
        to: Teammate {
            member: "mem-b".to_owned(),
            name: "Member B".to_owned(),
            picture: None,
            you: false,
        },
        org: "org-1".to_owned(),
        at: DAY_100 - 5_000,
        note: None,
        queued: false,
    });

    let active_teammate_task = TeammateTask {
        person: Teammate {
            member: "mem-c".to_owned(),
            name: "Member C".to_owned(),
            picture: None,
            you: false,
        },
        heard: DAY_100 - 2_000,
        row: TaskRow {
            of: TaskOf::Task { id: 91 },
            section: TaskSection::Moving,
            title: "Audit onboarding checklist".to_owned(),
            fact: None,
            holder: None,
            since: DAY_100 - 20_000,
            dropped: None,
            asked: false,
            proof: None,
            task_id: Some(91),
            work_id: Some("#91".to_owned()),
            ask_ids: Vec::new(),
            needs_you: false,
            lifecycle: sikemux_view::work::WorkLifecycle::Finite,
            standing: None,
            trigger_count: 0,
            rule_count: 0,
            suggested_rule_count: 0,
            summary: None,
            result: None,
            group: None,
            stage: None,
            external_url: None,
        },
    };

    // Older done item from yesterday should be WorkState::Done with done_today == false.
    let old_done_teammate_task = TeammateTask {
        person: Teammate {
            member: "mem-c".to_owned(),
            name: "Member C".to_owned(),
            picture: None,
            you: false,
        },
        heard: DAY_100 - MS_PER_DAY - 1_000,
        row: TaskRow {
            of: TaskOf::Task { id: 92 },
            section: TaskSection::Verified,
            title: "Close previous sprint recap".to_owned(),
            fact: None,
            holder: None,
            since: DAY_100 - MS_PER_DAY - 5_000,
            dropped: None,
            asked: false,
            proof: None,
            task_id: Some(92),
            work_id: Some("#92".to_owned()),
            ask_ids: Vec::new(),
            needs_you: false,
            lifecycle: sikemux_view::work::WorkLifecycle::Finite,
            standing: None,
            trigger_count: 0,
            rule_count: 0,
            suggested_rule_count: 0,
            summary: None,
            result: None,
            group: None,
            stage: None,
            external_url: None,
        },
    };

    let trigger = WorkExternalTrigger {
        id: 77,
        title: "DNS check".to_owned(),
        label: "Waiting on registrar DNS check".to_owned(),
        since: DAY_100 - 600_000,
        next_check_at: Some(DAY_100 + 300_000),
        can_check_now: true,
        source_hint: Some("dns".to_owned()),
        external_party: None,
        domain: None,
        icon_key: None,
        agent_id: Some("helper-blocked".to_owned()),
        card_id: Some(blocked_id),
    };

    // Use the board card's real updated_at day so done_id counts as done today.
    let now_for_board = sikemux_process::clock::epoch_ms();
    let view = work_stream(
        &core,
        PROJECT,
        WorkFoldContext {
            now_ms: now_for_board,
            calls: vec![needs_you_call, forwarded_call],
            teammate_tasks: vec![active_teammate_task, old_done_teammate_task],
            external_triggers: vec![trigger],
        },
    );

    // NeedsYou folded onto the card (not duplicated as a standalone call).
    let needs_you = view.find(&format!("task:{needs_you_id}")).unwrap();
    assert_eq!(needs_you.state, WorkState::NeedsYou);
    assert_eq!(needs_you.ask_id.as_deref(), Some("call-contract"));
    assert_eq!(needs_you.quick_actions.len(), 2);
    assert!(needs_you.quick_actions[0].recommended);
    assert_eq!(needs_you.quick_actions[0].id, "approve");
    assert_eq!(
        needs_you.artifact_ids,
        vec!["art-contract-diff", "art-pricing-sheet"]
    );
    assert_eq!(
        needs_you.proof_summary.as_deref(),
        Some("Clause checklist passed (4/4)")
    );
    assert_eq!(needs_you.trust_tier, WorkTrustTier::Production);
    assert!(view.find("call:call-contract").is_none());

    // Baton hops are strictly ordered chronologically.
    let timestamps: Vec<u64> = needs_you.baton_history.iter().map(|hop| hop.at).collect();
    assert!(timestamps.windows(2).all(|pair| pair[0] <= pair[1]));

    // Running item.
    let running = view.find(&format!("task:{running_id}")).unwrap();
    assert_eq!(running.state, WorkState::Running);
    assert_eq!(running.trust_tier, WorkTrustTier::Internal);
    assert_eq!(running.group.as_deref(), Some("Partner Ops"));
    assert_eq!(running.stage.as_deref(), Some("Drafting"));

    // BlockedExternal item.
    let blocked = view.find(&format!("task:{blocked_id}")).unwrap();
    assert_eq!(blocked.state, WorkState::BlockedExternal);
    assert!(blocked.can_check_external());
    let blocker = blocked.external_blocker.as_ref().unwrap();
    assert_eq!(blocker.label, "Waiting on registrar DNS check");
    assert_eq!(blocker.trigger_id, Some(77));
    assert_eq!(blocker.source_hint.as_deref(), Some("dns"));

    // WithOthers items (forwarded call + teammate active task).
    let forwarded = view.find("call:call-forwarded").unwrap();
    assert_eq!(forwarded.state, WorkState::WithOthers);
    assert_eq!(forwarded.owner.as_deref(), Some("Member B"));

    let teammate_active = view.find("teammate:mem-c:task:91").unwrap();
    assert_eq!(teammate_active.state, WorkState::WithOthers);
    assert_eq!(teammate_active.owner.as_deref(), Some("Member C"));

    // Done items: done_id is done today; old_done_teammate_task is Done but NOT done today.
    let done_today_item = view.find(&format!("task:{done_id}")).unwrap();
    assert_eq!(done_today_item.state, WorkState::Done);
    assert!(done_today_item.is_done_today());

    let done_old_item = view.find("teammate:mem-c:task:92").unwrap();
    assert_eq!(done_old_item.state, WorkState::Done);
    assert!(!done_old_item.is_done_today());
    assert!(!is_done_today(
        WorkState::Done,
        DAY_100 - MS_PER_DAY,
        DAY_100
    ));

    // QuietRadarCounts matches every state accurately.
    assert_eq!(
        view.counts,
        QuietRadarCounts {
            needs_you: 1,
            running: 1,
            blocked_external: 1,
            with_others: 2,
            done_today: 1,
            ..QuietRadarCounts::default()
        }
    );
    assert_eq!(view.counts.total_active(), 5);
}

#[test]
fn free_form_groups_and_stages_pass_through_with_only_internal_or_production_trust_tier() {
    let core = Core::new(Default::default(), None).unwrap();

    // Arbitrary org-defined group and stage strings are accepted verbatim.
    let adding = Adding::from_params(&json!({
        "title": "Publish customer handbook update",
        "group": "Solo Founder Desk",
        "stage": "Pre-publication",
        "trustTier": "production"
    }))
    .unwrap();
    let (card_id, _) = add_card(&core, PROJECT, &By::Person, adding, None).unwrap();

    // Invalid structural trust tiers (e.g. hardcoded dev stage names) are rejected.
    let rejected = Adding::from_params(&json!({
        "title": "Invalid tier",
        "trustTier": "staging"
    }));
    assert!(rejected.is_err());

    // Moving between arbitrary custom groups records a BatonHop with from_group / to_group.
    change_card(
        &core,
        PROJECT,
        &By::Person,
        card_id,
        Changes {
            group: Some(Some("Customer Success".to_owned())),
            stage: Some(Some("Final Signoff".to_owned())),
            ..Changes::default()
        },
    )
    .unwrap();

    let view = work::of_folder(&core, PROJECT);
    let item = view.find(&format!("task:{card_id}")).unwrap();
    assert_eq!(item.group.as_deref(), Some("Customer Success"));
    assert_eq!(item.stage.as_deref(), Some("Final Signoff"));
    assert_eq!(item.trust_tier, WorkTrustTier::Production);
    assert!(item.baton_history.iter().any(|hop| {
        hop.from_group.as_deref() == Some("Solo Founder Desk")
            && hop.to_group.as_deref() == Some("Customer Success")
    }));

    // Existing ProjectTasks read automatically includes the additive folded work projection.
    let tasks = task_list::of_folder(&core, PROJECT);
    let embedded = tasks.work.expect("ProjectTasks.work should be populated");
    assert_eq!(embedded.items.len(), 1);
    // Nobody has picked it up, so it waits rather than runs.
    assert_eq!(embedded.counts.with_others, 1);
    assert_eq!(embedded.counts.running, 0);
}

#[tokio::test]
async fn work_check_external_refreshes_pollable_blocker_and_declines_non_pollable() {
    let core = Core::new(Default::default(), None).unwrap();

    let (pollable_id, _) = add_card(
        &core,
        PROJECT,
        &By::Person,
        Adding {
            title: "Monitor partner webhook approval".to_owned(),
            external_blocker: Some(ExternalBlocker {
                label: "Waiting on partner status endpoint".to_owned(),
                since: 1_000,
                can_check_now: true,
                next_check_at: None,
                last_checked_at: None,
                trigger_id: None,
                source_hint: Some("partner-api".to_owned()),
                external_party: None,
                domain: None,
                icon_key: None,
            }),
            baton_history: vec![BatonHop {
                actor: "You".to_owned(),
                agent: false,
                through: None,
                at: 1_000,
                summary: "Submitted request".to_owned(),
                kind: Some(sikemux_view::work::BatonHopKind::Started),
                from_group: None,
                to_group: Some("Partnerships".to_owned()),
            }],
            ..Adding::default()
        },
        None,
    )
    .unwrap();

    let (passive_id, _) = add_card(
        &core,
        PROJECT,
        &By::Person,
        Adding {
            title: "Wait for signed PDF return".to_owned(),
            external_blocker: Some(ExternalBlocker {
                label: "Waiting on counterparty email".to_owned(),
                since: 2_000,
                can_check_now: false,
                next_check_at: None,
                last_checked_at: None,
                trigger_id: None,
                source_hint: None,
                external_party: None,
                domain: None,
                icon_key: None,
            }),
            ..Adding::default()
        },
        None,
    )
    .unwrap();

    // Pollable blocker checks and stamps last_checked_at.
    let res = work::check_external(
        &core,
        WorkCheckExternalParams {
            project: PROJECT.to_owned(),
            work_id: format!("task:{pollable_id}"),
        },
    )
    .await
    .unwrap();
    assert!(res.checked);
    let updated = res.work.expect("updated work item");
    assert_eq!(updated.state, WorkState::BlockedExternal);
    assert!(updated
        .external_blocker
        .as_ref()
        .and_then(|blocker| blocker.last_checked_at)
        .is_some());

    // Non-pollable blocker declines cleanly without error.
    let passive = work::check_external(
        &core,
        WorkCheckExternalParams {
            project: PROJECT.to_owned(),
            work_id: format!("task:{passive_id}"),
        },
    )
    .await
    .unwrap();
    assert!(!passive.checked);

    // Claiming a card works cleanly alongside Workstream v2 projection.
    core.names().pin(HashSet::from(["worker-1".to_owned()]));
    claim_card(&core, PROJECT, "worker-1", passive_id).unwrap();
}

#[tokio::test]
async fn standing_work_lifecycle_end_to_end_transitions_and_trigger_auto_pause() {
    use crate::server::board::{self, ask_links, goal, runs};
    use crate::server::triggers::{self, AddTriggerParams, TriggerOn, TriggerWakes};
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use sikemux_board::server::board_state::BoardParts;
    use sikemux_calls::work::{
        WorkPromoteRunParams, WorkRunsParams, WorkSetLifecycleParams, WorkSetPausedParams,
    };
    use sikemux_view::task_list::TaskFact;
    use sikemux_view::work::{RunOutcome, WorkLifecycle, WorkRunFilter};

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let project_dir = dir.path().join("standing-org-project");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&project_dir).unwrap();

    let core = Core::new(Default::default(), Some(&data)).unwrap();
    let project = add_project(&core, AddProjectParams::at(project_dir.clone()))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();

    // 1. Create a Finite work item on a non-git Org Project.
    let (card_id, _) = add_card(
        &core,
        &folder,
        &By::Person,
        Adding {
            title: "Watch weekly support inbox".to_owned(),
            details: "Triage incoming customer requests".to_owned(),
            ..Adding::default()
        },
        None,
    )
    .unwrap();

    let initial = board::project_view(&core, &folder);
    let initial_card = initial.cards.iter().find(|c| c.id == card_id).unwrap();
    assert_eq!(initial_card.lifecycle, WorkLifecycle::Finite);
    assert_eq!(initial_card.status, CardStatus::Open);

    // Add a playbook rule so we can verify rules survive Standing -> Finite transitions.
    goal::change(
        &core,
        &folder,
        Some(card_id),
        goal::List::Rules,
        goal::Change::New {
            text: "Never issue refunds above $200 without approval".to_owned(),
            why: None,
            pinned: false,
            supersedes: None,
        },
        goal::learned(&core, None),
    )
    .unwrap();

    // 2. Finite -> Standing transitions idle Open card to Watching, initializes StandingSummary,
    // and records an activity arrival.
    let to_standing = work::set_lifecycle(
        &core,
        WorkSetLifecycleParams {
            project: folder.clone(),
            work_id: card_id,
            lifecycle: WorkLifecycle::Standing,
            reason: Some("Ongoing inbox monitoring".to_owned()),
        },
    )
    .await
    .unwrap();
    let standing_card = to_standing
        .board
        .cards
        .iter()
        .find(|c| c.id == card_id)
        .unwrap();
    assert_eq!(standing_card.lifecycle, WorkLifecycle::Standing);
    assert_eq!(standing_card.status, CardStatus::Watching);
    assert!(standing_card.standing.is_some());
    assert!(standing_card
        .arrivals
        .iter()
        .any(|arrival| arrival.title.contains("Switched to standing work")));

    let rows = task_list::of_folder(&core, &folder);
    let standing_row = rows
        .rows
        .iter()
        .find(|r| r.task_id == Some(card_id))
        .unwrap();
    assert_eq!(standing_row.section, TaskSection::Standing);
    assert_eq!(standing_row.lifecycle, WorkLifecycle::Standing);

    // 3. Bind a recurring trigger directly to the Standing Work.
    let trigger_added = triggers::add_own(
        &core,
        AddTriggerParams {
            title: Some("Hourly inbox sweep".to_owned()),
            prompt: "Sweep new support tickets".to_owned(),
            wakes: TriggerWakes::Work {
                project: folder.clone(),
                work_id: card_id,
            },
            when: TriggerOn::Every { seconds: 3600 },
        },
    )
    .await
    .unwrap();
    let trigger_id = match trigger_added {
        sikemux_view::playbook::RunsAlone::Trigger { id, paused, .. } => {
            assert!(paused.is_none());
            id
        }
        other => panic!("expected Trigger, got {other:?}"),
    };

    let with_trigger = board::project_view(&core, &folder);
    let triggered_card = with_trigger.cards.iter().find(|c| c.id == card_id).unwrap();
    assert_eq!(triggered_card.trigger_count, 1);
    assert!(triggered_card
        .standing
        .as_ref()
        .and_then(|summary| summary.next_run_at)
        .is_some());

    // 4. Execute a run via the sidecar ledger and verify rollup + settle back to Watching.
    let target = board::standing_trigger_target(&core, &folder, card_id).unwrap();
    assert!(target.is_standing);
    assert!(!target.paused);
    let now = sikemux_process::clock::epoch_ms();
    let run1 = core.boards().runs.start_run(
        &target.key,
        &folder,
        card_id,
        Some(trigger_id),
        Some("Hourly inbox sweep".to_owned()),
        Some("agent-standing-1".to_owned()),
        now,
    );
    board::record_standing_seat(&core, &folder, card_id, "agent-standing-1");
    let during_run = board::project_view(&core, &folder);
    let during_card = during_run.cards.iter().find(|c| c.id == card_id).unwrap();
    assert_eq!(during_card.status, CardStatus::Progress);

    runs::on_agent_turn_ended(&core, "agent-standing-1", None);
    let after_run = board::project_view(&core, &folder);
    let after_card = after_run.cards.iter().find(|c| c.id == card_id).unwrap();
    assert_eq!(after_card.status, CardStatus::Watching);
    let summary = after_card.standing.as_ref().unwrap();
    assert_eq!(summary.runs_30d, 1);
    assert_eq!(summary.auto_handled_30d, 1);
    assert_eq!(summary.last_run_outcome, Some(RunOutcome::AutoHandled));

    let runs_page = work::runs(
        &core,
        WorkRunsParams {
            project: folder.clone(),
            work_id: card_id,
            limit: Some(10),
            before: None,
            filter: Some(WorkRunFilter::AutoHandled),
        },
    )
    .await
    .unwrap();
    assert_eq!(runs_page.runs.len(), 1);
    assert_eq!(
        runs_page.runs.first().map(|run| run.run_id.as_str()),
        Some(run1.run_id.as_str())
    );

    // 5. Link an ask to the Standing card; answering it returns the Standing card to Watching.
    assert!(ask_links::link_ask(&core, &folder, card_id, "ask-refund-1"));
    let during_ask = board::project_view(&core, &folder);
    let ask_card = during_ask.cards.iter().find(|c| c.id == card_id).unwrap();
    assert_eq!(ask_card.active_asks, vec!["ask-refund-1"]);
    assert!(ask_links::on_ask_answered(
        &core,
        &folder,
        Some(card_id),
        "ask-refund-1"
    ));
    let after_ask = board::project_view(&core, &folder);
    let settled_card = after_ask.cards.iter().find(|c| c.id == card_id).unwrap();
    assert!(settled_card.active_asks.is_empty());
    assert_eq!(settled_card.status, CardStatus::Watching);

    // 6. Pause & resume via workSetPaused; answering an ask while Paused must keep Paused.
    let paused = work::set_paused(
        &core,
        WorkSetPausedParams {
            project: folder.clone(),
            work_id: card_id,
            paused: true,
            reason: Some("Holiday freeze".to_owned()),
        },
    )
    .await
    .unwrap();
    let paused_card = paused.board.cards.iter().find(|c| c.id == card_id).unwrap();
    assert_eq!(paused_card.status, CardStatus::Paused);
    assert!(paused_card
        .standing
        .as_ref()
        .and_then(|summary| summary.paused_at)
        .is_some());
    let paused_rows = task_list::of_folder(&core, &folder);
    let paused_row = paused_rows
        .rows
        .iter()
        .find(|r| r.task_id == Some(card_id))
        .unwrap();
    assert!(matches!(paused_row.fact, Some(TaskFact::Paused { .. })));

    assert!(ask_links::link_ask(
        &core,
        &folder,
        card_id,
        "ask-while-paused"
    ));
    assert!(ask_links::on_ask_answered(
        &core,
        &folder,
        Some(card_id),
        "ask-while-paused"
    ));
    let still_paused = board::project_view(&core, &folder);
    assert_eq!(
        still_paused
            .cards
            .iter()
            .find(|c| c.id == card_id)
            .unwrap()
            .status,
        CardStatus::Paused
    );

    let resumed = work::set_paused(
        &core,
        WorkSetPausedParams {
            project: folder.clone(),
            work_id: card_id,
            paused: false,
            reason: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        resumed
            .board
            .cards
            .iter()
            .find(|c| c.id == card_id)
            .unwrap()
            .status,
        CardStatus::Watching
    );

    // 7. Promote a run into a Finite child Work, then close the child and verify tidy::settle
    // NEVER auto-closes the Standing parent!
    let promoted = work::promote_run(
        &core,
        WorkPromoteRunParams {
            project: folder.clone(),
            work_id: card_id,
            run_id: run1.run_id.clone(),
            title: Some("Fix recurring billing webhook bug".to_owned()),
            details: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(promoted.run.outcome, RunOutcome::Promoted);
    assert_eq!(promoted.run.promoted_work_id, Some(promoted.child_work_id));
    let child_card = promoted
        .board
        .cards
        .iter()
        .find(|c| c.id == promoted.child_work_id)
        .unwrap();
    assert_eq!(child_card.parent, Some(card_id));
    assert_eq!(child_card.lifecycle, WorkLifecycle::Finite);

    // Complete the Finite child card and sweep board tidy guards.
    change_card(
        &core,
        &folder,
        &By::Person,
        promoted.child_work_id,
        Changes {
            status: Some(CardStatus::Done),
            result: Some("Fixed webhook parser".to_owned()),
            ..Changes::default()
        },
    )
    .unwrap();
    board::settle(&core);
    let after_tidy = board::project_view(&core, &folder);
    let standing_after_tidy = after_tidy.cards.iter().find(|c| c.id == card_id).unwrap();
    assert_eq!(standing_after_tidy.status, CardStatus::Watching);
    assert!(standing_after_tidy.dropped.is_none());

    // 8. Standing -> Finite auto-pauses bound triggers (never deletes), converts Watching to Open,
    // preserves run ledger & playbook rules, and allows finishing as Done.
    let to_finite = work::set_lifecycle(
        &core,
        WorkSetLifecycleParams {
            project: folder.clone(),
            work_id: card_id,
            lifecycle: WorkLifecycle::Finite,
            reason: Some("Migrated to automated queue".to_owned()),
        },
    )
    .await
    .unwrap();
    assert_eq!(to_finite.paused_triggers, 1);
    let finite_card = to_finite
        .board
        .cards
        .iter()
        .find(|c| c.id == card_id)
        .unwrap();
    assert_eq!(finite_card.lifecycle, WorkLifecycle::Finite);
    assert_eq!(finite_card.status, CardStatus::Open);
    assert!(finite_card
        .arrivals
        .iter()
        .any(|arrival| arrival.title.contains("Switched to finite work")));

    // Trigger is still present in playbook, just paused (never deleted).
    let playbook_triggers = triggers::for_playbook(&core, &folder);
    let found = playbook_triggers.iter().find(|item| {
        matches!(item, sikemux_view::playbook::RunsAlone::Trigger { id, .. } if *id == trigger_id)
    });
    assert!(
        matches!(
            found,
            Some(sikemux_view::playbook::RunsAlone::Trigger {
                paused: Some(_),
                ..
            })
        ),
        "expected bound trigger to be auto-paused, got {found:?}"
    );

    // Run history and playbook rules are preserved after switching to Finite.
    let preserved_runs = work::runs(
        &core,
        WorkRunsParams {
            project: folder.clone(),
            work_id: card_id,
            limit: Some(10),
            before: None,
            filter: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(preserved_runs.runs.len(), 1);
    assert_eq!(goal::rules_for_card(&core, &folder, card_id).len(), 1);

    // Finite work can now close cleanly to Done.
    change_card(
        &core,
        &folder,
        &By::Person,
        card_id,
        Changes {
            status: Some(CardStatus::Done),
            result: Some("Retired cleanly".to_owned()),
            ..Changes::default()
        },
    )
    .unwrap();
    let final_board = board::project_view(&core, &folder);
    assert_eq!(
        final_board
            .cards
            .iter()
            .find(|c| c.id == card_id)
            .unwrap()
            .status,
        CardStatus::Done
    );
}

#[test]
fn standing_parent_playbook_rules_inherited_by_finite_child_with_child_precedence() {
    use crate::server::board::{self, goal};
    use sikemux_view::work::WorkLifecycle;

    let core = Core::new(Default::default(), None).unwrap();
    core.names().pin(HashSet::from(["child-worker".to_owned()]));

    let (standing_id, _) = add_card(
        &core,
        PROJECT,
        &By::Person,
        Adding {
            title: "Production incident watch".to_owned(),
            lifecycle: WorkLifecycle::Standing,
            ..Adding::default()
        },
        None,
    )
    .unwrap();

    goal::change(
        &core,
        PROJECT,
        Some(standing_id),
        goal::List::Rules,
        goal::Change::New {
            text: "Always include rollback commands in mitigation notes".to_owned(),
            why: None,
            pinned: false,
            supersedes: None,
        },
        goal::learned(&core, None),
    )
    .unwrap();
    goal::change(
        &core,
        PROJECT,
        Some(standing_id),
        goal::List::Rules,
        goal::Change::New {
            text: "Escalate P1 outages immediately".to_owned(),
            why: Some("Parent default".to_owned()),
            pinned: false,
            supersedes: None,
        },
        goal::learned(&core, None),
    )
    .unwrap();

    let (child_id, _) = add_card(
        &core,
        PROJECT,
        &By::Person,
        Adding {
            title: "Fix checkout latency spike".to_owned(),
            parent: Some(standing_id),
            ..Adding::default()
        },
        Some("child-worker"),
    )
    .unwrap();

    // Child defines a conflicting rule (same normalized text) plus a child-specific rule.
    goal::change(
        &core,
        PROJECT,
        Some(child_id),
        goal::List::Rules,
        goal::Change::New {
            text: "  escalate   P1 outages immediately ".to_owned(),
            why: Some("Child override".to_owned()),
            pinned: false,
            supersedes: None,
        },
        goal::learned(&core, None),
    )
    .unwrap();
    goal::change(
        &core,
        PROJECT,
        Some(child_id),
        goal::List::Rules,
        goal::Change::New {
            text: "Keep canary traffic under 5%".to_owned(),
            why: None,
            pinned: false,
            supersedes: None,
        },
        goal::learned(&core, None),
    )
    .unwrap();

    let goal_ref = board::goal_of(&core, "child-worker").expect("goal for child-worker");
    assert_eq!(goal_ref.card, standing_id);
    assert_eq!(goal_ref.own_card, Some(child_id));

    let effective = goal::rules(&core, &goal_ref);
    assert_eq!(effective.len(), 3);
    assert!(effective
        .iter()
        .any(|rule| rule.text == "Always include rollback commands in mitigation notes"));
    assert!(effective
        .iter()
        .any(|rule| rule.text == "Keep canary traffic under 5%"));
    let escalated = effective
        .iter()
        .find(|rule| rule.text.to_ascii_lowercase().contains("escalate"))
        .unwrap();
    assert!(escalated.text.contains("escalate   P1"));
}

#[tokio::test]
async fn task_mcp_tool_supports_lifecycle_on_add_and_update() {
    use crate::cli::protocol::HarnessRequest;
    use sikemux_view::work::WorkLifecycle;

    let core = Core::new(Default::default(), None).unwrap();
    let add_req = HarnessRequest {
        id: "req-add".to_owned(),
        project: PROJECT.to_owned(),
        agent_id: Some("agent-mcp".to_owned()),
        method: "task.add".to_owned(),
        params: json!({
            "title": "Monitor release health",
            "lifecycle": "standing"
        }),
    };
    let added = crate::server::board::add(&core, &add_req).await.unwrap();
    let card_id = added.get("task").and_then(|v| v.as_u64()).unwrap();

    let board_after_add = crate::server::board::project_view(&core, PROJECT);
    let card = board_after_add
        .cards
        .iter()
        .find(|c| c.id == card_id)
        .unwrap();
    assert_eq!(card.lifecycle, WorkLifecycle::Standing);
    assert_eq!(card.status, CardStatus::Watching);

    let update_req = HarnessRequest {
        id: "req-update".to_owned(),
        project: PROJECT.to_owned(),
        agent_id: Some("agent-mcp".to_owned()),
        method: "task.update".to_owned(),
        params: json!({
            "task": card_id,
            "lifecycle": "finite"
        }),
    };
    crate::server::board::update(&core, &update_req)
        .await
        .unwrap();
    let board_after_update = crate::server::board::project_view(&core, PROJECT);
    let updated = board_after_update
        .cards
        .iter()
        .find(|c| c.id == card_id)
        .unwrap();
    assert_eq!(updated.lifecycle, WorkLifecycle::Finite);
    assert_eq!(updated.status, CardStatus::Open);
}

#[tokio::test]
async fn work_feed_aggregates_across_projects_with_scopes_counts_and_clean_labels() {
    use crate::server::workspace::add_project;
    use sikemux_calls::work::{
        WorkFeedParams, WorkFeedScope, WorkSetLifecycleParams, WorkSetPausedParams,
    };
    use sikemux_calls::workspace::AddProjectParams;
    use sikemux_remote::server::workspace::AddProjectParamsExt;
    use sikemux_view::work::WorkLifecycle;

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let alpha_dir = dir.path().join("proj-alpha");
    let beta_dir = dir.path().join("proj-beta");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&alpha_dir).unwrap();
    std::fs::create_dir_all(&beta_dir).unwrap();

    let core = Core::new(Default::default(), Some(&data)).unwrap();
    core.names()
        .pin(HashSet::from(["helper-partner".to_owned()]));

    let alpha = add_project(&core, AddProjectParams::at(alpha_dir))
        .await
        .unwrap();
    let beta = add_project(&core, AddProjectParams::at(beta_dir))
        .await
        .unwrap();
    let alpha_folder = alpha.path.to_string_lossy().into_owned();
    let beta_folder = beta.path.to_string_lossy().into_owned();

    // Standing Watching work on alpha
    let (watching_id, _) = add_card(
        &core,
        &alpha_folder,
        &By::Person,
        Adding {
            title: "Watch customer escalations".to_owned(),
            lifecycle: WorkLifecycle::Standing,
            ..Adding::default()
        },
        None,
    )
    .unwrap();

    // Standing Paused work on alpha
    let (paused_id, _) = add_card(
        &core,
        &alpha_folder,
        &By::Person,
        Adding {
            title: "Nightly invoice audit".to_owned(),
            ..Adding::default()
        },
        None,
    )
    .unwrap();
    work::set_lifecycle(
        &core,
        WorkSetLifecycleParams {
            project: alpha_folder.clone(),
            work_id: paused_id,
            lifecycle: WorkLifecycle::Standing,
            reason: None,
        },
    )
    .await
    .unwrap();
    work::set_paused(
        &core,
        WorkSetPausedParams {
            project: alpha_folder.clone(),
            work_id: paused_id,
            paused: true,
            reason: None,
        },
    )
    .await
    .unwrap();

    // Active Running work on beta
    let (running_id, _) = add_card(
        &core,
        &beta_folder,
        &By::Person,
        Adding {
            title: "Draft partner summary".to_owned(),
            ..Adding::default()
        },
        Some("helper-partner"),
    )
    .unwrap();

    // Done work on beta
    let (done_id, _) = add_card(
        &core,
        &beta_folder,
        &By::Person,
        Adding {
            title: "Reset billing credits".to_owned(),
            ..Adding::default()
        },
        None,
    )
    .unwrap();
    change_card(
        &core,
        &beta_folder,
        &By::Person,
        done_id,
        Changes {
            status: Some(CardStatus::Done),
            result: Some("Credits applied".to_owned()),
            ..Changes::default()
        },
    )
    .unwrap();

    // Default scope (All, include_done = false) returns 3 non-done items across both projects
    let all = work::feed(&core, WorkFeedParams::default()).await.unwrap();
    assert_eq!(all.counts.total, 4);
    assert_eq!(all.counts.standing, 2);
    assert_eq!(all.counts.watching, 1);
    assert_eq!(all.counts.paused, 1);
    assert_eq!(all.counts.running, 1);
    assert_eq!(all.counts.done_today, 1);
    assert_eq!(all.items.len(), 3);
    assert!(all.items.iter().all(|e| e.item.execution_host.is_some()));
    assert!(!all.host.host_id.is_empty());

    // include_done = true includes the Done card with clean label "Done"
    let with_done = work::feed(
        &core,
        WorkFeedParams {
            scope: Some(WorkFeedScope::All),
            include_done: true,
            limit: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(with_done.items.len(), 4);
    let done_entry = with_done
        .items
        .iter()
        .find(|e| e.project == beta_folder && e.item.task_id == Some(done_id))
        .unwrap();
    assert_eq!(done_entry.state_label, "Done");

    // Scope::Standing returns only the two standing works with Decision #1032 clean labels
    let standing = work::feed(
        &core,
        WorkFeedParams {
            scope: Some(WorkFeedScope::Standing),
            include_done: false,
            limit: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(standing.items.len(), 2);
    assert_eq!(standing.counts.total, 4);
    let watching_entry = standing
        .items
        .iter()
        .find(|e| e.item.task_id == Some(watching_id))
        .unwrap();
    assert_eq!(watching_entry.state_label, "Watching");
    assert_eq!(watching_entry.project_id, alpha.id);
    let paused_entry = standing
        .items
        .iter()
        .find(|e| e.item.task_id == Some(paused_id))
        .unwrap();
    assert_eq!(paused_entry.state_label, "Paused");

    // Scope::Active returns only active (Running) work
    let active = work::feed(
        &core,
        WorkFeedParams {
            scope: Some(WorkFeedScope::Active),
            include_done: false,
            limit: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(active.items.len(), 1);
    assert_eq!(active.items[0].item.task_id, Some(running_id));
    assert_eq!(active.items[0].state_label, "Running");
    assert_eq!(active.items[0].project_id, beta.id);
}

#[tokio::test]
async fn work_detail_hydrates_single_rtt_living_work_payload_and_errors_on_missing() {
    use crate::server::board::{self, goal, runs};
    use crate::server::board_state::BoardParts;
    use crate::server::triggers;
    use crate::server::workspace::add_project;
    use sikemux_calls::triggers::{AddTriggerParams, TriggerOn, TriggerWakes};
    use sikemux_calls::work::{WorkDetailParams, WorkSetPausedParams};
    use sikemux_calls::workspace::AddProjectParams;
    use sikemux_remote::server::workspace::AddProjectParamsExt;
    use sikemux_view::work::WorkLifecycle;

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let project_dir = dir.path().join("ops-project");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&project_dir).unwrap();

    let core = Core::new(Default::default(), Some(&data)).unwrap();
    let project = add_project(&core, AddProjectParams::at(project_dir))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();

    let (work_id, _) = add_card(
        &core,
        &folder,
        &By::Person,
        Adding {
            title: "Monitor partner webhooks".to_owned(),
            details: "Verify webhook delivery and alert on 5xx spikes".to_owned(),
            lifecycle: WorkLifecycle::Standing,
            ..Adding::default()
        },
        None,
    )
    .unwrap();

    goal::change(
        &core,
        &folder,
        Some(work_id),
        goal::List::Rules,
        goal::Change::New {
            text: "Page on-call only after two consecutive 5xx checks".to_owned(),
            why: Some("Avoid transient network noise".to_owned()),
            pinned: true,
            supersedes: None,
        },
        goal::learned(&core, None),
    )
    .unwrap();

    // Bind a recurring trigger and record two runs to exercise triggers, Run Ledger pagination, and folded Activity
    let trigger_added = triggers::add_own(
        &core,
        AddTriggerParams {
            title: Some("Webhook 5xx sweep".to_owned()),
            prompt: "Inspect partner webhook delivery".to_owned(),
            wakes: TriggerWakes::Work {
                project: folder.clone(),
                work_id,
            },
            when: TriggerOn::Every { seconds: 1800 },
        },
    )
    .await
    .unwrap();
    let trigger_id = match trigger_added {
        sikemux_view::playbook::RunsAlone::Trigger { id, .. } => id,
        other => panic!("expected Trigger, got {other:?}"),
    };

    let target = board::standing_trigger_target(&core, &folder, work_id).unwrap();
    let now = sikemux_process::clock::epoch_ms();
    core.boards().runs.start_run(
        &target.key,
        &folder,
        work_id,
        Some(trigger_id),
        Some("Webhook 5xx sweep".to_owned()),
        Some("agent-webhook-1".to_owned()),
        now - 60_000,
    );
    board::record_standing_seat(&core, &folder, work_id, "agent-webhook-1");
    runs::on_agent_turn_ended(&core, "agent-webhook-1", None);

    core.boards().runs.start_run(
        &target.key,
        &folder,
        work_id,
        Some(trigger_id),
        Some("Webhook 5xx sweep".to_owned()),
        Some("agent-webhook-2".to_owned()),
        now,
    );
    board::record_standing_seat(&core, &folder, work_id, "agent-webhook-2");
    runs::on_agent_turn_ended(&core, "agent-webhook-2", None);

    work::set_paused(
        &core,
        WorkSetPausedParams {
            project: folder.clone(),
            work_id,
            paused: true,
            reason: None,
        },
    )
    .await
    .unwrap();

    let detail = work::detail(
        &core,
        WorkDetailParams {
            project: folder.clone(),
            work_id,
            run_limit: Some(1),
        },
    )
    .await
    .unwrap();

    assert_eq!(detail.project, folder);
    assert_eq!(detail.project_name, project.name);
    assert_eq!(detail.item.task_id, Some(work_id));
    assert_eq!(detail.state_label, "Paused");
    assert!(detail.item.execution_host.is_some());
    assert_eq!(detail.runs.len(), 1);
    assert!(detail.runs_has_more);
    assert!(detail.runs_next_before.is_some());
    assert_eq!(detail.triggers.len(), 1);
    assert!(detail
        .playbook
        .iter()
        .any(|rule| rule.text.contains("two consecutive 5xx checks")));
    assert!(
        !detail.activity.is_empty(),
        "activity should fold baton hops"
    );
    assert!(!detail.host.host_id.is_empty());

    let missing = work::detail(
        &core,
        WorkDetailParams {
            project: folder,
            work_id: 999_999,
            run_limit: None,
        },
    )
    .await;
    assert!(missing.is_err());
}

#[tokio::test]
async fn standing_webhook_and_recurring_triggers_on_chief_never_block_open_cards() {
    use crate::server::triggers::{self, AddTriggerParams, TriggerOn, TriggerWakes};
    use crate::server::workspace::{add_project, new_agent, AddProjectParams, AddProjectParamsExt};
    use sikemux_board::server::board::asked;
    use sikemux_board::server::board_state::BoardParts;
    use sikemux_view::work::WorkLifecycle;
    use sikemux_wire::protocol::PermissionMode;

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let project_dir = dir.path().join("sikemux-repo");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&project_dir).unwrap();

    let core = Core::new(Default::default(), Some(&data)).unwrap();
    let project = add_project(&core, AddProjectParams::at(project_dir))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();

    let chief_id = "agent-chief";
    core.workspaces()
        .put_agent(new_agent(
            chief_id.to_owned(),
            "claude".to_owned(),
            project.id.clone(),
            project.path.clone(),
            PermissionMode::default(),
        ))
        .unwrap();
    core.workspaces()
        .set_chief(&project.id, chief_id, 1)
        .unwrap();
    core.names().pin(HashSet::from([chief_id.to_owned()]));

    // Open asked cards touched by @Chief (mirrors real-world multi-card chief queue).
    let (asked_a, asked_b) = {
        let mut state = core.boards().state.locked();
        let board = state.made(&folder);
        let a = board.ask(
            "Unblock Temple Shipping Batch".to_owned(),
            DAY_100 - 9 * MS_PER_DAY,
            asked::Asked {
                to: chief_id.to_owned(),
                name: Some("Unblock Temple Shipping Batch".to_owned()),
                in_turn: false,
                owners: vec![asked::Holder {
                    agent: chief_id.to_owned(),
                    before: None,
                }],
                ..Default::default()
            },
        );
        let b = board.ask(
            "Audit Sikemux Entities".to_owned(),
            DAY_100 - 5 * MS_PER_DAY,
            asked::Asked {
                to: chief_id.to_owned(),
                name: Some("Audit Sikemux Entities".to_owned()),
                in_turn: false,
                owners: vec![asked::Holder {
                    agent: chief_id.to_owned(),
                    before: None,
                }],
                ..Default::default()
            },
        );
        (a, b)
    };

    // Standing Work card bound to a recurring schedule trigger.
    let (standing_id, _) = add_card(
        &core,
        &folder,
        &By::Person,
        Adding {
            title: "Sentry Auto-Fix Watch".to_owned(),
            lifecycle: WorkLifecycle::Standing,
            ..Adding::default()
        },
        None,
    )
    .unwrap();

    // Add a standing-work trigger via real trigger API and recurring/webhook triggers on @Chief.
    triggers::add_own(
        &core,
        AddTriggerParams {
            title: Some("Standing Sentry Poll".to_owned()),
            prompt: "Check Sentry issues".to_owned(),
            wakes: TriggerWakes::Work {
                project: folder.clone(),
                work_id: standing_id,
            },
            when: TriggerOn::Every { seconds: 1800 },
        },
    )
    .await
    .unwrap();
    triggers::push_for_test(
        &core,
        json!({
            "id": 8100,
            "agentId": chief_id,
            "title": "Daily Chief Sweep",
            "prompt": "Sweep open items",
            "when": { "kind": "daily", "minute": 600, "weekdays": [] },
            "nextAt": 1_000,
        }),
    );

    // Add standing webhook triggers on @Chief (e.g. Sentry auto-fix and GitHub PR fan).
    triggers::push_for_test(
        &core,
        json!({
            "id": 8224,
            "agentId": chief_id,
            "title": "Sentry auto-fix",
            "prompt": "Fix incoming Sentry issues",
            "when": { "kind": "webhook", "url": "https://hooks.internal/sentry" },
            "hookId": "h-sentry",
            "nextAt": 1_000,
        }),
    );
    triggers::push_for_test(
        &core,
        json!({
            "id": 8820,
            "agentId": chief_id,
            "board": folder,
            "title": "GitHub PR fan",
            "prompt": "Triage incoming PR events",
            "when": { "kind": "webhook", "url": "https://hooks.internal/pr-fan" },
            "hookId": "h-pr-fan",
            "nextAt": 1_000,
        }),
    );

    let view = work::of_folder(&core, &folder);
    assert_eq!(
        view.find(&format!("task:{asked_a}")).unwrap().state,
        WorkState::Running
    );
    assert!(view
        .find(&format!("task:{asked_a}"))
        .unwrap()
        .external_blocker
        .is_none());
    assert_eq!(
        view.find(&format!("task:{asked_b}")).unwrap().state,
        WorkState::Running
    );
    assert!(view
        .find(&format!("task:{asked_b}"))
        .unwrap()
        .external_blocker
        .is_none());
    assert_eq!(
        view.find(&format!("task:{standing_id}")).unwrap().state,
        WorkState::Watching
    );
    assert_eq!(view.counts.blocked_external, 0);
}

#[tokio::test]
async fn chief_and_multi_card_worker_ci_triggers_never_poison_unrelated_open_cards() {
    use crate::server::workspace::{add_project, new_agent, AddProjectParams, AddProjectParamsExt};
    use sikemux_board::server::board::asked;
    use sikemux_board::server::board_state::BoardParts;
    use sikemux_wire::protocol::PermissionMode;

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let project_dir = dir.path().join("org-project");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&project_dir).unwrap();

    let core = Core::new(Default::default(), Some(&data)).unwrap();
    let project = add_project(&core, AddProjectParams::at(project_dir))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();

    let chief_id = "agent-chief";
    let multi_worker = "worker-multi";
    for agent_id in [chief_id, multi_worker] {
        core.workspaces()
            .put_agent(new_agent(
                agent_id.to_owned(),
                "claude".to_owned(),
                project.id.clone(),
                project.path.clone(),
                PermissionMode::default(),
            ))
            .unwrap();
    }
    core.workspaces()
        .set_chief(&project.id, chief_id, 1)
        .unwrap();
    core.names().pin(HashSet::from([
        chief_id.to_owned(),
        multi_worker.to_owned(),
    ]));

    // Even when @Chief only has ONE open asked card, @Chief's unlinked CI trigger must NOT mark it Blocked.
    let chief_asked = {
        let mut state = core.boards().state.locked();
        let board = state.made(&folder);
        board.ask(
            "Fix Sign In On Host Crash".to_owned(),
            DAY_100 - 2 * MS_PER_DAY,
            asked::Asked {
                to: chief_id.to_owned(),
                name: Some("Fix Sign In On Host Crash".to_owned()),
                in_turn: false,
                owners: vec![asked::Holder {
                    agent: chief_id.to_owned(),
                    before: None,
                }],
                ..Default::default()
            },
        )
    };

    // Non-chief worker holding TWO open cards with an unlinked CI trigger must NOT poison either card.
    let (multi_a, _) = add_card(
        &core,
        &folder,
        &By::Person,
        Adding {
            title: "Task A owned by multi-card worker".to_owned(),
            ..Adding::default()
        },
        Some(multi_worker),
    )
    .unwrap();
    let (multi_b, _) = add_card(
        &core,
        &folder,
        &By::Person,
        Adding {
            title: "Task B owned by multi-card worker".to_owned(),
            ..Adding::default()
        },
        Some(multi_worker),
    )
    .unwrap();

    // Explicit trigger bound to multi_a must match ONLY multi_a, never leak onto multi_b via agent_id.
    let triggers = vec![
        WorkExternalTrigger {
            id: 501,
            title: "PR #413 CI".to_owned(),
            label: "Waiting on CI (PR #413)".to_owned(),
            since: DAY_100 - 60_000,
            next_check_at: None,
            can_check_now: true,
            source_hint: Some("github".to_owned()),
            external_party: None,
            domain: None,
            icon_key: None,
            agent_id: Some(chief_id.to_owned()),
            card_id: None,
        },
        WorkExternalTrigger {
            id: 502,
            title: "Unlinked worker CI".to_owned(),
            label: "Waiting on CI (abc1234)".to_owned(),
            since: DAY_100 - 30_000,
            next_check_at: None,
            can_check_now: true,
            source_hint: Some("github".to_owned()),
            external_party: None,
            domain: None,
            icon_key: None,
            agent_id: Some(multi_worker.to_owned()),
            card_id: None,
        },
        WorkExternalTrigger {
            id: 503,
            title: "Explicit card A wait".to_owned(),
            label: "Waiting on explicit check for A".to_owned(),
            since: DAY_100 - 10_000,
            next_check_at: None,
            can_check_now: true,
            source_hint: None,
            external_party: None,
            domain: None,
            icon_key: None,
            agent_id: Some(multi_worker.to_owned()),
            card_id: Some(multi_a),
        },
    ];

    let view = work_stream(
        &core,
        &folder,
        WorkFoldContext {
            now_ms: DAY_100,
            external_triggers: triggers,
            ..WorkFoldContext::default()
        },
    );

    let chief_item = view.find(&format!("task:{chief_asked}")).unwrap();
    assert_eq!(chief_item.state, WorkState::Running);
    assert!(chief_item.external_blocker.is_none());

    let item_a = view.find(&format!("task:{multi_a}")).unwrap();
    assert_eq!(item_a.state, WorkState::WithOthers);
    assert!(item_a.can_check_external());
    assert_eq!(
        item_a.external_blocker.as_ref().unwrap().trigger_id,
        Some(503)
    );

    let item_b = view.find(&format!("task:{multi_b}")).unwrap();
    assert_eq!(item_b.state, WorkState::Running);
    assert!(item_b.external_blocker.is_none());
}

#[tokio::test]
async fn dedicated_worker_ci_wait_surfaces_as_waiting_not_blocked() {
    use crate::server::workspace::{add_project, new_agent, AddProjectParams, AddProjectParamsExt};
    use sikemux_board::server::board::asked;
    use sikemux_board::server::board_state::BoardParts;
    use sikemux_wire::protocol::PermissionMode;

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let project_dir = dir.path().join("ci-project");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&project_dir).unwrap();

    let core = Core::new(Default::default(), Some(&data)).unwrap();
    let project = add_project(&core, AddProjectParams::at(project_dir))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();

    let chief_id = "agent-chief";
    let solo_worker = "worker-ci-solo";
    let asked_worker = "worker-ci-asked";
    for agent_id in [chief_id, solo_worker, asked_worker] {
        core.workspaces()
            .put_agent(new_agent(
                agent_id.to_owned(),
                "claude".to_owned(),
                project.id.clone(),
                project.path.clone(),
                PermissionMode::default(),
            ))
            .unwrap();
    }
    core.workspaces()
        .set_chief(&project.id, chief_id, 1)
        .unwrap();
    core.names().pin(HashSet::from([
        chief_id.to_owned(),
        solo_worker.to_owned(),
        asked_worker.to_owned(),
    ]));

    // Previous Done card for solo_worker must NOT prevent its single open card from matching.
    let (done_id, _) = add_card(
        &core,
        &folder,
        &By::Person,
        Adding {
            title: "Earlier finished task".to_owned(),
            ..Adding::default()
        },
        Some(solo_worker),
    )
    .unwrap();
    change_card(
        &core,
        &folder,
        &By::Agent(solo_worker.to_owned()),
        done_id,
        Changes {
            status: Some(CardStatus::Done),
            result: Some("Merged".to_owned()),
            ..Changes::default()
        },
    )
    .unwrap();

    let (open_task_id, _) = add_card(
        &core,
        &folder,
        &By::Person,
        Adding {
            title: "Fix flaky integration check".to_owned(),
            ..Adding::default()
        },
        Some(solo_worker),
    )
    .unwrap();

    // Person-asked card held by both @Chief and a dedicated worker: only the worker's CI wait matches.
    let (asked_with_worker, asked_chief_only) = {
        let mut state = core.boards().state.locked();
        let board = state.made(&folder);
        let with_worker = board.ask(
            "Ship webhook fix".to_owned(),
            DAY_100 - 120_000,
            asked::Asked {
                to: chief_id.to_owned(),
                name: Some("Ship webhook fix".to_owned()),
                in_turn: false,
                owners: vec![
                    asked::Holder {
                        agent: chief_id.to_owned(),
                        before: None,
                    },
                    asked::Holder {
                        agent: asked_worker.to_owned(),
                        before: None,
                    },
                ],
                ..Default::default()
            },
        );
        let chief_only = board.ask(
            "Unrelated open ask".to_owned(),
            DAY_100 - 240_000,
            asked::Asked {
                to: chief_id.to_owned(),
                name: Some("Unrelated open ask".to_owned()),
                in_turn: false,
                owners: vec![asked::Holder {
                    agent: chief_id.to_owned(),
                    before: None,
                }],
                ..Default::default()
            },
        );
        (with_worker, chief_only)
    };

    let view = work_stream(
        &core,
        &folder,
        WorkFoldContext {
            now_ms: DAY_100,
            external_triggers: vec![
                WorkExternalTrigger {
                    id: 601,
                    title: "Chief CI watch".to_owned(),
                    label: "Waiting on CI (chief-pr)".to_owned(),
                    since: DAY_100 - 50_000,
                    next_check_at: None,
                    can_check_now: true,
                    source_hint: Some("github".to_owned()),
                    external_party: None,
                    domain: None,
                    icon_key: None,
                    agent_id: Some(chief_id.to_owned()),
                    card_id: None,
                },
                WorkExternalTrigger {
                    id: 602,
                    title: "Solo worker CI".to_owned(),
                    label: "Waiting on CI (deadbeef)".to_owned(),
                    since: DAY_100 - 40_000,
                    next_check_at: None,
                    can_check_now: true,
                    source_hint: Some("github".to_owned()),
                    external_party: None,
                    domain: None,
                    icon_key: None,
                    agent_id: Some(solo_worker.to_owned()),
                    card_id: None,
                },
                WorkExternalTrigger {
                    id: 603,
                    title: "Asked worker CI".to_owned(),
                    label: "Waiting on CI (cafebabe)".to_owned(),
                    since: DAY_100 - 30_000,
                    next_check_at: None,
                    can_check_now: true,
                    source_hint: Some("github".to_owned()),
                    external_party: None,
                    domain: None,
                    icon_key: None,
                    agent_id: Some(asked_worker.to_owned()),
                    card_id: None,
                },
            ],
            ..WorkFoldContext::default()
        },
    );

    let solo_item = view.find(&format!("task:{open_task_id}")).unwrap();
    assert_eq!(solo_item.state, WorkState::WithOthers);
    assert!(solo_item.owner_agent);
    assert!(solo_item.can_check_external());
    assert_eq!(
        solo_item.external_blocker.as_ref().unwrap().label,
        "Waiting on CI (deadbeef)"
    );
    assert_eq!(
        solo_item.external_blocker.as_ref().unwrap().trigger_id,
        Some(602)
    );

    let asked_worker_item = view.find(&format!("task:{asked_with_worker}")).unwrap();
    assert_eq!(asked_worker_item.state, WorkState::WithOthers);
    assert!(asked_worker_item.owner_agent);
    assert!(asked_worker_item.can_check_external());
    assert_eq!(
        asked_worker_item.external_blocker.as_ref().unwrap().label,
        "Waiting on CI (cafebabe)"
    );
    assert_eq!(
        asked_worker_item
            .external_blocker
            .as_ref()
            .unwrap()
            .trigger_id,
        Some(603)
    );

    let chief_only_item = view.find(&format!("task:{asked_chief_only}")).unwrap();
    assert_eq!(chief_only_item.state, WorkState::Running);
    assert!(chief_only_item.external_blocker.is_none());

    let done_item = view.find(&format!("task:{done_id}")).unwrap();
    assert_eq!(done_item.state, WorkState::Done);
}

#[tokio::test]
async fn noop_standing_and_trigger_runs_fold_quietly_without_polluting_work_done() {
    use crate::server::board::{
        self, add_for_trigger, cards_done_since, runs, Subject, TriggerCard,
    };
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use sikemux_board::server::board_state::BoardParts;
    use sikemux_view::work::{RunOutcome, WorkLifecycle};

    let dir = tempfile::tempdir().unwrap();
    let project_dir = dir.path().join("quiet-ops");
    std::fs::create_dir_all(&project_dir).unwrap();

    let core = Core::new(Default::default(), None).unwrap();
    let project = add_project(&core, AddProjectParams::at(project_dir))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();

    // 1. Standing Work run ending with a quiet no-op folds into RunStore without bumping updated_at
    //    or creating any Done card.
    let (standing_id, _) = add_card(
        &core,
        &folder,
        &By::Person,
        Adding {
            title: "Watch incoming PR queue".to_owned(),
            lifecycle: WorkLifecycle::Standing,
            ..Adding::default()
        },
        None,
    )
    .unwrap();
    let initial_updated_at = {
        let state = core.boards().state.locked();
        state
            .of(&folder)
            .unwrap()
            .card(standing_id)
            .unwrap()
            .updated_at()
    };

    let target = board::standing_trigger_target(&core, &folder, standing_id).unwrap();
    let run = core.boards().runs.start_run(
        &target.key,
        &folder,
        standing_id,
        Some(12),
        Some("Queue check".to_owned()),
        Some("agent-quiet-1".to_owned()),
        initial_updated_at + 10_000,
    );
    board::record_standing_seat(&core, &folder, standing_id, "agent-quiet-1");
    change_card(
        &core,
        &folder,
        &By::Agent("agent-quiet-1".to_owned()),
        standing_id,
        Changes {
            result: Some("not picked: draft PR".to_owned()),
            ..Changes::default()
        },
    )
    .unwrap();
    runs::on_agent_turn_ended(&core, "agent-quiet-1", None);

    {
        let state = core.boards().state.locked();
        let card = state.of(&folder).unwrap().card(standing_id).unwrap();
        assert_eq!(card.status, CardStatus::Watching);
        assert_eq!(
            card.updated_at(),
            initial_updated_at,
            "quiet no-op standing run must not bump updated_at"
        );
    }
    let finished_run = core
        .boards()
        .runs
        .get(&target.key, standing_id, &run.run_id)
        .unwrap();
    assert_eq!(finished_run.outcome, RunOutcome::AutoHandled);
    assert_eq!(
        finished_run.summary.as_deref(),
        Some("not picked: draft PR")
    );

    // 2. Standalone trigger card closed with a no-op result is folded quietly out of Work -> Done.
    let TriggerCard::TakeUp {
        card: noop_trigger_id,
        ..
    } = add_for_trigger(
        &core,
        &folder,
        (71, "host-a"),
        "Watcher",
        "{\"action\":\"labeled\"}",
        Some(Subject {
            about: "nodelike/sikemux#8820".to_owned(),
            head: None,
            keys: vec!["github:pr:nodelike/sikemux#8820".to_owned()],
            title: Some("PR #8820: Docs tweak".to_owned()),
        }),
    )
    .unwrap()
    else {
        panic!("expected TakeUp");
    };
    change_card(
        &core,
        &folder,
        &By::Person,
        noop_trigger_id,
        Changes {
            status: Some(CardStatus::Done),
            result: Some("not picked: already handled".to_owned()),
            ..Changes::default()
        },
    )
    .unwrap();

    // 3. Legacy persisted Done trigger card with `"not picked: ..."` result (even with `quiet_noop = false`)
    //    is also suppressed from Work -> Done, while a real Done trigger card stays visible.
    let TriggerCard::TakeUp {
        card: real_trigger_id,
        ..
    } = add_for_trigger(
        &core,
        &folder,
        (72, "host-a"),
        "Watcher",
        "{\"action\":\"opened\"}",
        Some(Subject {
            about: "nodelike/sikemux#8821".to_owned(),
            head: None,
            keys: vec!["github:pr:nodelike/sikemux#8821".to_owned()],
            title: Some("PR #8821: Fix crash".to_owned()),
        }),
    )
    .unwrap()
    else {
        panic!("expected TakeUp");
    };
    change_card(
        &core,
        &folder,
        &By::Person,
        real_trigger_id,
        Changes {
            status: Some(CardStatus::Done),
            result: Some("Reviewed and approved PR #8821".to_owned()),
            ..Changes::default()
        },
    )
    .unwrap();

    let view = work::of_folder(&core, &folder);
    assert!(
        view.find(&format!("task:{noop_trigger_id}")).is_none(),
        "quiet no-op trigger card must not pollute Work -> Done"
    );
    let real_item = view
        .find(&format!("task:{real_trigger_id}"))
        .expect("real done trigger card must remain visible");
    assert_eq!(real_item.state, WorkState::Done);
    assert_eq!(real_item.title, "PR #8821: Fix crash");
    assert_eq!(view.counts.done_today, 1);

    let rows = task_list::of_folder(&core, &folder);
    assert!(rows.rows.iter().all(|r| r.task_id != Some(noop_trigger_id)));
    assert!(rows.rows.iter().any(|r| r.task_id == Some(real_trigger_id)));

    let done_since = cards_done_since(&core, 0);
    assert!(done_since.iter().all(|c| c.id != noop_trigger_id));
    assert!(done_since.iter().any(|c| c.id == real_trigger_id));
}

#[test]
fn done_today_survives_utc_midnight_and_orphaned_or_dep_blocked_cards_are_blocked() {
    use crate::server::board::asked::Asked;
    use sikemux_board::server::board_state::BoardParts;

    // Bug B1: At 00:25 UTC (05:55 IST), work completed 2 hours earlier (22:25 UTC previous day)
    // must still count as Done today (rolling 24h window), while >= 24h ago must not.
    let utc_00_25 = 100 * MS_PER_DAY + 25 * 60 * 1000;
    let two_hours_earlier = utc_00_25 - 2 * 60 * 60 * 1000;
    let eleven_hours_earlier = utc_00_25 - 11 * 60 * 60 * 1000;
    let twenty_four_hours_earlier = utc_00_25 - MS_PER_DAY;
    assert!(is_done_today(WorkState::Done, two_hours_earlier, utc_00_25));
    assert!(is_done_today(
        WorkState::Done,
        eleven_hours_earlier,
        utc_00_25
    ));
    assert!(!is_done_today(
        WorkState::Done,
        twenty_four_hours_earlier,
        utc_00_25
    ));

    // Bug B3: Orphaned Asked card (nobody_since set, no owners) and dependency-blocked card
    // (depends_on unfinished card) must classify as BlockedExternal, never Running.
    let core = Core::new(Default::default(), None).unwrap();
    let folder = "/tmp/work-blocked-and-done-test";

    let (prereq_id, _) = add_card(
        &core,
        folder,
        &By::Person,
        Adding::from_params(&json!({ "title": "Finish prerequisite setup" })).unwrap(),
        None,
    )
    .unwrap();
    let (dep_blocked_id, _) = add_card(
        &core,
        folder,
        &By::Person,
        Adding::from_params(&json!({
            "title": "Run downstream rollout",
            "dependsOn": [prereq_id]
        }))
        .unwrap(),
        None,
    )
    .unwrap();
    let orphaned_ask_id = {
        let mut state = core.boards().state.locked();
        let board = state.made(folder);
        board.ask(
            "Orphaned ask after worker closed".into(),
            two_hours_earlier,
            Asked {
                to: "chief".into(),
                name: Some("Orphaned ask after worker closed".into()),
                nobody_since: Some(two_hours_earlier),
                last_owners: vec!["closed-worker".into()],
                ..Asked::default()
            },
        )
    };
    let (done_id, _) = add_card(
        &core,
        folder,
        &By::Person,
        Adding::from_params(&json!({ "title": "Completed before UTC midnight" })).unwrap(),
        None,
    )
    .unwrap();
    change_card(
        &core,
        folder,
        &By::Person,
        done_id,
        Changes {
            status: Some(CardStatus::Done),
            result: Some("Shipped".into()),
            ..Changes::default()
        },
    )
    .unwrap();

    // Align done_id updated_at to 2h before UTC midnight for deterministic rolling-window check.
    let done_updated_at = core
        .boards()
        .state
        .locked()
        .of(folder)
        .unwrap()
        .card(done_id)
        .unwrap()
        .updated_at();
    let view = work_stream(
        &core,
        folder,
        WorkFoldContext {
            now_ms: done_updated_at + 2 * 60 * 60 * 1000,
            ..WorkFoldContext::default()
        },
    );

    let prereq_item = view.find(&format!("task:{prereq_id}")).unwrap();
    assert_eq!(prereq_item.state, WorkState::WithOthers);
    assert_eq!(
        prereq_item.internal_wait.as_ref().unwrap().kind,
        sikemux_view::work::InternalWaitKind::Unassigned
    );
    let dep_item = view.find(&format!("task:{dep_blocked_id}")).unwrap();
    assert_eq!(dep_item.state, WorkState::WithOthers);
    assert!(dep_item.external_blocker.is_none());
    let dep_wait = dep_item.internal_wait.as_ref().unwrap();
    assert_eq!(
        dep_wait.kind,
        sikemux_view::work::InternalWaitKind::Dependency
    );
    assert_eq!(dep_wait.depends_on, vec![prereq_id]);
    assert!(dep_wait.label.contains(&format!("#{prereq_id}")));

    let orphan_item = view.find(&format!("task:{orphaned_ask_id}")).unwrap();
    assert_eq!(orphan_item.state, WorkState::WithOthers);
    assert!(orphan_item.external_blocker.is_none());
    assert!(orphan_item.owner.is_none());
    let orphan_wait = orphan_item.internal_wait.as_ref().unwrap();
    assert_eq!(
        orphan_wait.kind,
        sikemux_view::work::InternalWaitKind::Unassigned
    );
    assert_eq!(orphan_wait.since, two_hours_earlier);

    let done_item = view.find(&format!("task:{done_id}")).unwrap();
    assert_eq!(done_item.state, WorkState::Done);
    assert!(done_item.is_done_today());

    assert_eq!(view.counts.running, 0);
    assert_eq!(view.counts.blocked_external, 0);
    assert_eq!(view.counts.with_others, 3);
    assert_eq!(view.counts.done_today, 1);
}

#[test]
fn migrate_v9_to_v10_dedups_persisted_asked_duplicates_without_losing_commits() {
    use sikemux_board::server::board_state::BoardParts;
    let dir = tempfile::tempdir().unwrap();
    let boards_dir = dir.path().join("boards");
    std::fs::create_dir_all(&boards_dir).unwrap();
    let project = "/tmp/dedup-migration-test";
    let v9_board = json!({
        "version": 9,
        "project": project,
        "next": 3500,
        "cards": [
            {
                "id": 3473,
                "title": "Start Work OS v2 Phase 1",
                "status": "done",
                "at": 1000,
                "updatedAt": 3000,
                "actedAt": 1000,
                "asked": {
                    "to": "chief",
                    "name": "Work OS v2 Phase 1: Devices & Terminals",
                    "said": [{ "at": 1000, "text": "start phase 1" }],
                    "inTurn": false,
                    "owners": [],
                    "commit": "056ee169e",
                    "landedBy": "agent-bc5e",
                    "landedAt": 3000
                }
            },
            {
                "id": 3485,
                "title": "Follow-up on Devices & Terminals",
                "status": "progress",
                "at": 2000,
                "updatedAt": 2500,
                "actedAt": 2000,
                "asked": {
                    "to": "chief",
                    "name": "Work OS v2 Phase 1: Devices & Terminals",
                    "said": [{ "at": 2000, "text": "steer phase 1" }],
                    "inTurn": false,
                    "owners": [{ "agent": "agent-bc5e" }]
                }
            },
            {
                "id": 3478,
                "title": "Track 5 msg 1",
                "status": "progress",
                "at": 4000,
                "updatedAt": 4100,
                "actedAt": 4000,
                "asked": {
                    "to": "chief",
                    "name": "Track 5 Phase 3: consult Advisor & WorkGrader",
                    "said": [{ "at": 4000, "text": "msg 1" }],
                    "inTurn": false,
                    "owners": [{ "agent": "agent-6aa5" }]
                }
            },
            {
                "id": 3480,
                "title": "Track 5 msg 2",
                "status": "progress",
                "at": 4055,
                "updatedAt": 4200,
                "actedAt": 4055,
                "asked": {
                    "to": "chief",
                    "name": "Track 5 Phase 3: consult Advisor & WorkGrader",
                    "said": [{ "at": 4055, "text": "msg 2" }],
                    "inTurn": false,
                    "owners": [{ "agent": "agent-6aa5" }]
                }
            },
            {
                "id": 3430,
                "title": "Fix voice box",
                "status": "done",
                "at": 5000,
                "updatedAt": 5100,
                "actedAt": 5000,
                "asked": {
                    "to": "chief",
                    "name": "Fix mac voice dictation",
                    "said": [{ "at": 5000, "text": "fix voice" }],
                    "inTurn": false,
                    "owners": [],
                    "commit": "30a92c6e364b95e3ae2f8d8ff24948c78e0783bd"
                }
            },
            {
                "id": 3431,
                "title": "Fix voice box dup",
                "status": "done",
                "at": 5010,
                "updatedAt": 5110,
                "actedAt": 5010,
                "asked": {
                    "to": "chief",
                    "name": "Fix mac voice dictation",
                    "said": [{ "at": 5010, "text": "fix voice 2" }],
                    "inTurn": false,
                    "owners": [],
                    "commit": "30a92c6e3",
                    "landedBy": "agent-fc69"
                }
            },
            {
                "id": 3490,
                "title": "Distinct commit 1",
                "status": "done",
                "at": 6000,
                "updatedAt": 6100,
                "actedAt": 6000,
                "asked": {
                    "to": "chief",
                    "name": "Separate delivery",
                    "said": [{ "at": 6000, "text": "part 1" }],
                    "inTurn": false,
                    "owners": [],
                    "commit": "aaaaaaa1111111",
                    "landedBy": "agent-same"
                }
            },
            {
                "id": 3491,
                "title": "Distinct commit 2",
                "status": "done",
                "at": 6200,
                "updatedAt": 6300,
                "actedAt": 6200,
                "asked": {
                    "to": "chief",
                    "name": "Separate delivery",
                    "said": [{ "at": 6200, "text": "part 2" }],
                    "inTurn": false,
                    "owners": [],
                    "commit": "bbbbbbb2222222",
                    "landedBy": "agent-same"
                }
            }
        ]
    });
    std::fs::write(
        boards_dir.join("test-board.json"),
        sikemux_base::json::to_vec_pretty(&v9_board).unwrap(),
    )
    .unwrap();

    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    let state = core.boards().state.locked();
    let board = state.of(project).expect("migrated board loaded");

    // #3473 + #3485 -> single Done #3473 with both messages and no leaked active owner.
    assert!(board.card(3485).is_err());
    let c3473 = board.card(3473).unwrap();
    assert_eq!(c3473.status, CardStatus::Done);
    let a3473 = c3473.asked().unwrap();
    assert_eq!(a3473.commit.as_deref(), Some("056ee169e"));
    assert!(a3473.owners.is_empty());
    assert_eq!(a3473.said.len(), 2);

    // #3478 + #3480 -> single Progress #3478 with both messages.
    assert!(board.card(3480).is_err());
    let c3478 = board.card(3478).unwrap();
    assert_eq!(c3478.status, CardStatus::Progress);
    assert_eq!(c3478.asked().unwrap().said.len(), 2);

    // #3430 + #3431 (full SHA + short SHA prefix) -> single Done #3430 keeping full SHA.
    assert!(board.card(3431).is_err());
    let c3430 = board.card(3430).unwrap();
    assert_eq!(
        c3430.asked().unwrap().commit.as_deref(),
        Some("30a92c6e364b95e3ae2f8d8ff24948c78e0783bd")
    );
    assert_eq!(c3430.asked().unwrap().said.len(), 2);

    // #3490 & #3491 have distinct commits -> both preserved.
    assert!(board.card(3490).is_ok());
    assert!(board.card(3491).is_ok());
}

#[test]
fn teammate_task_id_never_collides_with_local_board_task_id() {
    use crate::server::board_state::BoardParts;

    let dir = tempfile::tempdir().unwrap();
    let project_dir = dir.path().join("marketingiq");
    std::fs::create_dir_all(&project_dir).unwrap();
    let project_dir = sikemux_process::files::real_path(&project_dir).unwrap();
    let project = project_dir.to_string_lossy().into_owned();

    // Seed a local board containing local task #1312.
    let boards_dir = dir.path().join("boards");
    std::fs::create_dir_all(&boards_dir).unwrap();
    let board_json = json!({
        "version": 10,
        "project": project,
        "next": 1313,
        "cards": [
            {
                "id": 1312,
                "title": "Revert PR #3465 Need your input accordion focus order",
                "details": "",
                "status": "progress",
                "at": DAY_100 - 10_000,
                "updatedAt": DAY_100 - 5_000,
                "actedAt": DAY_100 - 5_000
            }
        ]
    });
    std::fs::write(
        boards_dir.join("marketingiq.json"),
        sikemux_base::json::to_vec_pretty(&board_json).unwrap(),
    )
    .unwrap();

    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    let teammate_task = TeammateTask {
        person: Teammate {
            member: "mem-sujal".to_owned(),
            name: "Sujal rajput".to_owned(),
            picture: None,
            you: false,
        },
        heard: DAY_100 - 1_000,
        row: TaskRow {
            of: TaskOf::Task { id: 1312 },
            section: TaskSection::Moving,
            title: "Implement Clone Step 1 Option A-Lazy".to_owned(),
            fact: None,
            holder: None,
            since: DAY_100 - 4_000,
            dropped: None,
            asked: true,
            proof: None,
            task_id: Some(1312),
            work_id: Some("#1312".to_owned()),
            ask_ids: Vec::new(),
            needs_you: false,
            lifecycle: sikemux_view::work::WorkLifecycle::Finite,
            standing: None,
            trigger_count: 0,
            rule_count: 0,
            suggested_rule_count: 0,
            summary: None,
            result: None,
            group: None,
            stage: None,
            external_url: None,
        },
    };
    let teammate_call = TeammateTask {
        person: Teammate {
            member: "mem-sujal".to_owned(),
            name: "Sujal rajput".to_owned(),
            picture: None,
            you: false,
        },
        heard: DAY_100 - 1_000,
        row: TaskRow {
            of: TaskOf::Call {
                id: "call-1312".to_owned(),
            },
            section: TaskSection::ForYou,
            title: "Approve remote schema change".to_owned(),
            fact: None,
            holder: None,
            since: DAY_100 - 3_000,
            dropped: None,
            asked: false,
            proof: None,
            task_id: Some(1312),
            work_id: Some("#1312".to_owned()),
            ask_ids: vec!["call-1312".to_owned()],
            needs_you: true,
            lifecycle: sikemux_view::work::WorkLifecycle::Finite,
            standing: None,
            trigger_count: 0,
            rule_count: 0,
            suggested_rule_count: 0,
            summary: None,
            result: None,
            group: None,
            stage: None,
            external_url: None,
        },
    };

    let view = work_stream(
        &core,
        &project,
        WorkFoldContext {
            now_ms: DAY_100,
            teammate_tasks: vec![teammate_task.clone(), teammate_call],
            ..WorkFoldContext::default()
        },
    );

    let local = view.find("task:1312").expect("local #1312 present");
    assert_eq!(local.task_id, Some(1312));
    assert_eq!(
        local.title,
        "Revert PR #3465 Need your input accordion focus order"
    );

    let remote_task = view
        .find("teammate:mem-sujal:task:1312")
        .expect("teammate #1312 present");
    assert_eq!(remote_task.task_id, None);
    assert_eq!(remote_task.ask_id, None);
    assert_eq!(remote_task.title, "Implement Clone Step 1 Option A-Lazy");

    let remote_call = view
        .find("teammate:mem-sujal:call:call-1312")
        .expect("teammate call present");
    assert_eq!(remote_call.task_id, None);
    assert_eq!(remote_call.ask_id, None);

    // Even when a project has NO local #1312, detail_sync(work_id: 1312) must not return
    // a teammate's remote #1312.
    let detail_local = crate::server::work::detail_sync(
        &core,
        sikemux_calls::work::WorkDetailParams {
            project: project.clone(),
            work_id: 1312,
            run_limit: None,
        },
    )
    .expect("resolves local #1312");
    assert_eq!(detail_local.item.id, "task:1312");
    assert_eq!(
        detail_local.item.title,
        "Revert PR #3465 Need your input accordion focus order"
    );

    // Remove local #1312 and ensure detail_sync does not fall back to teammate's #1312.
    {
        let mut state = core.boards().state.locked();
        if let Some(board) = state.of_mut(&project) {
            board.cards.clear();
        }
    }
    let detail_missing = crate::server::work::detail_sync(
        &core,
        sikemux_calls::work::WorkDetailParams {
            project,
            work_id: 1312,
            run_limit: None,
        },
    );
    assert!(
        detail_missing.is_err(),
        "teammate #1312 must never resolve as local work #1312"
    );
}

#[test]
fn teammate_task_surfaces_rich_holder_facts_details_result_and_proof() {
    use sikemux_view::task_list::{TaskFact, TaskHolder};
    use sikemux_view::workspace::PullChecks;

    let core = Core::new(Default::default(), None).unwrap();
    let sujal = Teammate {
        member: "mem-sujal".to_owned(),
        name: "Sujal rajput".to_owned(),
        picture: None,
        you: false,
    };

    // 1. Active teammate task with agent holder + CLI, PR fact, proof, details, group/stage, URL.
    let active_rich = TeammateTask {
        person: sujal.clone(),
        heard: DAY_100 - 1_000,
        row: TaskRow {
            of: TaskOf::Task { id: 1312 },
            section: TaskSection::Moving,
            title: "Implement Clone Step 1 Option A-Lazy".to_owned(),
            fact: Some(TaskFact::Pull {
                number: 42,
                checks: Some(PullChecks::Passing),
            }),
            holder: Some(TaskHolder {
                agent_id: "agent-shizuru".to_owned(),
                name: "Shizuru".to_owned(),
                cli: Some("claude".to_owned()),
                face: None,
            }),
            since: DAY_100 - 20_000,
            dropped: None,
            asked: false,
            proof: Some(ProofBadge {
                state: ProofState::Verified,
                tier: RiskTier::Standard,
                kind: ProofKind::ProjectCheck,
                label: "14/14 clone tests passed".to_owned(),
                passed: 14,
                failed: 0,
                ran_at: DAY_100 - 5_000,
                commit: Some("abc1234".to_owned()),
                receipt_id: None,
            }),
            task_id: Some(1312),
            work_id: Some("#1312".to_owned()),
            ask_ids: Vec::new(),
            needs_you: false,
            lifecycle: sikemux_view::work::WorkLifecycle::Finite,
            standing: None,
            trigger_count: 0,
            rule_count: 0,
            suggested_rule_count: 0,
            summary: Some("Lazy-load workspace clone metadata before materializing files".into()),
            result: None,
            group: Some("Workspace".into()),
            stage: Some("In review".into()),
            external_url: Some("https://github.com/fernhill/analytics-web/pull/42".into()),
        },
    };

    // 2. Completed teammate task with result, landed commit fact, proof, and details.
    let done_rich = TeammateTask {
        person: sujal.clone(),
        heard: DAY_100 - 500,
        row: TaskRow {
            of: TaskOf::Task { id: 1313 },
            section: TaskSection::Finished,
            title: "Optimize clone indexing".to_owned(),
            fact: Some(TaskFact::Landed {
                sha: "deadbeef123456".to_owned(),
                checks: Some(PullChecks::Passing),
            }),
            holder: None,
            since: DAY_100 - 2_000,
            dropped: None,
            asked: false,
            proof: Some(ProofBadge {
                state: ProofState::Verified,
                tier: RiskTier::Standard,
                kind: ProofKind::ProjectCheck,
                label: "Benchmarks 3x faster".to_owned(),
                passed: 3,
                failed: 0,
                ran_at: DAY_100 - 1_500,
                commit: Some("deadbeef".to_owned()),
                receipt_id: None,
            }),
            task_id: Some(1313),
            work_id: Some("#1313".to_owned()),
            ask_ids: Vec::new(),
            needs_you: false,
            lifecycle: sikemux_view::work::WorkLifecycle::Finite,
            standing: None,
            trigger_count: 0,
            rule_count: 0,
            suggested_rule_count: 0,
            summary: Some("Switch clone indexer to incremental scan".into()),
            result: Some("Merged lazy indexer with 3x speedup".into()),
            group: None,
            stage: None,
            external_url: None,
        },
    };

    // 3. Queued teammate task (unassigned) + legacy JSON row deserialized without new fields.
    let legacy_row: TaskRow = serde_json::from_value(json!({
        "of": { "kind": "task", "id": 1314 },
        "section": "queued",
        "title": "Audit retry backoff",
        "fact": { "kind": "nobodySince", "at": DAY_100 - 10_000 },
        "since": DAY_100 - 10_000
    }))
    .expect("legacy TaskRow JSON deserializes cleanly");
    let queued_legacy = TeammateTask {
        person: sujal.clone(),
        heard: DAY_100 - 500,
        row: legacy_row,
    };

    // 4. Waiting on teammate's input (ForYou / needs_you).
    let waiting_input = TeammateTask {
        person: sujal,
        heard: DAY_100 - 500,
        row: TaskRow {
            of: TaskOf::Task { id: 1315 },
            section: TaskSection::ForYou,
            title: "Pick cache eviction policy".to_owned(),
            fact: Some(TaskFact::Call {
                choices: 2,
                page: false,
                pictures: 0,
            }),
            holder: Some(TaskHolder {
                agent_id: "agent-chief".to_owned(),
                name: "Chief".to_owned(),
                cli: Some("claude".to_owned()),
                face: None,
            }),
            since: DAY_100 - 6_000,
            dropped: None,
            asked: false,
            proof: None,
            task_id: Some(1315),
            work_id: Some("#1315".to_owned()),
            ask_ids: vec!["call-9".to_owned()],
            needs_you: true,
            lifecycle: sikemux_view::work::WorkLifecycle::Finite,
            standing: None,
            trigger_count: 0,
            rule_count: 0,
            suggested_rule_count: 0,
            summary: None,
            result: None,
            group: None,
            stage: None,
            external_url: None,
        },
    };

    let view = work_stream(
        &core,
        PROJECT,
        WorkFoldContext {
            now_ms: DAY_100,
            teammate_tasks: vec![active_rich, done_rich, queued_legacy, waiting_input],
            ..WorkFoldContext::default()
        },
    );

    let active = view.find("teammate:mem-sujal:task:1312").unwrap();
    assert_eq!(active.task_id, None);
    assert_eq!(active.state, WorkState::WithOthers);
    assert_eq!(active.owner.as_deref(), Some("Sujal rajput"));
    assert_eq!(active.owner_through.as_deref(), Some("Shizuru"));
    let last = active.baton_history.last().unwrap();
    assert_eq!(last.through.as_deref(), Some("Shizuru"));
    assert_eq!(active.group.as_deref(), Some("Workspace"));
    assert_eq!(active.stage.as_deref(), Some("In review"));
    assert_eq!(
        active.external_url.as_deref(),
        Some("https://github.com/fernhill/analytics-web/pull/42")
    );
    assert_eq!(
        active.proof_summary.as_deref(),
        Some("14/14 clone tests passed")
    );
    assert_eq!(
        active.details.as_deref(),
        Some("Lazy-load workspace clone metadata before materializing files")
    );
    assert!(active.one_line_summary.contains("@Shizuru (claude)"));
    assert!(active.one_line_summary.contains("PR #42 (checks passing)"));
    assert_ne!(active.one_line_summary, "With Sujal rajput");
    assert!(active
        .baton_history
        .iter()
        .all(|hop| hop.summary != "Working on item" && !hop.agent));
    assert!(active.baton_history.iter().any(|hop| {
        hop.summary.contains("@Shizuru (claude)") && hop.summary.contains("PR #42 (checks passing)")
    }));
    assert!(active
        .baton_history
        .iter()
        .any(|hop| hop.summary.contains("Lazy-load workspace clone metadata")));

    let done = view.find("teammate:mem-sujal:task:1313").unwrap();
    assert_eq!(done.task_id, None);
    assert_eq!(done.state, WorkState::Done);
    assert!(done
        .one_line_summary
        .contains("Merged lazy indexer with 3x speedup"));
    assert!(done
        .one_line_summary
        .contains("Landed deadbee (checks passing)"));
    assert_eq!(
        done.details.as_deref(),
        Some("Switch clone indexer to incremental scan")
    );
    assert!(done
        .baton_history
        .iter()
        .any(|hop| hop.summary.contains("Merged lazy indexer with 3x speedup")));

    let queued = view.find("teammate:mem-sujal:task:1314").unwrap();
    assert_eq!(queued.task_id, None);
    assert!(queued.one_line_summary.contains("Queued (unassigned)"));
    assert!(queued
        .baton_history
        .iter()
        .all(|hop| hop.summary != "Working on item"));

    let waiting = view.find("teammate:mem-sujal:task:1315").unwrap();
    assert_eq!(waiting.task_id, None);
    assert!(waiting.one_line_summary.contains("Waiting on Sujal rajput"));
    assert!(waiting.one_line_summary.contains("@Chief (claude)"));
    assert!(waiting
        .one_line_summary
        .contains("Needs decision (2 options)"));
}

#[test]
fn working_state_auto_watermarks_fire_on_ask_landed_commit_and_barrier() {
    use crate::server::board::{self, ask_links};
    use sikemux_board::server::board_state::BoardParts;

    let core = Core::new(Default::default(), None).unwrap();
    core.names()
        .pin(HashSet::from(["worker-watermark".to_owned()]));

    let (card_id, _) = add_card(
        &core,
        PROJECT,
        &By::Person,
        Adding {
            title: "Ship auto-watermarks".to_owned(),
            ..Adding::default()
        },
        Some("worker-watermark"),
    )
    .unwrap();

    // 1. Ask answered auto-records ask watermark.
    assert!(ask_links::link_ask(&core, PROJECT, card_id, "ask-wm-1"));
    assert!(ask_links::on_ask_answered(
        &core,
        PROJECT,
        Some(card_id),
        "ask-wm-1"
    ));
    let after_answered = core
        .boards()
        .working_state
        .get(PROJECT, card_id)
        .expect("working state after ask answered");
    assert_eq!(
        after_answered
            .watermarks
            .get("last_ask_id")
            .map(String::as_str),
        Some("ask-wm-1")
    );
    assert_eq!(
        after_answered
            .watermarks
            .get("last_ask_outcome")
            .map(String::as_str),
        Some("answered")
    );

    // 2. Ask withdrawn updates the ask watermark outcome to withdrawn.
    assert!(ask_links::link_ask(&core, PROJECT, card_id, "ask-wm-2"));
    assert!(ask_links::on_ask_withdrawn(
        &core,
        PROJECT,
        Some(card_id),
        "ask-wm-2"
    ));
    let after_withdrawn = core
        .boards()
        .working_state
        .get(PROJECT, card_id)
        .expect("working state after ask withdrawn");
    assert_eq!(
        after_withdrawn
            .watermarks
            .get("last_ask_id")
            .map(String::as_str),
        Some("ask-wm-2")
    );
    assert_eq!(
        after_withdrawn
            .watermarks
            .get("last_ask_outcome")
            .map(String::as_str),
        Some("withdrawn")
    );

    // 3. Unlanded commit does NOT set last_landed_commit; landed commit DOES.
    board::committed(
        &core,
        PROJECT,
        "worker-watermark",
        &[(
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
            "WIP branch commit".to_owned(),
        )],
        false,
    );
    let after_unlanded = core
        .boards()
        .working_state
        .get(PROJECT, card_id)
        .expect("working state after unlanded commit");
    assert!(!after_unlanded.watermarks.contains_key("last_landed_commit"));

    board::committed(
        &core,
        PROJECT,
        "worker-watermark",
        &[(
            "1234567890abcdef1234567890abcdef12345678".to_owned(),
            "Landed auto-watermarks".to_owned(),
        )],
        true,
    );
    let after_landed = core
        .boards()
        .working_state
        .get(PROJECT, card_id)
        .expect("working state after landed commit");
    assert_eq!(
        after_landed
            .watermarks
            .get("last_landed_commit")
            .map(String::as_str),
        Some("1234567890ab")
    );

    // 4. Barrier settlement helper updates barrier watermark cleanly.
    assert!(board::record_barrier_watermark(
        &core,
        PROJECT,
        card_id,
        "grp-pr31",
        "completed",
        2,
        2,
        Some("2/2 workers finished"),
    ));
    let after_barrier = core
        .boards()
        .working_state
        .get(PROJECT, card_id)
        .expect("working state after barrier watermark");
    assert_eq!(
        after_barrier
            .watermarks
            .get("last_barrier_group")
            .map(String::as_str),
        Some("grp-pr31")
    );
    assert_eq!(
        after_barrier
            .watermarks
            .get("last_barrier_outcome")
            .map(String::as_str),
        Some("completed")
    );
}

#[test]
fn unassigned_and_internal_deps_are_never_external_blockers() {
    use sikemux_board::server::board::asked::Asked;
    use sikemux_board::server::board_state::BoardParts;
    use sikemux_view::work::InternalWaitKind;

    let core = Core::new(Default::default(), None).unwrap();
    let folder = "/tmp/work-internal-waits-not-external";
    core.names().pin(HashSet::from(["agent-chief".to_owned()]));

    let (prereq_id, _) = add_card(
        &core,
        folder,
        &By::Person,
        Adding::from_params(&json!({ "title": "Build core schema" })).unwrap(),
        Some("agent-chief"),
    )
    .unwrap();
    let (dependent_id, _) = add_card(
        &core,
        folder,
        &By::Person,
        Adding::from_params(&json!({
            "title": "Wire UI against core schema",
            "dependsOn": [prereq_id]
        }))
        .unwrap(),
        Some("agent-chief"),
    )
    .unwrap();
    let orphaned_id = {
        let mut state = core.boards().state.locked();
        let board = state.made(folder);
        board.ask(
            "Mobile app still hangs after resume".into(),
            DAY_100 - 300_000,
            Asked {
                to: "agent-chief".into(),
                name: Some("Mobile app still hangs after resume".into()),
                nobody_since: Some(DAY_100 - 120_000),
                last_owners: vec!["agent-closed-worker".into()],
                ..Asked::default()
            },
        )
    };

    let view = work_stream(
        &core,
        folder,
        WorkFoldContext {
            now_ms: DAY_100,
            ..WorkFoldContext::default()
        },
    );

    let orphan = view.find(&format!("task:{orphaned_id}")).unwrap();
    assert_eq!(orphan.state, WorkState::WithOthers);
    assert_eq!(orphan.state.clean_label(), "Waiting");
    assert!(
        orphan.external_blocker.is_none(),
        "unassigned internal task must never carry ExternalBlocker"
    );
    assert!(
        orphan.owner.is_none() && !orphan.owner_agent,
        "unassigned task must not report an active owner"
    );
    let orphan_wait = orphan.internal_wait.as_ref().unwrap();
    assert_eq!(orphan_wait.kind, InternalWaitKind::Unassigned);
    assert_eq!(orphan_wait.label, "No owner — previous worker closed");
    assert_eq!(orphan_wait.since, DAY_100 - 120_000);
    assert_eq!(orphan.one_line_summary, "No owner — previous worker closed");

    let dep = view.find(&format!("task:{dependent_id}")).unwrap();
    assert_eq!(dep.state, WorkState::WithOthers);
    assert!(
        dep.external_blocker.is_none(),
        "internal task dependency must never carry ExternalBlocker"
    );
    assert!(
        dep.owner.is_none() && !dep.owner_agent,
        "unclaimed card waiting on internal dep must not fabricate an owner"
    );
    let dep_wait = dep.internal_wait.as_ref().unwrap();
    assert_eq!(dep_wait.kind, InternalWaitKind::Dependency);
    assert_eq!(dep_wait.depends_on, vec![prereq_id]);
    assert!(dep_wait.label.contains(&format!("#{prereq_id}")));
    assert_eq!(dep.one_line_summary, dep_wait.label);
}

#[test]
fn healthy_ci_and_pending_pr_checks_map_to_waiting_while_explicit_holds_stay_blocked() {
    use sikemux_calls::board::{CardPull, PullState};
    use sikemux_view::workspace::PullChecks;

    let core = Core::new(Default::default(), None).unwrap();
    let folder = "/tmp/work-ci-pr-waiting-vs-blocked";
    core.names().pin(HashSet::from([
        "worker-ci".to_owned(),
        "worker-pr".to_owned(),
        "worker-hold".to_owned(),
    ]));

    let (ci_id, _) = add_card(
        &core,
        folder,
        &By::Person,
        Adding::from_params(&json!({ "title": "Work OS v2 Phase 2A" })).unwrap(),
        Some("worker-ci"),
    )
    .unwrap();
    let (pr_id, _) = add_card(
        &core,
        folder,
        &By::Person,
        Adding::from_params(&json!({ "title": "Fix android accessibility cache" })).unwrap(),
        Some("worker-pr"),
    )
    .unwrap();
    sikemux_board::server::board::pull_seen(
        &core,
        folder,
        pr_id,
        CardPull {
            number: 42,
            title: "Fix android accessibility cache".into(),
            url: "https://github.com/nodelike/sikemux/pull/42".into(),
            state: PullState::Open,
            checks: Some(PullChecks::Pending),
            at: DAY_100 - 30_000,
        },
    );
    let (hold_id, _) = add_card(
        &core,
        folder,
        &By::Person,
        Adding::from_params(&json!({ "title": "iOS App Store submission" })).unwrap(),
        Some("worker-hold"),
    )
    .unwrap();
    change_card(
        &core,
        folder,
        &By::Agent("worker-hold".into()),
        hold_id,
        Changes {
            external_blocker: Some(Some(ExternalBlocker {
                label: "Waiting on Apple App Review".into(),
                since: DAY_100 - 600_000,
                can_check_now: false,
                next_check_at: None,
                last_checked_at: None,
                trigger_id: None,
                source_hint: Some("apple".into()),
                external_party: None,
                domain: None,
                icon_key: None,
            })),
            ..Changes::default()
        },
    )
    .unwrap();

    let view = work_stream(
        &core,
        folder,
        WorkFoldContext {
            now_ms: DAY_100,
            external_triggers: vec![WorkExternalTrigger {
                id: 9614,
                title: "CI watch".into(),
                label: "Waiting on CI (run 51689126625)".into(),
                since: DAY_100 - 60_000,
                next_check_at: Some(DAY_100 + 30_000),
                can_check_now: true,
                source_hint: Some("github".into()),
                external_party: None,
                domain: None,
                icon_key: None,
                agent_id: Some("worker-ci".into()),
                card_id: Some(ci_id),
            }],
            ..WorkFoldContext::default()
        },
    );

    let ci_item = view.find(&format!("task:{ci_id}")).unwrap();
    assert_eq!(ci_item.state, WorkState::WithOthers);
    assert_eq!(ci_item.state.clean_label(), "Waiting");
    assert!(ci_item.owner_agent);
    assert!(ci_item.can_check_external());
    let ci_blocker = ci_item.external_blocker.as_ref().unwrap();
    assert_eq!(ci_blocker.label, "Waiting on CI (run 51689126625)");
    assert_eq!(ci_blocker.source_hint.as_deref(), Some("github"));
    assert_eq!(ci_blocker.trigger_id, Some(9614));
    assert_eq!(ci_item.one_line_summary, "Waiting on CI (run 51689126625)");

    let pr_item = view.find(&format!("task:{pr_id}")).unwrap();
    assert_eq!(pr_item.state, WorkState::WithOthers);
    assert_eq!(pr_item.state.clean_label(), "Waiting");
    assert!(pr_item.owner_agent);
    assert!(pr_item.can_check_external());
    let pr_blocker = pr_item.external_blocker.as_ref().unwrap();
    assert_eq!(pr_blocker.label, "Waiting on PR #42 checks");
    assert_eq!(pr_blocker.source_hint.as_deref(), Some("github"));
    assert_eq!(pr_item.one_line_summary, "Waiting on PR #42 checks");

    let hold_item = view.find(&format!("task:{hold_id}")).unwrap();
    assert_eq!(hold_item.state, WorkState::BlockedExternal);
    assert_eq!(hold_item.state.clean_label(), "Blocked");
    assert_eq!(
        hold_item.external_blocker.as_ref().unwrap().label,
        "Waiting on Apple App Review"
    );

    assert_eq!(view.counts.with_others, 2);
    assert_eq!(view.counts.blocked_external, 1);
}

#[test]
fn done_work_clears_active_baton_and_attributes_agent_completion_honestly() {
    use sikemux_board::server::board::asked::Asked;
    use sikemux_board::server::board_state::BoardParts;
    use sikemux_workspace::server::names::Adopted;

    let core = Core::new(Default::default(), None).unwrap();
    let folder = "/tmp/work-done-baton-test";
    let landed_name = core
        .names()
        .adopt(
            Adopted {
                agent_id: "agent-landed",
                name: "Aoi",
                project: folder.to_owned(),
                parent: None,
                reports: true,
                provider: "claude",
                task: None,
            },
            HashSet::new(),
        )
        .name;
    let completed_name = core
        .names()
        .adopt(
            Adopted {
                agent_id: "agent-completed",
                name: "Kira",
                project: folder.to_owned(),
                parent: None,
                reports: true,
                provider: "claude",
                task: None,
            },
            HashSet::new(),
        )
        .name;

    // 1. Agent-landed Asked card with card.owner == None (mirrors live Phase 1.1 / 2.1 cards).
    let landed_id = {
        let mut state = core.boards().state.locked();
        let board = state.made(folder);
        board.ask(
            "Phase 1.1: Wire schema".into(),
            DAY_100 - 300_000,
            Asked {
                to: "agent-landed".into(),
                name: Some("Phase 1.1: Wire schema".into()),
                commit: Some("abc1234".into()),
                landed_by: Some("agent-landed".into()),
                landed_at: Some(DAY_100 - 60_000),
                last_owners: vec!["agent-landed".into()],
                ..Asked::default()
            },
        )
    };
    // 2. Agent-completed Asked card by outcome (no commit, card.owner == None).
    let outcome_id = {
        let mut state = core.boards().state.locked();
        let board = state.made(folder);
        board.ask(
            "Hide all tree calls".into(),
            DAY_100 - 240_000,
            Asked {
                to: "agent-completed".into(),
                name: Some("Hide all tree calls".into()),
                completed_at: Some(DAY_100 - 30_000),
                completed_by: Some("agent-completed".into()),
                outcome: Some("Removed tree calls".into()),
                ..Asked::default()
            },
        )
    };
    // 3. Plain task completed directly by the person (no agent).
    let (person_done_id, _) = add_card(
        &core,
        folder,
        &By::Person,
        Adding::from_params(&json!({ "title": "Approve vendor invoice" })).unwrap(),
        None,
    )
    .unwrap();
    change_card(
        &core,
        folder,
        &By::Person,
        person_done_id,
        Changes {
            status: Some(CardStatus::Done),
            result: Some("Approved".into()),
            ..Changes::default()
        },
    )
    .unwrap();

    let view = work_stream(
        &core,
        folder,
        WorkFoldContext {
            now_ms: DAY_100,
            ..WorkFoldContext::default()
        },
    );

    let landed = view.find(&format!("task:{landed_id}")).unwrap();
    assert_eq!(landed.state, WorkState::Done);
    assert!(
        landed.owner.is_none() && !landed.owner_agent,
        "Done work must not report an active baton holder"
    );
    let landed_hop = landed.baton_history.last().unwrap();
    assert!(
        landed_hop.agent,
        "agent-landed Done work must attribute completion to an agent, never You"
    );
    assert_eq!(landed_hop.actor, landed_name);

    let outcome = view.find(&format!("task:{outcome_id}")).unwrap();
    assert_eq!(outcome.state, WorkState::Done);
    assert!(outcome.owner.is_none() && !outcome.owner_agent);
    let outcome_hop = outcome.baton_history.last().unwrap();
    assert!(outcome_hop.agent);
    assert_eq!(outcome_hop.actor, completed_name);

    let person_done = view.find(&format!("task:{person_done_id}")).unwrap();
    assert_eq!(person_done.state, WorkState::Done);
    assert!(person_done.owner.is_none() && !person_done.owner_agent);
    let person_hop = person_done.baton_history.last().unwrap();
    assert!(!person_hop.agent);
    assert_eq!(person_hop.actor, "You");
}

#[test]
fn work_stream_always_sorts_active_items_before_newer_done_items() {
    use sikemux_board::server::board::asked::{Asked, Holder};
    use sikemux_board::server::board_state::BoardParts;

    let core = Core::new(Default::default(), None).unwrap();
    core.names().pin(HashSet::from(["agent-worker".to_owned()]));
    let folder = "/tmp/work-sort-active-before-done";

    let (blocked_id, running_id, waiting_id, done_id) = {
        let mut state = core.boards().state.locked();
        let board = state.made(folder);
        let blocked = board.ask(
            "Older blocked task".into(),
            DAY_100 - 300_000,
            Asked {
                to: "agent-chief".into(),
                name: Some("Older blocked task".into()),
                ..Asked::default()
            },
        );
        let running = board.ask(
            "Older running task".into(),
            DAY_100 - 200_000,
            Asked {
                to: "agent-chief".into(),
                name: Some("Older running task".into()),
                owners: vec![Holder {
                    agent: "agent-worker".into(),
                    before: None,
                }],
                ..Asked::default()
            },
        );
        let waiting = board.ask(
            "Older unassigned task".into(),
            DAY_100 - 150_000,
            Asked {
                to: "agent-chief".into(),
                name: Some("Older unassigned task".into()),
                nobody_since: Some(DAY_100 - 150_000),
                ..Asked::default()
            },
        );
        let done = board.ask(
            "Brand new done task".into(),
            DAY_100 - 1_000,
            Asked {
                to: "agent-chief".into(),
                name: Some("Brand new done task".into()),
                commit: Some("deadbee".into()),
                landed_by: Some("agent-worker".into()),
                landed_at: Some(DAY_100 - 1_000),
                ..Asked::default()
            },
        );
        (blocked, running, waiting, done)
    };
    change_card(
        &core,
        folder,
        &By::Person,
        blocked_id,
        Changes {
            external_blocker: Some(Some(ExternalBlocker {
                label: "Waiting on Apple review".into(),
                since: DAY_100 - 300_000,
                can_check_now: false,
                next_check_at: None,
                last_checked_at: None,
                trigger_id: None,
                source_hint: None,
                external_party: None,
                domain: None,
                icon_key: None,
            })),
            ..Changes::default()
        },
    )
    .unwrap();

    let view = work_stream(
        &core,
        folder,
        WorkFoldContext {
            now_ms: DAY_100,
            ..WorkFoldContext::default()
        },
    );

    assert!(
        view.find(&format!("task:{done_id}")).unwrap().updated_at
            > view.find(&format!("task:{running_id}")).unwrap().updated_at
    );
    let ordered_ids: Vec<&str> = view.items.iter().map(|item| item.id.as_str()).collect();
    assert_eq!(
        ordered_ids,
        vec![
            format!("task:{blocked_id}"),
            format!("task:{running_id}"),
            format!("task:{waiting_id}"),
            format!("task:{done_id}"),
        ],
        "Done items must sort below active items even when updated more recently"
    );
}

#[test]
fn goal_title_cache_invalidates_on_rename_and_ignores_stale_legacy_entries() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let folder = "/tmp/work-goal-title-stale-cache";
    let summaries_dir = data.join("goal-summaries");
    std::fs::create_dir_all(&summaries_dir).unwrap();

    // Seed a legacy untagged titles.json entry (the exact failure mode from card #296).
    std::fs::write(
        summaries_dir.join("titles.json"),
        serde_json::to_vec(&vec![(
            (folder, 1u64),
            "Reapply Play access, recheck Nov 20",
        )])
        .unwrap(),
    )
    .unwrap();

    let core = Core::new(Default::default(), Some(&data)).unwrap();
    let (card_id, _) = add_card(
        &core,
        folder,
        &By::Person,
        Adding::from_params(&json!({
            "title": "Google Play Production unlocked (Org verified) — ready to ship",
            "details": "24 Dec: @Tybur linked verified NODELIKE org profile in Google Play Console."
        }))
        .unwrap(),
        None,
    )
    .unwrap();
    assert_eq!(card_id, 1);

    let view = work_stream(
        &core,
        folder,
        WorkFoldContext {
            now_ms: DAY_100,
            ..WorkFoldContext::default()
        },
    );
    let item = view.find(&format!("task:{card_id}")).unwrap();
    assert_ne!(item.title, "Reapply Play access, recheck Nov 20");
    assert!(
        item.title.contains("Google Play Production unlocked"),
        "expected curated card title, got {:?}",
        item.title
    );

    // Cache a fresh short title for the current title, then rename the card and confirm invalidation.
    crate::server::goal_summary::name_new(&core, folder, card_id, "agent-chief");
    change_card(
        &core,
        folder,
        &By::Person,
        card_id,
        Changes {
            title: Some("Ship Sikemux Android 0.2.5 stable release to Play Production".into()),
            ..Changes::default()
        },
    )
    .unwrap();

    let renamed = work_stream(
        &core,
        folder,
        WorkFoldContext {
            now_ms: DAY_100,
            ..WorkFoldContext::default()
        },
    );
    let renamed_item = renamed.find(&format!("task:{card_id}")).unwrap();
    assert!(
        renamed_item.title.contains("Ship Sikemux Android 0.2.5"),
        "renamed goal card must invalidate cached summary, got {:?}",
        renamed_item.title
    );
}

#[test]
fn agent_filed_work_nobody_holds_waits_for_an_owner_until_an_open_agent_takes_it() {
    use sikemux_view::work::InternalWaitKind;

    let core = Core::new(Default::default(), None).unwrap();
    let folder = "/tmp/work-filed-by-agent-unowned";
    let chief = By::Agent("agent-chief".to_owned());
    let filed = |title: &str, owner: Option<&str>| {
        let adding = Adding {
            title: title.to_owned(),
            details: "Let a chief reach a teammate's chief on the same repo".to_owned(),
            ..Adding::default()
        };
        add_card(&core, folder, &chief, adding, owner).unwrap().0
    };
    let unowned = filed("Cross-org agent coordination", None);
    let closed = filed("Held by an agent that closed", Some("agent-closed"));
    let read = || work::of_folder(&core, folder);

    let view = read();
    for id in [unowned, closed] {
        let item = view.find(&format!("task:{id}")).unwrap();
        assert_eq!(item.state, WorkState::WithOthers);
        assert_eq!(
            item.internal_wait.as_ref().unwrap().kind,
            InternalWaitKind::Unassigned
        );
        assert!(item.owner.is_none() && !item.owner_agent);
        assert_eq!(
            item.details.as_deref(),
            Some("Let a chief reach a teammate's chief on the same repo")
        );
    }
    assert_eq!(view.counts.running, 0);

    core.names().pin(HashSet::from(["agent-closed".to_owned()]));
    let view = read();
    let held = view.find(&format!("task:{closed}")).unwrap();
    assert_eq!(held.state, WorkState::Running);
    assert!(held.internal_wait.is_none());
}

#[test]
fn closed_agent_unassigned_work_maps_to_waiting_instead_of_blocked() {
    use sikemux_board::server::board::asked::Asked;
    use sikemux_board::server::board_state::BoardParts;
    use sikemux_view::work::InternalWaitKind;

    let core = Core::new(Default::default(), None).unwrap();
    let folder = "/tmp/work-closed-agent-not-blocked";

    let (closed_id, real_blocked_id) = {
        let mut state = core.boards().state.locked();
        let board = state.made(folder);
        let closed = board.ask(
            "Refresh docs site search index".into(),
            DAY_100 - 600_000,
            Asked {
                to: "agent-chief".into(),
                name: Some("Refresh docs site search index".into()),
                nobody_since: Some(DAY_100 - 180_000),
                last_owners: vec!["agent-closed".into()],
                ..Asked::default()
            },
        );
        let blocked = board.ask(
            "Wait on Play Console org verification".into(),
            DAY_100 - 500_000,
            Asked {
                to: "agent-chief".into(),
                name: Some("Wait on Play Console org verification".into()),
                ..Asked::default()
            },
        );
        (closed, blocked)
    };
    change_card(
        &core,
        folder,
        &By::Person,
        real_blocked_id,
        Changes {
            external_blocker: Some(Some(ExternalBlocker {
                label: "Waiting on Google Play Console verification".into(),
                since: DAY_100 - 500_000,
                can_check_now: false,
                next_check_at: None,
                last_checked_at: None,
                trigger_id: None,
                source_hint: Some("google-play".into()),
                external_party: None,
                domain: None,
                icon_key: None,
            })),
            ..Changes::default()
        },
    )
    .unwrap();

    let view = work_stream(
        &core,
        folder,
        WorkFoldContext {
            now_ms: DAY_100,
            ..WorkFoldContext::default()
        },
    );

    let closed_item = view.find(&format!("task:{closed_id}")).unwrap();
    assert_eq!(closed_item.state, WorkState::WithOthers);
    assert_eq!(closed_item.state.clean_label(), "Waiting");
    assert!(closed_item.external_blocker.is_none());
    assert!(closed_item.owner.is_none() && !closed_item.owner_agent);
    let wait = closed_item.internal_wait.as_ref().unwrap();
    assert_eq!(wait.kind, InternalWaitKind::Unassigned);
    assert_eq!(wait.since, DAY_100 - 180_000);
    assert_eq!(
        closed_item.one_line_summary,
        "No owner — previous worker closed"
    );

    let blocked_item = view.find(&format!("task:{real_blocked_id}")).unwrap();
    assert_eq!(blocked_item.state, WorkState::BlockedExternal);
    assert_eq!(blocked_item.state.clean_label(), "Blocked");
    assert_eq!(view.counts.blocked_external, 1);
    assert_eq!(view.counts.with_others, 1);
}

#[tokio::test]
async fn snoozed_ask_maps_work_to_waiting_with_you_baton_and_wake_time() {
    use crate::cli::protocol::HarnessRequest;
    use crate::server::access::Peer;
    use crate::server::names::Adopted;
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use crate::server::{person_calls, questions};
    use sikemux_view::calls::SnoozeCallParams;

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let project_dir = dir.path().join("work-snoozed-ask-waiting");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&project_dir).unwrap();

    let core = Core::new(Default::default(), Some(&data)).unwrap();
    let project = add_project(&core, AddProjectParams::at(project_dir))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();
    let draft = serde_json::from_value(json!({
        "id": "agent-yuno",
        "project": project.id,
        "title": "Yuno",
        "cwd": folder,
        "provider": "claude",
        "launcher": "claude",
        "permissionMode": "auto",
    }))
    .unwrap();
    core.workspaces().put_agent_draft(draft).unwrap();
    core.names().adopt(
        Adopted {
            agent_id: "agent-yuno",
            name: "Yuno",
            project: folder.clone(),
            parent: None,
            provider: "claude",
            reports: false,
            task: None,
        },
        HashSet::from([
            "agent-yuno".to_owned(),
            "agent-kaguya".to_owned(),
            "agent-solo".to_owned(),
        ]),
    );

    let (snoozed_card_id, _) = add_card(
        &core,
        &folder,
        &By::Agent("agent-yuno".into()),
        Adding::from_params(&json!({
            "title": "Refund wording for EU orders",
            "group": "Support",
            "claim": true
        }))
        .unwrap(),
        Some("agent-yuno"),
    )
    .unwrap();

    let (mixed_card_id, _) = add_card(
        &core,
        &folder,
        &By::Agent("agent-kaguya".into()),
        Adding::from_params(&json!({
            "title": "Gift note copy for holiday boxes",
            "group": "Marketing",
            "claim": true
        }))
        .unwrap(),
        Some("agent-kaguya"),
    )
    .unwrap();

    let wake_at = DAY_100 + 2 * 60 * 60 * 1000;

    let mut snoozed_call = sample_call(
        "call-snoozed-refund",
        "agent-yuno",
        "Refund wording for EU orders",
        DAY_100 - 60_000,
    );
    snoozed_call.project = folder.clone();
    snoozed_call.task_id = Some(snoozed_card_id);
    snoozed_call.snoozed_until = Some(wake_at);

    // A card with both a snoozed ask and a live ask stays NeedsYou on the live ask.
    let mut mixed_snoozed = sample_call(
        "call-mixed-snoozed",
        "agent-kaguya",
        "Gift note copy",
        DAY_100 - 90_000,
    );
    mixed_snoozed.project = folder.clone();
    mixed_snoozed.task_id = Some(mixed_card_id);
    mixed_snoozed.snoozed_until = Some(wake_at);

    let mut mixed_live = sample_call(
        "call-mixed-live",
        "agent-kaguya",
        "Gift note copy",
        DAY_100 - 30_000,
    );
    mixed_live.project = folder.clone();
    mixed_live.task_id = Some(mixed_card_id);

    // An unlinked standalone snoozed call stays in the Needs you snoozed fold, not as a radar row.
    let mut standalone_snoozed = sample_call(
        "call-standalone-snoozed",
        "agent-solo",
        "Standalone question",
        DAY_100 - 45_000,
    );
    standalone_snoozed.project = folder.clone();
    standalone_snoozed.snoozed_until = Some(wake_at);

    let view = work_stream(
        &core,
        &folder,
        WorkFoldContext {
            now_ms: DAY_100,
            calls: vec![snoozed_call, mixed_snoozed, mixed_live, standalone_snoozed],
            ..WorkFoldContext::default()
        },
    );

    let snoozed_item = view.find(&format!("task:{snoozed_card_id}")).unwrap();
    assert_eq!(snoozed_item.state, WorkState::WithOthers);
    assert_eq!(snoozed_item.state.clean_label(), "Waiting");
    assert_eq!(snoozed_item.owner.as_deref(), Some("You"));
    assert!(!snoozed_item.owner_agent);
    assert_eq!(snoozed_item.ask_id.as_deref(), Some("call-snoozed-refund"));
    assert!(snoozed_item.quick_actions.is_empty());
    assert!(snoozed_item.external_blocker.is_none());
    assert!(
        snoozed_item.one_line_summary.starts_with("Snoozed until "),
        "expected snooze wake summary, got {:?}",
        snoozed_item.one_line_summary
    );
    let last_hop = snoozed_item.baton_history.last().unwrap();
    assert_eq!(last_hop.actor, "You");
    assert!(!last_hop.agent);
    assert!(last_hop.summary.starts_with("Snoozed until "));

    let mixed_item = view.find(&format!("task:{mixed_card_id}")).unwrap();
    assert_eq!(mixed_item.state, WorkState::NeedsYou);
    assert_eq!(mixed_item.ask_id.as_deref(), Some("call-mixed-live"));

    assert!(
        view.find("call:call-standalone-snoozed").is_none(),
        "unlinked snoozed standalone calls must not duplicate the Needs you snoozed fold"
    );
    assert_eq!(view.counts.running, 0);
    assert_eq!(view.counts.with_others, 1);
    assert_eq!(view.counts.needs_you, 1);

    // Also verify the live core projection path (`server::work::of_folder_at`) keeps a snoozed
    // ask in Waiting until its snooze expires, then restores NeedsYou.
    let asked = questions::ask(
        &core,
        &HarnessRequest {
            id: "ask-snooze-live".into(),
            project: folder.clone(),
            agent_id: Some("agent-yuno".into()),
            method: "agent.ask".into(),
            params: json!({
                "title": "Refund wording for EU orders",
                "question": "Short line or full paragraph?",
                "choices": ["Short line", "Full paragraph"],
                "task": snoozed_card_id,
            }),
        },
    )
    .await
    .unwrap();
    let ask_id = asked["id"].as_str().unwrap().to_owned();
    questions::settle(&core);

    let live_now = sikemux_process::clock::epoch_ms();
    let live_wake = live_now + 3 * 60 * 60 * 1000;
    person_calls::snooze(
        &core,
        &Peer::App,
        SnoozeCallParams {
            id: ask_id.clone(),
            until: Some(live_wake),
        },
    )
    .unwrap();

    let live_view = work::of_folder_at(&core, &folder, live_now);
    let live_item = live_view.find(&format!("task:{snoozed_card_id}")).unwrap();
    assert_eq!(live_item.state, WorkState::WithOthers);
    assert_eq!(live_item.owner.as_deref(), Some("You"));
    assert!(!live_item.owner_agent);
    assert_eq!(live_item.ask_id.as_deref(), Some(ask_id.as_str()));
    assert!(live_item.one_line_summary.starts_with("Snoozed until "));

    let (resurfaced, _) = person_calls::sweep_snoozes_at(&core, live_wake + 1);
    assert!(resurfaced);
    let awake_view = work::of_folder_at(&core, &folder, live_wake + 1);
    let awake_item = awake_view.find(&format!("task:{snoozed_card_id}")).unwrap();
    assert_eq!(awake_item.state, WorkState::NeedsYou);
    assert_eq!(awake_item.ask_id.as_deref(), Some(ask_id.as_str()));
}

#[test]
fn production_ask_work_keeps_explicit_task_title_instead_of_chat_title() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let folder = "/tmp/work-production-ask-keeps-task-title";
    let summaries_dir = data.join("goal-summaries");
    std::fs::create_dir_all(&summaries_dir).unwrap();

    // Even if a pre-fix titles.json cached the chat's title against the explicit task title,
    // Work must render the task's explicit title instead of the chat title.
    std::fs::write(
        summaries_dir.join("titles.json"),
        serde_json::to_vec(&vec![(
            (folder, 1u64),
            json!({
                "title": "Annual price",
                "sourceTitle": "Annual plan price to $96 on the live store"
            }),
        )])
        .unwrap(),
    )
    .unwrap();

    let core = Core::new(Default::default(), Some(&data)).unwrap();
    core.names().pin(HashSet::from([
        "agent-nami".to_owned(),
        "agent-prompt".to_owned(),
    ]));

    let (prod_card_id, _) = add_card(
        &core,
        folder,
        &By::Agent("agent-nami".into()),
        Adding::from_params(&json!({
            "title": "Annual plan price to $96 on the live store",
            "group": "Finance",
            "trustTier": "production",
            "claim": true
        }))
        .unwrap(),
        Some("agent-nami"),
    )
    .unwrap();
    assert_eq!(prod_card_id, 1);

    // Simulate chat title updates (e.g. Nami's chat titled "Annual price") and goal naming.
    crate::server::goal_summary::chat_titled(&core, "agent-nami", "Annual price");
    crate::server::goal_summary::name_new(&core, folder, prod_card_id, "agent-nami");

    let mut prod_call = sample_call(
        "call-prod-annual",
        "agent-nami",
        "Annual plan price to $96",
        DAY_100 - 30_000,
    );
    prod_call.project = folder.to_owned();
    prod_call.headline = "Annual plan price to $96".to_owned();
    prod_call.action = Some("Set annual plan to $96 on live store".to_owned());
    prod_call.task_id = Some(prod_card_id);

    // Contrast: a prompt-derived card whose title is a truncated snippet of details may still
    // inherit its owning chat's short title.
    let (prompt_card_id, _) = add_card(
        &core,
        folder,
        &By::Agent("agent-prompt".into()),
        Adding::from_params(&json!({
            "title": "Can you please investigate why checkout fails on Safari…",
            "details": "Can you please investigate why checkout fails on Safari with Apple Pay enabled today and fix the callback URL?",
            "claim": true
        }))
        .unwrap(),
        Some("agent-prompt"),
    )
    .unwrap();
    crate::server::goal_summary::chat_titled(&core, "agent-prompt", "Safari Apple Pay");

    let view = work_stream(
        &core,
        folder,
        WorkFoldContext {
            now_ms: DAY_100,
            calls: vec![prod_call],
            ..WorkFoldContext::default()
        },
    );

    let prod_item = view.find(&format!("task:{prod_card_id}")).unwrap();
    assert_eq!(prod_item.state, WorkState::NeedsYou);
    assert_eq!(prod_item.trust_tier, WorkTrustTier::Production);
    assert_eq!(
        prod_item.title, "Annual plan price to $96 on the live store",
        "Production ask Work row must keep its explicit task title instead of chat title"
    );

    let prompt_item = view.find(&format!("task:{prompt_card_id}")).unwrap();
    assert_eq!(prompt_item.title, "Safari Apple Pay");
}

#[tokio::test]
#[allow(clippy::indexing_slicing)]
async fn work_wait_barriers_all_of_any_of_and_quorum_settlement_across_heterogeneous_participants()
{
    use sikemux_board::server::board::barriers::{self, AddWaitBarrierInput, WaitParticipantInput};
    use sikemux_view::work::{WaitBarrierKind, WaitParticipantStatus};

    let core = Core::new(Default::default(), None).unwrap();
    let folder = PROJECT;

    let (card_id, _) = add_card(
        &core,
        folder,
        &By::Person,
        Adding {
            title: "Enterprise renewal approval".to_owned(),
            ..Adding::default()
        },
        None,
    )
    .unwrap();

    // Reject raw email addresses in participant_ref and display_label (Rule #15).
    assert!(barriers::add_wait_barrier(
        &core,
        folder,
        card_id,
        AddWaitBarrierInput {
            id: None,
            label: "Bad email ref".to_owned(),
            kind: WaitBarrierKind::AllOf,
            participants: vec![WaitParticipantInput {
                participant_ref: "ceo@acme.io".to_owned(),
                display_label: None,
                external: None,
                source_hint: None,
                remind_after_secs: None,
                max_reminders: None,
            }],
            remind_after_secs: None,
            max_reminders: None,
        },
    )
    .is_err());

    // 1. AllOf barrier with all 5 heterogeneous participant kinds.
    let all_of = barriers::add_wait_barrier(
        &core,
        folder,
        card_id,
        AddWaitBarrierInput {
            id: Some("wb-all".to_owned()),
            label: "Full contract sign-off".to_owned(),
            kind: WaitBarrierKind::AllOf,
            participants: vec![
                WaitParticipantInput {
                    participant_ref: "member:usr_cfo".to_owned(),
                    display_label: Some("CFO".to_owned()),
                    external: Some(false),
                    source_hint: None,
                    remind_after_secs: None,
                    max_reminders: None,
                },
                WaitParticipantInput {
                    participant_ref: "contact:cnt_vendor".to_owned(),
                    display_label: Some("Vendor Legal".to_owned()),
                    external: Some(true),
                    source_hint: Some("mail".to_owned()),
                    remind_after_secs: None,
                    max_reminders: None,
                },
                WaitParticipantInput {
                    participant_ref: "ask:ask_42".to_owned(),
                    display_label: Some("Discount cap check".to_owned()),
                    external: Some(false),
                    source_hint: None,
                    remind_after_secs: None,
                    max_reminders: None,
                },
                WaitParticipantInput {
                    participant_ref: "request:tok_magic_9".to_owned(),
                    display_label: Some("Vendor portal signature".to_owned()),
                    external: Some(true),
                    source_hint: Some("magic-link".to_owned()),
                    remind_after_secs: None,
                    max_reminders: None,
                },
                WaitParticipantInput {
                    participant_ref: "trigger:77".to_owned(),
                    display_label: Some("Wire confirmation email".to_owned()),
                    external: Some(true),
                    source_hint: Some("mail".to_owned()),
                    remind_after_secs: None,
                    max_reminders: None,
                },
            ],
            remind_after_secs: None,
            max_reminders: None,
        },
    )
    .unwrap();
    assert!(!all_of.is_settled());
    assert!(all_of.has_external_pending());

    // While pending with external participants, WorkState is BlockedExternal (clean label "Blocked").
    let stream_pending = work_stream(&core, folder, WorkFoldContext::default());
    let item_pending = stream_pending.find(&format!("task:{card_id}")).unwrap();
    assert_eq!(item_pending.state, WorkState::BlockedExternal);
    assert_eq!(item_pending.state.clean_label(), "Blocked");
    assert_eq!(item_pending.wait_barriers.len(), 1);

    // Answering the linked ask automatically settles `ask:ask_42`!
    assert!(sikemux_board::server::board::on_ask_answered(
        &core,
        folder,
        Some(card_id),
        "ask_42"
    ));
    // Trigger firing automatically settles `trigger:77`!
    let trig_settlements =
        barriers::settle_trigger_in_barriers(&core, folder, 77, Some("Wire received"));
    assert_eq!(trig_settlements.len(), 1);
    assert!(!trig_settlements[0].newly_settled);

    // Settle remaining 3 participants; only the 5th settles AllOf.
    let s1 = barriers::settle_wait_participant(
        &core,
        folder,
        card_id,
        "wb-all",
        "member:usr_cfo",
        WaitParticipantStatus::Settled,
        Some("Approved"),
        Some("CFO"),
    )
    .unwrap();
    assert!(!s1.newly_settled);
    let s2 = barriers::settle_wait_participant(
        &core,
        folder,
        card_id,
        "wb-all",
        "contact:cnt_vendor",
        WaitParticipantStatus::Settled,
        None,
        None,
    )
    .unwrap();
    assert!(!s2.newly_settled);
    let s3 = barriers::settle_wait_participant(
        &core,
        folder,
        card_id,
        "wb-all",
        "request:tok_magic_9",
        WaitParticipantStatus::Settled,
        Some("Signed"),
        None,
    )
    .unwrap();
    assert!(s3.newly_settled);
    assert!(s3.barrier.is_settled());
    assert_eq!(s3.barrier.settled_count(), 5);

    // 2. AnyOf settles on first participant.
    let any_of = barriers::add_wait_barrier(
        &core,
        folder,
        card_id,
        AddWaitBarrierInput {
            id: Some("wb-any".to_owned()),
            label: "Any partner sign-off".to_owned(),
            kind: WaitBarrierKind::AnyOf,
            participants: vec![
                WaitParticipantInput {
                    participant_ref: "member:p1".to_owned(),
                    display_label: Some("Partner A".to_owned()),
                    external: Some(false),
                    source_hint: None,
                    remind_after_secs: None,
                    max_reminders: None,
                },
                WaitParticipantInput {
                    participant_ref: "member:p2".to_owned(),
                    display_label: Some("Partner B".to_owned()),
                    external: Some(false),
                    source_hint: None,
                    remind_after_secs: None,
                    max_reminders: None,
                },
            ],
            remind_after_secs: None,
            max_reminders: None,
        },
    )
    .unwrap();
    assert!(!any_of.is_settled());
    // Internal-only barrier puts card in WithOthers ("Waiting").
    let stream_internal = work_stream(&core, folder, WorkFoldContext::default());
    let item_internal = stream_internal.find(&format!("task:{card_id}")).unwrap();
    assert_eq!(item_internal.state, WorkState::WithOthers);
    assert_eq!(item_internal.state.clean_label(), "Waiting");

    let settled_any = barriers::settle_wait_participant(
        &core,
        folder,
        card_id,
        "wb-any",
        "member:p2",
        WaitParticipantStatus::Settled,
        None,
        None,
    )
    .unwrap();
    assert!(settled_any.newly_settled);
    assert!(settled_any.barrier.is_settled());

    // 3. Quorum(2) of 3: settles on 2nd approval even if 1 declined; another Quorum(2) turns impossible on 2 declines.
    barriers::add_wait_barrier(
        &core,
        folder,
        card_id,
        AddWaitBarrierInput {
            id: Some("wb-quorum-ok".to_owned()),
            label: "2 of 3 board sign-offs".to_owned(),
            kind: WaitBarrierKind::Quorum { required: 2 },
            participants: vec![
                WaitParticipantInput {
                    participant_ref: "member:b1".to_owned(),
                    display_label: Some("Board 1".to_owned()),
                    external: Some(false),
                    source_hint: None,
                    remind_after_secs: None,
                    max_reminders: None,
                },
                WaitParticipantInput {
                    participant_ref: "member:b2".to_owned(),
                    display_label: Some("Board 2".to_owned()),
                    external: Some(false),
                    source_hint: None,
                    remind_after_secs: None,
                    max_reminders: None,
                },
                WaitParticipantInput {
                    participant_ref: "member:b3".to_owned(),
                    display_label: Some("Board 3".to_owned()),
                    external: Some(false),
                    source_hint: None,
                    remind_after_secs: None,
                    max_reminders: None,
                },
            ],
            remind_after_secs: None,
            max_reminders: None,
        },
    )
    .unwrap();
    let d1 = barriers::settle_wait_participant(
        &core,
        folder,
        card_id,
        "wb-quorum-ok",
        "member:b1",
        WaitParticipantStatus::Declined,
        Some("Abstained"),
        None,
    )
    .unwrap();
    assert!(!d1.impossible);
    assert!(!d1.newly_settled);
    let q1 = barriers::settle_wait_participant(
        &core,
        folder,
        card_id,
        "wb-quorum-ok",
        "member:b2",
        WaitParticipantStatus::Settled,
        None,
        None,
    )
    .unwrap();
    assert!(!q1.newly_settled);
    let q2 = barriers::settle_wait_participant(
        &core,
        folder,
        card_id,
        "wb-quorum-ok",
        "member:b3",
        WaitParticipantStatus::Settled,
        None,
        None,
    )
    .unwrap();
    assert!(q2.newly_settled);
    assert!(q2.barrier.is_settled());

    // Impossible Quorum(2) when 2 of 3 decline.
    barriers::add_wait_barrier(
        &core,
        folder,
        card_id,
        AddWaitBarrierInput {
            id: Some("wb-quorum-blocked".to_owned()),
            label: "Blocked quorum".to_owned(),
            kind: WaitBarrierKind::Quorum { required: 2 },
            participants: vec![
                WaitParticipantInput {
                    participant_ref: "member:x1".to_owned(),
                    display_label: Some("X1".to_owned()),
                    external: Some(false),
                    source_hint: None,
                    remind_after_secs: None,
                    max_reminders: None,
                },
                WaitParticipantInput {
                    participant_ref: "member:x2".to_owned(),
                    display_label: Some("X2".to_owned()),
                    external: Some(false),
                    source_hint: None,
                    remind_after_secs: None,
                    max_reminders: None,
                },
                WaitParticipantInput {
                    participant_ref: "member:x3".to_owned(),
                    display_label: Some("X3".to_owned()),
                    external: Some(false),
                    source_hint: None,
                    remind_after_secs: None,
                    max_reminders: None,
                },
            ],
            remind_after_secs: None,
            max_reminders: None,
        },
    )
    .unwrap();
    let _ = barriers::settle_wait_participant(
        &core,
        folder,
        card_id,
        "wb-quorum-blocked",
        "member:x1",
        WaitParticipantStatus::Declined,
        None,
        None,
    )
    .unwrap();
    let imp = barriers::settle_wait_participant(
        &core,
        folder,
        card_id,
        "wb-quorum-blocked",
        "member:x2",
        WaitParticipantStatus::Declined,
        None,
        None,
    )
    .unwrap();
    assert!(imp.impossible);
    assert!(!imp.newly_settled);
    let stream_imp = work_stream(&core, folder, WorkFoldContext::default());
    let item_imp = stream_imp.find(&format!("task:{card_id}")).unwrap();
    assert_eq!(item_imp.state, WorkState::BlockedExternal);
    assert_eq!(item_imp.state.clean_label(), "Blocked");
}

#[tokio::test]
async fn work_stream_lifts_one_call_and_one_blocker_cap() {
    use sikemux_board::server::board::barriers::{self, AddWaitBarrierInput, WaitParticipantInput};
    use sikemux_board::server::board::work::WorkExternalTrigger;
    use sikemux_view::work::{ExternalBlocker, WaitBarrierKind};

    let core = Core::new(Default::default(), None).unwrap();
    let folder = PROJECT;

    let (card_id, _) = add_card(
        &core,
        folder,
        &By::Person,
        Adding {
            title: "Launch partner integration".to_owned(),
            external_blocker: Some(ExternalBlocker {
                label: "Waiting on vendor sandbox keys".to_owned(),
                since: DAY_100 - 50_000,
                can_check_now: false,
                next_check_at: None,
                last_checked_at: None,
                trigger_id: None,
                source_hint: Some("vendor".to_owned()),
                external_party: None,
                domain: None,
                icon_key: None,
            }),
            ..Adding::default()
        },
        None,
    )
    .unwrap();

    // Add barrier referencing two external triggers (mail + webhook).
    barriers::add_wait_barrier(
        &core,
        folder,
        card_id,
        AddWaitBarrierInput {
            id: Some("wb-ext".to_owned()),
            label: "Partner checks".to_owned(),
            kind: WaitBarrierKind::AllOf,
            participants: vec![
                WaitParticipantInput {
                    participant_ref: "trigger:501".to_owned(),
                    display_label: Some("Security questionnaire reply".to_owned()),
                    external: Some(true),
                    source_hint: Some("mail".to_owned()),
                    remind_after_secs: None,
                    max_reminders: None,
                },
                WaitParticipantInput {
                    participant_ref: "trigger:502".to_owned(),
                    display_label: Some("Billing webhook".to_owned()),
                    external: Some(true),
                    source_hint: Some("webhook".to_owned()),
                    remind_after_secs: None,
                    max_reminders: None,
                },
            ],
            remind_after_secs: None,
            max_reminders: None,
        },
    )
    .unwrap();

    // Two open calls linked to the same card: forwarded + actionable.
    let mut forwarded_call = sample_call("call-fwd", "agent-a", "Legal review", DAY_100 - 20_000);
    forwarded_call.project = folder.to_owned();
    forwarded_call.task_id = Some(card_id);
    forwarded_call.forwarded = Some(CallForwarded {
        to: Teammate {
            member: "usr_legal".to_owned(),
            name: "Maya".to_owned(),
            picture: None,
            you: false,
        },
        org: "org-1".to_owned(),
        at: DAY_100 - 10_000,
        note: None,
        queued: false,
    });

    let mut actionable_call = sample_call("call-you", "agent-a", "Approve scope", DAY_100 - 5_000);
    actionable_call.project = folder.to_owned();
    actionable_call.task_id = Some(card_id);

    let view_with_calls = work_stream(
        &core,
        folder,
        WorkFoldContext {
            now_ms: DAY_100,
            calls: vec![forwarded_call, actionable_call],
            ..WorkFoldContext::default()
        },
    );
    // Both calls are folded into the card (zero duplicate standalone call rows!).
    assert_eq!(view_with_calls.items.len(), 1);
    let item = view_with_calls.find(&format!("task:{card_id}")).unwrap();
    assert_eq!(item.state, WorkState::NeedsYou);
    assert_eq!(item.ask_id.as_deref(), Some("call-you"));
    assert_eq!(item.linked_ask_ids, vec!["call-you", "call-fwd"]);

    // Without calls, multiple external blockers (explicit + both triggers) surface together!
    let view_blockers = work_stream(
        &core,
        folder,
        WorkFoldContext {
            now_ms: DAY_100,
            external_triggers: vec![
                WorkExternalTrigger {
                    id: 501,
                    title: "Mail wait".to_owned(),
                    label: "Waiting on email: Security questionnaire".to_owned(),
                    since: DAY_100 - 40_000,
                    next_check_at: None,
                    can_check_now: false,
                    source_hint: Some("mail".to_owned()),
                    external_party: None,
                    domain: None,
                    icon_key: None,
                    agent_id: None,
                    card_id: Some(card_id),
                },
                WorkExternalTrigger {
                    id: 502,
                    title: "Webhook wait".to_owned(),
                    label: "Waiting on webhook: Billing".to_owned(),
                    since: DAY_100 - 30_000,
                    next_check_at: None,
                    can_check_now: false,
                    source_hint: Some("webhook".to_owned()),
                    external_party: None,
                    domain: None,
                    icon_key: None,
                    agent_id: None,
                    card_id: Some(card_id),
                },
            ],
            ..WorkFoldContext::default()
        },
    );
    let blocked_item = view_blockers.find(&format!("task:{card_id}")).unwrap();
    assert_eq!(blocked_item.state, WorkState::BlockedExternal);
    assert_eq!(blocked_item.external_blockers.len(), 3);
    assert!(blocked_item.external_blocker.is_some());
}

#[tokio::test]
#[allow(clippy::indexing_slicing)]
async fn work_wait_atomic_delegation_preserves_progress_audit_and_chaser_anti_spam() {
    use crate::server::work::{
        WorkWaitAddParams, WorkWaitDelegateParams, WorkWaitParticipantParam, WorkWaitSettleParams,
    };
    use crate::server::workspace::{add_project, new_agent, AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use sikemux_view::work::{WaitBarrierKind, WaitParticipantStatus};
    use sikemux_wire::protocol::PermissionMode;

    let dir = tempfile::tempdir().unwrap();
    let proj_dir = dir.path().join("proj-wait");
    std::fs::create_dir_all(&proj_dir).unwrap();

    let core = Core::new(Default::default(), None).unwrap();
    let project = add_project(&core, AddProjectParams::at(proj_dir))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();
    core.workspaces()
        .put_agent(new_agent(
            "chief-wait".into(),
            "claude".into(),
            project.id.clone(),
            project.path.clone(),
            PermissionMode::default(),
        ))
        .unwrap();
    core.workspaces()
        .set_chief(&project.id, "chief-wait", 1)
        .unwrap();

    let (card_id, _) = add_card(
        &core,
        &folder,
        &By::Person,
        Adding {
            title: "SOC 2 vendor sign-off".to_owned(),
            ..Adding::default()
        },
        None,
    )
    .unwrap();

    // Add AllOf barrier with 2 participants and a bounded auto-chaser (remind every 300s, max 2).
    let added = work::wait_add(
        &core,
        WorkWaitAddParams {
            folder: folder.clone(),
            work_id: card_id,
            id: Some("wb-soc2".to_owned()),
            label: "Security & Legal sign-off".to_owned(),
            kind: WaitBarrierKind::AllOf,
            participants: vec![
                WorkWaitParticipantParam {
                    participant_ref: "member:usr_sec".to_owned(),
                    display_label: Some("Security Lead".to_owned()),
                    external: Some(false),
                    source_hint: None,
                    remind_after_secs: None,
                    max_reminders: None,
                },
                WorkWaitParticipantParam {
                    participant_ref: "member:usr_legal".to_owned(),
                    display_label: Some("General Counsel".to_owned()),
                    external: Some(false),
                    source_hint: None,
                    remind_after_secs: Some(300),
                    max_reminders: Some(2),
                },
            ],
            remind_after_secs: Some(600),
            max_reminders: Some(2),
            chaser_agent_id: None,
        },
    )
    .await
    .unwrap();
    let barrier_chaser_tid = added
        .barrier
        .chaser
        .as_ref()
        .and_then(|c| c.trigger_id)
        .expect("barrier chaser trigger must be armed");
    let part_chaser_tid = added.barrier.participants[1]
        .chaser
        .as_ref()
        .and_then(|c| c.trigger_id)
        .expect("participant chaser trigger must be armed");

    // Settle participant #1 (`member:usr_sec`).
    let settled_one = work::wait_settle(
        &core,
        WorkWaitSettleParams {
            folder: folder.clone(),
            work_id: card_id,
            barrier_id: "wb-soc2".to_owned(),
            participant_ref: "member:usr_sec".to_owned(),
            status: WaitParticipantStatus::Settled,
            note: Some("Passed review".to_owned()),
            actor: Some("Security Lead".to_owned()),
        },
    )
    .await
    .unwrap();
    assert!(!settled_one.newly_settled);
    assert_eq!(settled_one.barrier.settled_count(), 1);

    // Reject delegating to a raw email address or delegating already-settled participant.
    assert!(work::wait_delegate(
        &core,
        WorkWaitDelegateParams {
            folder: folder.clone(),
            work_id: card_id,
            barrier_id: "wb-soc2".to_owned(),
            from_ref: "member:usr_legal".to_owned(),
            to_ref: "outside@lawfirm.com".to_owned(),
            to_label: None,
            to_external: None,
            delegated_by: Some("General Counsel".to_owned()),
            reason: None,
            chaser_agent_id: None,
        },
    )
    .await
    .is_err());
    assert!(work::wait_delegate(
        &core,
        WorkWaitDelegateParams {
            folder: folder.clone(),
            work_id: card_id,
            barrier_id: "wb-soc2".to_owned(),
            from_ref: "member:usr_sec".to_owned(),
            to_ref: "contact:cnt_ext".to_owned(),
            to_label: Some("Outside Counsel".to_owned()),
            to_external: Some(true),
            delegated_by: Some("You".to_owned()),
            reason: None,
            chaser_agent_id: None,
        },
    )
    .await
    .is_err());

    // Atomic delegation of pending slot #2 (`member:usr_legal` -> `contact:cnt_counsel`).
    let delegated = work::wait_delegate(
        &core,
        WorkWaitDelegateParams {
            folder: folder.clone(),
            work_id: card_id,
            barrier_id: "wb-soc2".to_owned(),
            from_ref: "member:usr_legal".to_owned(),
            to_ref: "contact:cnt_counsel".to_owned(),
            to_label: Some("Outside Privacy Counsel".to_owned()),
            to_external: Some(true),
            delegated_by: Some("General Counsel".to_owned()),
            reason: Some("OOO this week".to_owned()),
            chaser_agent_id: None,
        },
    )
    .await
    .unwrap();

    // Progress on participant #1 is preserved; slot #2 swapped in place with full audit trail.
    assert_eq!(delegated.barrier.settled_count(), 1);
    assert_eq!(delegated.barrier.total_count(), 2);
    let slot2 = &delegated.barrier.participants[1];
    assert_eq!(slot2.participant_ref, "contact:cnt_counsel");
    assert_eq!(slot2.display_label, "Outside Privacy Counsel");
    assert!(slot2.external);
    assert_eq!(slot2.delegation_history.len(), 1);
    assert_eq!(slot2.delegation_history[0].from_ref, "member:usr_legal");
    assert_eq!(slot2.delegation_history[0].to_ref, "contact:cnt_counsel");
    assert_eq!(
        slot2.delegation_history[0].reason.as_deref(),
        Some("OOO this week")
    );
    // Old participant chaser trigger was replaced cleanly.
    let new_part_tid = slot2
        .chaser
        .as_ref()
        .and_then(|c| c.trigger_id)
        .expect("re-armed chaser trigger");
    assert_ne!(new_part_tid, part_chaser_tid);

    // Chaser anti-spam: fires up to max_reminders (2), then refuses to spam further and cancels trigger.
    let tick1 = sikemux_board::server::board::barriers::record_chaser_fired(
        &core,
        &folder,
        card_id,
        "wb-soc2",
        Some("contact:cnt_counsel"),
        DAY_100,
    )
    .unwrap();
    assert!(tick1.fired);
    assert!(!tick1.exhausted);
    assert_eq!(tick1.reminders_sent, 1);

    let tick2 = sikemux_board::server::board::barriers::record_chaser_fired(
        &core,
        &folder,
        card_id,
        "wb-soc2",
        Some("contact:cnt_counsel"),
        DAY_100 + 300_000,
    )
    .unwrap();
    assert!(tick2.fired);
    assert!(tick2.exhausted);
    assert_eq!(tick2.reminders_sent, 2);
    assert_eq!(tick2.cancelled_trigger_ids, vec![new_part_tid]);
    crate::server::triggers::cancel_ids(&core, &tick2.cancelled_trigger_ids);

    // Third tick MUST NOT fire (anti-spam ceiling enforced).
    let tick3 = sikemux_board::server::board::barriers::record_chaser_fired(
        &core,
        &folder,
        card_id,
        "wb-soc2",
        Some("contact:cnt_counsel"),
        DAY_100 + 600_000,
    )
    .unwrap();
    assert!(!tick3.fired);
    assert!(tick3.exhausted);
    assert_eq!(tick3.reminders_sent, 2);

    // Settling the delegated participant settles the entire barrier and cancels the barrier chaser trigger!
    let final_settle = work::wait_settle(
        &core,
        WorkWaitSettleParams {
            folder: folder.clone(),
            work_id: card_id,
            barrier_id: "wb-soc2".to_owned(),
            participant_ref: "contact:cnt_counsel".to_owned(),
            status: WaitParticipantStatus::Settled,
            note: Some("Signed off".to_owned()),
            actor: Some("Outside Privacy Counsel".to_owned()),
        },
    )
    .await
    .unwrap();
    assert!(final_settle.newly_settled);
    assert!(final_settle.barrier.is_settled());
    // Barrier chaser trigger is no longer present in active triggers.
    use crate::server::parts::Parts;
    let active_tids: Vec<u64> = core
        .triggers()
        .shown("chief-wait")
        .into_iter()
        .map(|t| t.id)
        .collect();
    assert!(!active_tids.contains(&barrier_chaser_tid));
    assert!(!active_tids.contains(&new_part_tid));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn audit_work_wait_barriers_deadlock_free_integrity_pii_and_chaser_cleanup() {
    use crate::server::parts::Parts;
    use crate::server::work::{
        self, WorkWaitAddParams, WorkWaitDelegateParams, WorkWaitParticipantParam,
        WorkWaitSettleParams,
    };
    use crate::server::workspace::{add_project, new_agent, AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::ServerCore;
    use sikemux_board::server::board::{change_card, Changes, Dropping};
    use sikemux_view::work::{WaitBarrierKind, WaitParticipantStatus};
    use sikemux_wire::protocol::PermissionMode;

    let dir = tempfile::tempdir().unwrap();
    let proj_dir = dir.path().join("proj-audit");
    std::fs::create_dir_all(&proj_dir).unwrap();

    let core = Core::new(Default::default(), None).unwrap();
    let project = add_project(&core, AddProjectParams::at(proj_dir))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();
    core.workspaces()
        .put_agent(new_agent(
            "chief-audit".into(),
            "claude".into(),
            project.id.clone(),
            project.path.clone(),
            PermissionMode::default(),
        ))
        .unwrap();
    core.workspaces()
        .set_chief(&project.id, "chief-audit", 1)
        .unwrap();

    let (card_id, _) = add_card(
        &core,
        &folder,
        &By::Person,
        Adding {
            title: "Audit regression work".to_owned(),
            ..Adding::default()
        },
        None,
    )
    .unwrap();

    // 1. Token-level email PII validation (Findings 3 & 8):
    //    - Raw emails in barrier label or display label are rejected.
    //    - Non-email text with `@` and `.` (e.g. "Review @alice's PR.") is ALLOWED.
    assert!(work::wait_add(
        &core,
        WorkWaitAddParams {
            folder: folder.clone(),
            work_id: card_id,
            id: Some("wb-pii-label".to_owned()),
            label: "Waiting on ceo@acme.com".to_owned(),
            kind: WaitBarrierKind::AllOf,
            participants: vec![WorkWaitParticipantParam {
                participant_ref: "member:usr_1".to_owned(),
                display_label: Some("CEO".to_owned()),
                external: Some(false),
                source_hint: None,
                remind_after_secs: None,
                max_reminders: None,
            }],
            remind_after_secs: None,
            max_reminders: None,
            chaser_agent_id: None,
        },
    )
    .await
    .is_err());

    // Duplicate participant via whitespace around prefix (`member: usr_1` vs `member:usr_1`) MUST fail (Finding 5).
    assert!(work::wait_add(
        &core,
        WorkWaitAddParams {
            folder: folder.clone(),
            work_id: card_id,
            id: Some("wb-dup".to_owned()),
            label: "Duplicate check".to_owned(),
            kind: WaitBarrierKind::AllOf,
            participants: vec![
                WorkWaitParticipantParam {
                    participant_ref: "member: usr_1".to_owned(),
                    display_label: Some("Alice".to_owned()),
                    external: Some(false),
                    source_hint: None,
                    remind_after_secs: None,
                    max_reminders: None,
                },
                WorkWaitParticipantParam {
                    participant_ref: "member:usr_1".to_owned(),
                    display_label: Some("Alice Dup".to_owned()),
                    external: Some(false),
                    source_hint: None,
                    remind_after_secs: None,
                    max_reminders: None,
                },
            ],
            remind_after_secs: None,
            max_reminders: None,
            chaser_agent_id: None,
        },
    )
    .await
    .is_err());

    // Non-email `@` + `.` label succeeds AND canonicalizes `ask: 42` -> `ask:42` and `member: usr_a` -> `member:usr_a`.
    let added = work::wait_add(
        &core,
        WorkWaitAddParams {
            folder: folder.clone(),
            work_id: card_id,
            id: Some("wb-canon".to_owned()),
            label: "Review @alice's PR.".to_owned(),
            kind: WaitBarrierKind::AllOf,
            participants: vec![
                WorkWaitParticipantParam {
                    participant_ref: "ask: 42".to_owned(),
                    display_label: Some("Confirm @alice's checklist.".to_owned()),
                    external: Some(false),
                    source_hint: None,
                    remind_after_secs: Some(300),
                    max_reminders: Some(2),
                },
                WorkWaitParticipantParam {
                    participant_ref: "member: usr_a".to_owned(),
                    display_label: Some("Reviewer A".to_owned()),
                    external: Some(false),
                    source_hint: None,
                    remind_after_secs: None,
                    max_reminders: None,
                },
            ],
            remind_after_secs: Some(600),
            max_reminders: Some(2),
            chaser_agent_id: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(added.barrier.participants[0].participant_ref, "ask:42");
    assert_eq!(
        added.barrier.participants[1].participant_ref,
        "member:usr_a"
    );
    let ask_chaser_tid = added.barrier.participants[0]
        .chaser
        .as_ref()
        .and_then(|c| c.trigger_id)
        .expect("ask participant chaser armed");
    let barrier_chaser_tid = added
        .barrier
        .chaser
        .as_ref()
        .and_then(|c| c.trigger_id)
        .expect("barrier chaser armed");

    // 2. Chaser prompt must reference `work_wait` (NOT `task_wait`) (Finding 4).
    let shown = core.triggers().shown("chief-audit");
    assert!(shown.iter().any(|t| t.id == ask_chaser_tid));
    assert!(shown.iter().any(|t| t.id == barrier_chaser_tid));

    // Self-delegation with differing whitespace (`member: usr_a` -> `member:usr_a`) must be rejected.
    assert!(work::wait_delegate(
        &core,
        WorkWaitDelegateParams {
            folder: folder.clone(),
            work_id: card_id,
            barrier_id: "wb-canon".to_owned(),
            from_ref: "member: usr_a".to_owned(),
            to_ref: "member:usr_a".to_owned(),
            to_label: None,
            to_external: None,
            delegated_by: Some("You".to_owned()),
            reason: None,
            chaser_agent_id: None,
        },
    )
    .await
    .is_err());

    // 3. Raw email in `actor` during settlement is rejected (Finding 3).
    assert!(work::wait_settle(
        &core,
        WorkWaitSettleParams {
            folder: folder.clone(),
            work_id: card_id,
            barrier_id: "wb-canon".to_owned(),
            participant_ref: "member:usr_a".to_owned(),
            status: WaitParticipantStatus::Settled,
            note: None,
            actor: Some("reviewer@acme.com".to_owned()),
        },
    )
    .await
    .is_err());

    // 4. Ask settlement via `on_ask_answered` matches canonical `ask:42` AND cancels its chaser trigger (Findings 4 & 5).
    assert!(sikemux_board::server::board::on_ask_answered(
        &core,
        &folder,
        Some(card_id),
        "42"
    ));
    let after_ask: Vec<u64> = core
        .triggers()
        .shown("chief-audit")
        .into_iter()
        .map(|t| t.id)
        .collect();
    assert!(
        !after_ask.contains(&ask_chaser_tid),
        "on_ask_answered must cancel the ask participant's chaser trigger"
    );
    assert!(after_ask.contains(&barrier_chaser_tid));

    // Re-settling already-settled `ask:42` MUST fail (Finding 5).
    assert!(work::wait_settle(
        &core,
        WorkWaitSettleParams {
            folder: folder.clone(),
            work_id: card_id,
            barrier_id: "wb-canon".to_owned(),
            participant_ref: "ask:42".to_owned(),
            status: WaitParticipantStatus::Declined,
            note: None,
            actor: Some("Reviewer".to_owned()),
        },
    )
    .await
    .is_err());

    // Settle remaining participant -> settles barrier & cancels barrier chaser trigger.
    let done_settle = work::wait_settle(
        &core,
        WorkWaitSettleParams {
            folder: folder.clone(),
            work_id: card_id,
            barrier_id: "wb-canon".to_owned(),
            participant_ref: "member: usr_a".to_owned(),
            status: WaitParticipantStatus::Settled,
            note: Some("LGTM".to_owned()),
            actor: Some("Reviewer A".to_owned()),
        },
    )
    .await
    .unwrap();
    assert!(done_settle.newly_settled);
    // Settling again on an already-settled barrier MUST fail (Finding 5).
    assert!(work::wait_settle(
        &core,
        WorkWaitSettleParams {
            folder: folder.clone(),
            work_id: card_id,
            barrier_id: "wb-canon".to_owned(),
            participant_ref: "member:usr_a".to_owned(),
            status: WaitParticipantStatus::Declined,
            note: None,
            actor: Some("Reviewer A".to_owned()),
        },
    )
    .await
    .is_err());

    // 5. Card completion & drop cancel ALL barrier chaser triggers (Finding 4).
    let (card_done_id, _) = add_card(
        &core,
        &folder,
        &By::Person,
        Adding {
            title: "Card closed with active barrier".to_owned(),
            ..Adding::default()
        },
        None,
    )
    .unwrap();
    let b_done = work::wait_add(
        &core,
        WorkWaitAddParams {
            folder: folder.clone(),
            work_id: card_done_id,
            id: Some("wb-done".to_owned()),
            label: "Vendor sign-off".to_owned(),
            kind: WaitBarrierKind::AllOf,
            participants: vec![WorkWaitParticipantParam {
                participant_ref: "contact:c_v1".to_owned(),
                display_label: Some("Vendor 1".to_owned()),
                external: Some(true),
                source_hint: None,
                remind_after_secs: Some(300),
                max_reminders: Some(2),
            }],
            remind_after_secs: Some(600),
            max_reminders: Some(2),
            chaser_agent_id: None,
        },
    )
    .await
    .unwrap();
    let done_tid1 = b_done.barrier.chaser.as_ref().unwrap().trigger_id.unwrap();
    let done_tid2 = b_done.barrier.participants[0]
        .chaser
        .as_ref()
        .unwrap()
        .trigger_id
        .unwrap();
    change_card(
        &core,
        &folder,
        &By::Person,
        card_done_id,
        Changes {
            status: Some(CardStatus::Done),
            ..Changes::default()
        },
    )
    .unwrap();
    let active_after_done: Vec<u64> = core
        .triggers()
        .shown("chief-audit")
        .into_iter()
        .map(|t| t.id)
        .collect();
    assert!(!active_after_done.contains(&done_tid1));
    assert!(!active_after_done.contains(&done_tid2));

    // Same for dropping a card.
    let (card_drop_id, _) = add_card(
        &core,
        &folder,
        &By::Person,
        Adding {
            title: "Card dropped with active barrier".to_owned(),
            ..Adding::default()
        },
        None,
    )
    .unwrap();
    let b_drop = work::wait_add(
        &core,
        WorkWaitAddParams {
            folder: folder.clone(),
            work_id: card_drop_id,
            id: Some("wb-drop".to_owned()),
            label: "Advisor input".to_owned(),
            kind: WaitBarrierKind::AllOf,
            participants: vec![WorkWaitParticipantParam {
                participant_ref: "ask:99".to_owned(),
                display_label: Some("Advisor Ask".to_owned()),
                external: Some(false),
                source_hint: None,
                remind_after_secs: Some(300),
                max_reminders: Some(2),
            }],
            remind_after_secs: None,
            max_reminders: None,
            chaser_agent_id: None,
        },
    )
    .await
    .unwrap();
    let drop_tid = b_drop.barrier.participants[0]
        .chaser
        .as_ref()
        .unwrap()
        .trigger_id
        .unwrap();
    change_card(
        &core,
        &folder,
        &By::Person,
        card_drop_id,
        Changes {
            drop: Some(Dropping::Drop {
                why: "No longer needed".to_owned(),
                instead: None,
            }),
            ..Changes::default()
        },
    )
    .unwrap();
    let active_after_drop: Vec<u64> = core
        .triggers()
        .shown("chief-audit")
        .into_iter()
        .map(|t| t.id)
        .collect();
    assert!(!active_after_drop.contains(&drop_tid));

    // 6. Ask withdrawal also cancels barrier chaser triggers (Finding 4).
    let (card_withdraw_id, _) = add_card(
        &core,
        &folder,
        &By::Person,
        Adding {
            title: "Card with withdrawn ask".to_owned(),
            ..Adding::default()
        },
        None,
    )
    .unwrap();
    let b_wd = work::wait_add(
        &core,
        WorkWaitAddParams {
            folder: folder.clone(),
            work_id: card_withdraw_id,
            id: Some("wb-wd".to_owned()),
            label: "Withdraw test".to_owned(),
            kind: WaitBarrierKind::AllOf,
            participants: vec![WorkWaitParticipantParam {
                participant_ref: "ask:108".to_owned(),
                display_label: Some("Withdrawn Ask".to_owned()),
                external: Some(false),
                source_hint: None,
                remind_after_secs: Some(300),
                max_reminders: Some(2),
            }],
            remind_after_secs: None,
            max_reminders: None,
            chaser_agent_id: None,
        },
    )
    .await
    .unwrap();
    let wd_tid = b_wd.barrier.participants[0]
        .chaser
        .as_ref()
        .unwrap()
        .trigger_id
        .unwrap();
    assert!(sikemux_board::server::board::on_ask_withdrawn(
        &core,
        &folder,
        Some(card_withdraw_id),
        "108"
    ));
    let active_after_wd: Vec<u64> = core
        .triggers()
        .shown("chief-audit")
        .into_iter()
        .map(|t| t.id)
        .collect();
    assert!(!active_after_wd.contains(&wd_tid));

    // 7. Concurrent stress test for Finding 1 (zero AB-BA deadlock between `boards().state` & `triggers().state`).
    let mut handles = Vec::new();
    for _ in 0..4 {
        let c = core.clone();
        let f = folder.clone();
        handles.push(sikemux_base::runtime::spawn_blocking(move || {
            for _ in 0..50 {
                let _ = work::of_folder(&c, &f);
                let _ = crate::server::triggers::external_waits(&c, &f);
            }
        }));
    }
    for h in handles {
        h.await.unwrap();
    }

    // 8. `schedule_wait_chaser` enforces `MAX_PER_AGENT` (20) (Finding 4).
    let mut created_ids = Vec::new();
    for i in 0..20 {
        let tid = crate::server::triggers::schedule_wait_chaser(
            &core,
            "chief-audit",
            &folder,
            card_id,
            format!("Chase {i}"),
            "Call `work_wait` with op `chase`".to_owned(),
            300,
            2,
        )
        .unwrap();
        created_ids.push(tid);
    }
    assert!(
        crate::server::triggers::schedule_wait_chaser(
            &core,
            "chief-audit",
            &folder,
            card_id,
            "Overflow".to_owned(),
            "Call `work_wait` with op `chase`".to_owned(),
            300,
            2,
        )
        .is_err(),
        "21st wait chaser must be rejected by MAX_PER_AGENT"
    );
    crate::server::triggers::cancel_ids(&core, &created_ids);
}

#[tokio::test]
async fn audit_delta_trigger_isolation_and_tidy_drop_untouched_chaser_cleanup() {
    use crate::server::parts::Parts;
    use crate::server::work::{
        self, WorkWaitAddParams, WorkWaitDelegateParams, WorkWaitParticipantParam,
    };
    use crate::server::workspace::{add_project, new_agent, AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use crate::server::ServerCore;
    use sikemux_board::server::board::barriers::{self, AddWaitBarrierInput, WaitParticipantInput};
    use sikemux_board::server::board_state::BoardParts;
    use sikemux_view::work::WaitBarrierKind;
    use sikemux_wire::protocol::PermissionMode;

    let tmp = tempfile::tempdir().unwrap();
    let dir_a = tmp.path().join("proj-a");
    let dir_b = tmp.path().join("proj-b");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();

    let core = Core::new(Default::default(), None).unwrap();
    let proj_a = add_project(&core, AddProjectParams::at(dir_a))
        .await
        .unwrap();
    let proj_b = add_project(&core, AddProjectParams::at(dir_b))
        .await
        .unwrap();
    let folder_a = proj_a.path.to_string_lossy().into_owned();

    core.workspaces()
        .put_agent(new_agent(
            "chief-a".into(),
            "claude".into(),
            proj_a.id.clone(),
            proj_a.path.clone(),
            PermissionMode::default(),
        ))
        .unwrap();
    core.workspaces()
        .set_chief(&proj_a.id, "chief-a", 1)
        .unwrap();
    core.workspaces()
        .put_agent(new_agent(
            "chief-b".into(),
            "claude".into(),
            proj_b.id.clone(),
            proj_b.path.clone(),
            PermissionMode::default(),
        ))
        .unwrap();
    core.workspaces()
        .set_chief(&proj_b.id, "chief-b", 1)
        .unwrap();

    // Seed a foreign trigger in Project B and an owned trigger in Project A.
    crate::server::triggers::push_for_test(
        &core,
        serde_json::json!({
            "id": 901,
            "agentId": "chief-b",
            "title": "Secret Org B compliance approval",
            "prompt": "Secret B prompt",
            "when": { "kind": "webhook", "url": "https://example.test/b" },
            "nextAt": null
        }),
    );
    crate::server::triggers::push_for_test(
        &core,
        serde_json::json!({
            "id": 902,
            "agentId": "chief-a",
            "title": "Project A vendor webhook",
            "prompt": "Webhook A",
            "when": { "kind": "webhook", "url": "https://example.test/a" },
            "nextAt": null
        }),
    );

    let (card_a_id, _) = add_card(
        &core,
        &folder_a,
        &By::Person,
        Adding {
            title: "Project A work".to_owned(),
            ..Adding::default()
        },
        None,
    )
    .unwrap();

    // Schedule an internal wait chaser in Project A to ensure it also cannot be attached.
    let chaser_a_tid = crate::server::triggers::schedule_wait_chaser(
        &core,
        "chief-a",
        &folder_a,
        card_a_id,
        "Internal chaser".to_owned(),
        "Call `work_wait` with op `chase`".to_owned(),
        300,
        2,
    )
    .unwrap();

    // 1. P1-2: `work::wait_add` rejects foreign project's trigger, internal wait_chaser, and unknown ID.
    for bad_ref in [
        "trigger:901".to_owned(),
        format!("trigger:{chaser_a_tid}"),
        "trigger:99999".to_owned(),
    ] {
        assert!(
            work::wait_add(
                &core,
                WorkWaitAddParams {
                    folder: folder_a.clone(),
                    work_id: card_a_id,
                    id: None,
                    label: "Invalid trigger wait".to_owned(),
                    kind: WaitBarrierKind::AllOf,
                    participants: vec![WorkWaitParticipantParam {
                        participant_ref: bad_ref.clone(),
                        display_label: Some("Wait".to_owned()),
                        external: Some(true),
                        source_hint: None,
                        remind_after_secs: None,
                        max_reminders: None,
                    }],
                    remind_after_secs: None,
                    max_reminders: None,
                    chaser_agent_id: None,
                },
            )
            .await
            .is_err(),
            "wait_add must reject `{bad_ref}`"
        );
    }

    // Owned trigger in Project A is accepted.
    work::wait_add(
        &core,
        WorkWaitAddParams {
            folder: folder_a.clone(),
            work_id: card_a_id,
            id: Some("wb-owned".to_owned()),
            label: "Owned webhook wait".to_owned(),
            kind: WaitBarrierKind::AllOf,
            participants: vec![
                WorkWaitParticipantParam {
                    participant_ref: "trigger:902".to_owned(),
                    display_label: Some("Vendor webhook".to_owned()),
                    external: Some(true),
                    source_hint: Some("webhook".to_owned()),
                    remind_after_secs: None,
                    max_reminders: None,
                },
                WorkWaitParticipantParam {
                    participant_ref: "member:usr_a".to_owned(),
                    display_label: Some("Alice".to_owned()),
                    external: Some(false),
                    source_hint: None,
                    remind_after_secs: None,
                    max_reminders: None,
                },
            ],
            remind_after_secs: None,
            max_reminders: None,
            chaser_agent_id: None,
        },
    )
    .await
    .unwrap();

    // `work::wait_delegate` also rejects delegating onto Project B's trigger or a wait_chaser.
    for bad_to in ["trigger:901".to_owned(), format!("trigger:{chaser_a_tid}")] {
        assert!(
            work::wait_delegate(
                &core,
                WorkWaitDelegateParams {
                    folder: folder_a.clone(),
                    work_id: card_a_id,
                    barrier_id: "wb-owned".to_owned(),
                    from_ref: "member:usr_a".to_owned(),
                    to_ref: bad_to.clone(),
                    to_label: None,
                    to_external: None,
                    delegated_by: Some("You".to_owned()),
                    reason: None,
                    chaser_agent_id: None,
                },
            )
            .await
            .is_err(),
            "wait_delegate must reject `{bad_to}`"
        );
    }

    // Defense-in-depth: even if a stale/persisted barrier directly contains foreign trigger:901
    // or wait_chaser trigger, `triggers::external_waits` MUST NOT leak them to Project A.
    barriers::add_wait_barrier(
        &core,
        &folder_a,
        card_a_id,
        AddWaitBarrierInput {
            id: Some("wb-stale-foreign".to_owned()),
            label: "Stale foreign".to_owned(),
            kind: WaitBarrierKind::AllOf,
            participants: vec![
                WaitParticipantInput {
                    participant_ref: "trigger:901".to_owned(),
                    display_label: Some("Foreign".to_owned()),
                    external: Some(true),
                    source_hint: None,
                    remind_after_secs: None,
                    max_reminders: None,
                },
                WaitParticipantInput {
                    participant_ref: format!("trigger:{chaser_a_tid}"),
                    display_label: Some("Chaser".to_owned()),
                    external: Some(true),
                    source_hint: None,
                    remind_after_secs: None,
                    max_reminders: None,
                },
            ],
            remind_after_secs: None,
            max_reminders: None,
        },
    )
    .unwrap();

    let waits_a = crate::server::triggers::external_waits(&core, &folder_a);
    let wait_ids_a: Vec<u64> = waits_a.iter().map(|w| w.id).collect();
    assert!(
        wait_ids_a.contains(&902),
        "owned Project A barrier trigger 902 must be surfaced"
    );
    assert!(
        !wait_ids_a.contains(&901),
        "foreign Project B trigger 901 must NEVER leak into Project A external_waits"
    );
    assert!(
        !wait_ids_a.contains(&chaser_a_tid),
        "internal wait_chaser trigger must NEVER surface in external_waits"
    );
    crate::server::triggers::cancel_ids(&core, &[chaser_a_tid]);

    // 2. P2-1: `tidy::drop_untouched` cancels barrier chaser triggers after dropping board state,
    //    and `record_chaser_fired` refuses to fire on dropped cards.
    let (stale_card_id, _) = add_card(
        &core,
        &folder_a,
        &By::Person,
        Adding {
            title: "Untouched card with chaser".to_owned(),
            ..Adding::default()
        },
        None,
    )
    .unwrap();
    let stale_barrier = work::wait_add(
        &core,
        WorkWaitAddParams {
            folder: folder_a.clone(),
            work_id: stale_card_id,
            id: Some("wb-untouched".to_owned()),
            label: "Waiting on advisor".to_owned(),
            kind: WaitBarrierKind::AllOf,
            participants: vec![WorkWaitParticipantParam {
                participant_ref: "contact:cnt_adv".to_owned(),
                display_label: Some("Advisor".to_owned()),
                external: Some(true),
                source_hint: None,
                remind_after_secs: Some(300),
                max_reminders: Some(3),
            }],
            remind_after_secs: Some(600),
            max_reminders: Some(3),
            chaser_agent_id: None,
        },
    )
    .await
    .unwrap();
    let untouched_tid1 = stale_barrier
        .barrier
        .chaser
        .as_ref()
        .unwrap()
        .trigger_id
        .unwrap();
    let untouched_tid2 = stale_barrier.barrier.participants[0]
        .chaser
        .as_ref()
        .unwrap()
        .trigger_id
        .unwrap();

    // Age the unowned card past UNTOUCHED_MS (7 days) so `tidy::settle` auto-drops it.
    {
        let mut state = core.boards().state.locked();
        let board = state.of_mut(&folder_a).unwrap();
        let card = board.card_mut(stale_card_id).unwrap();
        card.set_timestamps_for_test(1, 1);
    }
    sikemux_board::server::board::settle(&core);

    // Card is dropped and BOTH chaser triggers are cancelled.
    {
        let state = core.boards().state.locked();
        let card = state
            .of(&folder_a)
            .unwrap()
            .cards
            .iter()
            .find(|c| c.id == stale_card_id)
            .unwrap();
        assert!(card.is_dropped(), "untouched card must be auto-dropped");
    }
    let active_after_tidy: Vec<u64> = core
        .triggers()
        .shown("chief-a")
        .into_iter()
        .map(|t| t.id)
        .collect();
    assert!(!active_after_tidy.contains(&untouched_tid1));
    assert!(!active_after_tidy.contains(&untouched_tid2));

    // Calling `record_chaser_fired` on the dropped card must return fired=false, exhausted=true.
    let tick = barriers::record_chaser_fired(
        &core,
        &folder_a,
        stale_card_id,
        "wb-untouched",
        None,
        DAY_100,
    )
    .unwrap();
    assert!(!tick.fired);
    assert!(tick.exhausted);
    assert_eq!(tick.reminders_sent, 0);
}

/// Work listed one artifact twice, once under its desk tab's id, which opened nothing.
#[test]
fn an_artifact_on_the_desk_and_in_the_ask_is_one_artifact_of_the_work() {
    use sikemux_board::server::board::asked::{Asked, Holder};
    use sikemux_board::server::board_state::BoardParts;
    use sikemux_view::goals::DeskPage;

    const SHOWN: &str = "caa94d955d1b41af97d9ce4ccf0daba9";
    let tab = |id: &str, url: String| DeskPage {
        id: id.to_owned(),
        title: "Checkout p95 latency".to_owned(),
        url,
        artifact: true,
    };
    let core = Core::new(Default::default(), None).unwrap();
    core.names().pin(HashSet::from(["helper".to_owned()]));
    let card_id = core.boards().state.locked().made(PROJECT).ask(
        "Make cart prices load faster".into(),
        DAY_100,
        Asked {
            to: "lead".into(),
            owners: vec![Holder {
                agent: "helper".into(),
                before: None,
            }],
            pages: vec![
                tab(
                    "tab-1",
                    format!("http://127.0.0.1:54321/72f8d15b37dc49a18e05e89abcdef012/{SHOWN}.html"),
                ),
                DeskPage {
                    artifact: false,
                    ..tab("tab-2", "https://example.com/docs".to_owned())
                },
            ],
            ..Asked::default()
        },
    );
    let mut call = sample_call("call-cache", "lead", "Cart price cache", DAY_100);
    call.task_id = Some(card_id);
    call.page = Some(CallPage {
        id: SHOWN.to_owned(),
        title: "Checkout p95 latency".to_owned(),
        version: None,
        updated_at: None,
    });

    let view = work_stream(
        &core,
        PROJECT,
        WorkFoldContext {
            now_ms: DAY_100,
            calls: vec![call],
            ..WorkFoldContext::default()
        },
    );
    let item = view.find(&format!("task:{card_id}")).unwrap();
    assert_eq!(item.artifact_ids, vec![SHOWN]);
}

/// Artifacts attached only to an ask must stay on the Work after the ask settles (including once
/// the Work is Done), without duplicating artifacts also saved on the Work's desk or retaining
/// artifacts from withdrawn asks.
#[test]
fn settled_ask_artifacts_stay_in_work_without_duplicates_and_exclude_withdrawn() {
    use sikemux_board::server::board::asked::{Asked, Holder};
    use sikemux_board::server::board_state::BoardParts;
    use sikemux_view::calls::{CallAnswer, CallClient, CallOutcome, CallResult};
    use sikemux_view::goals::DeskPage;

    const DESK_AND_ASK: &str = "caa94d955d1b41af97d9ce4ccf0daba9";
    const ANSWERED_ONLY: &str = "11111111222222223333333344444444";
    const HEARD_CLOSED_ONLY: &str = "55555555666666667777777788888888";
    const WITHDRAWN_ONLY: &str = "99999999aaaaaaaabbbbbbbbcccccccc";

    let core = Core::new(Default::default(), None).unwrap();
    core.names().pin(HashSet::from(["helper".to_owned()]));
    let card_id = core.boards().state.locked().made(PROJECT).ask(
        "Ship checkout latency fix".into(),
        DAY_100,
        Asked {
            to: "lead".into(),
            owners: vec![Holder {
                agent: "helper".into(),
                before: None,
            }],
            pages: vec![DeskPage {
                id: "tab-1".to_owned(),
                title: "Checkout latency report".to_owned(),
                url: format!(
                    "http://127.0.0.1:54321/72f8d15b37dc49a18e05e89abcdef012/{DESK_AND_ASK}.html"
                ),
                artifact: true,
            }],
            ..Asked::default()
        },
    );

    let mut answered = sample_call("call-answered", "lead", "Approve cache rollout", DAY_100);
    answered.task_id = Some(card_id);
    answered.state = CallState::Answered;
    answered.answer = Some(CallAnswer {
        option: Some("approve".to_owned()),
        options: Vec::new(),
        note: None,
        words: None,
        edited_fields: Vec::new(),
        by: CallClient::App,
        at: DAY_100 + 5_000,
        waited_ms: 5_000,
    });
    answered.outcome = Some(CallOutcome {
        result: CallResult::Heard,
        healthy: None,
        roll_back: false,
        why: None,
        at: DAY_100 + 5_100,
    });
    answered.page = Some(CallPage {
        id: DESK_AND_ASK.to_owned(),
        title: "Checkout latency report".to_owned(),
        version: None,
        updated_at: None,
    });
    answered.more_pages.push(CallPage {
        id: ANSWERED_ONLY.to_owned(),
        title: "Cache rollout checklist".to_owned(),
        version: None,
        updated_at: None,
    });

    let mut closed_heard = sample_call(
        "call-closed-heard",
        "lead",
        "Confirm benchmark signoff",
        DAY_100 - 10_000,
    );
    closed_heard.task_id = Some(card_id);
    closed_heard.state = CallState::Closed;
    closed_heard.outcome = Some(CallOutcome {
        result: CallResult::Heard,
        healthy: None,
        roll_back: false,
        why: None,
        at: DAY_100 - 5_000,
    });
    closed_heard.page = Some(CallPage {
        id: HEARD_CLOSED_ONLY.to_owned(),
        title: "Benchmark signoff".to_owned(),
        version: None,
        updated_at: None,
    });

    let mut withdrawn = sample_call(
        "call-withdrawn",
        "lead",
        "Deprecated proposal",
        DAY_100 + 1_000,
    );
    withdrawn.task_id = Some(card_id);
    withdrawn.state = CallState::Closed;
    withdrawn.outcome = Some(CallOutcome {
        result: CallResult::Withdrawn,
        healthy: None,
        roll_back: false,
        why: None,
        at: DAY_100 + 2_000,
    });
    withdrawn.page = Some(CallPage {
        id: WITHDRAWN_ONLY.to_owned(),
        title: "Retracted draft".to_owned(),
        version: None,
        updated_at: None,
    });

    let view = work_stream(
        &core,
        PROJECT,
        WorkFoldContext {
            now_ms: DAY_100 + 10_000,
            calls: vec![answered.clone(), closed_heard.clone(), withdrawn.clone()],
            ..WorkFoldContext::default()
        },
    );
    let item = view.find(&format!("task:{card_id}")).unwrap();
    assert_eq!(item.state, WorkState::Running);
    assert!(item.ask_id.is_none());
    assert!(item.linked_ask_ids.is_empty());
    assert_eq!(
        item.artifact_ids,
        vec![DESK_AND_ASK, ANSWERED_ONLY, HEARD_CLOSED_ONLY]
    );
    assert!(!item.artifact_ids.iter().any(|id| id == WITHDRAWN_ONLY));
    assert!(!item.artifact_ids.iter().any(|id| id == "tab-1"));

    // Settled ask artifacts also stay attached after the Work is marked Done.
    change_card(
        &core,
        PROJECT,
        &By::Person,
        card_id,
        Changes {
            status: Some(CardStatus::Done),
            result: Some("Rolled out cache".to_owned()),
            ..Changes::default()
        },
    )
    .unwrap();
    let done_view = work_stream(
        &core,
        PROJECT,
        WorkFoldContext {
            now_ms: DAY_100 + 20_000,
            calls: vec![answered, closed_heard, withdrawn],
            ..WorkFoldContext::default()
        },
    );
    let done_item = done_view.find(&format!("task:{card_id}")).unwrap();
    assert_eq!(done_item.state, WorkState::Done);
    assert_eq!(
        done_item.artifact_ids,
        vec![DESK_AND_ASK, ANSWERED_ONLY, HEARD_CLOSED_ONLY]
    );
}

/// End-to-end check through `questions::ask`, `questions::answer_from_client`, `task_list`, and
/// `work::detail_sync`: an artifact attached only to an ask stays in Work's `artifact_ids` and
/// `deliverables` with its title after the ask settles, while withdrawn asks' artifacts drop out.
#[tokio::test]
async fn settled_ask_only_artifact_survives_answer_in_task_list_and_work_detail() {
    use crate::cli::protocol::HarnessRequest;
    use crate::server::access::Peer;
    use crate::server::names::Adopted;
    use crate::server::questions::{self, AnswerParams, AnswersParams};
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use sikemux_calls::work::WorkDetailParams;

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let project_dir = dir.path().join("settled-ask-artifacts");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&project_dir).unwrap();

    let core = Core::new(Default::default(), Some(&data)).unwrap();
    let project = add_project(&core, AddProjectParams::at(project_dir.clone()))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();

    let draft = serde_json::from_value(json!({
        "id": "worker-1",
        "project": project.id,
        "title": "Worker",
        "cwd": folder,
        "provider": "claude",
        "launcher": "claude",
        "permissionMode": "auto",
    }))
    .unwrap();
    core.workspaces().put_agent_draft(draft).unwrap();
    core.names().adopt(
        Adopted {
            agent_id: "worker-1",
            name: "Worker",
            project: folder.clone(),
            parent: None,
            provider: "claude",
            reports: false,
            task: None,
        },
        ["worker-1".to_owned()].into(),
    );

    let (card_id, _) = add_card(
        &core,
        &folder,
        &By::Person,
        Adding {
            title: "Approve launch plan".into(),
            ..Adding::default()
        },
        Some("worker-1"),
    )
    .unwrap();

    let pages_dir = data.join(crate::pages::FOLDER);
    let plan_src = project_dir.join("launch-plan.html");
    std::fs::write(&plan_src, "<!doctype html><h1>Launch Plan</h1>").unwrap();
    let plan_page = crate::pages::publish(&pages_dir, &plan_src, "Q3 Launch Plan").unwrap();

    let draft_src = project_dir.join("retracted-draft.html");
    std::fs::write(&draft_src, "<!doctype html><h1>Old Draft</h1>").unwrap();
    let withdrawn_page = crate::pages::publish(&pages_dir, &draft_src, "Retracted Draft").unwrap();

    let ask_req = |id: &str, params: serde_json::Value| HarnessRequest {
        id: id.into(),
        project: folder.clone(),
        agent_id: Some("worker-1".into()),
        method: "agent.ask".into(),
        params,
    };

    let raised = questions::ask(
        &core,
        &ask_req(
            "ask-plan",
            json!({
                "title": "Approve Q3 launch plan",
                "question": "Ready to lock the launch plan?",
                "choices": ["Approve", "Revise"],
                "page": plan_page.id,
                "task": card_id,
            }),
        ),
    )
    .await
    .unwrap();
    let ask_id = raised["id"].as_str().unwrap().to_owned();
    questions::settle(&core);

    // While open: artifact is present and card needs you.
    let open_detail = work::detail_sync(
        &core,
        WorkDetailParams {
            project: folder.clone(),
            work_id: card_id,
            run_limit: None,
        },
    )
    .unwrap();
    assert_eq!(open_detail.item.state, WorkState::NeedsYou);
    assert_eq!(open_detail.item.artifact_ids, vec![plan_page.id.clone()]);
    assert_eq!(open_detail.deliverables.len(), 1);
    assert_eq!(open_detail.deliverables[0].id, plan_page.id);
    assert_eq!(open_detail.deliverables[0].title, "Q3 Launch Plan");

    // Settle the ask by answering it.
    questions::answer_from_client(
        &core,
        &Peer::App,
        AnswersParams {
            answers: vec![AnswerParams {
                id: ask_id.clone(),
                choice: Some(0),
                ..AnswerParams::default()
            }],
        },
    )
    .await
    .unwrap();
    questions::settle(&core);

    // Raise and withdraw a second ask with its own artifact: withdrawn artifacts must not stick.
    let retracted = questions::ask(
        &core,
        &ask_req(
            "ask-retracted",
            json!({
                "title": "Draft rollback note",
                "question": "Should we include the rollback note?",
                "choices": ["Yes", "No"],
                "page": withdrawn_page.id,
                "task": card_id,
            }),
        ),
    )
    .await
    .unwrap();
    let retracted_id = retracted["id"].as_str().unwrap().to_owned();
    questions::settle(&core);
    questions::ask(
        &core,
        &ask_req(
            "ask-retracted-withdraw",
            json!({
                "edit": retracted_id,
                "withdraw": true,
            }),
        ),
    )
    .await
    .unwrap();
    questions::settle(&core);

    // After settling: TaskList.rows has no open ForYou call, while ProjectTasks.work and
    // WorkDetail keep the settled ask's artifact and its resolved title.
    let tasks = task_list::of_folder(&core, &folder);
    assert!(!tasks
        .rows
        .iter()
        .any(|row| row.section == TaskSection::ForYou));
    let work_item = tasks
        .work
        .as_ref()
        .and_then(|stream| stream.find(&format!("task:{card_id}")))
        .expect("work item in ProjectTasks.work");
    assert_eq!(work_item.state, WorkState::Running);
    assert!(work_item.ask_id.is_none());
    assert_eq!(work_item.artifact_ids, vec![plan_page.id.clone()]);

    let settled_detail = work::detail_sync(
        &core,
        WorkDetailParams {
            project: folder.clone(),
            work_id: card_id,
            run_limit: None,
        },
    )
    .unwrap();
    assert!(settled_detail.pending_ask.is_none());
    assert_eq!(settled_detail.item.artifact_ids, vec![plan_page.id.clone()]);
    assert_eq!(settled_detail.deliverables.len(), 1);
    assert_eq!(settled_detail.deliverables[0].id, plan_page.id);
    assert_eq!(settled_detail.deliverables[0].title, "Q3 Launch Plan");
}
