use std::collections::HashSet;

use serde_json::json;
use sikemux_board::server::board::work::{
    work_stream, WorkBatonSignal, WorkExternalTrigger, WorkFoldContext,
};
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
    });
    needs_you_call.more_pages.push(CallPage {
        id: "art-pricing-sheet".to_owned(),
        title: "Pricing sheet".to_owned(),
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
        },
    };

    // Provide out-of-order baton signals to verify chronological sorting.
    let batons = vec![
        WorkBatonSignal {
            at: DAY_100 - 12_000,
            actor: "Member A".to_owned(),
            summary: "Handed redline to Legal Desk".to_owned(),
            from_group: Some("Deal Desk".to_owned()),
            to_group: Some("Legal Desk".to_owned()),
            task_id: Some(needs_you_id),
            agent_id: None,
        },
        WorkBatonSignal {
            at: 100,
            actor: "Member A".to_owned(),
            summary: "Initial contract intake".to_owned(),
            from_group: None,
            to_group: Some("Deal Desk".to_owned()),
            task_id: Some(needs_you_id),
            agent_id: None,
        },
    ];

    let trigger = WorkExternalTrigger {
        id: 77,
        title: "DNS check".to_owned(),
        label: "Waiting on registrar DNS check".to_owned(),
        since: DAY_100 - 600_000,
        next_check_at: Some(DAY_100 + 300_000),
        can_check_now: true,
        source_hint: Some("dns".to_owned()),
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
            batons,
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

    // Baton hops are strictly ordered chronologically and preserve optional group strings.
    let timestamps: Vec<u64> = needs_you.baton_history.iter().map(|hop| hop.at).collect();
    assert!(timestamps.windows(2).all(|pair| pair[0] <= pair[1]));
    assert!(needs_you.baton_history.iter().any(|hop| {
        hop.from_group.as_deref() == Some("Deal Desk")
            && hop.to_group.as_deref() == Some("Legal Desk")
    }));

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
    assert_eq!(embedded.counts.running, 1);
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
            }),
            baton_history: vec![BatonHop {
                actor: "You".to_owned(),
                agent: false,
                at: 1_000,
                summary: "Submitted request".to_owned(),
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
