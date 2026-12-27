#![cfg(any(target_os = "macos", target_os = "linux"))]

use crate::git::Git;
use crate::server::workspace::{add_project, close_agents, AddProjectParams, CloseAgentsParams};
use crate::server::workspace_state::WorkspaceParts;
use crate::server::worktree::build_output::{
    clear, filter_low_space_candidates, is_reclaimable_output, left, reclaim_idle_outputs, slept,
    Keeper, Outcome, RECENT_BUILD_GRACE, SET_ASIDE,
};
use crate::server::worktree::removal::remove_left;
use crate::server::worktree::{cut, AgentWorktree};
use crate::server::Core;
use crate::server::ServerCore;
use serde_json::{json, Value};
use sikemux_process::command::Child;
use sikemux_process::user_environment::command;
use sikemux_remote::server::workspace::AddProjectParamsExt;
use sikemux_repo::server::repo_state::RepoParts;
use sikemux_view::host_stats::ClearedFor;
use sikemux_wire::protocol::BuildIdentity;
use std::path::Path;
use std::time::{Duration, SystemTime};

const STAND_IN: &str = "SIKEMUX_TEST_STAND_IN";

fn git(dir: &Path, args: &[&str]) {
    Git::quick(dir).trimmed(args).unwrap();
}

fn removed_while(core: &Core, tree: &Path, mut child: Child) -> bool {
    let removed = matches!(
        clear(core, tree, ClearedFor::LowSpace, false),
        Outcome::Removed
    );
    child.kill().unwrap();
    child.wait().unwrap();
    removed
}

/// What runs from `target` in the test below: this test binary, copied there.
#[test]
#[ignore]
fn stands_in_for_a_program_in_target() {
    if std::env::var_os(STAND_IN).is_some() {
        std::thread::sleep(Duration::from_secs(30));
    }
}

/// A tools eval ran `target/debug/sikemux-host` from a worktree whose agent had ended its
/// turn, and making room took the whole `target` from under it.
#[test]
fn a_process_running_from_an_idle_worktree_keeps_its_build_output() {
    let parent = tempfile::tempdir().unwrap();
    let main = parent.path().join("app");
    std::fs::create_dir(&main).unwrap();
    git(&main, &["init", "-q"]);
    std::fs::write(main.join(".gitignore"), "target/\n").unwrap();
    git(&main, &["add", "."]);
    git(
        &main,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "base",
        ],
    );
    let tree = parent.path().join("app.worktrees/feat-eval");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/eval",
            tree.to_str().unwrap(),
        ],
    );
    let debug = tree.join("target/debug");
    std::fs::create_dir_all(&debug).unwrap();
    std::fs::write(tree.join("target/.rustc_info.json"), "{}").unwrap();
    let host = debug.join("sikemux-host");
    std::fs::copy(std::env::current_exe().unwrap(), &host).unwrap();
    let script = tree.join("run.sh");
    std::fs::write(&script, "read line\n").unwrap();
    let core = Core::new(BuildIdentity::default(), None).unwrap();

    let from_target = command(&host)
        .args(["--ignored", "--exact", "--quiet"])
        .arg("server::repo_tests::build_output::stands_in_for_a_program_in_target")
        .env(STAND_IN, "1")
        .current_dir(parent.path())
        .spawn()
        .unwrap();
    let by_program = removed_while(&core, &tree, from_target);
    let in_output_folder = command("sleep")
        .arg("30")
        .current_dir(tree.join("target"))
        .spawn()
        .unwrap();
    let by_folder = removed_while(&core, &tree, in_output_folder);
    let from_script = command("sh")
        .arg(&script)
        .stdin(sikemux_process::command::Stdio::piped())
        .current_dir(parent.path())
        .spawn()
        .unwrap();
    let by_argument = removed_while(&core, &tree, from_script);
    let with_nothing = matches!(
        clear(&core, &tree, ClearedFor::LowSpace, false),
        Outcome::Removed
    );

    assert!(!by_program, "removed while its program ran from target");
    assert!(!by_folder, "removed while a process worked inside target");
    assert!(!by_argument, "removed while a process ran a script in it");
    assert!(with_nothing);
    assert!(!tree.join("target").exists());
    assert!(std::fs::read_dir(tree.parent().unwrap())
        .unwrap()
        .flatten()
        .all(|entry| !entry.file_name().to_string_lossy().starts_with(SET_ASIDE)));
}

