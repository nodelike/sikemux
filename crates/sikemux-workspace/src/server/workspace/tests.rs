use super::*;

const PROJECT_PATH: &str = if cfg!(windows) {
    r"C:\Users\me\sikemux"
} else {
    "/Users/me/sikemux"
};

fn launcher() -> Launcher {
    Launcher {
        id: "claude:work".into(),
        label: "Claude Code (work)".into(),
        agent: AgentSpec {
            config_path: Some("/Users/me/.claude-work".into()),
            ..AgentSpec::new("claude")
        },
        permission_mode: PermissionMode::Bypass,
        status: None,
        program: Some("/usr/local/bin/claude".into()),
    }
}

fn offer(workspaces: &Workspaces, launchers: Vec<Launcher>) {
    let project = project();
    workspaces
        .add_project(project.path, Some(project.name), Some(project.id), None)
        .unwrap();
    workspaces.set_launchers(launchers);
}

fn launch(workspaces: &Workspaces, choice: ChatChoice) -> CoreResult<ChatLaunch> {
    let launcher = workspaces.launcher(&choice.launcher)?;
    let cwd = workspaces.project_path(&choice.project)?;
    let program = launcher.program.clone().unwrap_or_default();
    let mut launch = workspaces.chat_launch(&launcher, program, &cwd, None, None)?;
    launch.resume_id = choice.resume_id;
    launch.model = choice.model;
    Ok(launch)
}

fn project() -> ProjectInfo {
    ProjectInfo {
        id: "sess-1".into(),
        name: "sikemux".into(),
        path: PROJECT_PATH.into(),
        pinned: false,
        added_at: 0,
        space: None,
        space_parent: None,
        space_followed: false,
        space_unassigned: false,
        code_hosts: Default::default(),
        identity: None,
        repos: Vec::new(),
        attached_folders: Vec::new(),
        copies: Vec::new(),
        git: None,
        launcher: None,
        code_host: None,
        worktree_default: false,
        saved_chats: BTreeMap::new(),
        chief: None,
        chief_count: 0,
        chief_home: None,
        agents: 0,
        standing: Default::default(),
        calls: 0,
        cloning: None,
        shared: None,
        browser_profile: None,
        space_home: false,
        execution_lease: None,
        work_badge: None,
        org_project: None,
        org_match_hint: None,
        org_affinity: None,
        permission_policy: None,
        kept_separate: Vec::new(),
    }
}

fn choice() -> ChatChoice {
    ChatChoice {
        launcher: "claude:work".into(),
        project: "sess-1".into(),
        permission_mode: None,
        model: Some("opus".into()),
        effort: None,
        resume_id: None,
        cwd: None,
        title: None,
        terminal: false,
    }
}

fn recent(session_id: &str, cwd: &str) -> Recent {
    Recent {
        launcher: "claude:work".into(),
        provider: "claude".into(),
        session_id: session_id.into(),
        title: "Fix the login flake".into(),
        project: cwd.into(),
        cwd: cwd.into(),
        active_at: 1_000,
    }
}

fn resuming(recent: &str) -> ResumeChoice {
    ResumeChoice {
        recent: recent.into(),
        permission_mode: None,
        model: None,
        effort: None,
    }
}

#[test]
fn a_device_sees_launchers_without_their_program_or_environment() {
    let workspaces = Workspaces::new(None, None);
    offer(&workspaces, vec![launcher()]);
    let shown = serde_json::to_string(&workspaces.view()).unwrap();
    assert!(shown.contains("Claude Code (work)"));
    assert!(!shown.contains("/usr/local/bin/claude"));
    assert!(!shown.contains(".claude-work"));
}

#[test]
fn a_device_sees_whether_each_launcher_is_signed_in() {
    let workspaces = Workspaces::new(None, None);
    let signed_out = Launcher {
        status: Some(AgentStatus::signed_out()),
        ..launcher()
    };
    offer(&workspaces, vec![signed_out]);
    let view = workspaces.view();
    assert_eq!(view.launchers[0].status.as_deref(), Some("signedOut"));
    offer(&workspaces, vec![launcher()]);
    let shown = serde_json::to_value(workspaces.view()).unwrap();
    assert!(shown["launchers"][0].get("status").is_none());
}

#[test]
fn a_chat_starts_in_the_project_with_the_launcher_and_its_account() {
    let workspaces = Workspaces::new(None, None);
    offer(&workspaces, vec![launcher()]);
    let launch = launch(&workspaces, choice()).unwrap();
    assert_eq!(launch.cwd, PathBuf::from(PROJECT_PATH));
    assert_eq!(launch.program, PathBuf::from("/usr/local/bin/claude"));
    assert_eq!(launch.permission_mode, PermissionMode::Bypass);
    assert_eq!(launch.model.as_deref(), Some("opus"));
    assert_eq!(
        launch.env.get("CLAUDE_CONFIG_DIR").map(String::as_str),
        Some("/Users/me/.claude-work")
    );
}

#[test]
fn a_worker_cut_from_another_repo_stays_in_its_leads_project() {
    let workspaces = Workspaces::new(None, None);
    offer(&workspaces, vec![launcher()]);
    let home = Path::new(PROJECT_PATH).parent().unwrap().to_owned();
    let home = workspaces.add_project(home, None, None, None).unwrap();
    let mut lead = launch(&workspaces, choice()).unwrap();
    lead.agent_id = "agent-lead".into();
    workspaces.note_begun(&lead, None, None);
    let mut worker = lead.clone();
    worker.agent_id = "agent-worker".into();
    worker.cwd = home.path.join("site.worktrees").join("fix-hero");
    workspaces.note_begun(&worker, Some("agent-lead"), None);
    assert_eq!(workspaces.agent("agent-worker").unwrap().project, "sess-1");
}

#[test]
fn an_unknown_launcher_or_project_is_refused() {
    let workspaces = Workspaces::new(None, None);
    offer(&workspaces, vec![launcher()]);
    let mut wrong = choice();
    wrong.project = "elsewhere".into();
    assert!(launch(&workspaces, wrong).is_err());
    let mut wrong = choice();
    wrong.launcher = "gemini".into();
    assert!(launch(&workspaces, wrong).is_err());
}

#[test]
fn a_device_sees_recent_chats_in_open_projects_with_the_agent_holding_each() {
    let workspaces = Workspaces::new(None, None);
    offer(&workspaces, vec![launcher()]);
    workspaces.set_recent(
        vec![
            recent("s1", PROJECT_PATH),
            recent("s2", PROJECT_PATH),
            recent("s3", "/Users/me/closed"),
        ],
        HashMap::new(),
        HashMap::new(),
    );
    let running = workspaces.listed(Vec::new());
    let shown = workspaces.recent(&running, &Vec::new());
    assert_eq!(
        shown
            .iter()
            .map(|chat| chat.id.as_str())
            .collect::<Vec<_>>(),
        ["claude:s1", "claude:s2"]
    );
    assert_eq!(shown[0].project, "sess-1");
    assert!(!serde_json::to_string(&shown)
        .unwrap()
        .contains("claude:work"));

    let mut live = ChatInfo {
        agent_id: "agent-1".into(),
        name: None,
        provider: "claude".into(),
        title: None,
        cwd: PROJECT_PATH.into(),
        session_id: Some("s1".into()),
        state: ChatState::Ready,
        running: false,
        pending_permissions: Vec::new(),
        subagents: 0,
        tasks: 0,
        reconnecting: None,
        started_by: None,
        launcher: None,
        permission_mode: PermissionMode::WorkspaceWrite,
        model: None,
        model_provider: None,
        effort: None,
        unread: false,
        active_at: None,
        group: Default::default(),
        status: Default::default(),
        next_trigger: None,
        called_at: None,
        attention_rank: 0,
    };
    let held = workspaces.recent(std::slice::from_ref(&live), &Vec::new());
    assert_eq!(held.len(), 2);
    assert_eq!(held[0].agent_id.as_deref(), Some("agent-1"));
    assert_eq!(held[1].agent_id, None);
    live.provider = "codex".into();
    assert_eq!(workspaces.recent(&[live], &Vec::new())[0].agent_id, None);
}

#[test]
fn a_recent_chat_resumes_with_its_launcher_in_its_project() {
    let workspaces = Workspaces::new(None, None);
    offer(&workspaces, vec![launcher()]);
    workspaces.set_recent(
        vec![recent("s1", PROJECT_PATH)],
        HashMap::new(),
        HashMap::new(),
    );
    let choice = workspaces
        .resume_choice(resuming("claude:s1"), &[], &Vec::new())
        .unwrap();
    let launch = launch(&workspaces, choice).unwrap();
    assert_eq!(launch.resume_id.as_deref(), Some("s1"));
    assert_eq!(launch.cwd, PathBuf::from(PROJECT_PATH));
    assert_eq!(launch.provider, "claude");
    assert_eq!(launch.permission_mode, PermissionMode::Bypass);
}

#[test]
fn only_a_published_recent_chat_resumes() {
    let workspaces = Workspaces::new(None, None);
    offer(&workspaces, vec![launcher()]);
    workspaces.set_recent(
        vec![recent("s1", PROJECT_PATH)],
        HashMap::new(),
        HashMap::new(),
    );
    assert!(workspaces
        .resume_choice(resuming("claude:other"), &[], &Vec::new())
        .is_err());
    assert!(workspaces
        .resume_choice(resuming("s1"), &[], &Vec::new())
        .is_err());
    workspaces.set_recent(Vec::new(), HashMap::new(), HashMap::new());
    assert!(workspaces
        .resume_choice(resuming("claude:s1"), &[], &Vec::new())
        .is_err());
    let mut elsewhere = recent("s2", PROJECT_PATH);
    elsewhere.launcher = "codex".into();
    workspaces.set_recent(vec![elsewhere], HashMap::new(), HashMap::new());
    assert!(workspaces
        .resume_choice(resuming("claude:s2"), &[], &Vec::new())
        .is_err());
}

