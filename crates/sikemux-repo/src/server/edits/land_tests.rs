use super::*;
use crate::server::edits::tests_git::git_in;

/// Lands `worktree` by itself, as the land queue lands a batch of one: the
/// files that took the landed lines merged in.
fn land_from(worktree: &AgentWorktree, signing: &Signing) -> Result<Vec<String>, String> {
    let base = worktree.base.as_deref().unwrap_or_default();
    let tip = line(git(&worktree.repo, &["rev-parse", base])?);
    let head = line(git(&worktree.path, &["rev-parse", "HEAD"])?);
    let laid = lay(signing, &worktree.repo, &head, None, &tip, base)?.ok_or("nothing to land")?;
    let merged = put(&worktree.repo, base, &tip, &laid.tip).map_err(|not| match not {
        NotPut::Clash(paths) => format!("{paths:?}"),
        NotPut::Moved => "moved".to_owned(),
        NotPut::Failed(why) => why,
    })?;
    follow(signing, &worktree.path, &head, &laid.tip);
    Ok(merged)
}

#[test]
fn landing_merges_into_files_others_changed_and_refuses_a_clash() {
    let root = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(root.path()).unwrap();
    let main = root.join("project");
    std::fs::create_dir(&main).unwrap();
    git_in(&main, &["init", "-q", "-b", "main"]);
    std::fs::write(main.join("a.txt"), "one\ntwo\nthree\nfour\nfive\n").unwrap();
    std::fs::write(main.join("b.txt"), "b\n").unwrap();
    git_in(&main, &["add", "."]);
    git_in(&main, &["commit", "-qm", "base"]);
    let start_sha = git_in(&main, &["rev-parse", "HEAD"]);
    let tree = root.join("tree");
    git_in(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "sikemux/work",
            &tree.to_string_lossy(),
        ],
    );
    std::fs::write(tree.join("a.txt"), "ONE\ntwo\nthree\nfour\nfive\n").unwrap();
    git_in(&tree, &["commit", "-qam", "worker: first line"]);
    std::fs::write(main.join("a.txt"), "one\ntwo\nthree\nfour\nFIVE\n").unwrap();
    std::fs::write(main.join("b.txt"), "b changed by someone\n").unwrap();
    let worktree = AgentWorktree {
        repo: main.clone(),
        path: tree.clone(),
        branch: "sikemux/work".into(),
        base: Some("main".into()),
        start_sha,
        name: String::new(),
        first_port: None,
    };
    let signing = Signing {
        key: None,
        hosts: Vec::new(),
    };
    let landed = land_from(&worktree, &signing).unwrap();
    assert_eq!(landed, ["a.txt"]);
    assert_eq!(
        git_in(&main, &["log", "-1", "--format=%s", "main"]),
        "worker: first line"
    );
    let a = std::fs::read_to_string(main.join("a.txt")).unwrap();
    assert_eq!(a, "ONE\ntwo\nthree\nfour\nFIVE\n");
    assert_eq!(
        std::fs::read_to_string(main.join("b.txt")).unwrap(),
        "b changed by someone\n"
    );
    assert_eq!(git_in(&main, &["diff", "--cached", "--name-only"]), "");
    assert_eq!(
        git_in(&tree, &["rev-parse", "HEAD"]),
        git_in(&main, &["rev-parse", "main"])
    );

    std::fs::write(
        tree.join("a.txt"),
        "ONE\ntwo\nthree\nfour\nfive, the worker's\n",
    )
    .unwrap();
    git_in(&tree, &["commit", "-qam", "worker: last line"]);
    let before = git_in(&main, &["rev-parse", "main"]);
    assert!(land_from(&worktree, &signing)
        .err()
        .unwrap_or_default()
        .contains("a.txt"));
    assert_eq!(git_in(&main, &["rev-parse", "main"]), before);
}

