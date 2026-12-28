use super::*;
use crate::server::ServerCore;
use serde_json::{json, Value};
use sikemux_remote::server::workspace::AddProjectParamsExt;
use sikemux_view::turn::TurnPhase;

#[tokio::test(flavor = "multi_thread")]
async fn asleep_agent_with_armed_trigger_keeps_triggers_and_waiting_turn() {
    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let project = crate::server::workspace::add_project(
        &core,
        crate::server::workspace::AddProjectParams::at(dir.path().to_owned()),
    )
    .await
    .expect("the project");
    let agent: serde_json::Map<String, Value> = serde_json::from_value(json!({
        "id": "agent-tooru",
        "provider": "claude",
        "project": project.id,
        "cwd": dir.path(),
        "title": "Tooru",
        "permissionMode": "auto",
    }))
    .expect("agent draft");
    core.workspaces()
        .put_agent_draft(agent)
        .expect("register agent");
    core.workspaces().set_asleep("agent-tooru", true);
    let request = crate::cli::protocol::HarnessRequest {
        id: "1".to_owned(),
        project: dir.path().to_string_lossy().into_owned(),
        agent_id: Some("agent-tooru".to_owned()),
        method: "trigger_add".to_owned(),
        params: json!({
            "title": "wait for build",
            "prompt": "Continue after build.",
            "in": 600,
        }),
    };
    super::super::triggers::add(&core, &request)
        .await
        .expect("trigger added");

    let inbox = view(&core, &[], &[]);
    let kept = inbox
        .kept
        .iter()
        .find(|row| row.agent_id == "agent-tooru")
        .expect("asleep agent in inbox.kept");
    assert_eq!(kept.status, AgentStatus::Asleep);
    assert_eq!(kept.triggers, 1);
    assert_eq!(
        kept.turn.as_ref().map(|turn| turn.state),
        Some(TurnPhase::Waiting)
    );
}

#[test]
fn in_teams_ranked_sorts_globally_by_tree_recency_with_urgency_tiebreak() {
    let mut idle_old = agent_shown(
        "a-idle-sike".into(),
        "claude".into(),
        "Idle sikemux".into(),
        AgentStatus::Idle,
    );
    idle_old.project = Some("sikemux".into());
    idle_old.active_at = Some(500);

    let mut blocked_stale = agent_shown(
        "a-blocked-shop".into(),
        "claude".into(),
        "Blocked shop-web".into(),
        AgentStatus::Blocked,
    );
    blocked_stale.project = Some("shop-web".into());
    blocked_stale.active_at = Some(100);

    let mut parent_idle = agent_shown(
        "a-parent".into(),
        "claude".into(),
        "Idle parent".into(),
        AgentStatus::Idle,
    );
    parent_idle.project = Some("other".into());
    parent_idle.active_at = Some(50);

    let mut child_working = agent_shown(
        "a-child-working".into(),
        "claude".into(),
        "Working child".into(),
        AgentStatus::Working,
    );
    child_working.project = Some("other".into());
    child_working.started_at = Some(300);
    child_working.active_at = Some(900);

    let mut child_idle = agent_shown(
        "a-child-idle".into(),
        "claude".into(),
        "Idle child".into(),
        AgentStatus::Idle,
    );
    child_idle.project = Some("other".into());
    child_idle.started_at = Some(200);
    child_idle.active_at = Some(400);

    let leads = HashMap::from([
        ("a-child-working".into(), "a-parent".into()),
        ("a-child-idle".into(), "a-parent".into()),
    ]);
    let ordered = in_teams_ranked(
        vec![
            idle_old,
            parent_idle,
            child_idle,
            child_working,
            blocked_stale,
        ],
        &leads,
    );
    let ids: Vec<&str> = ordered
        .iter()
        .map(|agent| agent.agent_id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec![
            "a-parent",
            "a-child-working",
            "a-child-idle",
            "a-idle-sike",
            "a-blocked-shop",
        ]
    );
}