#[test]
fn mobile_build_outputs_are_reclaimed_while_tracked_build_source_stays() {
    let parent = tempfile::tempdir().unwrap();
    let main = parent.path().join("app");
    std::fs::create_dir_all(main.join("mobile/ios")).unwrap();
    std::fs::create_dir_all(main.join("mobile/android/app")).unwrap();
    std::fs::create_dir_all(main.join("tools/build")).unwrap();
    std::fs::create_dir_all(main.join("notes")).unwrap();
    std::fs::write(main.join(".gitignore"), "notes/build/\n").unwrap();
    std::fs::write(main.join("mobile/ios/.gitignore"), "/build/\n").unwrap();
    std::fs::write(main.join("mobile/ios/project.yml"), "name: Sikemux\n").unwrap();
    std::fs::write(main.join("mobile/android/.gitignore"), "app/build/\n").unwrap();
    std::fs::write(main.join("mobile/android/app/build.gradle.kts"), "").unwrap();
    std::fs::write(main.join("tools/build/release.sh"), "#!/bin/sh\n").unwrap();
    git(&main, &["init", "-q"]);
    git(&main, &["add", "."]);
    git(
        &main,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "base",
        ],
    );
    let tree = parent.path().join("app.worktrees/feat-mobile");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/mobile",
            tree.to_str().unwrap(),
        ],
    );
    std::fs::create_dir_all(tree.join("mobile/ios/build/derived")).unwrap();
    std::fs::write(tree.join("mobile/ios/build/derived/App"), "bin").unwrap();
    std::fs::create_dir_all(tree.join("mobile/android/app/build/outputs")).unwrap();
    std::fs::write(tree.join("mobile/android/app/build/outputs/app.apk"), "apk").unwrap();
    std::fs::create_dir_all(tree.join("notes/build")).unwrap();
    std::fs::write(tree.join("notes/build/scratch.txt"), "keep").unwrap();

    let core = Core::new(BuildIdentity::default(), None).unwrap();
    let outcome = clear(&core, &tree, ClearedFor::LowSpace, false);

    assert!(matches!(outcome, Outcome::Removed));
    assert!(!tree.join("mobile/ios/build").exists());
    assert!(!tree.join("mobile/android/app/build").exists());
    assert!(
        tree.join("tools/build/release.sh").is_file(),
        "tracked build source directory must never be deleted"
    );
    assert!(
        tree.join("notes/build/scratch.txt").is_file(),
        "unrecognized build folder without build markers must stay"
    );
}