#[test]
fn a_relative_project_path_is_refused() {
    let workspaces = Workspaces::new(None, None);
    assert!(workspaces
        .add_project("sikemux".into(), None, None, None)
        .is_err());
}

#[test]
fn a_first_prompt_names_an_agent_until_its_chat_titles_it_and_never_one_the_person_named() {
    let workspaces = Workspaces::new(None, None);
    let project = project();
    workspaces
        .add_project(
            project.path.clone(),
            Some(project.name),
            Some(project.id.clone()),
            None,
        )
        .unwrap();
    let agent = |id: &str| {
        let agent = serde_json::json!({
            "id": id, "provider": "claude", "project": project.id, "cwd": project.path,
            "title": "claude", "permissionMode": "bypass",
        });
        workspaces
            .put_agent_draft(agent.as_object().unwrap().clone())
            .unwrap();
    };
    let title = |id: &str| workspaces.agent(id).unwrap().title;
    agent("agent-1");
    assert!(!workspaces.note_title("agent-1", "/compact", true));
    let long = format!(
        "Need the binary size on the landing page {}",
        "x".repeat(80)
    );
    assert!(workspaces.note_title("agent-1", &long, true));
    assert_eq!(title("agent-1").chars().count(), STAND_IN_TITLE_CHARS);
    assert!(!workspaces.note_title("agent-1", "A second prompt", true));
    assert!(workspaces.note_title("agent-1", "Binary size on landing page", false));
    assert_eq!(title("agent-1"), "Binary size on landing page");

    agent("agent-2");
    workspaces
        .edit_agent("agent-2", |agent| {
            agent.title = "Parser rewrite".into();
            agent.renamed = true;
        })
        .unwrap();
    assert!(!workspaces.note_title("agent-2", "Fix the parser", true));
    assert!(!workspaces.note_title("agent-2", "Parser fixes", false));
    assert_eq!(title("agent-2"), "Parser rewrite");

    agent("agent-3");
    assert!(workspaces.note_title("agent-3", "Fix tab rail bug", false));
    assert!(!workspaces.note_title(
        "agent-3",
        r#"  <agent-message from="@Chief" agent-id="agent-1" cli="antigravity" note="...">"#,
        false,
    ));
    assert!(!workspaces.note_title(
        "agent-3",
        r#"Quoted <agent-message from="@Chief" agent-id="agent-1">"#,
        false,
    ));
    assert_eq!(title("agent-3"), "Fix tab rail bug");
}

// A person on the built-in Claude account only, on 0.5.4-nightly.1 and .2:
// their chats ask for plain "claude", the book keeps builtin-claude as a
// profile, so only "claude:builtin-claude" was offered and no chat started.
#[test]
fn a_chat_with_no_profile_starts_on_the_account_the_person_chose() {
    let builtin = crate::agent_accounts::Profile {
        id: "builtin-claude".into(),
        name: "Claude".into(),
        provider: "claude".into(),
        accent: "#fff".into(),
        executable_path: None,
        config_path: None,
        environment_keys: Vec::new(),
    };
    let workspaces = Workspaces::new(None, None);
    workspaces
        .set_accounts(Book {
            profiles: vec![builtin],
            ..Book::default()
        })
        .unwrap();
    assert_eq!(
        workspaces.launcher("claude").unwrap().id,
        "claude:builtin-claude"
    );
    offer(
        &workspaces,
        vec![Launcher {
            id: "claude:builtin-claude".into(),
            ..launcher()
        }],
    );
    assert_eq!(
        workspaces.launcher("claude").unwrap().id,
        "claude:builtin-claude"
    );
}

#[test]
fn each_chat_agent_is_offered_once_or_once_per_account_built_in_included_in_a_mode_it_supports() {
    let profile = |id: &str, name: &str, provider: &str| crate::agent_accounts::Profile {
        id: id.into(),
        name: name.into(),
        provider: provider.into(),
        accent: "#fff".into(),
        executable_path: None,
        config_path: Some(format!("~/.{id}")),
        environment_keys: Vec::new(),
    };
    let workspaces = Workspaces::new(None, None);
    let profiles = vec![
        profile("work", "Work", "claude"),
        profile("home", "Home", "claude"),
        profile("cx", "Default", "codex"),
    ];
    workspaces
        .set_accounts(Book {
            profiles,
            ..Book::default()
        })
        .unwrap();
    workspaces
        .set_permission_mode(PermissionMode::Bypass)
        .unwrap();
    let offered = workspaces.offered();
    let ids: Vec<&str> = offered
        .iter()
        .filter(|launcher| {
            (crate::agent_catalog::AGENTS.iter()).any(|def| def.kind == launcher.agent.provider)
        })
        .map(|launcher| launcher.id.as_str())
        .collect();
    assert_eq!(
        ids,
        [
            "claude:builtin-claude",
            "claude:work",
            "claude:home",
            "codex:builtin-codex",
            "codex:cx",
            "hermes",
            "pi",
            "opencode",
            "omp",
            "grok",
            "antigravity",
            "empryo",
            "muse"
        ]
    );
    let by_id = |id: &str| offered.iter().find(|launcher| launcher.id == id).unwrap();
    assert_eq!(by_id("claude:work").label, "Claude");
    assert_eq!(
        by_id("claude:work").agent.config_path.as_deref(),
        Some("~/.work")
    );
    assert_eq!(by_id("codex:cx").label, "Codex");
    assert_eq!(by_id("claude:builtin-claude").agent.config_path, None);
    assert_eq!(by_id("opencode").permission_mode, PermissionMode::Bypass);
    assert_eq!(by_id("grok").permission_mode, PermissionMode::Bypass);
    workspaces
        .set_permission_mode(PermissionMode::Auto)
        .unwrap();
    let offered = workspaces.offered();
    let by_id = |id: &str| offered.iter().find(|launcher| launcher.id == id).unwrap();
    assert_eq!(by_id("claude:work").permission_mode, PermissionMode::Auto);
    assert_eq!(
        by_id("opencode").permission_mode,
        PermissionMode::WorkspaceWrite
    );
}

#[test]
fn legacy_custom_profile_names_are_stripped_on_load_and_never_reemitted() {
    let dir = tempfile::tempdir().unwrap();
    let workspace_json = serde_json::json!({
        "version": 8,
        "accounts": {
            "profiles": [
                {
                    "id": "profile-mvbaaojq",
                    "name": "Kishore Pers",
                    "provider": "claude",
                    "accent": "#d97757",
                    "configPath": "~/.claude-kishore-pers"
                },
                {
                    "id": "profile-1a212e8b79d",
                    "name": "Kishore Ruby",
                    "provider": "antigravity",
                    "accent": "#4285f4",
                    "configPath": "~/.gemini-kishore-ruby"
                },
                {
                    "id": "profile-1a2a2d37966",
                    "name": "Vikas",
                    "provider": "claude",
                    "accent": "#d97757",
                    "configPath": "~/.claude-vikas"
                }
            ],
            "selected": {
                "claude": "profile-1a2a2d37966",
                "antigravity": "profile-1a212e8b79d"
            },
            "smart": true,
            "projects": {}
        }
    });
    std::fs::write(
        dir.path().join("workspace.json"),
        serde_json::to_vec_pretty(&workspace_json).unwrap(),
    )
    .unwrap();

    let workspaces = Workspaces::new(Some(dir.path()), None);
    let book = workspaces.accounts().unwrap().with_built_ins();
    let forbidden = ["Kishore Pers", "Kishore Ruby", "Vikas"];

    for profile in &book.profiles {
        assert_eq!(profile.name, profile.canonical_name());
        for banned in forbidden {
            assert!(!profile.name.contains(banned));
        }
    }

    let signed_out = sikemux_view::agent_accounts::AccountStatus {
        signed_in: false,
        ..Default::default()
    };
    let claude_pers = book.profile("profile-mvbaaojq").unwrap();
    assert_eq!(claude_pers.shown_name(Some(&signed_out)), "Claude");
    assert_eq!(claude_pers.shown_name(None), "Claude");

    let agy_ruby = book.profile("profile-1a212e8b79d").unwrap();
    assert_eq!(agy_ruby.shown_name(None), "Antigravity");

    let offered = workspaces.offered();
    workspaces.set_launchers(offered.clone());
    for launcher in &offered {
        for banned in forbidden {
            assert!(
                !launcher.label.contains(banned),
                "launcher {} leaked custom profile name: {}",
                launcher.id,
                launcher.label
            );
        }
    }
    for usage_account in workspaces.usage_accounts() {
        for banned in forbidden {
            assert!(
                !usage_account.label.contains(banned),
                "usage account {} leaked custom profile name: {}",
                usage_account.launcher,
                usage_account.label
            );
        }
    }

    let on_disk = std::fs::read_to_string(dir.path().join("workspace.json")).unwrap();
    for banned in forbidden {
        assert!(
            !on_disk.contains(banned),
            "workspace.json still contained legacy custom profile name {banned}"
        );
    }

    // Re-submitting custom profile names via set_accounts or Book::save must strip them too.
    let mut attempt = book.clone();
    attempt.save(crate::agent_accounts::Profile {
        id: "profile-mvbaaojq".into(),
        name: "Kishore Pers".into(),
        provider: "claude".into(),
        accent: "#d97757".into(),
        executable_path: None,
        config_path: Some("~/.claude-kishore-pers".into()),
        environment_keys: Vec::new(),
    });
    assert_eq!(attempt.profile("profile-mvbaaojq").unwrap().name, "Claude");

    let mut raw = Book::default();
    raw.profiles.push(crate::agent_accounts::Profile {
        id: "profile-1a212e8b79d".into(),
        name: "Kishore Ruby".into(),
        provider: "antigravity".into(),
        accent: "#4285f4".into(),
        executable_path: None,
        config_path: Some("~/.gemini-kishore-ruby".into()),
        environment_keys: Vec::new(),
    });
    workspaces.set_accounts(raw).unwrap();
    assert_eq!(
        workspaces
            .accounts()
            .unwrap()
            .profile("profile-1a212e8b79d")
            .unwrap()
            .name,
        "Antigravity"
    );
}

