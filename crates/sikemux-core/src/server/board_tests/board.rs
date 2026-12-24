use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use sikemux_board::server::board_state::BoardParts;
use sikemux_process::sync::Locked;

use crate::agent_accounts::status::AgentStatus;
use crate::agent_accounts::{Book, Profile};
use crate::launch::PermissionMode;
use crate::server::board::hand_off::{auto_trigger_role, resolve_auto_worker};
use crate::server::board::*;
use crate::server::workspace::{Launcher, LauncherId};
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;
use crate::server::ServerCore;

const PROJECT: &str = "/project";

fn done() -> Changes {
    Changes {
        status: Some(CardStatus::Done),
        ..Changes::default()
    }
}

/// On 2026-11-01 a card stayed in progress after its owner closed: neither the owner's lead,
/// its reopened session nor the card's creator could mark it done.
#[test]
fn a_closed_owners_card_is_free_and_a_live_owners_is_not() {
    let core = Core::new(Default::default(), None).unwrap();
    let creator = By::Agent("creator".to_owned());
    let adding = Adding {
        title: "Stuck".to_owned(),
        ..Adding::default()
    };
    let (id, _) = add_card(&core, PROJECT, &creator, adding, None).unwrap();
    core.names().pin(HashSet::from(["owner".to_owned()]));
    claim_card(&core, PROJECT, "owner", id).unwrap();

    let refused = change_card(&core, PROJECT, &creator, id, done()).map(|_| ());
    assert!(refused.unwrap_err().contains("is owner's"));
    let refused = claim_card(&core, PROJECT, "creator", id);
    assert!(refused.unwrap_err().contains("has #"));

    core.names().pin(HashSet::new());

    let (view, _) = change_card(&core, PROJECT, &creator, id, done()).unwrap();
    assert_eq!(view["status"], "done");
}

fn fire(core: &std::sync::Arc<Core>, action: &str, about: Option<&str>) -> TriggerCard {
    let subject = about.map(|about| Subject {
        about: about.to_owned(),
        head: None,
        ..Subject::default()
    });
    let details = format!("{{\"action\":\"{action}\"}}");
    add_for_trigger(
        core,
        PROJECT,
        (37, "this host"),
        "pr-fan",
        &details,
        subject,
    )
    .unwrap()
}

/// On 2026-11-16 the pr-fan trigger's card #170 gathered GitHub's events, a `labeled` one among
/// them, with nobody ever taking it up, so a pull request labelled `triage` was never looked at.
#[tokio::test]
async fn a_triggers_card_is_taken_up_until_someone_holds_it() {
    let core = Core::new(Default::default(), None).unwrap();

    let TriggerCard::TakeUp { card: id, task } = fire(&core, "synchronize", None) else {
        panic!("a new card nobody holds is taken up");
    };
    assert!(task.starts_with("pr-fan\n\n"));
    assert_eq!(fire(&core, "labeled", None), TriggerCard::Kept);

    taken_up(&core, PROJECT, id);
    let TriggerCard::TakeUp { card: again, .. } = fire(&core, "labeled", None) else {
        panic!("an arrival on a card nobody took up is taken up");
    };
    assert_eq!(again, id);

    core.names().pin(HashSet::from(["worker".to_owned()]));
    claim_card(&core, PROJECT, "worker", id).unwrap();
    taken_up(&core, PROJECT, id);
    assert_eq!(fire(&core, "labeled", None), TriggerCard::Kept);
}

/// On 2026-11-21 PR #214 started five agents in a row, one per event, as each marked the
/// trigger's card done and the next event found no open card.
#[tokio::test]
async fn a_burst_of_one_pull_requests_events_starts_one_agent() {
    let core = Core::new(Default::default(), None).unwrap();
    let pr = Some("nodelike/sikemux#214");

    let TriggerCard::TakeUp { card, .. } = fire(&core, "opened", pr) else {
        panic!("the first event on a pull request starts its agent");
    };
    for action in ["labeled", "review_requested", "synchronize", "labeled"] {
        assert_eq!(fire(&core, action, pr), TriggerCard::Kept);
    }

    core.names().pin(HashSet::from(["Hoji".to_owned()]));
    claim_card(&core, PROJECT, "Hoji", card).unwrap();
    taken_up(&core, PROJECT, card);
    let by = By::Agent("Hoji".to_owned());
    change_card(&core, PROJECT, &by, card, done()).unwrap();

    for action in ["edited", "synchronize"] {
        let TriggerCard::Owner {
            card: held, agent, ..
        } = fire(&core, action, pr)
        else {
            panic!("a later event goes to the pull request's agent");
        };
        assert_eq!((held, agent.as_str()), (card, "Hoji"));
    }

    let TriggerCard::TakeUp { card: other, .. } =
        fire(&core, "opened", Some("nodelike/sikemux#215"))
    else {
        panic!("another pull request gets an agent of its own");
    };
    assert_ne!(other, card);
}