#[test]
fn idle_cwd_does_not_block_unrelated_outputs_while_open_file_protects_its_own() {
    let parent = tempfile::tempdir().unwrap();
    let main = parent.path().join("app");
    std::fs::create_dir_all(main.join("mobile/android/app")).unwrap();
    std::fs::write(main.join(".gitignore"), "target/\n").unwrap();
    std::fs::write(main.join("mobile/android/.gitignore"), "app/build/\n").unwrap();
    std::fs::write(main.join("mobile/android/app/build.gradle.kts"), "").unwrap();
    git(&main, &["init", "-q"]);
    git(&main, &["add", "."]);
    git(
        &main,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "base",
        ],
    );
    let tree = parent.path().join("app.worktrees/feat-scoped");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/scoped",
            tree.to_str().unwrap(),
        ],
    );
    let make_outputs = || {
        std::fs::create_dir_all(tree.join("target/debug")).unwrap();
        std::fs::write(tree.join("target/.rustc_info.json"), "{}").unwrap();
        std::fs::create_dir_all(tree.join("mobile/android/app/build/outputs")).unwrap();
        std::fs::write(tree.join("mobile/android/app/build/lock"), "held").unwrap();
    };
    let core = Core::new(BuildIdentity::default(), None).unwrap();

    // Idle process sitting at the worktree root must not block clearing target or mobile build.
    make_outputs();
    let idle_root = command("sleep")
        .arg("30")
        .current_dir(&tree)
        .spawn()
        .unwrap();
    assert!(removed_while(&core, &tree, idle_root));
    assert!(!tree.join("target").exists());
    assert!(!tree.join("mobile/android/app/build").exists());

    // Process in mobile/android with an open file inside app/build keeps app/build, but still lets target go.
    make_outputs();
    let mut holding_android = command("sh")
        .args(["-c", "exec 3< app/build/lock; echo ready; sleep 30"])
        .current_dir(tree.join("mobile/android"))
        .stdout(sikemux_process::command::Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::{BufRead, BufReader};
        let mut line = String::new();
        let mut reader = BufReader::new(holding_android.stdout.take().unwrap());
        reader.read_line(&mut line).unwrap();
    }
    assert!(removed_while(&core, &tree, holding_android));
    assert!(
        !tree.join("target").exists(),
        "unrelated target/ should be cleared"
    );
    assert!(
        tree.join("mobile/android/app/build/lock").is_file(),
        "android build/ with open fd should be kept"
    );
}