#[test]
fn a_routed_model_alone_starts_omp_on_its_provider() {
    let data = tempfile::tempdir().unwrap();
    let workspaces = Workspaces::new(Some(data.path()), None);
    workspaces
        .providers()
        .unwrap()
        .add_custom(
            crate::launch::providers::Custom {
                id: "wokey".into(),
                label: "Wokey".into(),
                base_url: "http://127.0.0.1:9/v1".into(),
                keyed: false,
                responses: false,
                anthropic: None,
            },
            None,
        )
        .unwrap();
    let launcher = Launcher {
        id: "omp".into(),
        label: "OMP".into(),
        agent: AgentSpec::new("omp"),
        permission_mode: PermissionMode::Bypass,
        status: None,
        program: Some("/usr/local/bin/omp".into()),
    };
    let launch = workspaces
        .chat_launch(
            &launcher,
            "/usr/local/bin/omp".into(),
            Path::new(PROJECT_PATH),
            None,
            Some("sikemux-wokey/gpt-6.2-sol".into()),
        )
        .unwrap();
    assert_eq!(launch.model_provider.as_deref(), Some("wokey"));
    assert!(launch
        .args
        .windows(2)
        .any(|pair| pair == ["--model", "sikemux-wokey/gpt-6.2-sol"]));
}

#[test]
fn a_folder_added_while_a_space_is_shown_joins_that_space() {
    let workspaces = Workspaces::new(None, None);
    let space = |id: &str| SpaceInfo {
        id: id.into(),
        name: id.into(),
        icon: "folder".into(),
        browser_profile: None,
        org_id: None,
        chief: None,
        overlap_spaces: Vec::new(),
    };
    workspaces
        .set_spaces(vec![space("work"), space("home")])
        .unwrap();
    let added = workspaces
        .add_project(PROJECT_PATH.into(), None, None, Some("work".into()))
        .unwrap();
    assert_eq!(added.space.as_deref(), Some("work"));
}

fn test_space(id: &str) -> SpaceInfo {
    SpaceInfo {
        id: id.into(),
        name: id.into(),
        icon: "folder".into(),
        browser_profile: None,
        org_id: None,
        chief: None,
        overlap_spaces: Vec::new(),
    }
}

fn space_patch(space: Option<&str>) -> Map<String, Value> {
    let mut patch = Map::new();
    patch.insert("space".into(), Value::from(space));
    patch
}

fn test_path(parts: &[&str]) -> PathBuf {
    let mut path = if cfg!(windows) {
        PathBuf::from(r"C:\Users\me")
    } else {
        PathBuf::from("/Users/me")
    };
    for part in parts {
        path.push(part);
    }
    path
}

fn resolved_project(workspaces: &Workspaces, id: &str) -> ProjectInfo {
    let mut projects = workspaces.projects();
    workspaces.reaches.follow(&mut projects);
    projects.into_iter().find(|p| p.id == id).unwrap()
}

#[test]
fn child_and_grandchild_inherit_parent_workspace_without_project_roots() {
    let workspaces = Workspaces::new(None, None);
    workspaces.set_spaces(vec![test_space("personal")]).unwrap();

    let parent = workspaces
        .add_project(
            test_path(&["proj", "pers"]),
            Some("pers".into()),
            Some("p-pers".into()),
            Some("personal".into()),
        )
        .unwrap();
    let child = workspaces
        .add_project(
            test_path(&["proj", "pers", "sikemux"]),
            Some("sikemux".into()),
            Some("p-sikemux".into()),
            None,
        )
        .unwrap();
    let grandchild = workspaces
        .add_project(
            test_path(&["proj", "pers", "a", "b"]),
            Some("b".into()),
            Some("p-grand".into()),
            None,
        )
        .unwrap();
    let sibling = workspaces
        .add_project(
            test_path(&["proj", "pers2"]),
            Some("pers2".into()),
            Some("p-pers2".into()),
            None,
        )
        .unwrap();

    let child_view = resolved_project(&workspaces, &child.id);
    assert_eq!(child_view.space.as_deref(), Some("personal"));
    assert!(child_view.space_followed);
    assert_eq!(child_view.space_parent.as_deref(), Some(parent.id.as_str()));

    let grandchild_view = resolved_project(&workspaces, &grandchild.id);
    assert_eq!(grandchild_view.space.as_deref(), Some("personal"));
    assert!(grandchild_view.space_followed);
    assert_eq!(
        grandchild_view.space_parent.as_deref(),
        Some(parent.id.as_str())
    );

    let sibling_view = resolved_project(&workspaces, &sibling.id);
    assert_eq!(sibling_view.space, None);
    assert!(!sibling_view.space_followed);
    assert_eq!(sibling_view.space_parent, None);

    let in_personal: Vec<String> = workspaces
        .projects_in_space("personal")
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert!(in_personal.contains(&parent.id));
    assert!(in_personal.contains(&child.id));
    assert!(in_personal.contains(&grandchild.id));
    assert!(!in_personal.contains(&sibling.id));
}

#[test]
fn nearest_ancestor_wins_for_nested_workspaces() {
    let workspaces = Workspaces::new(None, None);
    workspaces
        .set_spaces(vec![test_space("personal"), test_space("work")])
        .unwrap();

    workspaces
        .add_project(
            test_path(&["proj", "pers"]),
            Some("pers".into()),
            Some("p-pers".into()),
            Some("personal".into()),
        )
        .unwrap();
    let work_sub = workspaces
        .add_project(
            test_path(&["proj", "pers", "work-sub"]),
            Some("work-sub".into()),
            Some("p-work-sub".into()),
            Some("work".into()),
        )
        .unwrap();
    let app = workspaces
        .add_project(
            test_path(&["proj", "pers", "work-sub", "app"]),
            Some("app".into()),
            Some("p-app".into()),
            None,
        )
        .unwrap();

    let app_view = resolved_project(&workspaces, &app.id);
    assert_eq!(app_view.space.as_deref(), Some("work"));
    assert!(app_view.space_followed);
    assert_eq!(app_view.space_parent.as_deref(), Some(work_sub.id.as_str()));
    assert_eq!(
        workspaces.space_of_path(&app.path).map(|s| s.id),
        Some("work".into())
    );
}

#[test]
fn explicit_child_workspace_and_no_workspace_overrides_stick_and_clean_up() {
    let workspaces = Workspaces::new(None, None);
    workspaces
        .set_spaces(vec![test_space("personal"), test_space("work")])
        .unwrap();

    let parent = workspaces
        .add_project(
            test_path(&["proj", "pers"]),
            Some("pers".into()),
            Some("p-pers".into()),
            Some("personal".into()),
        )
        .unwrap();
    let child = workspaces
        .add_project(
            test_path(&["proj", "pers", "sikemux"]),
            Some("sikemux".into()),
            Some("p-sikemux".into()),
            None,
        )
        .unwrap();
    let grandchild = workspaces
        .add_project(
            test_path(&["proj", "pers", "sikemux", "sub"]),
            Some("sub".into()),
            Some("p-sub".into()),
            None,
        )
        .unwrap();

    // Override child to Work.
    let updated = workspaces
        .update_project(&child.id, space_patch(Some("work")))
        .unwrap();
    assert_eq!(updated.space.as_deref(), Some("work"));
    assert!(!updated.space_followed);
    assert!(!updated.space_unassigned);
    assert_eq!(
        resolved_project(&workspaces, &grandchild.id)
            .space
            .as_deref(),
        Some("work")
    );

    // Override child to explicit No Workspace: must not snap back to Personal.
    let updated = workspaces
        .update_project(&child.id, space_patch(None))
        .unwrap();
    assert_eq!(updated.space, None);
    assert!(!updated.space_followed);
    assert!(updated.space_unassigned);
    let child_view = resolved_project(&workspaces, &child.id);
    assert_eq!(child_view.space, None);
    assert!(child_view.space_unassigned);
    assert_eq!(resolved_project(&workspaces, &grandchild.id).space, None);
    assert!(!workspaces
        .projects_in_space("personal")
        .iter()
        .any(|p| p.id == child.id || p.id == grandchild.id));

    // Move child back to ancestor's workspace (Personal): simplifies to inherit again.
    let updated = workspaces
        .update_project(&child.id, space_patch(Some("personal")))
        .unwrap();
    assert_eq!(updated.space.as_deref(), Some("personal"));
    assert!(updated.space_followed);
    assert!(!updated.space_unassigned);
    let saved_child = workspaces.project_info(&child.id).unwrap();
    assert_eq!(saved_child.space, None);
    assert!(!saved_child.space_unassigned);

    // Explicitly set No Workspace again, then remove parent from Personal:
    // both leave Personal and stale space_unassigned is pruned cleanly.
    workspaces
        .update_project(&child.id, space_patch(None))
        .unwrap();
    assert!(workspaces.project_info(&child.id).unwrap().space_unassigned);

    workspaces
        .update_project(&parent.id, space_patch(None))
        .unwrap();
    assert_eq!(resolved_project(&workspaces, &parent.id).space, None);
    assert_eq!(resolved_project(&workspaces, &child.id).space, None);
    assert!(!workspaces.project_info(&child.id).unwrap().space_unassigned);
    assert!(workspaces.projects_in_space("personal").is_empty());

    // Re-assigning parent to Personal lets child inherit cleanly again.
    workspaces
        .update_project(&parent.id, space_patch(Some("personal")))
        .unwrap();
    let child_view = resolved_project(&workspaces, &child.id);
    assert_eq!(child_view.space.as_deref(), Some("personal"));
    assert!(child_view.space_followed);
}