#[test]
fn in_teams_ranked_puts_just_messaged_working_chat_above_stale_open_asks() {
    let mut chief_shop = agent_shown(
        "c-shop".into(),
        "claude".into(),
        "@Chief shop-web".into(),
        AgentStatus::Blocked,
    );
    chief_shop.project = Some("shop-web".into());
    chief_shop.active_at = Some(2_000);

    let mut bakugo = agent_shown(
        "a-bakugo".into(),
        "claude".into(),
        "Storage cleanup".into(),
        AgentStatus::Blocked,
    );
    bakugo.project = Some("sikemux".into());
    bakugo.active_at = Some(1_000);

    let mut chief_sikemux = agent_shown(
        "c-sikemux".into(),
        "claude".into(),
        "@Chief sikemux".into(),
        AgentStatus::Working,
    );
    chief_sikemux.project = Some("sikemux".into());
    chief_sikemux.active_at = Some(10_000);

    let ordered = in_teams_ranked(vec![chief_shop, bakugo, chief_sikemux], &HashMap::new());
    let ids: Vec<&str> = ordered
        .iter()
        .map(|agent| agent.agent_id.as_str())
        .collect();
    assert_eq!(ids, vec!["c-sikemux", "c-shop", "a-bakugo"]);
}

#[test]
fn in_teams_ranked_keeps_child_teammates_stable_on_activity_ticks() {
    let leads = HashMap::from([
        ("w-older".into(), "c-sikemux".into()),
        ("w-newer".into(), "c-sikemux".into()),
    ]);
    let run = |older_active: u64, newer_active: u64, older_status: AgentStatus| {
        let mut chief_shop = agent_shown(
            "c-shop".into(),
            "claude".into(),
            "@Chief shop-web".into(),
            AgentStatus::Blocked,
        );
        chief_shop.active_at = Some(1_000);

        let mut chief_sikemux = agent_shown(
            "c-sikemux".into(),
            "claude".into(),
            "@Chief sikemux".into(),
            AgentStatus::Working,
        );
        chief_sikemux.active_at = Some(10_000);

        let mut older = agent_shown(
            "w-older".into(),
            "claude".into(),
            "Older worker".into(),
            older_status,
        );
        older.started_at = Some(2_000);
        older.active_at = Some(older_active);

        let mut newer = agent_shown(
            "w-newer".into(),
            "claude".into(),
            "Newer worker".into(),
            AgentStatus::Working,
        );
        newer.started_at = Some(3_000);
        newer.active_at = Some(newer_active);

        in_teams_ranked(vec![chief_shop, older, chief_sikemux, newer], &leads)
            .into_iter()
            .map(|agent| agent.agent_id)
            .collect::<Vec<_>>()
    };

    assert_eq!(
        run(50_000, 10_000, AgentStatus::Blocked),
        vec!["c-sikemux", "w-newer", "w-older", "c-shop"]
    );
    assert_eq!(
        run(50_000, 60_000, AgentStatus::Working),
        vec!["c-sikemux", "w-newer", "w-older", "c-shop"]
    );
    assert_eq!(
        run(70_000, 60_000, AgentStatus::Working),
        vec!["c-sikemux", "w-newer", "w-older", "c-shop"]
    );
}

#[test]
fn sign_in_cards_are_not_skipped_as_already_signalled() {
    assert!(!signalled(InboxKind::SignIn));
    assert!(signalled(InboxKind::Permission));
    assert!(signalled(InboxKind::Question));
}