fn committed(dir: &Path) {
    git(dir, &["config", "user.name", "t"]);
    git(dir, &["config", "user.email", "t@t"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", "work"]);
}

fn untouched_for_days(tree: &Path) {
    let days_ago = SystemTime::now() - Duration::from_secs(4 * 24 * 60 * 60);
    let record = Git::quick(tree)
        .trimmed(&["rev-parse", "--absolute-git-dir"])
        .unwrap();
    for file in [Path::new(&record).join("logs/HEAD"), tree.join(".git")] {
        let file = std::fs::OpenOptions::new().write(true).open(file).unwrap();
        file.set_modified(days_ago).unwrap();
    }
}

/// The first sweep of checkouts with work left in them took every idle worktree beside a project,
/// and most of those in two projects had been added with `git worktree add`.
#[tokio::test]
async fn a_worktree_sikemux_did_not_make_stays_however_long_it_is_untouched() {
    let parent = tempfile::tempdir().unwrap();
    let main = sikemux_process::files::real_path(parent.path())
        .unwrap()
        .join("app");
    std::fs::create_dir(&main).unwrap();
    git(&main, &["init", "-q", "-b", "main"]);
    committed(&main);
    let by_hand = main.with_file_name("app.worktrees").join("by-hand");
    let target = by_hand.to_str().unwrap();
    git(&main, &["worktree", "add", "-q", "-b", "by-hand", target]);
    let (_, made_here) = cut(&main, "feat/made-here", "HEAD").unwrap();
    for tree in [&by_hand, &made_here] {
        committed(tree);
        untouched_for_days(tree);
    }
    let core = Core::new(BuildIdentity::default(), None).unwrap();
    core.workspaces().project_for(&main).unwrap();

    let taken = left(&core);
    for (repo, tree, work) in &taken {
        remove_left(&core, repo, tree, *work).await;
    }
    assert!(!made_here.exists());
    assert!(taken.iter().all(|(_, tree, _)| *tree != by_hand));

    if let Some((repo, _, work)) = taken.first() {
        remove_left(&core, repo, &by_hand, *work).await;
    }
    assert!(by_hand.join(".git").is_file());
}

/// Landed checkouts of closed agents stayed for days, holding only folders our own builds and
/// Astro had filled.
#[tokio::test]
async fn a_landed_worktree_goes_unless_it_holds_a_file_nothing_can_make_again() {
    let parent = tempfile::tempdir().unwrap();
    let main = sikemux_process::files::real_path(parent.path())
        .unwrap()
        .join("app");
    std::fs::create_dir(&main).unwrap();
    git(&main, &["init", "-q", "-b", "main"]);
    std::fs::write(
        main.join(".gitignore"),
        ".astro/\n.env\ndocs/research/\ngenerated/\n",
    )
    .unwrap();
    git(&main, &["add", "."]);
    committed(&main);
    std::fs::write(main.join(".env"), "KEY=main").unwrap();
    let holding = |branch: &str, files: &[(&str, &str)]| {
        let (_, tree) = cut(&main, branch, "HEAD").unwrap();
        for (file, text) in files {
            let file = tree.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        untouched_for_days(&tree);
        tree
    };
    let rebuilt = holding(
        "rebuilt",
        &[
            ("docs-site/.astro/types.d.ts", "x"),
            (
                "generated/CACHEDIR.TAG",
                "Signature: 8a477f597d28d172789f06886806bc55\n",
            ),
            ("generated/lib/core.a", "x"),
            (".env", "KEY=main"),
        ],
    );
    let kept = [
        holding("notes", &[("docs/research/plan.md", "x")]),
        holding("env", &[(".env", "KEY=mine")]),
        holding("unmarked", &[("generated/lib/core.a", "x")]),
    ];
    let core = Core::new(BuildIdentity::default(), None).unwrap();
    core.workspaces().project_for(&main).unwrap();

    let taken = left(&core);
    assert_eq!(taken.len(), 4);
    for (repo, tree, work) in &taken {
        remove_left(&core, repo, tree, *work).await;
    }

    assert!(!rebuilt.exists());
    for tree in kept {
        assert!(tree.join(".git").is_file(), "removed {}", tree.display());
    }
}

fn age_tree_and_outputs(tree: &Path, age: Duration) {
    let old = SystemTime::now() - age;
    let record = Git::quick(tree)
        .trimmed(&["rev-parse", "--absolute-git-dir"])
        .unwrap();
    for file in [Path::new(&record).join("logs/HEAD"), tree.join(".git")] {
        let file = std::fs::OpenOptions::new().write(true).open(file).unwrap();
        file.set_modified(old).unwrap();
    }
    fn set_dir_tree_mtime(dir: &Path, at: SystemTime) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                set_dir_tree_mtime(&path, at);
            } else if entry.file_type().is_ok_and(|kind| kind.is_file()) {
                if let Ok(file) = std::fs::OpenOptions::new().write(true).open(&path) {
                    let _ = file.set_modified(at);
                }
            }
        }
        if let Ok(file) = std::fs::File::open(dir) {
            let _ = file.set_modified(at);
        }
    }
    for rel in [
        "target",
        "node_modules",
        "mobile/ios/build",
        "mobile/android/app/build",
    ] {
        let path = tree.join(rel);
        if path
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_dir())
        {
            set_dir_tree_mtime(&path, old);
        }
    }
}