#[test]
fn an_agents_chat_in_a_nested_projects_checkout_counts_for_the_agents_project() {
    let workspaces = Workspaces::new(None, None);
    let parent = PathBuf::from(PROJECT_PATH);
    let nested = parent.join("web");
    let checkout = parent.join("web.worktrees").join("feat-share");
    workspaces
        .add_project(parent, None, Some("parent".into()), None)
        .unwrap();
    workspaces
        .add_project(nested.clone(), None, Some("nested".into()), None)
        .unwrap();
    workspaces
        .put_agent_draft(
            serde_json::json!({
                "id": "agent-share",
                "provider": "claude",
                "project": "parent",
                "cwd": checkout,
                "title": "Unified share modal",
                "resumeId": "s-share",
                "permissionMode": "bypass",
                "createdAt": 1,
            })
            .as_object()
            .unwrap()
            .clone(),
        )
        .unwrap();
    let mut chat = recent("s-share", &checkout.to_string_lossy());
    chat.project = nested;
    chat.active_at = 5_000;
    workspaces.set_recent(vec![chat], HashMap::new(), HashMap::new());

    let last = workspaces.last_active(&crate::server::seen::Seen::default());
    assert_eq!(last.get("parent"), Some(&5_000));
    assert_eq!(last.get("nested"), None);
}

#[test]
fn a_new_turn_in_an_old_chat_puts_its_project_first_under_recent() {
    let workspaces = Workspaces::new(None, None);
    let busy = PathBuf::from(PROJECT_PATH);
    let untouched = busy.with_file_name("untouched");
    workspaces
        .add_project(busy, None, Some("busy".into()), None)
        .unwrap();
    workspaces
        .add_project(untouched.clone(), None, Some("untouched".into()), None)
        .unwrap();
    workspaces
        .put_agent_draft(
            serde_json::json!({
                "id": "agent-chief",
                "provider": "claude",
                "project": "busy",
                "cwd": PROJECT_PATH,
                "title": "Chief",
                "permissionMode": "bypass",
                "createdAt": 1,
            })
            .as_object()
            .unwrap()
            .clone(),
        )
        .unwrap();
    let mut chat = recent("s-other", &untouched.to_string_lossy());
    chat.active_at = 5_000;
    workspaces.set_recent(vec![chat], HashMap::new(), HashMap::new());
    let projects = |seen: &crate::server::seen::Seen| {
        let mut projects = ["untouched", "busy"].map(|id| ProjectInfo {
            id: id.into(),
            ..project()
        });
        sort_projects(
            &mut projects,
            ProjectSort::Recent,
            &workspaces.last_active(seen),
        );
        projects.map(|project| project.id)
    };

    let seen = crate::server::seen::Seen::default();
    assert_eq!(projects(&seen), ["untouched", "busy"]);
    seen.started("agent-chief");
    assert_eq!(projects(&seen), ["busy", "untouched"]);
}

#[test]
fn working_projects_stay_frozen_mid_turn_and_only_move_on_discrete_boundaries() {
    let workspaces = Workspaces::new(None, None);
    let sikemux_path = PathBuf::from(PROJECT_PATH);
    let benchnode_path = sikemux_path.with_file_name("benchnode");
    workspaces
        .add_project(sikemux_path.clone(), None, Some("sikemux".into()), None)
        .unwrap();
    workspaces
        .add_project(benchnode_path.clone(), None, Some("benchnode".into()), None)
        .unwrap();
    for (id, project_id, path, session) in [
        ("agent-sikemux", "sikemux", &sikemux_path, "s-sikemux"),
        (
            "agent-benchnode",
            "benchnode",
            &benchnode_path,
            "s-benchnode",
        ),
    ] {
        workspaces
            .put_agent_draft(
                serde_json::json!({
                    "id": id,
                    "provider": "claude",
                    "project": project_id,
                    "cwd": path,
                    "title": id,
                    "resumeId": session,
                    "permissionMode": "bypass",
                    "createdAt": 1,
                })
                .as_object()
                .unwrap()
                .clone(),
            )
            .unwrap();
    }
    let ordered = |seen: &crate::server::seen::Seen| {
        let mut projects = ["sikemux", "benchnode"].map(|id| ProjectInfo {
            id: id.into(),
            ..project()
        });
        sort_projects(
            &mut projects,
            ProjectSort::Recent,
            &workspaces.last_active(seen),
        );
        projects.map(|project| project.id)
    };

    let seen = crate::server::seen::Seen::default();
    seen.started("agent-sikemux");
    seen.started("agent-benchnode");
    assert_eq!(ordered(&seen), ["benchnode", "sikemux"]);

    for _ in 0..3 {
        seen.used_tool("agent-sikemux");
        assert_eq!(ordered(&seen), ["benchnode", "sikemux"]);
        seen.working("agent-sikemux");
        assert_eq!(ordered(&seen), ["benchnode", "sikemux"]);
        seen.active("agent-sikemux");
        assert_eq!(ordered(&seen), ["benchnode", "sikemux"]);

        seen.used_tool("agent-benchnode");
        assert_eq!(ordered(&seen), ["benchnode", "sikemux"]);
        seen.working("agent-benchnode");
        assert_eq!(ordered(&seen), ["benchnode", "sikemux"]);
    }

    let mut flushed = recent("s-sikemux", &sikemux_path.to_string_lossy());
    flushed.active_at = u64::MAX / 2;
    workspaces.set_recent(vec![flushed], HashMap::new(), HashMap::new());
    assert_eq!(ordered(&seen), ["benchnode", "sikemux"]);

    seen.turn_ended("agent-sikemux");
    assert_eq!(ordered(&seen), ["sikemux", "benchnode"]);

    seen.wants_a_look("agent-benchnode");
    assert_eq!(ordered(&seen), ["benchnode", "sikemux"]);

    seen.person_wrote("agent-sikemux");
    assert_eq!(ordered(&seen), ["sikemux", "benchnode"]);

    seen.show(1, ["agent-benchnode".to_owned()], true);
    assert_eq!(ordered(&seen), ["sikemux", "benchnode"]);

    let mut ab = ["alpha", "beta"].map(|id| ProjectInfo {
        id: id.into(),
        added_at: 100,
        ..project()
    });
    let mut ba = ["beta", "alpha"].map(|id| ProjectInfo {
        id: id.into(),
        added_at: 100,
        ..project()
    });
    let tied = HashMap::from([("alpha".into(), 500), ("beta".into(), 500)]);
    sort_projects(&mut ab, ProjectSort::Recent, &tied);
    sort_projects(&mut ba, ProjectSort::Recent, &tied);
    assert_eq!(ab.map(|project| project.id), ba.map(|project| project.id));
}

#[test]
fn managed_host_mirrors_do_not_register_and_prune_on_load() {
    assert!(is_managed_host_mirror(Path::new(
        "/home/nodelike/.local/share/com.nodelike.sikemux/host-projects/personal-records-2943e4a3f0a9"
    )));
    assert!(is_managed_host_mirror(Path::new(
        "/home/nodelike/.local/share/com.nodelike.sikemux/host-projects/personal-records-2943e4a3f0a9.worktrees/fix-bug"
    )));
    assert!(is_managed_host_mirror(Path::new(
        "/home/nodelike/.local/share/com.nodelike.sikemux/host-workspaces/notes-0123456789ab/agent-1"
    )));
    assert!(is_managed_host_mirror(Path::new(
        r"C:\Users\dev\AppData\Roaming\com.nodelike.sikemux\host-projects\personal-records-2943e4a3f0a9"
    )));
    assert!(!is_managed_host_mirror(Path::new(
        "/home/nodelike/proj/pers/personal-records"
    )));
    assert!(!is_managed_host_mirror(Path::new(
        "/home/nodelike/proj/pers/personal-records-2943e4a3f0a9"
    )));
    assert!(!is_managed_host_mirror(Path::new(
        "/home/nodelike/.local/share/com.nodelike.sikemux/host-projects/personal-records"
    )));

    let data_dir = tempfile::tempdir().unwrap();
    let workspaces = Workspaces::new(Some(data_dir.path()), None);
    offer(&workspaces, vec![launcher()]);
    let mut worker = launch(&workspaces, choice()).unwrap();
    worker.agent_id = "agent-remote-worker".into();
    worker.cwd = data_dir
        .path()
        .join("host-projects")
        .join("personal-records-2943e4a3f0a9.worktrees")
        .join("fix-sidebar");
    workspaces.note_begun(&worker, Some("agent-remote-lead"), None);

    let mut ws_worker = worker.clone();
    ws_worker.agent_id = "agent-remote-ws-worker".into();
    ws_worker.cwd = data_dir
        .path()
        .join("host-workspaces")
        .join("scratch-abcdef012345")
        .join("agent-remote-ws-worker");
    workspaces.note_begun(&ws_worker, Some("agent-remote-lead"), None);

    assert!(workspaces.project_for(&worker.cwd).is_err());
    assert!(workspaces.project_for(&ws_worker.cwd).is_err());
    assert_eq!(workspaces.projects().len(), 1);
    assert_eq!(workspaces.projects()[0].id, "sess-1");

    // Simulate a legacy workspace.json that already persisted a leaked host-projects mirror.
    let leaked_path = data_dir
        .path()
        .join("host-projects")
        .join("personal-records-2943e4a3f0a9");
    let leaked = workspaces
        .add_project(
            leaked_path.clone(),
            None,
            Some("leaked-mirror".into()),
            None,
        )
        .unwrap();
    let mut leaked_agent = worker.clone();
    leaked_agent.agent_id = "agent-leaked".into();
    leaked_agent.cwd = leaked_path.clone();
    workspaces
        .put_agent(WorkspaceAgent {
            id: leaked_agent.agent_id.clone(),
            name: None,
            provider: "claude".into(),
            project: leaked.id.clone(),
            cwd: leaked_path,
            title: "claude".into(),
            renamed: false,
            titled: false,
            lead: None,
            group: None,
            side_of: None,
            resume_id: None,
            permission_mode: PermissionMode::Bypass,
            profile_id: None,
            model: None,
            model_provider: None,
            effort: None,
            tags: Vec::new(),
            keep_alive: false,
            asleep: false,
            worktree: None,
            buddy: None,
            face: None,
            pty_id: None,
            terminal: false,
            created_at: 1,
        })
        .unwrap();
    workspaces.file.save(&workspaces.published.locked().saved);

    let reloaded = Workspaces::new(Some(data_dir.path()), None);
    let ids: Vec<String> = reloaded.projects().into_iter().map(|p| p.id).collect();
    assert_eq!(ids, vec!["sess-1".to_owned()]);
    assert!(reloaded.agent("agent-leaked").is_none());
}