#[tokio::test(flavor = "multi_thread")]
async fn working_chief_blocks_stay_frozen_mid_turn_and_only_reorder_on_discrete_boundaries() {
    use crate::server::activity::{Activity, ActivityCore};
    use crate::server::chat::Origin;
    use sikemux_fold::ChatEventKind;
    use sikemux_wire::protocol::{ChatLaunch, PermissionMode};

    let core = Core::new(Default::default(), None).unwrap();
    let root = tempfile::tempdir().unwrap();
    let make_project = |name: &str| {
        let path = root.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        path
    };
    let shop_dir = make_project("shop-web");
    let sike_dir = make_project("sikemux");
    let bench_dir = make_project("benchnode");

    let shop = crate::server::workspace::add_project(
        &core,
        crate::server::workspace::AddProjectParams::at(shop_dir.clone()),
    )
    .await
    .expect("shop-web");
    let sike = crate::server::workspace::add_project(
        &core,
        crate::server::workspace::AddProjectParams::at(sike_dir.clone()),
    )
    .await
    .expect("sikemux");
    let bench = crate::server::workspace::add_project(
        &core,
        crate::server::workspace::AddProjectParams::at(bench_dir.clone()),
    )
    .await
    .expect("benchnode");

    let register = |id: &str,
                    project_id: &str,
                    cwd: &std::path::Path,
                    title: &str,
                    lead: Option<&str>,
                    resume_id: &str| {
        let mut draft = json!({
            "id": id,
            "provider": "claude",
            "project": project_id,
            "cwd": cwd,
            "title": title,
            "resumeId": resume_id,
            "permissionMode": "auto",
        });
        if let Some(lead) = lead {
            draft["lead"] = json!(lead);
        }
        let map: serde_json::Map<String, Value> = serde_json::from_value(draft).unwrap();
        core.workspaces().put_agent_draft(map).unwrap();
        let launch = ChatLaunch {
            agent_id: id.to_owned(),
            provider: "claude".to_owned(),
            cwd: cwd.to_path_buf(),
            program: PathBuf::from("claude"),
            args: Vec::new(),
            env: BTreeMap::new(),
            mcp_servers: Vec::new(),
            resume_id: Some(resume_id.to_owned()),
            permission_mode: PermissionMode::Auto,
            model: None,
            model_provider: None,
            effort: None,
            account: None,
            fallbacks: Vec::new(),
        };
        let inserted = core
            .chats()
            .insert(&core, launch, Origin::default(), None)
            .expect("insert live chat");
        inserted.chat
    };

    let chief_shop = register("c-shop", &shop.id, &shop_dir, "Chief", None, "sess-c-shop");
    let koshi = register(
        "w-koshi",
        &shop.id,
        &shop_dir,
        "Investigate audio synthesis",
        Some("c-shop"),
        "sess-koshi",
    );
    let chief_sike = register("c-sike", &sike.id, &sike_dir, "Chief", None, "sess-c-sike");
    let thorfinn = register(
        "w-thorfinn",
        &sike.id,
        &sike_dir,
        "Implement Phase 1 Cross-Project",
        Some("c-sike"),
        "sess-thorfinn",
    );
    let bambietta = register(
        "w-bambietta",
        &sike.id,
        &sike_dir,
        "Build HOSTS Sandwich",
        Some("c-sike"),
        "sess-bambietta",
    );
    let chief_bench = register(
        "c-bench",
        &bench.id,
        &bench_dir,
        "Chief",
        None,
        "sess-c-bench",
    );
    let suika = register(
        "w-suika",
        &bench.id,
        &bench_dir,
        "Fable Blank-Slate Art Piece",
        Some("c-bench"),
        "sess-suika",
    );
    let burter = register(
        "w-burter",
        &bench.id,
        &bench_dir,
        "Fable Art-Directed Nodelike",
        Some("c-bench"),
        "sess-burter",
    );

    core.workspaces().set_chief(&shop.id, "c-shop", 1).unwrap();
    core.workspaces().set_chief(&sike.id, "c-sike", 1).unwrap();
    core.workspaces()
        .set_chief(&bench.id, "c-bench", 1)
        .unwrap();

    // Start turns in deterministic order: shop-web oldest, then sikemux, then benchnode.
    koshi.begin_turn();
    chief_sike.begin_turn();
    thorfinn.begin_turn();
    bambietta.begin_turn();
    suika.begin_turn();
    burter.begin_turn();

    let chief_block_order = |view: &sikemux_view::device::DeviceView| -> Vec<String> {
        let mut blocks: Vec<(u64, String)> = [
            ("shop-web", shop.id.as_str()),
            ("sikemux", sike.id.as_str()),
            ("benchnode", bench.id.as_str()),
        ]
        .into_iter()
        .map(|(label, project_id)| {
            let latest = view
                .inbox
                .agents
                .iter()
                .filter(|agent| agent.project.as_deref() == Some(project_id))
                .map(AgentShown::activity_at)
                .max()
                .unwrap_or(0);
            (latest, label.to_owned())
        })
        .collect();
        blocks.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        blocks.into_iter().map(|(_, label)| label).collect()
    };

    let (before, _) = core.build_device_view();
    let initial_agents: Vec<String> = before
        .inbox
        .agents
        .iter()
        .map(|agent| agent.agent_id.clone())
        .collect();
    let initial_actives: Vec<(String, Option<u64>, Option<u64>)> = before
        .inbox
        .agents
        .iter()
        .map(|agent| {
            (
                agent.agent_id.clone(),
                agent.active_at,
                agent.turn.as_ref().map(|turn| turn.since),
            )
        })
        .collect();
    assert_eq!(
        chief_block_order(&before),
        vec!["benchnode", "sikemux", "shop-web"]
    );

    // Wait briefly so wall-clock epoch_ms() moves past the initial boundary timestamps.
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;

    // Hammer mid-turn streaming chunks, tool calls, working heartbeats, active pings,
    // disk mtime rescans, and opening/viewing chats across all 3 projects.
    core.workspaces().set_recent(
        vec![sikemux_workspace::server::workspace::saved_chat(
            String::new(),
            sikemux_agents::sessions::recent::RecentSession {
                agent: "claude",
                id: "sess-koshi".into(),
                title: "Investigate audio synthesis".into(),
                mtime: u64::MAX / 4_000,
                project: shop_dir.to_string_lossy().into_owned(),
                cwd: Some(shop_dir.to_string_lossy().into_owned()),
                said: None,
            },
        )],
        HashMap::new(),
        HashMap::new(),
    );
    let chunk = json!({
        "update": {
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": "working..." }
        }
    });
    for _ in 0..3 {
        koshi.emit(ChatEventKind::SessionUpdate, chunk.clone());
        core.seen().used_tool("w-koshi");
        core.note_activity("w-koshi", Activity::Working);
        core.seen().active("c-shop");
        core.seen()
            .show(1, ["c-shop".to_owned(), "w-koshi".to_owned()], true);

        thorfinn.emit(ChatEventKind::SessionUpdate, chunk.clone());
        core.seen().used_tool("w-thorfinn");
        core.note_activity("w-thorfinn", Activity::Working);
        core.seen().active("c-sike");

        suika.emit(ChatEventKind::SessionUpdate, chunk.clone());
        core.seen().used_tool("w-suika");
        core.note_activity("w-suika", Activity::Working);
        core.seen().active("c-bench");

        let (during, _) = core.build_device_view();
        let during_agents: Vec<String> = during
            .inbox
            .agents
            .iter()
            .map(|agent| agent.agent_id.clone())
            .collect();
        let during_actives: Vec<(String, Option<u64>, Option<u64>)> = during
            .inbox
            .agents
            .iter()
            .map(|agent| {
                (
                    agent.agent_id.clone(),
                    agent.active_at,
                    agent.turn.as_ref().map(|turn| turn.since),
                )
            })
            .collect();
        assert_eq!(
            chief_block_order(&during),
            vec!["benchnode", "sikemux", "shop-web"],
            "mid-turn streaming, tool calls, heartbeats, and viewing must not reorder @Chief blocks"
        );
        assert_eq!(during_agents, initial_agents);
        assert_eq!(during_actives, initial_actives);
    }

    // Discrete boundary #1: @Koshi finishes its turn -> @Chief shop-web moves to #1.
    core.note_activity("w-koshi", Activity::Finished { cancelled: false });
    let (after_finish, _) = core.build_device_view();
    assert_eq!(
        chief_block_order(&after_finish),
        vec!["shop-web", "benchnode", "sikemux"]
    );

    // Discrete boundary #2: person writes to @Chief sikemux -> @Chief sikemux moves to #1.
    core.seen().person_wrote("c-sike");
    let (after_wrote, _) = core.build_device_view();
    assert_eq!(
        chief_block_order(&after_wrote),
        vec!["sikemux", "shop-web", "benchnode"]
    );

    // Discrete boundary #3: @Suika asks / needs you -> @Chief benchnode moves to #1.
    core.note_activity("w-suika", Activity::NeedsYou);
    let (after_ask, _) = core.build_device_view();
    assert_eq!(
        chief_block_order(&after_ask),
        vec!["benchnode", "sikemux", "shop-web"]
    );

    // Discrete boundary #4: @Chief shop-web starts a new turn -> @Chief shop-web moves to #1.
    chief_shop.begin_turn();
    let (after_start, _) = core.build_device_view();
    assert_eq!(
        chief_block_order(&after_start),
        vec!["shop-web", "benchnode", "sikemux"]
    );

    // Suppress unused binding warning for burter while keeping it live in the team.
    let _ = (&chief_bench, &bambietta, &burter);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_on_another_host_is_listed_under_its_projects_id_not_its_folder() {
    use crate::server::hosts::team::{Foreign, Role};
    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let project = crate::server::workspace::add_project(
        &core,
        crate::server::workspace::AddProjectParams::at(dir.path().to_owned()),
    )
    .await
    .expect("the project");
    let worker = Foreign {
        agent_id: "agent-reo".into(),
        host: "temple".into(),
        name: "Reo".into(),
        cli: "antigravity".into(),
        project: project.path.to_string_lossy().into_owned(),
        parent: Some("agent-chief".into()),
        role: Role::Worker,
        status: AgentStatus::Working,
        said: None,
        active_at: None,
        last_heard: None,
        repo: None,
        remote_only: false,
        landed: None,
        landed_head: None,
        branch: None,
        pending: None,
        permission_mode: None,
    };
    let shown = foreign_shown(&core, &worker);
    assert_eq!(shown.project.as_deref(), Some(project.id.as_str()));
    assert_eq!(shown.project_name.as_deref(), Some(project.name.as_str()));
}

#[tokio::test(flavor = "multi_thread")]
async fn linked_host_claude_worker_preserves_spawn_and_live_titles_and_buddy_mark() {
    use crate::server::chat::Origin;
    use crate::server::names::Adopted;
    use sikemux_fold::ChatEventKind;
    use sikemux_wire::protocol::{ChatLaunch, PermissionMode};
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    let temple = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mirror_cwd = dir
        .path()
        .join("host-projects")
        .join("sikemux-7d3a71928ea0.worktrees")
        .join("lillie");
    std::fs::create_dir_all(&mirror_cwd).unwrap();

    let explicit_title = "Markdown Artifact Selection Hug And Add To Chat Tooltip";
    temple.names().adopt(
        Adopted {
            agent_id: "agent-lillie",
            name: "Lillie",
            project: mirror_cwd.to_string_lossy().into_owned(),
            parent: Some("agent-chief"),
            provider: "claude",
            reports: true,
            task: Some(explicit_title),
        },
        std::collections::HashSet::new(),
    );
    let launch = ChatLaunch {
        agent_id: "agent-lillie".to_owned(),
        provider: "claude".to_owned(),
        cwd: mirror_cwd,
        program: PathBuf::from("claude"),
        args: Vec::new(),
        env: BTreeMap::new(),
        mcp_servers: Vec::new(),
        resume_id: None,
        permission_mode: PermissionMode::Auto,
        model: None,
        model_provider: None,
        effort: None,
        account: None,
        fallbacks: Vec::new(),
    };
    temple
        .workspaces()
        .note_begun(&launch, Some("agent-chief"), None);
    assert!(
        temple.workspaces().agent("agent-lillie").is_none(),
        "remote worker in host mirror must not create a local WorkspaceAgent record"
    );

    let inserted = temple
        .chats()
        .insert(
            &temple,
            launch,
            Origin {
                started_by: Some("agent-chief".to_owned()),
                launcher: None,
            },
            None,
        )
        .expect("insert remote worker chat");
    inserted.chat.feed.set_title(explicit_title);
    crate::server::workspace::retitle(
        &temple,
        "agent-lillie",
        Some(explicit_title.to_owned()),
        false,
    );

    let (chats, sessions) = temple.ranked_infos();
    let inbox = view(&temple, &chats, &sessions);
    let lillie = inbox
        .agents
        .iter()
        .find(|agent| agent.agent_id == "agent-lillie")
        .expect("lillie row in remote host inbox");
    assert!(lillie.titled);
    assert_eq!(lillie.title, explicit_title);
    assert_eq!(lillie.face, temple.faces().of_closed("agent-lillie"));
    assert!(lillie.face.is_some());

    let live_title = "Updated Claude Session Title";
    inserted.chat.feed.emit(
        ChatEventKind::SessionUpdate,
        json!({ "update": sikemux_fold::update::session_title(live_title) }),
    );
    crate::server::workspace::retitle(&temple, "agent-lillie", Some(live_title.to_owned()), false);

    let (chats, sessions) = temple.ranked_infos();
    let inbox = view(&temple, &chats, &sessions);
    let lillie = inbox
        .agents
        .iter()
        .find(|agent| agent.agent_id == "agent-lillie")
        .expect("lillie row after live title update");
    assert!(lillie.titled);
    assert_eq!(lillie.title, live_title);
    assert_eq!(
        temple.names().task("agent-lillie").as_deref(),
        Some(live_title)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn foreign_shown_surfaces_spawn_title_and_buddy_mark_and_respects_face_style() {
    use crate::server::faces::FaceStyleChange;
    use crate::server::hosts::team::{Foreign, Role, Said};
    use crate::server::names::Adopted;
    use sikemux_view::workspace::AgentFace;

    let throne = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let project = crate::server::workspace::add_project(
        &throne,
        crate::server::workspace::AddProjectParams::at(dir.path().to_owned()),
    )
    .await
    .expect("the project");

    let spawn_title = "Tab Bar Plus Popover And Direct New Chat";
    throne.names().adopt(
        Adopted {
            agent_id: "agent-ging",
            name: "Ging",
            project: project.path.to_string_lossy().into_owned(),
            parent: Some("agent-chief"),
            provider: "claude",
            reports: true,
            task: Some(spawn_title),
        },
        std::collections::HashSet::new(),
    );

    let mut worker = Foreign {
        agent_id: "agent-ging".into(),
        host: "temple".into(),
        name: "Ging".into(),
        cli: "claude".into(),
        project: project.path.to_string_lossy().into_owned(),
        parent: Some("agent-chief".into()),
        role: Role::Worker,
        status: AgentStatus::Starting,
        said: None,
        active_at: None,
        last_heard: None,
        repo: None,
        remote_only: false,
        landed: None,
        landed_head: None,
        branch: None,
        pending: None,
        permission_mode: None,
    };

    let starting = foreign_shown(&throne, &worker);
    assert!(starting.titled);
    assert_eq!(starting.title, spawn_title);
    assert_eq!(starting.face, throne.faces().of_closed("agent-ging"));
    assert!(starting.face.is_some());

    let mut untitled_remote = agent_shown(
        "agent-ging".into(),
        "claude".into(),
        "New Claude chat".into(),
        AgentStatus::Working,
    );
    untitled_remote.name = Some("Ging".into());
    worker.said = Some(Said {
        shown: untitled_remote,
        items: Vec::new(),
        attentions: Vec::new(),
    });
    let fallback = foreign_shown(&throne, &worker);
    assert!(fallback.titled);
    assert_eq!(fallback.title, spawn_title);
    assert_eq!(fallback.face, throne.faces().of_closed("agent-ging"));
    assert!(fallback.face.is_some());

    let custom_face = AgentFace {
        pack: "glow".into(),
        shape: "mochi".into(),
        color: 2,
        view_box: "0 0 24 24".into(),
    };
    let mut live_remote = agent_shown(
        "agent-ging".into(),
        "claude".into(),
        "Live Popover Title".into(),
        AgentStatus::Working,
    );
    live_remote.titled = true;
    live_remote.name = Some("Ging".into());
    live_remote.face = Some(custom_face.clone());
    worker.said = Some(Said {
        shown: live_remote,
        items: Vec::new(),
        attentions: Vec::new(),
    });
    let live = foreign_shown(&throne, &worker);
    assert!(live.titled);
    assert_eq!(live.title, "Live Popover Title");
    assert_eq!(live.face, Some(custom_face));

    throne
        .faces()
        .set_style(FaceStyleChange {
            on: Some(false),
            ..FaceStyleChange::default()
        })
        .expect("disable faces");
    let faces_off = foreign_shown(&throne, &worker);
    assert_eq!(faces_off.face, None);
}
