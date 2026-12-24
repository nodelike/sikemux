use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{json, Map, Value};
use sikemux_calls::board::BoardAddParams;
use sikemux_calls::memory::{MemoryAddParams, MemoryParams, NewMemory};
use sikemux_calls::triggers::{AddTriggerParams, TriggerOn, TriggerWakes};
use sikemux_calls::workspace::{AddProjectParams, RenameProjectParams};
use sikemux_view::layout::{At, OpenTab, Pane, PaneKind};
use sikemux_view::memory::Store;
use sikemux_view::prefs::PreferenceChange;
use sikemux_wire::protocol::{BuildIdentity, ChatLaunch, PermissionMode};

use crate::git::Git;
use crate::server::access::Peer;
use crate::server::board;
use crate::server::chat;
use crate::server::chat_state::ChatParts;
use crate::server::harness::page_index::Shown;
use crate::server::layout;
use crate::server::memory;
use crate::server::names::Starting;
use crate::server::parts::{PartCore, Parts};
use crate::server::rename_project;
use crate::server::repo_state::RepoParts;
use crate::server::triggers;
use crate::server::workspace;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::worktree;
use crate::server::{Core, ServerCore};
use crate::sessions::claude::claude_project_dir;

fn init_git_repo(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("README.md"), "# demo\n").unwrap();
    for args in [
        &["init", "-q"][..],
        &["config", "user.name", "Tester"],
        &["config", "user.email", "tester@example.com"],
        &["add", "README.md"],
        &["commit", "-q", "-m", "initial"],
    ] {
        Git::quick(dir).trimmed(args).unwrap();
    }
}

fn add_workspace_agent(
    core: &Core,
    project_id: &str,
    id: &str,
    provider: &str,
    cwd: &Path,
    resume_id: Option<&str>,
) {
    let mut map: Map<String, Value> = serde_json::from_value(json!({
        "id": id,
        "project": project_id,
        "provider": provider,
        "cwd": cwd,
        "permissionMode": "workspace-write",
        "title": format!("{provider} agent"),
    }))
    .unwrap();
    if let Some(resume) = resume_id {
        map.insert("resumeId".into(), Value::String(resume.to_owned()));
    }
    core.workspaces().put_agent_draft(map).unwrap();
}

fn test_launch(agent_id: &str, provider: &str, cwd: &Path, resume_id: Option<&str>) -> ChatLaunch {
    ChatLaunch {
        agent_id: agent_id.to_owned(),
        provider: provider.to_owned(),
        cwd: cwd.to_path_buf(),
        program: PathBuf::from(provider),
        args: Vec::new(),
        env: BTreeMap::new(),
        mcp_servers: Vec::new(),
        resume_id: resume_id.map(str::to_owned),
        permission_mode: PermissionMode::default(),
        model: None,
        model_provider: None,
        effort: None,
        account: None,
        fallbacks: Vec::new(),
    }
}

fn board_add_params(project: &str, title: &str) -> BoardAddParams {
    BoardAddParams {
        project: project.to_owned(),
        title: title.to_owned(),
        details: None,
        acceptance: None,
        promise: None,
        asserts: Vec::new(),
        parent: None,
        depends_on: Vec::new(),
        ticket: None,
        owner: None,
        lifecycle: None,
    }
}

fn has_memory_rule(view: &sikemux_view::memory::MemoryView, needle: &str) -> bool {
    view.stores
        .iter()
        .flat_map(|store| store.rules.iter())
        .any(|rule| rule.rule.text.contains(needle))
}

fn real_tempdir() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(tmp.path()).unwrap();
    (tmp, root)
}