#[test]
fn adding_a_linked_worktree_resolves_to_the_main_checkout_and_repo_name() {
    let tmp = tempfile::tempdir().unwrap();
    let main = tmp.path().join("sikemux");
    std::fs::create_dir(&main).unwrap();
    let run_git = |args: &[&str]| {
        crate::git::Git::quick(&main)
            .trimmed(args)
            .unwrap_or_else(|e| panic!("git {args:?}: {e}"))
    };
    run_git(&["init", "-q"]);
    run_git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@localhost",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "init",
    ]);
    let wt = tmp
        .path()
        .join("sikemux.worktrees")
        .join("feat-2-pm-executive-workflow-pptx");
    std::fs::create_dir_all(wt.parent().unwrap()).unwrap();
    run_git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "feat/pm",
        &wt.to_string_lossy(),
    ]);
    let main_real = sikemux_process::files::real_path(&main).unwrap();
    let wt_real = sikemux_process::files::real_path(&wt).unwrap();

    let workspaces = Workspaces::new(None, None);
    let added = workspaces
        .add_project(
            wt_real,
            Some("feat-2-pm-executive-workflow-pptx".into()),
            None,
            None,
        )
        .unwrap();
    assert_eq!(added.path, main_real);
    assert_eq!(added.name, "sikemux");
}

#[test]
fn persisted_worktree_project_reconciles_into_main_checkout_on_load() {
    let data = tempfile::tempdir().unwrap();
    let repo_root = tempfile::tempdir().unwrap();
    let main_path = repo_root.path().join("sikemux");
    let wt_path = repo_root
        .path()
        .join("sikemux.worktrees")
        .join("feat-2-pm-executive-workflow-pptx");
    std::fs::create_dir_all(&main_path).unwrap();

    let persisted = serde_json::json!({
        "version": 7,
        "projects": [
            {
                "id": "wt-proj",
                "name": "feat-2-pm-executive-workflow-pptx",
                "path": wt_path,
                "identity": "github.com/nodelike/sikemux"
            },
            {
                "id": "main-proj",
                "name": "sikemux",
                "path": main_path,
                "identity": "github.com/nodelike/sikemux"
            }
        ],
        "agents": [
            {
                "id": "agent-wt",
                "provider": "claude",
                "project": "wt-proj",
                "cwd": wt_path,
                "title": "Worker",
                "permissionMode": "bypass",
                "createdAt": 1
            }
        ]
    });
    std::fs::write(
        data.path().join("workspace.json"),
        serde_json::to_vec(&persisted).unwrap(),
    )
    .unwrap();

    let workspaces = Workspaces::new(Some(data.path()), None);
    let projects = workspaces.projects();
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].id, "main-proj");
    assert_eq!(projects[0].name, "sikemux");
    let agent = workspaces.agent("agent-wt").unwrap();
    assert_eq!(agent.project, "main-proj");
    assert_eq!(agent.cwd, wt_path);
}

#[test]
fn mode_only_antigravity_options_never_poison_cache_and_fall_back_to_sibling_account() {
    let data = tempfile::tempdir().unwrap();
    let mode_only = serde_json::json!([
        {
            "id": "mode",
            "category": "mode",
            "type": "select",
            "currentValue": "default",
            "options": [{ "value": "default", "name": "Default" }]
        }
    ]);
    let healthy = serde_json::json!([
        {
            "id": "model",
            "category": "model",
            "type": "select",
            "currentValue": "gemini-4-neon",
            "options": [
                { "value": "gemini-4-neon", "name": "Gemini Neon" },
                { "value": "gemini-4-carbon", "name": "Gemini Carbon" }
            ]
        },
        {
            "id": "thought_level",
            "category": "thought_level",
            "type": "select",
            "currentValue": "high",
            "options": [
                { "value": "low", "name": "Low" },
                { "value": "medium", "name": "Medium" },
                { "value": "high", "name": "High" },
                { "value": "xhigh", "name": "Extra high" }
            ]
        }
    ]);

    // Simulate a persisted workspace.json already poisoned by an older build with mode-only options
    // on builtin-antigravity while sibling profile-kishore holds real Antigravity models & efforts.
    let persisted = serde_json::json!({
        "version": 7,
        "launcherOptions": {
            "antigravity:builtin-antigravity": mode_only,
            "antigravity:profile-kishore": healthy
        }
    });
    std::fs::write(
        data.path().join("workspace.json"),
        serde_json::to_vec(&persisted).unwrap(),
    )
    .unwrap();

    let workspaces = Workspaces::new(Some(data.path()), None);
    let builtin = Launcher {
        id: "antigravity:builtin-antigravity".into(),
        label: "Antigravity".into(),
        agent: AgentSpec::new("antigravity"),
        permission_mode: PermissionMode::Bypass,
        status: None,
        program: Some("/usr/local/bin/agy".into()),
    };
    let kishore = Launcher {
        id: "antigravity:profile-kishore".into(),
        label: "Kishore Ruby".into(),
        agent: AgentSpec::new("antigravity"),
        permission_mode: PermissionMode::Bypass,
        status: None,
        program: Some("/usr/local/bin/agy".into()),
    };
    workspaces.set_launchers(vec![builtin, kishore]);

    // Poisoned mode-only entry is NOT treated as kept options, and falls back to sibling models + efforts.
    assert!(!workspaces.keeps_options("antigravity:builtin-antigravity"));
    assert!(workspaces.keeps_options("antigravity:profile-kishore"));
    let fallback = workspaces
        .launcher_options("antigravity:builtin-antigravity")
        .expect("should fall back to sibling antigravity account");
    let (model, effort) = sikemux_agents::acp::pickers::pickers(&fallback);
    assert_eq!(model.expect("models populated").choices.len(), 2);
    assert_eq!(effort.expect("effort populated").choices.len(), 4);

    // Writing mode-only options must never overwrite a healthy cache entry.
    workspaces.note_config_options(
        "antigravity:profile-kishore",
        &mode_only,
        &ModelPick::default(),
    );
    assert!(workspaces.keeps_options("antigravity:profile-kishore"));

    // LauncherInfo view for the poisoned account also receives models + efforts from sibling fallback.
    let view = workspaces.view();
    let builtin_view = view
        .launchers
        .iter()
        .find(|l| l.id == "antigravity:builtin-antigravity")
        .expect("builtin launcher present");
    assert_eq!(
        builtin_view.model.as_ref().map(|m| m.choices.len()),
        Some(2)
    );
    assert_eq!(
        builtin_view.effort.as_ref().map(|e| e.choices.len()),
        Some(4)
    );
}

#[test]
fn cold_antigravity_launcher_info_offers_catalog_thought_levels() {
    let workspaces = Workspaces::new(None, None);
    let builtin = Launcher {
        id: "antigravity:builtin-antigravity".into(),
        label: "Antigravity".into(),
        agent: AgentSpec::new("antigravity"),
        permission_mode: PermissionMode::Bypass,
        status: None,
        program: Some("/usr/local/bin/agy".into()),
    };
    workspaces.set_launchers(vec![builtin]);
    let view = workspaces.view();
    let effort = view
        .launchers
        .first()
        .and_then(|launcher| launcher.effort.as_ref())
        .expect("cold antigravity should still expose catalog effort levels");
    assert_eq!(effort.id, "thought_level");
    assert_eq!(effort.choices.len(), 4);
}