fn populate_worktree_outputs(tree: &Path) {
    std::fs::create_dir_all(tree.join("target/aarch64-apple-ios/debug/deps")).unwrap();
    std::fs::write(tree.join("target/.rustc_info.json"), "{}").unwrap();
    std::fs::write(
        tree.join("target/aarch64-apple-ios/debug/deps/libcore.rlib"),
        "rlib",
    )
    .unwrap();
    std::fs::create_dir_all(tree.join("node_modules/pkg")).unwrap();
    std::fs::write(tree.join("node_modules/pkg/index.js"), "export {};").unwrap();
    std::fs::create_dir_all(tree.join("mobile/ios/build/derived")).unwrap();
    std::fs::write(tree.join("mobile/ios/build/derived/App"), "bin").unwrap();
    std::fs::create_dir_all(tree.join("mobile/android/app/build/outputs")).unwrap();
    std::fs::write(tree.join("mobile/android/app/build/outputs/app.apk"), "apk").unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn live_asleep_agent_worktree_outputs_survive_sleep_idle_and_low_space_sweeps() {
    let parent = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(parent.path()).unwrap();
    let main = root.join("app");
    std::fs::create_dir_all(main.join("mobile/ios")).unwrap();
    std::fs::create_dir_all(main.join("mobile/android/app")).unwrap();
    std::fs::write(main.join(".gitignore"), "target/\nnode_modules/\n").unwrap();
    std::fs::write(main.join("mobile/ios/.gitignore"), "/build/\n").unwrap();
    std::fs::write(main.join("mobile/ios/project.yml"), "name: Sikemux\n").unwrap();
    std::fs::write(main.join("mobile/android/.gitignore"), "app/build/\n").unwrap();
    std::fs::write(main.join("mobile/android/app/build.gradle.kts"), "").unwrap();
    git(&main, &["init", "-q", "-b", "main"]);
    git(&main, &["add", "."]);
    committed(&main);

    let wt_dir = root.join("app.worktrees");
    let asleep_tree = wt_dir.join("feat-asleep");
    let symlink_target_tree = wt_dir.join("feat-symlink-owned");
    let closed_tree = wt_dir.join("feat-closed");
    for (branch, tree) in [
        ("feat/asleep", &asleep_tree),
        ("feat/symlink-owned", &symlink_target_tree),
        ("feat/closed", &closed_tree),
    ] {
        git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                branch,
                tree.to_str().unwrap(),
            ],
        );
        populate_worktree_outputs(tree);
        age_tree_and_outputs(tree, Duration::from_secs(2 * 60 * 60));
    }

    let symlink_alias = root.join("wt-alias");
    std::os::unix::fs::symlink(&symlink_target_tree, &symlink_alias).unwrap();

    let core = Core::new(BuildIdentity::default(), None).unwrap();
    let project = add_project(&core, AddProjectParams::at(main.clone()))
        .await
        .unwrap();

    for (id, cwd, worktree_path, branch) in [
        (
            "agent-ryusei",
            asleep_tree.clone(),
            asleep_tree.clone(),
            "feat/asleep",
        ),
        (
            "agent-rolo",
            main.clone(),
            symlink_alias.clone(),
            "feat/symlink-owned",
        ),
    ] {
        let draft: serde_json::Map<String, Value> = serde_json::from_value(json!({
            "id": id,
            "provider": "claude",
            "project": project.id,
            "cwd": cwd,
            "title": id,
            "permissionMode": "auto",
        }))
        .unwrap();
        core.workspaces().put_agent_draft(draft).unwrap();
        core.workspaces()
            .edit_agent(id, |agent| {
                agent.asleep = true;
                agent.worktree = Some(AgentWorktree {
                    repo: main.clone(),
                    path: worktree_path,
                    branch: branch.to_owned(),
                    base: Some("main".to_owned()),
                    start_sha: String::new(),
                    name: id.to_owned(),
                    first_port: None,
                });
            })
            .unwrap();
    }

    // Auto-sleep (unlanded or landed) must never wipe a live agent's build outputs.
    slept(&core, "agent-ryusei");
    core.build_outputs().landed("agent-ryusei");
    slept(&core, "agent-ryusei");
    std::thread::sleep(Duration::from_millis(150));

    // Direct clear() must keep both live sleeping agents' worktrees (by cwd and by symlinked worktree.path).
    assert!(matches!(
        clear(&core, &asleep_tree, ClearedFor::LowSpace, false),
        Outcome::Kept(Keeper::Agent(_))
    ));
    assert!(matches!(
        clear(&core, &symlink_target_tree, ClearedFor::LowSpace, false),
        Outcome::Kept(Keeper::Agent(_))
    ));

    // Disk-pressure candidate filter must spare both live agents and only pick the closed checkout.
    let (low_space, by_agents, by_recent) = filter_low_space_candidates(
        &core,
        vec![
            asleep_tree.clone(),
            symlink_target_tree.clone(),
            closed_tree.clone(),
        ],
        RECENT_BUILD_GRACE,
    );
    assert_eq!(by_agents, 2);
    assert_eq!(by_recent, 0);
    assert_eq!(
        low_space
            .iter()
            .map(|(_, path)| path.clone())
            .collect::<Vec<_>>(),
        vec![closed_tree.clone()]
    );

    // Hourly idle sweep must keep both live agents' outputs while reclaiming the unowned closed checkout.
    reclaim_idle_outputs(&core);
    for tree in [&asleep_tree, &symlink_target_tree] {
        assert!(tree.join("target/.rustc_info.json").is_file());
        assert!(tree.join("node_modules/pkg/index.js").is_file());
        assert!(tree.join("mobile/ios/build/derived/App").is_file());
        assert!(tree
            .join("mobile/android/app/build/outputs/app.apk")
            .is_file());
    }
    assert!(!closed_tree.join("target").exists());
    assert!(!closed_tree.join("mobile/ios/build").exists());
    assert!(!closed_tree.join("mobile/android/app/build").exists());

    // Once the live agent is closed, its aged worktree becomes reclaimable under disk pressure.
    close_agents(
        &core,
        CloseAgentsParams {
            agent_ids: vec!["agent-ryusei".to_owned()],
        },
    )
    .unwrap();
    // Wait briefly for close_agents' background cleanup, then repopulate and age to verify
    // low-space sweeps reclaim a closed worktree while still sparing the remaining live agent.
    std::thread::sleep(Duration::from_millis(150));
    populate_worktree_outputs(&asleep_tree);
    age_tree_and_outputs(&asleep_tree, Duration::from_secs(2 * 60 * 60));
    let (after_close, by_agents_after, _) = filter_low_space_candidates(
        &core,
        vec![asleep_tree.clone(), symlink_target_tree.clone()],
        RECENT_BUILD_GRACE,
    );
    assert_eq!(by_agents_after, 1);
    assert_eq!(
        after_close
            .iter()
            .map(|(_, path)| path.clone())
            .collect::<Vec<_>>(),
        vec![asleep_tree.clone()]
    );
    assert!(matches!(
        clear(&core, &asleep_tree, ClearedFor::LowSpace, false),
        Outcome::Removed
    ));
    assert!(!asleep_tree.join("target").exists());
}

