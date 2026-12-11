use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use sikemux_wire::protocol::{ChatLaunch, PermissionMode};

use crate::server::chat::Origin;
use crate::server::chat_state::ChatParts;
use crate::server::edits::guard;
use crate::server::edits::tests_git::git_in;
use crate::server::names::Starting;
use crate::server::workspace::{add_project, AddProjectParams, AddProjectParamsExt};
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{Core, ServerCore};

fn init_repo(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git_in(dir, &["init", "-q", "-b", "main"]);
    git_in(dir, &["config", "user.name", "t"]);
    git_in(dir, &["config", "user.email", "t@t"]);
    std::fs::write(dir.join("file.txt"), "hello\n").unwrap();
    git_in(dir, &["add", "file.txt"]);
    git_in(dir, &["commit", "-qm", "init"]);
}

fn chat_in(core: &Arc<Core>, agent_id: &str, dir: &Path) -> impl Sized {
    let launch = ChatLaunch {
        agent_id: agent_id.into(),
        provider: "claude".into(),
        cwd: dir.to_path_buf(),
        program: "/bin/false".into(),
        args: Vec::new(),
        env: Default::default(),
        mcp_servers: Vec::new(),
        resume_id: None,
        permission_mode: PermissionMode::Bypass,
        model: None,
        model_provider: None,
        effort: None,
        account: None,
        fallbacks: Vec::new(),
    };
    core.chats()
        .insert(core, launch, Origin::default(), None)
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn non_managed_shots_checkout_is_allowed_while_shared_project_checkout_is_protected() {
    let core = Core::new(Default::default(), None).unwrap();
    let root = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(root.path()).unwrap();

    let project_repo = root.join("sikemux");
    init_repo(&project_repo);
    add_project(&core, AddProjectParams::at(project_repo.clone()))
        .await
        .unwrap();

    let polyrepo = root.join("workspace");
    let child_repo = polyrepo.join("api");
    init_repo(&child_repo);
    add_project(&core, AddProjectParams::at(polyrepo.clone()))
        .await
        .unwrap();

    let shots_checkout = root.join("Library/Caches/com.nodelike.sikemux/shots/checkout");
    std::fs::create_dir_all(shots_checkout.parent().unwrap()).unwrap();
    git_in(
        shots_checkout.parent().unwrap(),
        &[
            "clone",
            "--quiet",
            "--shared",
            project_repo.to_str().unwrap(),
            shots_checkout.to_str().unwrap(),
        ],
    );

    let outside_clone = root.join("scratch/outside");
    init_repo(&outside_clone);

    let project_str = project_repo.to_string_lossy().into_owned();
    for agent_id in ["agent-a", "agent-b"] {
        core.names().give(
            Starting {
                agent_id,
                project: project_str.clone(),
                provider: None,
                resume_id: None,
            },
            HashSet::from(["agent-a".into(), "agent-b".into()]),
        );
    }
    let _chat_a = chat_in(&core, "agent-a", &project_repo);
    let _chat_b = chat_in(&core, "agent-b", &project_repo);

    assert!(guard::in_project(&core, &project_repo).unwrap());
    assert!(guard::in_project(&core, &child_repo).unwrap());
    assert!(!guard::in_project(&core, &shots_checkout).unwrap());
    assert!(!guard::in_project(&core, &outside_clone).unwrap());

    let shared_others = guard::others(&core, "agent-a", &project_repo, &[]).unwrap();
    assert!(
        !shared_others.is_empty(),
        "shared project checkout must still report co-occupants"
    );
    assert!(guard::others(&core, "agent-a", &shots_checkout, &[])
        .unwrap()
        .is_empty());
    assert!(guard::others(&core, "agent-a", &outside_clone, &[])
        .unwrap()
        .is_empty());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn agent_started_task_session_registers_caller_for_git_guard() {
    use crate::server::serving::ServeCore;
    use sikemux_pty::task::{TaskSource, TaskSpawnRequest};
    use sikemux_wire::protocol::SpawnTarget;
    use std::collections::HashMap;

    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let dir_str = sikemux_process::files::real_path(dir.path())
        .unwrap()
        .to_string_lossy()
        .into_owned();

    let spawn_task = |execution_id: &str, agent_id: Option<&str>| {
        let core = core.clone();
        let dir_str = dir_str.clone();
        let request = TaskSpawnRequest {
            execution_id: execution_id.into(),
            terminal_key: format!("term-{execution_id}"),
            task_id: format!("cmd-{execution_id}"),
            label: "Guard caller test".into(),
            project: dir_str.clone(),
            source: TaskSource::Project,
            command: "sleep 30".into(),
            cwd: dir_str,
            env: HashMap::new(),
            cols: 80,
            rows: 24,
            agent_id: agent_id.map(str::to_owned),
        };
        async move {
            crate::server::launching::spawn(
                core.clone(),
                core.launch_identity(),
                Box::new(SpawnTarget::Task { request }),
                None,
            )
            .await
            .unwrap()
        }
    };

    let agent_task = spawn_task("exec-agent", Some("agent-task-caller")).await;
    let agent_id = agent_task.id();
    agent_task.start(&core);

    let person_task = spawn_task("exec-person", None).await;
    let person_id = person_task.id();
    person_task.start(&core);

    let agent_pid = core.session(agent_id).unwrap().pid().unwrap();
    let person_pid = core.session(person_id).unwrap().pid().unwrap();

    assert_eq!(
        sikemux_agents::callers::agent_of(agent_pid).as_deref(),
        Some("agent-task-caller")
    );
    assert_eq!(sikemux_agents::callers::agent_of(person_pid), None);

    if let Some(target) = core.take_session_for_kill(agent_id) {
        crate::server::session::kill(&core, &target);
    }
    if let Some(target) = core.take_session_for_kill(person_id) {
        crate::server::session::kill(&core, &target);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn managed_project_matching_uses_common_dir_and_direct_polyrepo_children() {
    let core = Core::new(Default::default(), None).unwrap();
    let root = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(root.path()).unwrap();

    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    add_project(&core, AddProjectParams::at(home.clone()))
        .await
        .unwrap();

    let project_repo = home.join("proj/pers/sikemux");
    init_repo(&project_repo);
    add_project(&core, AddProjectParams::at(project_repo.clone()))
        .await
        .unwrap();

    let other_project = home.join("proj/pers/eqrs");
    init_repo(&other_project);
    add_project(&core, AddProjectParams::at(other_project.clone()))
        .await
        .unwrap();

    let monorepo = home.join("proj/pers/monorepo");
    init_repo(&monorepo);
    let monorepo_sub = monorepo.join("packages/web");
    std::fs::create_dir_all(&monorepo_sub).unwrap();
    add_project(&core, AddProjectParams::at(monorepo_sub.clone()))
        .await
        .unwrap();

    let direct_child = home.join("direct-repo");
    init_repo(&direct_child);
    let direct_worktree = home.join("direct-repo.worktrees/feat");
    std::fs::create_dir_all(direct_worktree.parent().unwrap()).unwrap();
    git_in(
        &direct_child,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/direct",
            direct_worktree.to_str().unwrap(),
        ],
    );

    let project_worktree = home.join("proj/pers/sikemux.worktrees/feat");
    std::fs::create_dir_all(project_worktree.parent().unwrap()).unwrap();
    git_in(
        &project_repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/sikemux",
            project_worktree.to_str().unwrap(),
        ],
    );

    let external_front = home.join("projects/personal/sikemux-front");
    init_repo(&external_front);

    let shots_checkout = home.join("Library/Caches/com.nodelike.sikemux/shots/checkout");
    init_repo(&shots_checkout);

    let nested_marketing = project_repo.join("marketing");
    init_repo(&nested_marketing);

    let non_git = home.join("scratch");
    std::fs::create_dir_all(&non_git).unwrap();

    assert!(guard::in_project(&core, &project_repo).unwrap());
    assert!(guard::in_project(&core, &project_repo.join(".git")).unwrap());
    assert!(guard::in_project(&core, &project_worktree).unwrap());
    assert!(guard::in_project(&core, &other_project).unwrap());
    assert!(guard::in_project(&core, &other_project.join(".git")).unwrap());
    assert!(guard::in_project(&core, &monorepo).unwrap());
    assert!(guard::in_project(&core, &direct_child).unwrap());
    assert!(guard::in_project(&core, &direct_child.join(".git")).unwrap());
    assert!(guard::in_project(&core, &direct_worktree).unwrap());

    assert!(!guard::in_project(&core, &external_front).unwrap());
    assert!(!guard::in_project(&core, &external_front.join(".git")).unwrap());
    assert!(!guard::in_project(&core, &shots_checkout).unwrap());
    assert!(!guard::in_project(&core, &shots_checkout.join(".git")).unwrap());
    assert!(!guard::in_project(&core, &nested_marketing).unwrap());
    assert!(!guard::in_project(&core, &nested_marketing.join(".git")).unwrap());
    assert!(guard::in_project(&core, &non_git).is_err());

    #[cfg(unix)]
    {
        let symlinked = home.join("projects/personal/sikemux");
        std::os::unix::fs::symlink(&project_repo, &symlinked).unwrap();
        assert!(guard::in_project(&core, &symlinked).unwrap());
    }
}