#[test]
fn stale_profile_cache_uses_live_bare_or_sibling_antigravity_catalog() {
    let data = tempfile::tempdir().unwrap();
    let models_opt = |items: &[(&str, &str)]| {
        let options: Vec<_> = items
            .iter()
            .map(|(value, name)| serde_json::json!({ "value": value, "name": name }))
            .collect();
        serde_json::json!([
            {
                "id": "model",
                "category": "model",
                "type": "select",
                "currentValue": items[0].0,
                "options": options
            }
        ])
    };
    let live_eleven = models_opt(&[
        ("gemini-4-neon", "Gemini Neon"),
        ("gemini-4-carbon", "Gemini Carbon"),
        ("gemini-4-argon", "Gemini Argon"),
        ("gemini-4-hydrogen", "Gemini Hydrogen"),
        ("gemini-pro-orchestrator-neon", "Orchestrator (Neon)"),
        ("gemini-pro-orchestrator", "Orchestrator (Carbon)"),
        ("gemini-pro-orchestrator-argon", "Orchestrator (Argon)"),
        ("gemini-3.8-flash", "Gemini 3.8 Flash"),
        ("claude-opus-5-5", "Claude Opus 5.5"),
        ("claude-sonnet-5-5", "Claude Sonnet 5.5"),
        ("gpt-oss-120b-medium", "GPT-OSS 120B (Medium)"),
    ]);
    let older_eight = models_opt(&[
        ("gemini-4-neon", "Gemini Neon"),
        ("gemini-4-carbon", "Gemini Carbon"),
        ("gemini-helium", "Gemini Helium"),
        ("gemini-4-hydrogen", "Gemini Hydrogen"),
        ("gemini-pro-orchestrator-neon", "Orchestrator (Neon)"),
        ("gemini-pro-orchestrator", "Orchestrator (Carbon)"),
        ("claude-opus-5-5", "Claude Opus 5.5"),
        ("claude-sonnet-5-5", "Claude Sonnet 5.5"),
    ]);
    let stale_two = models_opt(&[
        ("gemini-helium", "Gemini Helium"),
        ("gemini-4-hydrogen", "Gemini Hydrogen"),
    ]);

    // Reproduce persisted workspace.json where bare "antigravity" has the 11 live models while
    // the profiled launchers still hold older 8-model and stale 2-model snapshots.
    let persisted = serde_json::json!({
        "version": 8,
        "launcherOptions": {
            "antigravity": live_eleven,
            "antigravity:builtin-antigravity": older_eight,
            "antigravity:profile-1a212e8b79d": stale_two
        }
    });
    std::fs::write(
        data.path().join("workspace.json"),
        serde_json::to_vec(&persisted).unwrap(),
    )
    .unwrap();

    let workspaces = Workspaces::new(Some(data.path()), None);
    let mk_launcher = |id: &str| Launcher {
        id: id.into(),
        label: "Antigravity".into(),
        agent: AgentSpec::new("antigravity"),
        permission_mode: PermissionMode::Bypass,
        status: None,
        program: Some("/usr/local/bin/agy".into()),
    };
    workspaces.set_launchers(vec![
        mk_launcher("antigravity:builtin-antigravity"),
        mk_launcher("antigravity:profile-1a212e8b79d"),
    ]);

    // Both WorkspaceView launchers (used by Mac & mobile model pickers) and bare launcher_options
    // (used by agent_list) expose the exact same 11 live models.
    let view = workspaces.view();
    for id in [
        "antigravity:builtin-antigravity",
        "antigravity:profile-1a212e8b79d",
    ] {
        let info = view
            .launchers
            .iter()
            .find(|l| l.id == id)
            .expect("antigravity launcher present");
        let values: Vec<&str> = info
            .model
            .as_ref()
            .expect("models populated")
            .choices
            .iter()
            .map(|c| c.value.as_str())
            .collect();
        assert_eq!(values.len(), 11, "{id} should expose all 11 live models");
        assert!(values.contains(&"gemini-4-neon"));
        assert!(values.contains(&"gemini-4-argon"));
        assert!(values.contains(&"gemini-3.8-flash"));
        assert!(values.contains(&"claude-opus-5-5"));
        assert!(values.contains(&"gpt-oss-120b-medium"));
        assert!(!values.contains(&"gemini-helium"));
    }
    assert!(!workspaces.keeps_options("antigravity:profile-1a212e8b79d"));

    // A fresh live session update on a healthy profile supersedes legacy untimestamped entries
    // and syncs bare "antigravity", while a degraded 2-model update cannot hijack the catalog.
    let newer_nine = models_opt(&[
        ("gemini-4-neon", "Gemini Neon"),
        ("gemini-4-carbon", "Gemini Carbon"),
        ("gemini-4-argon", "Gemini Argon"),
        ("gemini-4-hydrogen", "Gemini Hydrogen"),
        ("gemini-pro-orchestrator-neon", "Orchestrator (Neon)"),
        ("gemini-3.8-flash", "Gemini 3.8 Flash"),
        ("claude-opus-5-5", "Claude Opus 5.5"),
        ("claude-sonnet-5-5", "Claude Sonnet 5.5"),
        ("gpt-oss-120b-medium", "GPT-OSS 120B (Medium)"),
    ]);
    workspaces.note_config_options(
        "antigravity:builtin-antigravity",
        &newer_nine,
        &ModelPick::default(),
    );
    workspaces.note_config_options(
        "antigravity:profile-1a212e8b79d",
        &stale_two,
        &ModelPick::default(),
    );

    let bare_after = workspaces
        .launcher_options("antigravity")
        .expect("bare options present");
    let (bare_models, _) = sikemux_agents::acp::pickers::pickers(&bare_after);
    assert_eq!(bare_models.expect("bare models").choices.len(), 9);

    let profile_view = workspaces
        .view()
        .launchers
        .into_iter()
        .find(|l| l.id == "antigravity:profile-1a212e8b79d")
        .expect("profile launcher present");
    let profile_model = profile_view.model.expect("profile models");
    let profile_values: Vec<&str> = profile_model
        .choices
        .iter()
        .map(|c| c.value.as_str())
        .collect();
    assert_eq!(profile_values.len(), 9);
    assert!(profile_values.contains(&"gemini-4-neon"));
    assert!(!profile_values.contains(&"gemini-helium"));
}

#[test]
fn v7_to_v8_migration_populates_repos_and_preserves_workspace_state() {
    let data = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let root_path = sikemux_process::files::real_path(root.path()).unwrap();

    let git_dir = root_path.join("alpha");
    let plain_dir = root_path.join("legal-ops");
    let space_dir = root_path.join("space-home");
    std::fs::create_dir_all(&git_dir).unwrap();
    std::fs::create_dir_all(&plain_dir).unwrap();
    std::fs::create_dir_all(&space_dir).unwrap();
    crate::git::Git::quick(&git_dir)
        .trimmed(&["init", "-q", "-b", "main"])
        .unwrap();

    let persisted = serde_json::json!({
        "version": 7,
        "spaces": [{ "id": "space-eng", "name": "Engineering" }],
        "projects": [
            {
                "id": "proj-alpha",
                "name": "Alpha",
                "path": git_dir,
                "pinned": true,
                "addedAt": 100,
                "space": "space-eng",
                "identity": "github.com/acme/alpha",
                "chief": "agent-chief",
                "chiefCount": 3
            },
            {
                "id": "proj-legal",
                "name": "Legal Ops",
                "path": plain_dir,
                "pinned": false,
                "addedAt": 200,
                "identity": "ws:legal-123"
            },
            {
                "id": "proj-space",
                "name": "Engineering",
                "path": space_dir,
                "pinned": false,
                "addedAt": 300,
                "space": "space-eng",
                "spaceHome": true,
                "identity": "space:space-eng"
            }
        ],
        "agents": [
            {
                "id": "agent-chief",
                "provider": "claude",
                "project": "proj-alpha",
                "cwd": git_dir,
                "title": "Chief",
                "permissionMode": "bypass",
                "createdAt": 10
            },
            {
                "id": "agent-legal",
                "provider": "claude",
                "project": "proj-legal",
                "cwd": plain_dir,
                "title": "Contract review",
                "permissionMode": "bypass",
                "createdAt": 20
            }
        ],
        "pinned": [
            {
                "provider": "claude",
                "sessionId": "sess-chief",
                "title": "Chief",
                "project": git_dir
            }
        ]
    });
    std::fs::write(
        data.path().join("workspace.json"),
        serde_json::to_vec(&persisted).unwrap(),
    )
    .unwrap();

    let workspaces = Workspaces::new(Some(data.path()), None);
    let alpha = workspaces.project_info("proj-alpha").unwrap();
    assert_eq!(alpha.repos.len(), 1);
    assert!(alpha.repos[0].primary);
    assert_eq!(alpha.repos[0].path.as_deref(), Some(git_dir.as_path()));
    assert_eq!(
        alpha.repos[0].identity.as_deref(),
        Some("github.com/acme/alpha")
    );
    assert_eq!(alpha.identity.as_deref(), Some("github.com/acme/alpha"));
    assert_eq!(alpha.chief.as_deref(), Some("agent-chief"));
    assert_eq!(alpha.chief_count, 3);
    assert_eq!(alpha.space.as_deref(), Some("space-eng"));

    let legal = workspaces.project_info("proj-legal").unwrap();
    assert!(legal.repos.is_empty());
    assert_eq!(legal.identity.as_deref(), Some("ws:legal-123"));

    let space_home = workspaces.project_info("proj-space").unwrap();
    assert!(space_home.repos.is_empty());
    assert!(space_home.space_home);

    assert_eq!(
        workspaces.agent("agent-chief").unwrap().project,
        "proj-alpha"
    );
    assert_eq!(
        workspaces.agent("agent-legal").unwrap().project,
        "proj-legal"
    );
    assert_eq!(workspaces.view().pinned.len(), 1);
    assert_eq!(workspaces.view().pinned[0].session_id, "sess-chief");

    // Detaching alpha's sole repo persists at v8 and does NOT get re-attached on reload.
    let detached = workspaces
        .detach_project_repo("proj-alpha", &alpha.repos[0].id)
        .unwrap();
    assert!(detached.repos.is_empty());
    workspaces.file.flush();
    let on_disk: serde_json::Value =
        serde_json::from_slice(&std::fs::read(data.path().join("workspace.json")).unwrap())
            .unwrap();
    assert_eq!(on_disk["version"], 8);
    drop(workspaces);

    let reloaded = Workspaces::new(Some(data.path()), None);
    let alpha_reloaded = reloaded.project_info("proj-alpha").unwrap();
    assert!(
        alpha_reloaded.repos.is_empty(),
        "detached 0-repo project must stay 0-repo across v8 reload"
    );
    assert_eq!(
        alpha_reloaded.identity.as_deref(),
        Some("github.com/acme/alpha")
    );
}