#[test]
fn landing_a_commit_a_push_already_made_again_adds_no_empty_copy() {
    let root = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(root.path()).unwrap();
    let main = root.join("project");
    std::fs::create_dir(&main).unwrap();
    git_in(&main, &["init", "-q", "-b", "main"]);
    std::fs::write(main.join("a.txt"), "one\ntwo\nthree\nfour\nfive\nsix\n").unwrap();
    git_in(&main, &["add", "."]);
    git_in(&main, &["commit", "-qm", "base"]);
    let start_sha = git_in(&main, &["rev-parse", "HEAD"]);
    let tree = root.join("tree");
    git_in(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "sikemux/work",
            &tree.to_string_lossy(),
        ],
    );
    std::fs::write(tree.join("a.txt"), "one\ntwo\nthree\nFOUR\nfive\nsix\n").unwrap();
    git_in(&tree, &["commit", "-qam", "worker: fourth line"]);
    std::fs::write(main.join("a.txt"), "ONE\ntwo\nthree\nfour\nfive\nsix\n").unwrap();
    git_in(&main, &["commit", "-qam", "pushed first: first line"]);
    std::fs::write(main.join("a.txt"), "ONE\ntwo\nthree\nFOUR\nfive\nsix\n").unwrap();
    git_in(&main, &["commit", "-qam", "worker: fourth line"]);
    let before = git_in(&main, &["rev-parse", "main"]);
    let worktree = AgentWorktree {
        repo: main.clone(),
        path: tree.clone(),
        branch: "sikemux/work".into(),
        base: Some("main".into()),
        start_sha,
        name: String::new(),
        first_port: None,
    };
    let signing = Signing {
        key: None,
        hosts: Vec::new(),
    };
    let head = git_in(&tree, &["rev-parse", "HEAD"]);
    assert!(lay(&signing, &main, &head, None, &before, "main")
        .unwrap()
        .is_none());
    assert!(land_from(&worktree, &signing).is_err());
    assert_eq!(git_in(&main, &["rev-parse", "main"]), before);
}