fn signed_in_antigravity_profile(root: &Path, id: &str) -> Profile {
    let dir = root.join(id);
    std::fs::create_dir_all(dir.join("antigravity-cli")).unwrap();
    std::fs::write(dir.join(".sikemux-account"), "").unwrap();
    std::fs::write(
        dir.join("antigravity-cli").join("antigravity-oauth-token"),
        "tok",
    )
    .unwrap();
    Profile {
        id: id.to_owned(),
        name: id.to_owned(),
        provider: "antigravity".to_owned(),
        accent: "#4285f4".to_owned(),
        executable_path: None,
        config_path: Some(dir.to_string_lossy().into_owned()),
        environment_keys: Vec::new(),
    }
}

fn signed_in_claude_profile(root: &Path, id: &str) -> Profile {
    let dir = root.join(id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(".claude.json"),
        r#"{"oauthAccount":{"accountUuid":"test-claude-account"}}"#,
    )
    .unwrap();
    Profile {
        id: id.to_owned(),
        name: id.to_owned(),
        provider: "claude".to_owned(),
        accent: "#d97757".to_owned(),
        executable_path: None,
        config_path: Some(dir.to_string_lossy().into_owned()),
        environment_keys: Vec::new(),
    }
}

fn ready_launcher(profile: &Profile, status: AgentStatus) -> Launcher {
    Launcher {
        id: LauncherId::on(&profile.provider, &profile.id).to_string(),
        label: format!("{} · {}", profile.provider, profile.name),
        agent: crate::agent_accounts::profile_spec(profile),
        permission_mode: PermissionMode::Bypass,
        status: Some(status),
        program: Some(std::env::current_exe().unwrap()),
    }
}

#[tokio::test]
async fn auto_trigger_routes_pr_fan_to_neon_and_falls_back_cleanly() {
    let temp = tempfile::tempdir().unwrap();
    let project_dir = temp.path().join("repo");
    std::fs::create_dir_all(&project_dir).unwrap();
    let project = project_dir.to_string_lossy().into_owned();

    let claude = signed_in_claude_profile(temp.path(), "claude-work");
    let agy_a = signed_in_antigravity_profile(temp.path(), "agy-a");
    let agy_b = signed_in_antigravity_profile(temp.path(), "agy-b");

    let core = Core::new(Default::default(), None).unwrap();

    let mut book = Book {
        profiles: vec![claude.clone(), agy_a.clone(), agy_b.clone()],
        selected: BTreeMap::from([
            ("claude".to_owned(), claude.id.clone()),
            ("antigravity".to_owned(), agy_b.id.clone()),
        ]),
        smart: false,
        projects: BTreeMap::from([(
            project.clone(),
            vec![claude.id.clone(), agy_a.id.clone(), agy_b.id.clone()],
        )]),
    };
    core.workspaces().set_accounts(book.clone()).unwrap();
    core.workspaces().set_launchers(vec![
        ready_launcher(&claude, AgentStatus::Ready { account: None }),
        ready_launcher(&agy_a, AgentStatus::Ready { account: None }),
        ready_launcher(&agy_b, AgentStatus::Ready { account: None }),
    ]);

    assert_eq!(
        auto_trigger_role("pr-fan: GitHub pull request event"),
        "fast"
    );
    assert_eq!(auto_trigger_role("Sentry alert"), "fast");
    assert_eq!(auto_trigger_role("Daily phone port"), "deep");

    let picked = resolve_auto_worker(
        &core,
        &project,
        "pr-fan: GitHub pull request event\n\n{\"action\":\"opened\"}",
    )
    .await
    .expect("pr-fan should route through role_routing");
    assert_eq!(picked.launcher, "antigravity:agy-b");
    assert_eq!(picked.model.as_deref(), Some("gemini-4-neon"));
    assert_eq!(picked.effort.as_deref(), Some("medium"));
    assert_eq!(picked.provider, None);

    let (launch, launcher_id) = core
        .workspaces()
        .board_launch(
            Some(&picked.launcher),
            &project_dir,
            picked.provider.as_deref(),
            picked.model.clone(),
            "in the start box's agent menu",
        )
        .expect("board_launch should accept routed launcher id");
    assert_eq!(launcher_id, "antigravity:agy-b");
    assert_eq!(launch.provider, "antigravity");
    assert_eq!(launch.model.as_deref(), Some("gemini-4-neon"));

    book.smart = true;
    book.projects
        .insert(project.clone(), vec![claude.id.clone(), agy_a.id.clone()]);
    core.workspaces().set_accounts(book.clone()).unwrap();
    let smart_picked = resolve_auto_worker(
        &core,
        &project,
        "Daily phone port\n\nPort Mac changes to mobile",
    )
    .await
    .expect("engineering trigger should route to Neon high");
    assert_eq!(smart_picked.launcher, "antigravity:agy-a");
    assert_eq!(smart_picked.model.as_deref(), Some("gemini-4-neon"));
    assert_eq!(smart_picked.effort.as_deref(), Some("high"));

    core.workspaces().set_launchers(vec![ready_launcher(
        &claude,
        AgentStatus::Ready { account: None },
    )]);
    let failed_over = resolve_auto_worker(
        &core,
        &project,
        "pr-fan: GitHub pull request event\n\n{\"action\":\"opened\"}",
    )
    .await
    .expect("triage should fail over to claude when antigravity is unavailable");
    assert_eq!(failed_over.launcher, "claude:claude-work");
    assert_eq!(failed_over.model.as_deref(), Some("sonnet"));
    assert_eq!(failed_over.effort.as_deref(), Some("low"));

    let mut unknown_claude = ready_launcher(&claude, AgentStatus::Ready { account: None });
    unknown_claude.status = None;
    core.workspaces().set_launchers(vec![unknown_claude]);
    assert_eq!(
        resolve_auto_worker(
            &core,
            &project,
            "pr-fan: GitHub pull request event\n\n{\"action\":\"opened\"}",
        )
        .await,
        None
    );
    let (fallback_launch, fallback_id) = core
        .workspaces()
        .board_launch(
            None,
            &project_dir,
            None,
            None,
            "in the start box's agent menu",
        )
        .expect("board_launch fallback should still start usable launcher");
    assert_eq!(fallback_id, "claude:claude-work");
    assert_eq!(fallback_launch.provider, "claude");
}