#[test]
fn recent_build_checkout_is_spared_under_low_space_and_symlinks_never_delete_main() {
    let parent = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(parent.path()).unwrap();
    let main = root.join("app");
    std::fs::create_dir_all(main.join("mobile/ios")).unwrap();
    std::fs::write(main.join(".gitignore"), "target/\nnode_modules\n").unwrap();
    std::fs::write(main.join("mobile/ios/.gitignore"), "/build\n").unwrap();
    std::fs::write(main.join("mobile/ios/project.yml"), "name: Sikemux\n").unwrap();
    git(&main, &["init", "-q", "-b", "main"]);
    git(&main, &["add", "."]);
    committed(&main);

    std::fs::create_dir_all(main.join("node_modules/pkg")).unwrap();
    std::fs::write(main.join("node_modules/pkg/index.js"), "main").unwrap();
    std::fs::create_dir_all(main.join("mobile/ios/build/derived")).unwrap();
    std::fs::write(main.join("mobile/ios/build/derived/App"), "main-ios").unwrap();

    let wt_dir = root.join("app.worktrees");
    let recent_tree = wt_dir.join("feat-recent");
    let stale_tree = wt_dir.join("feat-stale");
    for (branch, tree) in [("feat/recent", &recent_tree), ("feat/stale", &stale_tree)] {
        git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                branch,
                tree.to_str().unwrap(),
            ],
        );
    }

    // Recent checkout: old target root, freshly updated nested cross-compile deps dir.
    std::fs::create_dir_all(recent_tree.join("target/aarch64-apple-ios/debug/deps")).unwrap();
    std::fs::write(recent_tree.join("target/.rustc_info.json"), "{}").unwrap();
    age_tree_and_outputs(&recent_tree, Duration::from_secs(2 * 60 * 60));
    std::fs::write(
        recent_tree.join("target/aarch64-apple-ios/debug/deps/fresh.rlib"),
        "new",
    )
    .unwrap();

    // Stale checkout: old target dir plus symlinks to main's node_modules and mobile/ios/build.
    std::fs::create_dir_all(stale_tree.join("target/debug")).unwrap();
    std::fs::write(stale_tree.join("target/.rustc_info.json"), "{}").unwrap();
    age_tree_and_outputs(&stale_tree, Duration::from_secs(2 * 60 * 60));
    std::os::unix::fs::symlink(main.join("node_modules"), stale_tree.join("node_modules")).unwrap();
    std::os::unix::fs::symlink(
        main.join("mobile/ios/build"),
        stale_tree.join("mobile/ios/build"),
    )
    .unwrap();
    assert!(!is_reclaimable_output(&stale_tree.join("node_modules")));
    assert!(!is_reclaimable_output(&stale_tree.join("mobile/ios/build")));

    let core = Core::new(BuildIdentity::default(), None).unwrap();
    let (candidates, by_agents, by_recent) = filter_low_space_candidates(
        &core,
        vec![recent_tree.clone(), stale_tree.clone()],
        RECENT_BUILD_GRACE,
    );
    assert_eq!(by_agents, 0);
    assert_eq!(by_recent, 1);
    assert_eq!(
        candidates
            .iter()
            .map(|(_, path)| path.clone())
            .collect::<Vec<_>>(),
        vec![stale_tree.clone()]
    );

    assert!(matches!(
        clear(&core, &stale_tree, ClearedFor::LowSpace, false),
        Outcome::Removed
    ));
    assert!(!stale_tree.join("target").exists());
    assert!(
        stale_tree
            .join("node_modules")
            .symlink_metadata()
            .is_ok_and(|meta| meta.file_type().is_symlink()),
        "symlinked node_modules must not be removed"
    );
    assert!(
        stale_tree
            .join("mobile/ios/build")
            .symlink_metadata()
            .is_ok_and(|meta| meta.file_type().is_symlink()),
        "symlinked mobile/ios/build must not be removed"
    );
    assert!(main.join("node_modules/pkg/index.js").is_file());
    assert!(main.join("mobile/ios/build/derived/App").is_file());
}