#[test]
fn zero_and_multi_repo_attach_detach_primary_rename_and_lookup() {
    let root = tempfile::tempdir().unwrap();
    let root_path = sikemux_process::files::real_path(root.path()).unwrap();
    let workspace_dir = root_path.join("launch-ops");
    let inner_repo = workspace_dir.join("docs-repo");
    let external_api = root_path.join("external-api");
    let external_web = root_path.join("external-web");
    for dir in [&workspace_dir, &inner_repo, &external_api, &external_web] {
        std::fs::create_dir_all(dir).unwrap();
    }
    for repo in [&inner_repo, &external_api, &external_web] {
        crate::git::Git::quick(repo)
            .trimmed(&["init", "-q", "-b", "main"])
            .unwrap();
    }

    let workspaces = Workspaces::new(None, None);
    let created = workspaces
        .add_project(
            workspace_dir.clone(),
            Some("Launch Ops".into()),
            Some("proj-ops".into()),
            None,
        )
        .unwrap();
    assert!(created.repos.is_empty(), "plain folder starts with 0 repos");

    // Attach first repo -> automatically becomes primary even if primary=false.
    let p1 = workspaces
        .attach_project_repo("proj-ops", external_api.clone(), Some("API".into()), false)
        .unwrap();
    assert_eq!(p1.repos.len(), 1);
    assert!(p1.repos[0].primary);
    assert_eq!(p1.repos[0].name, "API");

    // Attach second and third repos.
    let p2 = workspaces
        .attach_project_repo("proj-ops", external_web.clone(), Some("Web".into()), false)
        .unwrap();
    let p3 = workspaces
        .attach_project_repo("proj-ops", inner_repo.clone(), None, false)
        .unwrap();
    assert_eq!(p3.repos.len(), 3);
    assert_eq!(
        p3.primary_repo().unwrap().path.as_deref(),
        Some(external_api.as_path())
    );

    // Re-attaching an existing canonical path is idempotent and updates primary/name.
    let web_id = p2.repos[1].id.clone();
    let p_idem = workspaces
        .attach_project_repo(
            "proj-ops",
            external_web.clone(),
            Some("Frontend".into()),
            true,
        )
        .unwrap();
    assert_eq!(p_idem.repos.len(), 3);
    assert_eq!(p_idem.primary_repo().unwrap().id, web_id);
    assert_eq!(p_idem.primary_repo().unwrap().name, "Frontend");

    // tracked_paths includes workspace folder + all attached repos.
    let tracked = workspaces.tracked_paths();
    assert!(tracked.contains(&workspace_dir));
    assert!(tracked.contains(&external_api));
    assert!(tracked.contains(&external_web));
    assert!(tracked.contains(&inner_repo));

    // project_of resolves files inside an external attached repo back to the project.
    assert_eq!(
        workspaces.project_of(&external_web.join("src/index.ts")),
        workspace_dir.to_string_lossy()
    );

    // Renaming the workspace folder rebases inner_repo while leaving external repos untouched.
    let renamed_dir = root_path.join("launch-ops-v2");
    let old_worktrees = root_path.join("launch-ops.worktrees");
    let new_worktrees = root_path.join("launch-ops-v2.worktrees");
    workspaces
        .rename_project(
            "proj-ops",
            &workspace_dir,
            &renamed_dir,
            &old_worktrees,
            &new_worktrees,
            &std::collections::HashSet::new(),
        )
        .unwrap();
    let after_rename = workspaces.project_info("proj-ops").unwrap();
    assert_eq!(after_rename.path, renamed_dir);
    assert!(after_rename
        .repos
        .iter()
        .any(|r| r.path.as_deref() == Some(external_api.as_path())));
    assert!(after_rename
        .repos
        .iter()
        .any(|r| r.path.as_deref() == Some(external_web.as_path())));
    assert!(after_rename
        .repos
        .iter()
        .any(|r| r.path.as_deref() == Some(renamed_dir.join("docs-repo").as_path())));

    // set_primary_project_repo switches primary cleanly.
    let api_id = after_rename
        .repos
        .iter()
        .find(|r| r.path.as_deref() == Some(external_api.as_path()))
        .unwrap()
        .id
        .clone();
    let switched = workspaces
        .set_primary_project_repo("proj-ops", &api_id)
        .unwrap();
    assert_eq!(switched.primary_repo().unwrap().id, api_id);
    assert_eq!(switched.repos.iter().filter(|r| r.primary).count(), 1);

    // Detaching primary promotes the first remaining repo; detaching all returns cleanly to 0 repos.
    let after_detach_primary = workspaces.detach_project_repo("proj-ops", &api_id).unwrap();
    assert_eq!(after_detach_primary.repos.len(), 2);
    assert!(after_detach_primary.repos[0].primary);
    assert_eq!(
        after_detach_primary
            .repos
            .iter()
            .filter(|r| r.primary)
            .count(),
        1
    );

    let mut remaining = after_detach_primary;
    for repo in remaining.repos.clone() {
        remaining = workspaces
            .detach_project_repo("proj-ops", &repo.id)
            .unwrap();
    }
    assert!(remaining.repos.is_empty());
    assert_eq!(remaining.primary_repo(), None);

    // Space home projects cannot attach repos.
    workspaces
        .set_spaces(vec![SpaceInfo {
            id: "space-ops".into(),
            name: "Ops".into(),
            icon: String::new(),
            browser_profile: None,
            org_id: None,
            chief: None,
            overlap_spaces: Vec::new(),
        }])
        .unwrap();
    let home = workspaces.ensure_space_home("space-ops").unwrap();
    assert!(workspaces
        .attach_project_repo(&home.id, external_api, None, false)
        .is_err());
}

#[test]
fn managed_project_safety_and_mn_shared_checkout_refcounting() {
    let data = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let root_path = sikemux_process::files::real_path(root.path()).unwrap();
    let terraform = root_path.join("terraform");
    let infra_home = root_path.join("infra-work");
    let studio_home = root_path.join("studio-work");
    for dir in [&terraform, &infra_home, &studio_home] {
        std::fs::create_dir_all(dir).unwrap();
    }
    crate::git::Git::quick(&terraform)
        .trimmed(&["init", "-q", "-b", "main"])
        .unwrap();

    let workspaces = Workspaces::new(Some(data.path()), None);
    workspaces.set_spaces(vec![test_space("personal")]).unwrap();

    // Managed 0-repo project under data_dir/projects/<id> is recognized as managed, excluded
    // from tracked_paths(), and never inherits space from ancestor folders.
    let managed_dir = workspaces.project_dir("proj-org-zero");
    std::fs::create_dir_all(&managed_dir).unwrap();
    assert!(workspaces.is_managed_project(&managed_dir));
    workspaces
        .mutate_projects(|projects, _, _| {
            projects.push(ProjectInfo {
                id: "proj-org-zero".into(),
                name: "Org Zero".into(),
                path: managed_dir.clone(),
                identity: Some("orgproj:org-1:p-zero".into()),
                ..ProjectInfo::default()
            });
            Ok(())
        })
        .unwrap();
    assert!(
        !workspaces.tracked_paths().contains(&managed_dir),
        "managed 0-repo project dir must stay out of tracked_paths()"
    );
    // Space inheritance skips managed project folders even if data_dir were added to a space.
    workspaces
        .add_project(
            data.path().to_path_buf(),
            Some("data".into()),
            Some("p-data".into()),
            Some("personal".into()),
        )
        .unwrap();
    let zero_view = resolved_project(&workspaces, "proj-org-zero");
    assert_eq!(zero_view.space, None);
    assert!(!zero_view.space_followed);

    // M:N shared checkout: standalone terraform + infra + studio all referencing terraform.
    let standalone = workspaces
        .add_project(
            terraform.clone(),
            Some("terraform".into()),
            Some("proj-standalone".into()),
            None,
        )
        .unwrap();
    assert_eq!(workspaces.repo_refcount(&terraform), 1);
    assert!(!workspaces.is_shared_repo(&terraform));

    workspaces
        .add_project(
            infra_home.clone(),
            Some("Infra".into()),
            Some("proj-infra".into()),
            None,
        )
        .unwrap();
    let infra = workspaces
        .attach_project_repo(
            "proj-infra",
            terraform.clone(),
            Some("terraform".into()),
            true,
        )
        .unwrap();
    // Attaching a folder that is already open as a standalone project surfaces DuplicateProjectHint.
    let hint = infra.repos[0]
        .existing_project
        .as_ref()
        .expect("duplicate project hint expected when attaching standalone project folder");
    assert_eq!(hint.project_id, standalone.id);
    assert_eq!(hint.project_name, "terraform");

    workspaces
        .add_project(
            studio_home.clone(),
            Some("Studio".into()),
            Some("proj-studio".into()),
            None,
        )
        .unwrap();
    workspaces
        .attach_project_repo(
            "proj-studio",
            terraform.clone(),
            Some("terraform".into()),
            true,
        )
        .unwrap();

    assert_eq!(workspaces.repo_refcount(&terraform), 3);
    assert!(workspaces.is_shared_repo(&terraform));
    assert!(workspaces.project_has_shared_repo("proj-infra"));
    assert!(workspaces.project_has_shared_repo("proj-studio"));

    // Removing proj-infra keeps terraform tracked because proj-studio and proj-standalone still hold it.
    let (removed_id, removed_path, released) = workspaces
        .remove_project(&infra_home, Some("proj-infra"))
        .unwrap();
    assert_eq!(removed_id, "proj-infra");
    assert_eq!(removed_path, infra_home);
    assert!(released.contains(&terraform));
    assert!(workspaces.project_info("proj-infra").is_none());
    assert!(workspaces.project_info("proj-studio").is_some());
    assert!(workspaces.project_info("proj-standalone").is_some());
    assert_eq!(workspaces.repo_refcount(&terraform), 2);
    assert!(workspaces.tracked_canonical_set().contains(&terraform));

    // Removing the remaining two projects drops refcount to 0 and removes terraform from tracked_paths().
    workspaces
        .remove_project(&studio_home, Some("proj-studio"))
        .unwrap();
    assert_eq!(workspaces.repo_refcount(&terraform), 1);
    assert!(workspaces.tracked_canonical_set().contains(&terraform));

    workspaces
        .remove_project(&terraform, Some("proj-standalone"))
        .unwrap();
    assert_eq!(workspaces.repo_refcount(&terraform), 0);
    assert!(!workspaces.tracked_canonical_set().contains(&terraform));
}