#[cfg(unix)]
#[test]
fn landing_gives_each_file_the_mode_its_commit_holds() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(root.path()).unwrap();
    let main = root.join("project");
    std::fs::create_dir(&main).unwrap();
    git_in(&main, &["init", "-q", "-b", "main"]);
    std::fs::write(main.join("becomes-executable.sh"), "echo\n").unwrap();
    std::fs::write(main.join("edited.sh"), "one\n").unwrap();
    std::fs::set_permissions(
        main.join("edited.sh"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    git_in(&main, &["add", "."]);
    git_in(&main, &["commit", "-qm", "base"]);
    let start_sha = git_in(&main, &["rev-parse", "HEAD"]);
    let tree = root.join("tree");
    git_in(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "sikemux/work",
            &tree.to_string_lossy(),
        ],
    );
    std::fs::write(tree.join("new.sh"), "echo\n").unwrap();
    std::fs::set_permissions(tree.join("new.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(
        tree.join("becomes-executable.sh"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::fs::write(tree.join("edited.sh"), "two\n").unwrap();
    std::os::unix::fs::symlink("new.sh", tree.join("link")).unwrap();
    git_in(&tree, &["add", "."]);
    git_in(&tree, &["commit", "-qm", "worker"]);
    let worktree = AgentWorktree {
        repo: main.clone(),
        path: tree,
        branch: "sikemux/work".into(),
        base: Some("main".into()),
        start_sha,
        name: String::new(),
        first_port: None,
    };
    let signing = Signing {
        key: None,
        hosts: Vec::new(),
    };
    land_from(&worktree, &signing).unwrap();
    let executable = |name: &str| {
        let mode = std::fs::metadata(main.join(name)).unwrap().permissions();
        mode.mode() & 0o111 != 0
    };
    assert!(executable("new.sh"));
    assert!(executable("becomes-executable.sh"));
    assert!(executable("edited.sh"));
    assert_eq!(
        std::fs::read_link(main.join("link")).unwrap(),
        Path::new("new.sh")
    );
    assert_eq!(git_in(&main, &["status", "--porcelain"]), "");
}

#[test]
fn a_nested_repos_own_checkout_lands_and_pushes_while_its_checkout_is_mid_rebase() {
    let root = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(root.path()).unwrap();
    let remote = root.join("remote.git");
    git_in(
        &root,
        &[
            "init",
            "-q",
            "--bare",
            "-b",
            "main",
            &remote.to_string_lossy(),
        ],
    );
    let project = root.join("project");
    let web = project.join("web");
    std::fs::create_dir_all(&web).unwrap();
    git_in(&web, &["init", "-q", "-b", "main"]);
    git_in(&web, &["commit", "-q", "--allow-empty", "-m", "first"]);
    git_in(&web, &["commit", "-q", "--allow-empty", "-m", "second"]);
    git_in(
        &web,
        &["remote", "add", "origin", &remote.to_string_lossy()],
    );
    git_in(&web, &["push", "-q", "-u", "origin", "main"]);
    git_in(&web, &["remote", "set-head", "origin", "main"]);
    let stopped = sikemux_process::user_environment::command("git")
        .args(["rebase", "-q", "--exec", "false", "HEAD~1"])
        .current_dir(&web)
        .output()
        .unwrap();
    assert!(!stopped.status.success());

    let (worktree, _) =
        crate::server::worktree::agent::cut_for(&web, &project, "fix/client").unwrap();
    assert_eq!(worktree.base.as_deref(), Some("main"));
    std::fs::write(worktree.path.join("c.txt"), "c\n").unwrap();
    git_in(&worktree.path, &["add", "c.txt"]);
    git_in(&worktree.path, &["commit", "-qm", "worker: c"]);
    assert!(unlanded(&worktree).unwrap());

    let signing = Signing {
        key: None,
        hosts: Vec::new(),
    };
    land_from(&worktree, &signing).unwrap();
    assert_eq!(
        git_in(&web, &["log", "-1", "--format=%s", "main"]),
        "worker: c"
    );
}

#[test]
fn merges_the_remote_holds_are_not_yours_when_the_branch_here_split_from_it() {
    let root = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(root.path()).unwrap();
    let remote = root.join("remote.git");
    git_in(
        &root,
        &[
            "init",
            "-q",
            "--bare",
            "-b",
            "main",
            &remote.to_string_lossy(),
        ],
    );
    let main = root.join("project");
    std::fs::create_dir(&main).unwrap();
    git_in(&main, &["init", "-q", "-b", "main"]);
    git_in(&main, &["commit", "-q", "--allow-empty", "-m", "base"]);
    git_in(
        &main,
        &["remote", "add", "origin", &remote.to_string_lossy()],
    );
    git_in(&main, &["push", "-q", "-u", "origin", "main"]);
    for squashed in ["l1", "l2"] {
        std::fs::write(main.join(format!("{squashed}.txt")), "x\n").unwrap();
        git_in(&main, &["add", "."]);
        git_in(&main, &["commit", "-qm", squashed]);
    }
    let stale = git_in(&main, &["rev-parse", "HEAD"]);

    let other = root.join("other");
    git_in(
        &root,
        &[
            "clone",
            "-q",
            &remote.to_string_lossy(),
            &other.to_string_lossy(),
        ],
    );
    for squashed in ["l1", "l2"] {
        std::fs::write(other.join(format!("{squashed}.txt")), "x\n").unwrap();
    }
    git_in(&other, &["add", "."]);
    git_in(&other, &["commit", "-qm", "l1 and l2, squashed"]);
    for merged in ["one", "two"] {
        git_in(&other, &["checkout", "-q", "-b", merged]);
        std::fs::write(other.join(format!("{merged}.txt")), "x\n").unwrap();
        git_in(&other, &["add", "."]);
        git_in(&other, &["commit", "-qm", merged]);
        git_in(&other, &["checkout", "-q", "main"]);
        git_in(
            &other,
            &[
                "merge",
                "-q",
                "--no-ff",
                "-m",
                &format!("Merge {merged}"),
                merged,
            ],
        );
    }
    git_in(&other, &["push", "-q", "origin", "main"]);
    git_in(&main, &["fetch", "-q", "origin"]);
    assert_eq!(git_in(&main, &["rev-parse", "main"]), stale);

    let tree = root.join("tree");
    git_in(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "sikemux/work",
            &tree.to_string_lossy(),
            "origin/main",
        ],
    );
    for file in ["a", "b", "c"] {
        std::fs::write(tree.join(format!("{file}.txt")), "x\n").unwrap();
        git_in(&tree, &["add", "."]);
        git_in(&tree, &["commit", "-qm", &format!("worker: {file}")]);
    }
    let worktree = AgentWorktree {
        repo: main.clone(),
        path: tree.clone(),
        branch: "sikemux/work".into(),
        base: Some("main".into()),
        start_sha: stale.clone(),
        name: String::new(),
        first_port: None,
    };
    assert!(unlanded(&worktree).unwrap());
    let signing = Signing {
        key: None,
        hosts: Vec::new(),
    };
    let head = git_in(&tree, &["rev-parse", "HEAD"]);
    let laid = lay(&signing, &main, &head, None, &stale, "main")
        .unwrap()
        .unwrap();
    assert_eq!(laid.listed.len(), 3);
    assert!(laid.listed.iter().all(|commit| commit.contains("worker: ")));
}

#[test]
fn syncing_brings_what_origin_has_and_the_base_here_lacks() {
    let root = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(root.path()).unwrap();
    let remote = root.join("remote.git");
    let remote_path = remote.to_string_lossy().into_owned();
    git_in(&root, &["init", "-q", "--bare", "-b", "main", &remote_path]);
    let main = root.join("project");
    std::fs::create_dir(&main).unwrap();
    git_in(&main, &["init", "-q", "-b", "main"]);
    git_in(&main, &["commit", "-q", "--allow-empty", "-m", "base"]);
    git_in(&main, &["remote", "add", "origin", &remote_path]);
    git_in(&main, &["push", "-q", "-u", "origin", "main"]);
    let start_sha = git_in(&main, &["rev-parse", "HEAD"]);
    let tree = root.join("tree");
    let tree_path = tree.to_string_lossy().into_owned();
    git_in(&main, &["worktree", "add", "-q", "-b", "work", &tree_path]);
    let other = root.join("other");
    git_in(
        &root,
        &["clone", "-q", &remote_path, &other.to_string_lossy()],
    );
    let commit = |dir: &Path, file: &str| {
        std::fs::write(dir.join(file), "x\n").unwrap();
        git_in(dir, &["add", file]);
        git_in(dir, &["commit", "-qm", file]);
    };
    commit(&other, "from-origin.txt");
    git_in(&other, &["push", "-q", "origin", "main"]);
    commit(&tree, "worker.txt");
    let worktree = AgentWorktree {
        repo: main.clone(),
        path: tree.clone(),
        branch: "work".into(),
        base: Some("main".into()),
        start_sha,
        name: String::new(),
        first_port: None,
    };
    let signing = Signing {
        key: None,
        hosts: Vec::new(),
    };

    let synced = sync_from(&worktree, &signing).unwrap();
    assert!(tree.join("from-origin.txt").exists());
    assert!(tree.join("worker.txt").exists());
    assert_eq!(synced.branch, "origin/main");

    commit(&main, "landed-unpushed.txt");
    let synced = sync_from(&worktree, &signing).unwrap();
    assert!(tree.join("landed-unpushed.txt").exists());
    assert!(tree.join("worker.txt").exists());
    assert!(synced.note.unwrap().contains("origin/main has 1 commit"));

    std::fs::rename(&remote, root.join("gone.git")).unwrap();
    let synced = sync_from(&worktree, &signing).unwrap();
    assert!(synced.note.unwrap().contains("could not be read"));
}

/// A stale base here refused commits made on origin's newer ones, as they clashed with it.
#[test]
fn syncing_goes_onto_origin_when_the_base_here_is_behind_commits_the_worker_builds_on() {
    let root = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(root.path()).unwrap();
    let remote = root.join("remote.git");
    let remote_path = remote.to_string_lossy().into_owned();
    git_in(&root, &["init", "-q", "--bare", "-b", "main", &remote_path]);
    let main = root.join("project");
    std::fs::create_dir(&main).unwrap();
    git_in(&main, &["init", "-q", "-b", "main"]);
    let write = |dir: &Path, text: &str, subject: &str| {
        std::fs::write(dir.join("shared.txt"), text).unwrap();
        git_in(dir, &["add", "."]);
        git_in(dir, &["commit", "-qm", subject]);
    };
    write(&main, "one\n", "base");
    git_in(&main, &["remote", "add", "origin", &remote_path]);
    git_in(&main, &["push", "-q", "-u", "origin", "main"]);
    let start_sha = git_in(&main, &["rev-parse", "HEAD"]);
    let other = root.join("other");
    git_in(
        &root,
        &["clone", "-q", &remote_path, &other.to_string_lossy()],
    );
    write(&other, "two\n", "newer on origin");
    git_in(&other, &["push", "-q", "origin", "main"]);
    git_in(&main, &["fetch", "-q", "origin"]);
    let tree = root.join("tree");
    let tree_path = tree.to_string_lossy().into_owned();
    git_in(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "work",
            &tree_path,
            "origin/main",
        ],
    );
    write(&tree, "three\n", "worker");
    let worktree = AgentWorktree {
        repo: main.clone(),
        path: tree.clone(),
        branch: "work".into(),
        base: Some("main".into()),
        start_sha: start_sha.clone(),
        name: String::new(),
        first_port: None,
    };
    let signing = Signing {
        key: None,
        hosts: Vec::new(),
    };

    assert_eq!(
        sync_from(&worktree, &signing).unwrap().branch,
        "origin/main"
    );
    assert_eq!(git_in(&main, &["rev-parse", "main"]), start_sha);

    let head = git_in(&tree, &["rev-parse", "HEAD"]);
    assert_eq!(
        laid_on(&main, "main", &start_sha, &[&head]),
        git_in(&main, &["rev-parse", "origin/main"])
    );

    git_in(&main, &["commit", "-q", "--allow-empty", "-m", "only here"]);
    let why = sync_from(&worktree, &signing).err().unwrap();
    assert!(why.contains("git rebase origin/main"), "{why}");
}

#[test]
fn landing_onto_lead_linked_worktree_updates_index_files_and_refuses_clashes() {
    let root = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(root.path()).unwrap();
    let main = root.join("project");
    std::fs::create_dir(&main).unwrap();
    git_in(&main, &["init", "-q", "-b", "main"]);
    std::fs::write(main.join("keep.txt"), "one\ntwo\nthree\nfour\nfive\n").unwrap();
    std::fs::write(main.join("drop.txt"), "remove me\n").unwrap();
    git_in(&main, &["add", "."]);
    git_in(&main, &["commit", "-qm", "base"]);
    let main_head = git_in(&main, &["rev-parse", "HEAD"]);

    // Lead works on a PR branch in its own linked worktree while main stays on `main`.
    let lead = root.join("lead-pr");
    git_in(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/pr-457",
            &lead.to_string_lossy(),
        ],
    );
    let lead_start = git_in(&lead, &["rev-parse", "HEAD"]);

    // Subagent branches from the lead's PR branch and lands changes (edit + add + delete).
    let worker = root.join("worker");
    git_in(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "worker/subtask",
            &worker.to_string_lossy(),
            "feat/pr-457",
        ],
    );
    std::fs::write(worker.join("keep.txt"), "ONE\ntwo\nthree\nfour\nfive\n").unwrap();
    std::fs::write(worker.join("added.txt"), "hello from worker\n").unwrap();
    std::fs::remove_file(worker.join("drop.txt")).unwrap();
    git_in(&worker, &["add", "-A"]);
    git_in(&worker, &["commit", "-qm", "worker: edit, add, delete"]);

    let worktree = AgentWorktree {
        repo: main.clone(),
        path: worker.clone(),
        branch: "worker/subtask".into(),
        base: Some("feat/pr-457".into()),
        start_sha: lead_start,
        name: String::new(),
        first_port: None,
    };
    let signing = Signing {
        key: None,
        hosts: Vec::new(),
    };

    let merged = land_from(&worktree, &signing).unwrap();
    assert!(merged.is_empty());

    // Lead's HEAD, working tree, and index all advance cleanly — no stale reverse diff.
    let landed_sha = git_in(&main, &["rev-parse", "refs/heads/feat/pr-457"]);
    assert_eq!(git_in(&lead, &["rev-parse", "HEAD"]), landed_sha);
    assert_eq!(
        std::fs::read_to_string(lead.join("keep.txt")).unwrap(),
        "ONE\ntwo\nthree\nfour\nfive\n"
    );
    assert_eq!(
        std::fs::read_to_string(lead.join("added.txt")).unwrap(),
        "hello from worker\n"
    );
    assert!(!lead.join("drop.txt").exists());
    assert_eq!(git_in(&lead, &["diff", "--cached", "--name-only"]), "");
    assert_eq!(git_in(&lead, &["status", "--porcelain"]), "");
    assert_eq!(git_in(&main, &["rev-parse", "HEAD"]), main_head);

    // Non-overlapping dirty edits in lead's linked worktree merge cleanly.
    std::fs::write(lead.join("keep.txt"), "ONE\ntwo\nthree\nfour\nFIVE\n").unwrap();
    std::fs::write(worker.join("keep.txt"), "ONE\nTWO\nthree\nfour\nfive\n").unwrap();
    git_in(&worker, &["commit", "-qam", "worker: second line"]);
    let merged = land_from(&worktree, &signing).unwrap();
    assert_eq!(merged, ["keep.txt"]);
    assert_eq!(
        std::fs::read_to_string(lead.join("keep.txt")).unwrap(),
        "ONE\nTWO\nthree\nfour\nFIVE\n"
    );
    assert_eq!(git_in(&lead, &["diff", "--cached", "--name-only"]), "");

    // Overlapping dirty edit in lead's linked worktree refuses the land before moving HEAD.
    std::fs::write(
        worker.join("keep.txt"),
        "ONE\nTWO\nthree\nfour\nfive-worker\n",
    )
    .unwrap();
    git_in(&worker, &["commit", "-qam", "worker: clashing last line"]);
    let before = git_in(&lead, &["rev-parse", "HEAD"]);
    let err = land_from(&worktree, &signing).unwrap_err();
    assert!(err.contains("keep.txt"), "{err}");
    assert_eq!(
        git_in(&main, &["rev-parse", "refs/heads/feat/pr-457"]),
        before
    );
    assert_eq!(git_in(&lead, &["rev-parse", "HEAD"]), before);
    assert_eq!(
        std::fs::read_to_string(lead.join("keep.txt")).unwrap(),
        "ONE\nTWO\nthree\nfour\nFIVE\n"
    );
}