#[tokio::test]
async fn task_list_surfaces_recent_person_tasks_before_stale_and_closed_tasks() {
    let core = Core::new(Default::default(), None).unwrap();
    let chief = "chief-1";
    let worker = "worker-1";
    core.names().name_chief(chief, PROJECT);
    core.names().give(
        crate::server::names::Starting {
            agent_id: worker,
            project: PROJECT.to_owned(),
            provider: None,
            resume_id: None,
        },
        HashSet::new(),
    );

    // Seed 24 stale in-progress worker tasks + 1 stale trigger task (would fill the old 21-card cliff).
    let mut worker_ids = Vec::new();
    for i in 0..24u64 {
        let (id, _) = add_card(
            &core,
            PROJECT,
            &By::Agent(worker.to_owned()),
            Adding {
                title: format!("Stale worker task {i}"),
                ..Adding::default()
            },
            Some(worker),
        )
        .unwrap();
        worker_ids.push(id);
    }
    let TriggerCard::TakeUp {
        card: trigger_id, ..
    } = fire(&core, "opened", Some("repo#1"))
    else {
        panic!("expected trigger card");
    };

    // Add 12 done tasks and 1 dropped in-progress task (dropped keeps status == Progress!).
    let mut done_ids = Vec::new();
    for i in 0..12u64 {
        let (id, _) = add_card(
            &core,
            PROJECT,
            &By::Agent(chief.to_owned()),
            Adding {
                title: format!("Done task {i}"),
                ..Adding::default()
            },
            Some(chief),
        )
        .unwrap();
        change_card(&core, PROJECT, &By::Agent(chief.to_owned()), id, done()).unwrap();
        done_ids.push(id);
    }
    let (dropped_id, _) = add_card(
        &core,
        PROJECT,
        &By::Person,
        Adding {
            title: "Dropped person task".to_owned(),
            ..Adding::default()
        },
        Some(worker),
    )
    .unwrap();
    change_card(
        &core,
        PROJECT,
        &By::Person,
        dropped_id,
        Changes {
            drop: Some(Dropping::Drop {
                why: "obsolete".to_owned(),
                instead: None,
            }),
            ..Changes::default()
        },
    )
    .unwrap();

    // Add an older person-created task, a newer person-asked task, and a newest active worker task.
    let (person_older, _) = add_card(
        &core,
        PROJECT,
        &By::Person,
        Adding {
            title: "Older person request".to_owned(),
            ..Adding::default()
        },
        None,
    )
    .unwrap();
    let person_asked_newer = {
        let mut state = core.boards().state.locked();
        let board = state.made(PROJECT);
        board.ask(
            "Newest overnight Work UI redesign".to_owned(),
            sikemux_process::clock::epoch_ms() + 10,
            asked::Asked {
                to: chief.to_owned(),
                name: Some("Work UI redesign".to_owned()),
                in_turn: false,
                owners: vec![asked::Holder {
                    agent: chief.to_owned(),
                    before: None,
                }],
                ..Default::default()
            },
        )
    };
    let (worker_newest, _) = add_card(
        &core,
        PROJECT,
        &By::Agent(worker.to_owned()),
        Adding {
            title: "Newest worker follow-up".to_owned(),
            ..Adding::default()
        },
        Some(worker),
    )
    .unwrap();

    let list_req = |params: serde_json::Value| crate::cli::protocol::HarnessRequest {
        id: "req-list".into(),
        project: PROJECT.into(),
        agent_id: Some(chief.into()),
        method: "task_list".into(),
        params,
    };

    let default_out = list(&core, &list_req(serde_json::json!({}))).await.unwrap();
    let tasks = default_out["tasks"].as_array().unwrap();
    let ids: Vec<u64> = tasks
        .iter()
        .map(|task| task["task"].as_u64().unwrap())
        .collect();

    // Active person-requested tasks come FIRST, newest first, ahead of all stale worker/trigger/closed tasks.
    assert_eq!(ids[0], person_asked_newer);
    assert_eq!(ids[1], person_older);

    // Next come other active tasks (worker + trigger), newest first.
    assert_eq!(ids[2], worker_newest);
    let trigger_pos = ids.iter().position(|&id| id == trigger_id).unwrap();
    let oldest_worker_pos = ids.iter().position(|&id| id == worker_ids[0]).unwrap();
    assert!(trigger_pos < oldest_worker_pos);

    // Closed tasks (done + dropped) appear only at the tail, capped to RECENT_DONE (10) by default.
    let active_count = 2 + 24 + 1 + 1;
    assert_eq!(ids.len(), active_count + 10);
    assert!(ids[active_count..].contains(&dropped_id));
    assert!(!ids[..active_count].contains(&dropped_id));
    assert!(!ids.contains(&done_ids[0]));

    // `done: true` surfaces all closed (done + dropped) tasks at the tail.
    let all_done_out = list(&core, &list_req(serde_json::json!({ "done": true })))
        .await
        .unwrap();
    let all_ids: Vec<u64> = all_done_out["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|task| task["task"].as_u64().unwrap())
        .collect();
    assert_eq!(all_ids.len(), active_count + 12 + 1);
    assert!(all_ids[active_count..].contains(&done_ids[0]));
    assert!(all_ids[active_count..].contains(&dropped_id));

    // Single-card lookup still returns full card view.
    let single = list(
        &core,
        &list_req(serde_json::json!({ "task": person_older })),
    )
    .await
    .unwrap();
    assert_eq!(single["task"].as_u64(), Some(person_older));
    assert_eq!(single["title"].as_str(), Some("Older person request"));
}

#[tokio::test]
async fn subject_keys_correlate_across_pr_webhook_user_ask_sentry_and_non_dev_invoice_without_hijacking_standing(
) {
    use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
    use sikemux_view::work::WorkLifecycle;

    let dir = tempfile::tempdir().unwrap();
    let project_dir = dir.path().join("org-workspace");
    std::fs::create_dir_all(&project_dir).unwrap();

    let core = Core::new(Default::default(), None).unwrap();
    let project = add_project(&core, AddProjectParams::at(project_dir.clone()))
        .await
        .unwrap();
    let folder = project.path.to_string_lossy().into_owned();
    let chief = serde_json::json!({
        "id": "chief",
        "provider": "claude",
        "project": project.id,
        "cwd": project_dir,
        "title": "chief",
        "permissionMode": "auto",
    });
    core.workspaces()
        .put_agent_draft(chief.as_object().cloned().unwrap())
        .unwrap();

    // 1. Standing Work holding a subject_key must NEVER be hijacked by finite arrivals.
    let (standing_id, _) = add_card(
        &core,
        &folder,
        &By::Person,
        Adding {
            title: "Watch unpaid invoices".to_owned(),
            lifecycle: WorkLifecycle::Standing,
            subject_keys: vec!["stripe:invoice:in_123".to_owned()],
            ..Adding::default()
        },
        None,
    )
    .unwrap();

    // 2. Non-dev finance Work (`stripe:invoice:in_123`) creates a Finite card and correlates
    //    both a follow-up Stripe webhook AND a user ask referencing the key to that 1 card.
    let (invoice_id, _) = add_card(
        &core,
        &folder,
        &By::Person,
        Adding {
            title: "Collect overdue invoice in_123".to_owned(),
            subject_keys: vec!["stripe:invoice:in_123".to_owned()],
            ..Adding::default()
        },
        None,
    )
    .unwrap();
    assert_ne!(invoice_id, standing_id);

    let invoice_hook = add_for_trigger(
        &core,
        &folder,
        (90, "host-a"),
        "Billing webhook",
        "{\"type\":\"invoice.payment_failed\"}",
        Some(Subject {
            about: "stripe:invoice:in_123".to_owned(),
            head: None,
            keys: vec!["stripe:invoice:in_123".to_owned()],
            title: Some("Stripe invoice in_123: INV-2026-09".to_owned()),
        }),
    )
    .unwrap();
    assert!(matches!(
        invoice_hook,
        TriggerCard::TakeUp { card, .. } if card == invoice_id
    ));
    let invoice_ask = crate::server::now::asks::asked(
        &core,
        "chief",
        "Follow up on stripe:invoice:in_123 with finance",
        &[],
        None,
    );
    assert_eq!(invoice_ask, Some(invoice_id));

    // 3. GitHub PR webhook + rapid burst + user ask with PR URL all correlate to 1 Finite card
    //    with derived human title (NOT raw trigger title).
    let TriggerCard::TakeUp {
        card: pr_card_id,
        task: pr_task,
    } = add_for_trigger(
        &core,
        &folder,
        (91, "host-a"),
        "pr-fan",
        "{\"action\":\"opened\"}",
        Some(Subject {
            about: "nodelike/sikemux#455".to_owned(),
            head: Some("deadbeef".to_owned()),
            keys: vec!["github:pr:nodelike/sikemux#455".to_owned()],
            title: Some("PR #455: Harden auth".to_owned()),
        }),
    )
    .unwrap()
    else {
        panic!("expected TakeUp for new PR card");
    };
    assert!(pr_task.starts_with("PR #455: Harden auth\n\n"));

    // Concurrent/burst second webhook on same PR while `taking_up` is true -> Kept (no duplicate).
    let burst = add_for_trigger(
        &core,
        &folder,
        (91, "host-a"),
        "pr-fan",
        "{\"action\":\"synchronize\"}",
        Some(Subject {
            about: "nodelike/sikemux#455".to_owned(),
            head: Some("cafebabe".to_owned()),
            keys: vec!["github:pr:nodelike/sikemux#455".to_owned()],
            title: Some("PR #455: Harden auth".to_owned()),
        }),
    )
    .unwrap();
    assert_eq!(burst, TriggerCard::Kept);

    // User ask mentioning the PR URL correlates onto `pr_card_id` instead of spawning a duplicate.
    let pr_ask = crate::server::now::asks::asked(
        &core,
        "chief",
        "Please review https://github.com/nodelike/sikemux/pull/455 today",
        &[],
        None,
    );
    assert_eq!(pr_ask, Some(pr_card_id));

    // 4. Sentry webhook + user ask with `sentry:issue:SIKEMUX-API-M` correlate to 1 Finite card.
    let TriggerCard::TakeUp {
        card: sentry_card_id,
        ..
    } = add_for_trigger(
        &core,
        &folder,
        (92, "host-a"),
        "Sentry alerts",
        "{\"action\":\"created\"}",
        Some(Subject {
            about: "SIKEMUX-API-M".to_owned(),
            head: None,
            keys: vec!["sentry:issue:SIKEMUX-API-M".to_owned()],
            title: Some("SIKEMUX-API-M: Timeout in sync".to_owned()),
        }),
    )
    .unwrap()
    else {
        panic!("expected TakeUp for Sentry card");
    };
    let sentry_ask = crate::server::now::asks::asked(
        &core,
        "chief",
        "Investigate sentry:issue:SIKEMUX-API-M right away",
        &[],
        None,
    );
    assert_eq!(sentry_ask, Some(sentry_card_id));

    // Total cards on board: 1 Standing + 3 correlated Finite cards (invoice, PR, Sentry).
    let state = core.boards().state.locked();
    let board = state.of(&folder).unwrap();
    assert_eq!(board.cards.len(), 4);
    assert_eq!(
        board.card(pr_card_id).unwrap().title(),
        "PR #455: Harden auth"
    );
    assert_eq!(
        board.card(sentry_card_id).unwrap().title(),
        "SIKEMUX-API-M: Timeout in sync"
    );
}