#[test]
fn shared_repo_project_ids_matches_refcounts_and_keeps_canonical_cache_across_agent_updates() {
    let data_dir = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let root_path = sikemux_process::files::real_path(root.path()).unwrap();
    let workspaces = Workspaces::new(Some(data_dir.path()), None);

    // Mirror a realistic busy host: 20 projects and 73 attached local repos (including shared repos
    // and managed 0-repo project homes).
    let shared_repo = root_path.join("shared-repo");
    std::fs::create_dir_all(&shared_repo).unwrap();
    let mut repo_dirs = Vec::new();
    for idx in 0..55 {
        let dir = root_path.join(format!("repo-{idx}"));
        std::fs::create_dir_all(&dir).unwrap();
        repo_dirs.push(dir);
    }

    for p in 0..20 {
        let proj_id = format!("proj-{p}");
        let proj_dir = if p % 5 == 0 {
            let managed = workspaces.project_dir(&proj_id);
            std::fs::create_dir_all(&managed).unwrap();
            managed
        } else {
            let dir = root_path.join(format!("workspace-{p}"));
            std::fs::create_dir_all(&dir).unwrap();
            dir
        };
        workspaces
            .add_project(
                proj_dir,
                Some(format!("Project {p}")),
                Some(proj_id.clone()),
                None,
            )
            .unwrap();
        // Attach 3 unique repos + shared repo on even projects -> 20*3 + 10 = 70 attached repos
        // plus 3 extra on proj-0 = 73 total.
        for r in 0..3 {
            let repo = &repo_dirs[(p * 3 + r) % repo_dirs.len()];
            workspaces
                .attach_project_repo(&proj_id, repo.clone(), None, r == 0)
                .unwrap();
        }
        if p % 2 == 0 {
            workspaces
                .attach_project_repo(&proj_id, shared_repo.clone(), None, false)
                .unwrap();
        }
    }
    for extra in 0..3 {
        workspaces
            .attach_project_repo("proj-0", repo_dirs[50 + extra].clone(), None, false)
            .unwrap();
    }

    let projects = workspaces.projects();
    let batch = workspaces.shared_repo_project_ids(&projects);
    for project in &projects {
        assert_eq!(
            batch.contains(&project.id),
            workspaces.project_has_shared_repo(&project.id),
            "batch shared_repo_project_ids must match project_has_shared_repo for {}",
            project.id
        );
    }
    assert!(batch.contains("proj-0"));
    assert!(batch.contains("proj-2"));

    // Warm cache size should be preserved across agent updates (which fire constantly while
    // agents stream) instead of wiping canonical_paths on every Workspaces::change().
    let warm_before = workspaces.canonical_paths.locked().entries.len();
    assert!(warm_before > 0);
    let agent = new_agent(
        "agent-streaming".to_owned(),
        "antigravity".to_owned(),
        "proj-0".to_owned(),
        projects[0].path.clone(),
        PermissionMode::WorkspaceWrite,
    );
    workspaces.put_agent(agent).unwrap();
    assert_eq!(
        workspaces.canonical_paths.locked().entries.len(),
        warm_before,
        "agent metadata updates must not clear canonical_paths cache"
    );

    // Reaches::with_resolver must not hold its cache mutex across caller execution or disk I/O
    // (re-entering resolve_path inside with_resolver would deadlock if the lock were held).
    let reentrant = workspaces.reaches.with_resolver(|resolve| {
        let first = resolve(&projects[0].path);
        let second = workspaces.reaches.resolve_path(&projects[0].path);
        (first, second)
    });
    assert_eq!(reentrant.0, reentrant.1);

    // Path mutations bump canonical_paths generation and clear both canonical_paths and reaches.
    let gen_before = workspaces.canonical_paths.locked().generation;
    workspaces.invalidate_canonical_paths();
    let cache = workspaces.canonical_paths.locked();
    assert_eq!(cache.generation, gen_before.wrapping_add(1));
    assert!(cache.entries.is_empty());
    drop(cache);

    // Warm single-pass shared-repo computation must stay sub-millisecond per call.
    let started = std::time::Instant::now();
    for _ in 0..50 {
        let ids = workspaces.shared_repo_project_ids(&projects);
        assert!(ids.contains("proj-0"));
    }
    assert!(
        started.elapsed() < std::time::Duration::from_millis(250),
        "50 warm shared_repo_project_ids passes took {:?}",
        started.elapsed()
    );
}

#[test]
fn ran_choice_preserves_original_account_when_recent_carries_selected_account() {
    use crate::agent_accounts::{Book, Profile};
    use crate::server::names::RanSession;

    let workspaces = Workspaces::new(None, None);
    let mut selected = BTreeMap::new();
    selected.insert("antigravity".into(), "profile-1a212e8b79d".into());
    workspaces
        .set_accounts(Book {
            profiles: vec![Profile {
                id: "profile-1a212e8b79d".into(),
                name: "Antigravity".into(),
                provider: "antigravity".into(),
                accent: "#4285f4".into(),
                executable_path: None,
                config_path: Some("/Users/me/.gemini-kishore-ruby".into()),
                environment_keys: Vec::new(),
            }],
            selected,
            smart: true,
            projects: BTreeMap::new(),
        })
        .unwrap();
    let built_in = Launcher {
        id: "antigravity:builtin-antigravity".into(),
        label: "Antigravity".into(),
        agent: AgentSpec::new("antigravity"),
        permission_mode: PermissionMode::Bypass,
        status: None,
        program: Some("/usr/local/bin/agy".into()),
    };
    let exhausted = Launcher {
        id: "antigravity:profile-1a212e8b79d".into(),
        label: "Antigravity".into(),
        agent: AgentSpec {
            config_path: Some("/Users/me/.gemini-kishore-ruby".into()),
            ..AgentSpec::new("antigravity")
        },
        permission_mode: PermissionMode::Bypass,
        status: None,
        program: Some("/usr/local/bin/agy".into()),
    };
    offer(&workspaces, vec![built_in, exhausted]);

    // Recent scan only scans `accounts.selected`, so Antigravity's shared conversation store
    // tags sessions from builtin-antigravity with the selected (exhausted) launcher.
    workspaces.set_recent(
        vec![Recent {
            launcher: "antigravity:profile-1a212e8b79d".into(),
            provider: "antigravity".into(),
            session_id: "sess-fugo".into(),
            title: "Audit branch".into(),
            project: PathBuf::from(PROJECT_PATH),
            cwd: PathBuf::from(PROJECT_PATH),
            active_at: 100,
        }],
        HashMap::new(),
        HashMap::new(),
    );

    let ran = RanSession {
        provider: "antigravity".into(),
        session_id: "sess-fugo".into(),
        project: PROJECT_PATH.into(),
        profile: Some("builtin-antigravity".into()),
        terminal: false,
        title: Some("Audit branch".into()),
    };
    let choice = workspaces.ran_choice(&ran, None, &[], &Vec::new()).unwrap();
    assert_eq!(
        choice.launcher, "antigravity:builtin-antigravity",
        "reopening a closed agent listed in Recent must preserve its recorded account profile"
    );

    // Pinned and trigger-held entries carry an empty launcher; ran.profile must still win over
    // the selected default account.
    workspaces.set_recent(Vec::new(), HashMap::new(), HashMap::new());
    let held = vec![(
        HeldChat {
            provider: "antigravity".into(),
            session_id: "sess-fugo".into(),
            title: "Audit branch".into(),
            project: PathBuf::from(PROJECT_PATH),
            cwd: PathBuf::from(PROJECT_PATH),
            closed_at: 100,
        },
        Vec::new(),
    )];
    let choice = workspaces.ran_choice(&ran, None, &[], &held).unwrap();
    assert_eq!(choice.launcher, "antigravity:builtin-antigravity");

    // Symmetry (no silent mid-chat account rotation): a session that ran on profile-1a212e8b79d
    // must stay on profile-1a212e8b79d even when builtin-antigravity is selected.
    let ran_second = RanSession {
        profile: Some("profile-1a212e8b79d".into()),
        ..ran.clone()
    };
    workspaces.set_recent(
        vec![Recent {
            launcher: "antigravity:builtin-antigravity".into(),
            provider: "antigravity".into(),
            session_id: "sess-fugo".into(),
            title: "Audit branch".into(),
            project: PathBuf::from(PROJECT_PATH),
            cwd: PathBuf::from(PROJECT_PATH),
            active_at: 100,
        }],
        HashMap::new(),
        HashMap::new(),
    );
    let choice = workspaces
        .ran_choice(&ran_second, None, &[], &Vec::new())
        .unwrap();
    assert_eq!(choice.launcher, "antigravity:profile-1a212e8b79d");

    // If the recorded profile was removed from the host, ran_choice falls back cleanly.
    let ran_removed = RanSession {
        profile: Some("profile-deleted".into()),
        ..ran
    };
    let choice = workspaces
        .ran_choice(&ran_removed, None, &[], &Vec::new())
        .unwrap();
    assert_eq!(choice.launcher, "antigravity:builtin-antigravity");
}