#[tokio::test]
async fn closed_project_worktrees_sweep_clean_landed_only_and_protect_dirty_or_live() {
    let parent = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(parent.path()).unwrap();
    let data_dir = root.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();

    let open_main = root.join("open-repo");
    std::fs::create_dir(&open_main).unwrap();
    std::fs::write(open_main.join("README.md"), "open\n").unwrap();
    git(&open_main, &["init", "-q", "-b", "main"]);
    git(&open_main, &["add", "."]);
    committed(&open_main);

    let closed_main = root.join("closed-repo");
    std::fs::create_dir(&closed_main).unwrap();
    std::fs::write(closed_main.join(".gitignore"), "target/\n").unwrap();
    std::fs::write(closed_main.join("README.md"), "base\n").unwrap();
    git(&closed_main, &["init", "-q", "-b", "main"]);
    git(&closed_main, &["add", "."]);
    committed(&closed_main);

    // Record the closed repo in the host-local registry without opening it in workspaces().
    sikemux_repo::server::worktree::registry::record(Some(&data_dir), &closed_main);

    // 1. Clean, landed, Sikemux-made worktree (untouched > 1h) -> must be swept as Landed.
    let (_, clean_tree) = cut(&closed_main, "feat/clean-closed", "HEAD").unwrap();
    std::fs::create_dir_all(clean_tree.join("target/debug")).unwrap();
    std::fs::write(clean_tree.join("target/.rustc_info.json"), "{}").unwrap();
    age_tree_and_outputs(&clean_tree, Duration::from_secs(2 * 60 * 60));

    // 2. Dirty Sikemux-made worktree (uncommitted file, aged 5 days) -> must stay untouched.
    let (_, dirty_tree) = cut(&closed_main, "feat/dirty-closed", "HEAD").unwrap();
    std::fs::write(dirty_tree.join("wip.txt"), "uncommitted\n").unwrap();
    age_tree_and_outputs(&dirty_tree, Duration::from_secs(5 * 24 * 60 * 60));

    // 3. Unmerged Sikemux-made worktree (extra commit, aged 5 days) -> must stay untouched.
    let (_, unmerged_tree) = cut(&closed_main, "feat/unmerged-closed", "HEAD").unwrap();
    std::fs::write(unmerged_tree.join("extra.txt"), "not on main\n").unwrap();
    git(&unmerged_tree, &["add", "extra.txt"]);
    committed(&unmerged_tree);
    age_tree_and_outputs(&unmerged_tree, Duration::from_secs(5 * 24 * 60 * 60));

    // 4. Hand-created (non-Sikemux) clean worktree -> must stay untouched.
    let manual_tree = root.join("closed-repo.worktrees/manual-clean");
    git(
        &closed_main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "manual/clean",
            manual_tree.to_str().unwrap(),
        ],
    );
    age_tree_and_outputs(&manual_tree, Duration::from_secs(5 * 24 * 60 * 60));

    // 5. Clean Sikemux-made worktree held by a live Cargo lock -> must stay untouched.
    let (_, locked_tree) = cut(&closed_main, "feat/locked-closed", "HEAD").unwrap();
    std::fs::create_dir_all(locked_tree.join("target/debug")).unwrap();
    std::fs::write(locked_tree.join("target/.rustc_info.json"), "{}").unwrap();
    age_tree_and_outputs(&locked_tree, Duration::from_secs(2 * 60 * 60));
    let cargo_lock = std::fs::File::create(locked_tree.join("target/debug/.cargo-lock")).unwrap();
    cargo_lock.lock().unwrap();

    // 6. Clean Sikemux-made worktree owned by a live (sleeping) agent -> must stay untouched.
    let (live_branch, live_tree) = cut(&closed_main, "feat/live-closed", "HEAD").unwrap();
    std::fs::create_dir_all(live_tree.join("target/debug")).unwrap();
    std::fs::write(live_tree.join("target/.rustc_info.json"), "{}").unwrap();
    age_tree_and_outputs(&live_tree, Duration::from_secs(5 * 24 * 60 * 60));

    let core = Core::new(BuildIdentity::default(), Some(&data_dir)).unwrap();
    let open_project = add_project(&core, AddProjectParams::at(open_main.clone()))
        .await
        .unwrap();
    assert!(!core.workspaces().project_paths().contains(&closed_main));

    let draft: serde_json::Map<String, Value> = serde_json::from_value(json!({
        "id": "agent-live-closed",
        "provider": "claude",
        "project": open_project.id,
        "cwd": live_tree,
        "title": "agent-live-closed",
        "permissionMode": "auto",
    }))
    .unwrap();
    core.workspaces().put_agent_draft(draft).unwrap();
    core.workspaces()
        .edit_agent("agent-live-closed", |agent| {
            agent.asleep = true;
            agent.worktree = Some(AgentWorktree {
                repo: closed_main.clone(),
                path: live_tree.clone(),
                branch: live_branch,
                base: Some("main".to_owned()),
                start_sha: String::new(),
                name: "agent-live-closed".to_owned(),
                first_port: None,
            });
        })
        .unwrap();

    let found = left(&core);
    let paths: Vec<_> = found.iter().map(|(_, tree, _)| tree.clone()).collect();
    assert_eq!(paths, vec![clean_tree.clone()]);
    assert!(matches!(
        found.first(),
        Some((_, _, sikemux_repo::server::worktree::removal::Work::Landed))
    ));

    // Idle build-output sweep reclaims closed clean_tree's target, spares live_tree and locked_tree.
    reclaim_idle_outputs(&core);
    assert!(!clean_tree.join("target").exists());
    assert!(
        live_tree.join("target").exists(),
        "live agent worktree in closed project must keep its target/"
    );
    assert!(
        locked_tree.join("target").exists(),
        "cargo-locked worktree in closed project must keep its target/"
    );
    drop(cargo_lock);
}