#[tokio::test]
async fn rename_git_project_migrates_disk_worktrees_stores_and_harnesses() {
    let (_tmp, root) = real_tempdir();
    let data_dir = root.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let old_repo = root.join("alpha-repo");
    let new_repo = root.join("beta-repo");
    init_git_repo(&old_repo);

    let (_branch, old_wt_path) = worktree::cut(&old_repo, "feat/rename-check", "HEAD").unwrap();
    assert!(old_wt_path.is_dir());

    let core = Arc::new(Core::new(BuildIdentity::default(), Some(&data_dir)).unwrap());
    let project = workspace::add_project(
        &core,
        AddProjectParams {
            path: old_repo.clone(),
            name: None,
            id: None,
            space: None,
        },
    )
    .await
    .unwrap();
    let old_str = old_repo.to_string_lossy().into_owned();
    let new_str = new_repo.to_string_lossy().into_owned();
    let old_id = project.id.clone();

    memory::person_add(
        &core,
        Peer::App,
        MemoryAddParams {
            project: old_str.clone(),
            entry: NewMemory::Rule {
                text: "Always keep rename atomic.".into(),
                goal: None,
                sensitive: false,
                store: Store::Project,
                pinned: false,
                supersedes: None,
            },
        },
    )
    .await
    .unwrap();

    board::person_add(&core, board_add_params(&old_str, "Ship folder rename"))
        .await
        .unwrap();

    core.harness()
        .page_index
        .add(&Shown {
            id: "page-rename-1".into(),
            title: "Audit".into(),
            project: old_str.clone(),
            agent: "agent-opencode".into(),
            name: "Goku".into(),
            ask: None,
        })
        .unwrap();

    let _ = core.activity_log().summary(0, None, None);
    {
        let db = rusqlite::Connection::open(data_dir.join("activity.sqlite3")).unwrap();
        db.execute(
            "INSERT INTO launches (at_ms, agent, project, transport, resumed) VALUES (1000, 'claude', ?1, 'chat', 0)",
            rusqlite::params![&old_str],
        )
        .unwrap();
        db.execute(
            "INSERT INTO turns (started_ms, ended_ms, agent, project) VALUES (1000, 2000, 'claude', ?1)",
            rusqlite::params![&old_str],
        )
        .unwrap();
    }

    triggers::add_own(
        &core,
        AddTriggerParams {
            title: Some("Nightly check".into()),
            prompt: "Run checks".into(),
            when: TriggerOn::Every { seconds: 3600 },
            wakes: TriggerWakes::Project {
                project: old_str.clone(),
            },
        },
    )
    .await
    .unwrap();

    core.drafts()
        .set(&format!("git:{old_str}"), "wip commit msg".into(), None)
        .unwrap();

    core.preferences()
        .change(PreferenceChange::AgentWorktreeDefaults(BTreeMap::from([(
            old_str.clone(),
            true,
        )])));
    core.preferences()
        .change(PreferenceChange::LanguageServerTrust(BTreeMap::from([(
            old_str.clone(),
            true,
        )])));
    core.preferences()
        .change(PreferenceChange::ProjectBrowserProfiles(BTreeMap::from([
            (
                old_str.clone(),
                sikemux_view::browser_profiles::DEFAULT_PROFILE_ID.into(),
            ),
        ])));

    layout::open_tab(
        &core,
        OpenTab::new(At::project(&old_id), PaneKind::ProjectSettings, &old_str),
    )
    .unwrap();
    layout::open_tab(
        &core,
        OpenTab::new(At::project(&old_id), PaneKind::Files, &old_str),
    )
    .unwrap();

    add_workspace_agent(
        &core,
        &old_id,
        "agent-opencode",
        "opencode",
        &old_repo,
        Some("oc-session-123"),
    );
    let _ = core.names().give(
        Starting {
            agent_id: "agent-opencode",
            project: old_str.clone(),
            provider: Some("opencode"),
            resume_id: Some("oc-session-123"),
        },
        HashSet::from(["agent-opencode".to_owned()]),
    );
    let inserted = core
        .chats()
        .insert(
            &core,
            test_launch(
                "agent-opencode",
                "opencode",
                &old_repo,
                Some("oc-session-123"),
            ),
            chat::Origin::default(),
            None,
        )
        .unwrap();
    inserted.chat.feed.emit(
        chat::ChatEventKind::Prompt,
        json!({ "text": "Keep this history intact" }),
    );
    let feed_id = inserted.chat.feed.id().to_owned();

    add_workspace_agent(&core, &old_id, "agent-wt", "claude", &old_wt_path, None);

    core.ports()
        .blocks
        .reserve(
            &old_repo,
            &old_wt_path,
            "feat/rename-check",
            |_| false,
            |_| true,
        )
        .unwrap();

    let old_identity = core
        .workspaces()
        .project_info(&old_id)
        .unwrap()
        .identity
        .clone();
    let result = rename_project::rename(
        &core,
        RenameProjectParams {
            project_id: Some(old_id.clone()),
            new_name: Some("beta-repo".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    assert!(!old_repo.exists());
    assert!(new_repo.is_dir());
    let new_wt_root = root.join("beta-repo.worktrees");
    assert!(new_wt_root.is_dir());
    assert_eq!(result.worktrees_moved, 1);
    let moved_wt = new_wt_root.join(old_wt_path.file_name().unwrap());
    assert!(moved_wt.is_dir());
    assert!(Git::quick(&moved_wt)
        .trimmed(&["status", "--short"])
        .is_ok());

    let root_commit = Git::quick(&new_repo)
        .trimmed(&["rev-list", "--max-parents=0", "HEAD"])
        .unwrap();
    assert_eq!(result.project.id, old_id);
    assert!(
        result.project.identity == old_identity
            || result.project.identity.as_deref() == Some(root_commit.as_str()),
        "unexpected identity after git rename: {:?} (before: {:?}, root: {root_commit})",
        result.project.identity,
        old_identity
    );
    assert_eq!(result.project.path, new_repo);
    assert_eq!(result.project.name, "beta-repo");
    assert_eq!(result.agents_rotated, 1);

    let wt_agent = core.workspaces().agent("agent-wt").unwrap();
    assert_eq!(wt_agent.cwd, moved_wt);

    let oc_agent = core.workspaces().agent("agent-opencode").unwrap();
    assert_eq!(oc_agent.cwd, new_repo);
    assert_eq!(oc_agent.resume_id, None);
    assert!(core.chats().handoffs.has_pending("agent-opencode"));
    assert!(core.chats().sessions.is_relocated("agent-opencode"));
    let resting_feed = core.chats().heard("agent-opencode").unwrap();
    assert_eq!(resting_feed.id(), feed_id);
    let shelved = core.chats().shelf.get("agent-opencode").unwrap();
    assert_eq!(shelved.cwd, new_repo);

    let mem_view = memory::person_view(
        &core,
        Peer::App,
        MemoryParams {
            project: new_str.clone(),
        },
    )
    .await
    .unwrap();
    assert!(has_memory_rule(&mem_view, "Always keep rename atomic"));

    let board_view = board::project_view(&core, &new_str);
    assert!(board_view
        .cards
        .iter()
        .any(|card| card.title == "Ship folder rename"));

    let pages = core
        .harness()
        .page_index
        .list(&[], Some(&new_str), &HashSet::new(), 50)
        .unwrap();
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].id, "page-rename-1");

    {
        let db = rusqlite::Connection::open(data_dir.join("activity.sqlite3")).unwrap();
        let count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM launches WHERE project = ?1",
                rusqlite::params![&new_str],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
        let turns: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM turns WHERE project = ?1",
                rusqlite::params![&new_str],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(turns, 1);
    }

    assert_eq!(core.triggers().on_board(&new_str).len(), 1);
    assert!(core.triggers().on_board(&old_str).is_empty());

    let drafts_map = core.drafts().get(None);
    assert_eq!(
        drafts_map
            .get(&format!("git:{new_str}"))
            .map(|d| d.text.as_str()),
        Some("wip commit msg")
    );
    assert!(!drafts_map.contains_key(&format!("git:{old_str}")));

    let prefs = core.preferences().get();
    assert_eq!(prefs.agent_worktree_defaults.get(&new_str), Some(&true));
    assert_eq!(prefs.language_server_trust.get(&new_str), Some(&true));
    assert_eq!(
        prefs
            .project_browser_profiles
            .get(&new_str)
            .map(String::as_str),
        Some(sikemux_view::browser_profiles::DEFAULT_PROFILE_ID)
    );

    let strip = layout::view(&core, &core.workspaces().view(), &[], None);
    let project_strip = strip.projects.get(&old_id).unwrap();
    assert!(project_strip.tabs.iter().any(|tab| matches!(
        &tab.pane,
        Pane::View { kind: PaneKind::ProjectSettings, target, .. } if target == &new_str
    )));

    assert!(core.ports().blocks.of(&moved_wt).is_some());
    assert!(core.ports().blocks.of(&old_wt_path).is_none());

    core.flush_parts();
    drop(core);

    let reloaded = Arc::new(Core::new(BuildIdentity::default(), Some(&data_dir)).unwrap());
    memory::rekey(&reloaded, &[]);
    board::rekey(&reloaded);
    let reloaded_project = reloaded.workspaces().project_info(&old_id).unwrap();
    assert_eq!(reloaded_project.path, new_repo);
    assert!(
        reloaded_project.identity == result.project.identity
            || reloaded_project.identity.as_deref() == Some(root_commit.as_str())
    );
    let reloaded_mem = memory::person_view(
        &reloaded,
        Peer::App,
        MemoryParams {
            project: new_str.clone(),
        },
    )
    .await
    .unwrap();
    assert!(has_memory_rule(&reloaded_mem, "Always keep rename atomic"));
    let reloaded_board = board::project_view(&reloaded, &new_str);
    assert!(reloaded_board
        .cards
        .iter()
        .any(|card| card.title == "Ship folder rename"));
    assert!(reloaded.chats().sessions.is_relocated("agent-opencode"));
    assert!(reloaded.chats().handoffs.has_pending("agent-opencode"));
}

#[tokio::test]
async fn rename_non_git_folder_preserves_ws_identity_memory_and_board() {
    let (_tmp, root) = real_tempdir();
    let data_dir = root.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let old_dir = root.join("notes-old");
    let new_dir = root.join("notes-new");
    std::fs::create_dir_all(&old_dir).unwrap();
    std::fs::write(old_dir.join("todo.txt"), "hello").unwrap();

    let core = Arc::new(Core::new(BuildIdentity::default(), Some(&data_dir)).unwrap());
    let project = workspace::add_project(
        &core,
        AddProjectParams {
            path: old_dir.clone(),
            name: None,
            id: None,
            space: None,
        },
    )
    .await
    .unwrap();
    let ws_identity = project.identity.clone().unwrap();
    assert!(sikemux_view::workspace::is_workspace_identity(&ws_identity));

    let old_str = old_dir.to_string_lossy().into_owned();
    let new_str = new_dir.to_string_lossy().into_owned();
    memory::person_add(
        &core,
        Peer::App,
        MemoryAddParams {
            project: old_str.clone(),
            entry: NewMemory::Rule {
                text: "Non-git rule stays put.".into(),
                goal: None,
                sensitive: false,
                store: Store::Project,
                pinned: false,
                supersedes: None,
            },
        },
    )
    .await
    .unwrap();
    board::person_add(&core, board_add_params(&old_str, "Non-git card"))
        .await
        .unwrap();

    let res = rename_project::rename(
        &core,
        RenameProjectParams {
            old_path: Some(old_dir.clone()),
            new_name: Some("notes-new".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    assert_eq!(res.project.identity.as_deref(), Some(ws_identity.as_str()));
    assert_eq!(res.project.path, new_dir);
    assert!(new_dir.join("todo.txt").is_file());
    assert!(!old_dir.exists());

    let mem = memory::person_view(
        &core,
        Peer::App,
        MemoryParams {
            project: new_str.clone(),
        },
    )
    .await
    .unwrap();
    assert!(has_memory_rule(&mem, "Non-git rule stays put"));
    let b = board::project_view(&core, &new_str);
    assert!(b.cards.iter().any(|card| card.title == "Non-git card"));
}

#[tokio::test]
async fn rename_refuses_invalid_names_collisions_and_running_agents() {
    let (_tmp, root) = real_tempdir();
    let data_dir = root.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let folder = root.join("proj-a");
    let taken = root.join("proj-taken");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::create_dir_all(&taken).unwrap();

    let core = Arc::new(Core::new(BuildIdentity::default(), Some(&data_dir)).unwrap());
    let project = workspace::add_project(
        &core,
        AddProjectParams {
            path: folder.clone(),
            name: None,
            id: None,
            space: None,
        },
    )
    .await
    .unwrap();

    for bad in ["", "   ", ".", "..", "a/b", "a\\b", "bad\x00name"] {
        let err = rename_project::rename(
            &core,
            RenameProjectParams {
                project_id: Some(project.id.clone()),
                new_name: Some(bad.into()),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
        assert!(!err.message.is_empty(), "expected refusal for {bad:?}");
    }

    let collision = rename_project::rename(
        &core,
        RenameProjectParams {
            project_id: Some(project.id.clone()),
            new_name: Some("proj-taken".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap_err();
    assert!(
        collision.message.contains("already exists"),
        "unexpected collision error: {}",
        collision.message
    );

    let old_str = folder.to_string_lossy().into_owned();
    add_workspace_agent(&core, &project.id, "agent-busy", "claude", &folder, None);
    let (named, _) = core.names().give(
        Starting {
            agent_id: "agent-busy",
            project: old_str,
            provider: Some("claude"),
            resume_id: None,
        },
        HashSet::from(["agent-busy".to_owned()]),
    );
    let inserted = core
        .chats()
        .insert(
            &core,
            test_launch("agent-busy", "claude", &folder, None),
            chat::Origin::default(),
            None,
        )
        .unwrap();
    inserted.chat.start_prompted();
    inserted.chat.begin_turn();

    let busy_err = rename_project::rename(
        &core,
        RenameProjectParams {
            project_id: Some(project.id.clone()),
            new_name: Some("proj-b".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap_err();
    assert!(
        busy_err.message.contains(&format!("@{}", named.name)),
        "expected running agent name @{} in refusal, got: {}",
        named.name,
        busy_err.message
    );
    assert!(folder.is_dir());
    assert!(!root.join("proj-b").exists());
}

#[tokio::test]
async fn rename_already_moved_recovers_external_mv_and_repairs_worktrees() {
    let (_tmp, root) = real_tempdir();
    let data_dir = root.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let old_repo = root.join("ext-old");
    let new_repo = root.join("ext-new");
    init_git_repo(&old_repo);
    let (_branch, old_wt) = worktree::cut(&old_repo, "feat/external", "HEAD").unwrap();

    let core = Arc::new(Core::new(BuildIdentity::default(), Some(&data_dir)).unwrap());
    let project = workspace::add_project(
        &core,
        AddProjectParams {
            path: old_repo.clone(),
            name: None,
            id: None,
            space: None,
        },
    )
    .await
    .unwrap();
    let old_str = old_repo.to_string_lossy().into_owned();
    let new_str = new_repo.to_string_lossy().into_owned();

    core.drafts()
        .set(&format!("git:{old_str}"), "external draft".into(), None)
        .unwrap();
    board::person_add(&core, board_add_params(&old_str, "Recovered card"))
        .await
        .unwrap();

    let premature = rename_project::rename(
        &core,
        RenameProjectParams {
            project_id: Some(project.id.clone()),
            new_path: Some(new_repo.clone()),
            already_moved: true,
            ..Default::default()
        },
    )
    .await;
    assert!(premature.is_err());

    std::fs::rename(&old_repo, &new_repo).unwrap();

    let recovered = rename_project::rename(
        &core,
        RenameProjectParams {
            project_id: Some(project.id.clone()),
            new_path: Some(new_repo.clone()),
            already_moved: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();

    assert_eq!(recovered.project.path, new_repo);
    assert_eq!(recovered.worktrees_moved, 1);
    let moved_wt = root
        .join("ext-new.worktrees")
        .join(old_wt.file_name().unwrap());
    assert!(moved_wt.is_dir());
    assert!(Git::quick(&moved_wt)
        .trimmed(&["status", "--short"])
        .is_ok());

    let drafts_map = core.drafts().get(None);
    assert_eq!(
        drafts_map
            .get(&format!("git:{new_str}"))
            .map(|d| d.text.as_str()),
        Some("external draft")
    );
    let b = board::project_view(&core, &new_str);
    assert!(b.cards.iter().any(|card| card.title == "Recovered card"));
}

#[tokio::test]
async fn rename_relocates_claude_session_transcript_file() {
    let (_tmp, root) = real_tempdir();
    let data_dir = root.join("data");
    let claude_cfg = root.join("claude-cfg");
    let old_dir = root.join("claude-old");
    let new_dir = root.join("claude-new");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&claude_cfg).unwrap();
    std::fs::create_dir_all(&old_dir).unwrap();

    let session_id = "11111111-2222-3333-4444-555555555555";
    let old_claude_dir = claude_project_dir(&claude_cfg, &old_dir.to_string_lossy());
    std::fs::create_dir_all(&old_claude_dir).unwrap();
    let old_transcript = old_claude_dir.join(format!("{session_id}.jsonl"));
    std::fs::write(
        &old_transcript,
        format!(
            "{{\"cwd\":\"{}\",\"sessionId\":\"{session_id}\"}}\n",
            old_dir.display()
        ),
    )
    .unwrap();

    let core = Arc::new(Core::new(BuildIdentity::default(), Some(&data_dir)).unwrap());
    let project = workspace::add_project(
        &core,
        AddProjectParams {
            path: old_dir.clone(),
            name: None,
            id: None,
            space: None,
        },
    )
    .await
    .unwrap();

    add_workspace_agent(
        &core,
        &project.id,
        "agent-claude",
        "claude",
        &old_dir,
        Some(session_id),
    );
    let mut launch = test_launch("agent-claude", "claude", &old_dir, Some(session_id));
    launch.env.insert(
        "CLAUDE_CONFIG_DIR".into(),
        claude_cfg.to_string_lossy().into_owned(),
    );
    let _inserted = core
        .chats()
        .insert(&core, launch, chat::Origin::default(), None)
        .unwrap();

    let res = rename_project::rename(
        &core,
        RenameProjectParams {
            project_id: Some(project.id.clone()),
            new_name: Some("claude-new".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    assert_eq!(res.sessions_relocated, 1);
    let new_claude_dir = claude_project_dir(&claude_cfg, &new_dir.to_string_lossy());
    assert!(new_claude_dir.join(format!("{session_id}.jsonl")).is_file());
    assert_eq!(
        core.workspaces()
            .agent("agent-claude")
            .unwrap()
            .resume_id
            .as_deref(),
        Some(session_id)
    );
}
