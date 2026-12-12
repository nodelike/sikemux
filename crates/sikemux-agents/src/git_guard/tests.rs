use super::*;

#[test]
fn a_shared_checkout_with_nothing_uncommitted_can_be_moved() {
    let top = tempfile::tempdir().unwrap();
    let top = top.path();
    let git = |args: &[&str]| {
        let mut git = sikemux_process::user_environment::command("git");
        git.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
        assert!(git.args(args).current_dir(top).status().unwrap().success());
    };
    git(&["init", "-q"]);
    std::fs::write(top.join("store.ts"), "x\n").unwrap();
    git(&["add", "store.ts"]);
    git(&["commit", "-qm", "store"]);
    let others = |_: &Path, _: &[String]| Some(vec!["Cowslip".to_owned()]);
    let in_project = |_: &Path| Some(true);
    let refused = |command: &str| refusal(command, top, &others, &in_project).is_some();
    assert!(!refused("git reset --hard HEAD"));
    assert!(refused("git clean -fdx"));
    std::fs::write(top.join("store.ts"), "y\n").unwrap();
    assert!(refused("git reset --hard HEAD"));
    assert!(!refused("git reset --keep HEAD"));
}

#[test]
fn staging_or_undoing_a_file_with_another_agents_lines_is_refused() {
    let top = tempfile::tempdir().unwrap();
    let top = top.path();
    let git = |args: &[&str]| {
        let mut git = sikemux_process::user_environment::command("git");
        assert!(git.args(args).current_dir(top).status().unwrap().success());
    };
    git(&["init", "-q"]);
    std::fs::write(top.join("store.ts"), "x\n").unwrap();
    let patch = top.join("undo.patch");
    std::fs::write(
        &patch,
        "--- a/store.ts\n+++ b/store.ts\n@@ -1 +1 @@\n-x\n+y\n",
    )
    .unwrap();
    let others = |_: &Path, paths: &[String]| {
        Some(match paths.iter().any(|path| path == "store.ts") {
            true => vec!["Cowslip".to_owned()],
            false => Vec::new(),
        })
    };
    let in_project = |_: &Path| Some(true);
    let refused = |command: &str| refusal(command, top, &others, &in_project).is_some();
    assert!(refused("git add store.ts"));
    assert!(refused("git commit -qm 'fix: store' -- store.ts"));
    assert!(refused(&format!("git apply -R '{}'", patch.display())));
    assert!(!refused("git commit -m store.ts"));
    assert!(!refused("git add other.ts"));
    assert!(!refused(&format!(
        "git apply -R --cached '{}'",
        patch.display()
    )));
}

#[test]
fn a_conflicted_file_can_be_staged_to_finish_a_rebase() {
    let top = tempfile::tempdir().unwrap();
    let top = top.path();
    let git = |args: &[&str]| {
        let mut git = sikemux_process::user_environment::command("git");
        git.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
        git.args(args)
            .current_dir(top)
            .output()
            .unwrap()
            .status
            .success()
    };
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(top.join("store.ts"), "x\n").unwrap();
    git(&["add", "store.ts"]);
    git(&["commit", "-qm", "store"]);
    git(&["checkout", "-qb", "side"]);
    std::fs::write(top.join("store.ts"), "y\n").unwrap();
    git(&["commit", "-qam", "y"]);
    git(&["checkout", "-q", "main"]);
    std::fs::write(top.join("store.ts"), "z\n").unwrap();
    git(&["commit", "-qam", "z"]);
    assert!(!git(&["rebase", "side"]));
    let others = |_: &Path, _: &[String]| Some(vec!["Cowslip".to_owned()]);
    let in_project = |_: &Path| Some(true);
    let refused = |command: &str| refusal(command, top, &others, &in_project).is_some();
    assert!(!refused("git add store.ts"));
    std::fs::write(top.join("other.ts"), "o\n").unwrap();
    assert!(refused("git add store.ts other.ts"));
}

#[test]
fn a_clone_of_an_outside_repository_pushes_and_a_project_checkout_does_not() {
    let top = tempfile::tempdir().unwrap();
    let (upstream, clone) = (top.path().join("upstream"), top.path().join("clone"));
    let git = |dir: &Path, args: &[&str]| {
        let mut git = sikemux_process::user_environment::command("git");
        git.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
        assert!(git.args(args).current_dir(dir).status().unwrap().success());
    };
    git(
        top.path(),
        &["init", "-q", "--bare", "-b", "main", "upstream"],
    );
    git(top.path(), &["clone", "-q", "upstream", "clone"]);
    git(&clone, &["checkout", "-qb", "main"]);
    git(
        &clone,
        &["commit", "-q", "--allow-empty", "-m", "add Sikemux"],
    );
    let others = |_: &Path, _: &[String]| Some(Vec::new());
    let push = "git push -u origin main";

    let outside = |_: &Path| Some(false);
    assert_eq!(refusal(push, &clone, &others, &outside), None);
    git(&clone, &["push", "-q", "-u", "origin", "main"]);
    git(&upstream, &["rev-parse", "--verify", "-q", "main"]);

    let project = |_: &Path| Some(true);
    let unsure = |_: &Path| None;
    assert!(refusal(push, &clone, &others, &project).is_some());
    assert!(refusal(push, &clone, &others, &unsure).is_some());
}

#[test]
fn push_guard_only_refuses_default_branch_from_main_checkout() {
    let top = tempfile::tempdir().unwrap();
    let clone = top.path().join("clone");
    let git = |dir: &Path, args: &[&str]| {
        let mut git = sikemux_process::user_environment::command("git");
        git.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
        let output = git.args(args).current_dir(dir).output().unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    };
    git(
        top.path(),
        &["init", "-q", "--bare", "-b", "main", "upstream"],
    );
    git(top.path(), &["clone", "-q", "upstream", "clone"]);
    git(&clone, &["checkout", "-qb", "main"]);
    git(&clone, &["commit", "-q", "--allow-empty", "-m", "init"]);
    git(&clone, &["push", "-q", "-u", "origin", "main"]);
    git(&clone, &["remote", "set-head", "origin", "main"]);
    let sha = git(&clone, &["rev-parse", "HEAD"]);

    let others = |_: &Path, _: &[String]| Some(Vec::new());
    let project = |_: &Path| Some(true);
    let unsure = |_: &Path| None;

    let allowed = [
        format!("git push --atomic origin {sha}:refs/heads/release/0.6 {sha}:refs/tags/v0.6.4"),
        format!("git push origin {sha}:refs/tags/v0.6.4"),
        "git push origin --delete feat/ci-run".to_owned(),
        "git push -d origin feat/ci-run".to_owned(),
        "git push origin :feat/ci-run".to_owned(),
        "git push origin feat/pr-branch".to_owned(),
        "git push origin main:feat/x".to_owned(),
        "git push --tags origin".to_owned(),
    ];
    for command in &allowed {
        assert_eq!(
            refusal(command, &clone, &others, &project),
            None,
            "expected allowed: {command}"
        );
        assert_eq!(
            refusal(command, &clone, &others, &unsure),
            None,
            "expected allowed when core busy: {command}"
        );
    }

    let refused_on_main = [
        "git push",
        "git push origin",
        "git push origin main",
        "git push -o ci.skip origin main",
        "git push -o=ci.skip origin main",
        "git push --push-option ci.skip origin main",
        "git push --force-with-lease origin main",
        "git push -- origin main",
        "git push origin --delete main",
        "git push -d origin main",
        "git push origin :main",
        "git push origin :refs/heads/main",
        "git push origin HEAD:refs/heads/main",
        "git push origin +HEAD:refs/heads/main",
        "git push origin HEAD",
        "git push origin HEAD:",
        "git push --all origin",
        "git push --mirror origin",
        "git push --tags origin main",
    ];
    for command in refused_on_main {
        assert!(
            refusal(command, &clone, &others, &project).is_some(),
            "expected refused on main: {command}"
        );
    }

    git(&clone, &["checkout", "-qb", "feat/x"]);
    for command in [
        "git push",
        "git push origin",
        "git push origin HEAD",
        "git push origin HEAD:",
    ] {
        assert_eq!(
            refusal(command, &clone, &others, &project),
            None,
            "expected allowed on feat/x: {command}"
        );
    }
    assert!(refusal(
        "git push origin HEAD:refs/heads/main",
        &clone,
        &others,
        &project
    )
    .is_some());
}

#[test]
fn wrapper_flags_do_not_bypass_git_guard() {
    let top = tempfile::tempdir().unwrap();
    let top = top.path();
    let git = |args: &[&str]| {
        let mut git = sikemux_process::user_environment::command("git");
        git.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
        assert!(git.args(args).current_dir(top).status().unwrap().success());
    };
    git(&["init", "-q"]);
    std::fs::write(top.join("store.ts"), "x\n").unwrap();
    git(&["add", "store.ts"]);
    git(&["commit", "-qm", "store"]);
    std::fs::write(top.join("store.ts"), "y\n").unwrap();
    let others = |_: &Path, _: &[String]| Some(vec!["Cowslip".to_owned()]);
    let in_project = |_: &Path| Some(true);
    let refused = |command: &str| refusal(command, top, &others, &in_project).is_some();
    for line in [
        "command -p git reset --hard HEAD",
        "sudo -u root git reset --hard HEAD",
        "sudo -Eu root -C 3 git reset --hard HEAD",
        "nice -n 10 git reset --hard HEAD",
        "nice -10 git reset --hard HEAD",
        "time -p git reset --hard HEAD",
        "env -S 'git reset --hard HEAD'",
        "env -iS 'git reset --hard HEAD'",
        "sudo --unknown-flag git reset --hard HEAD",
        "exec -c git reset --hard HEAD",
    ] {
        assert!(refused(line), "expected refused: {line}");
    }
    assert!(!refused("command -v git reset --hard HEAD"));
}

#[test]
fn restore_staged_dot_is_allowed_while_worktree_restore_dot_is_blocked() {
    let to_args = |s: &str| s.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
    assert!(touches(&to_args("restore --staged ."), false).is_none());
    assert!(touches(&to_args("restore -S ."), false).is_none());
    assert!(touches(&to_args("restore ."), false).is_some());
    assert!(touches(&to_args("restore --staged --worktree ."), false).is_some());
    assert!(touches(&to_args("restore -SW ."), false).is_some());
}

#[test]
fn shots_cache_checkout_allows_git_clean_while_shared_checkout_stays_guarded() {
    let top = tempfile::tempdir().unwrap();
    let shots_root = top.path().join("Library/Caches/com.nodelike.sikemux/shots");
    let shots_checkout = shots_root.join("checkout");
    let shared_project = top.path().join("project");
    let sibling_prefix = top
        .path()
        .join("Library/Caches/com.nodelike.sikemux/shots-other/checkout");
    let git = |dir: &Path, args: &[&str]| {
        std::fs::create_dir_all(dir).unwrap();
        let mut git = sikemux_process::user_environment::command("git");
        git.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
        assert!(git.args(args).current_dir(dir).status().unwrap().success());
    };
    for dir in [&shots_checkout, &shared_project, &sibling_prefix] {
        git(dir, &["init", "-q"]);
        std::fs::write(dir.join("dirty.txt"), "untracked\n").unwrap();
    }
    let clean: Vec<String> = ["clean", "-fdq"].into_iter().map(str::to_owned).collect();
    let unsure = |_: &Path, _: &[String]| -> Option<Vec<String>> { None };
    let occupied = |_: &Path, _: &[String]| Some(vec!["Cowslip".to_owned()]);
    let in_project = |_: &Path| Some(true);
    let roots = [shots_root.clone()];

    let check = |dir: &Path, others: &Others| {
        let git_cmd = || crate::git::git_command(dir);
        refused_with_shots_roots(&clean, false, &git_cmd, others, &in_project, &roots)
    };

    assert_eq!(check(&shots_checkout, &unsure), None);
    assert_eq!(check(&shots_checkout, &occupied), None);

    assert!(check(&shared_project, &unsure).is_some());
    assert!(check(&shared_project, &occupied).is_some());
    assert!(check(&sibling_prefix, &unsure).is_some());

    #[cfg(unix)]
    {
        let symlinked = shots_root.join("escape");
        std::os::unix::fs::symlink(&shared_project, &symlinked).unwrap();
        assert!(check(&symlinked, &unsure).is_some());
    }
}

#[test]
fn push_guard_checks_target_common_dir_for_external_nested_and_git_dir_pushes() {
    let top = tempfile::tempdir().unwrap();
    let root = canonical_path(top.path());
    let git = |dir: &Path, args: &[&str]| {
        std::fs::create_dir_all(dir).unwrap();
        let mut git = sikemux_process::user_environment::command("git");
        git.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
        let output = git.args(args).current_dir(dir).output().unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    };
    let make_repo = |name: &str, dest: &Path| {
        let upstream = root.join("upstreams").join(name);
        git(&upstream, &["init", "-q", "--bare", "-b", "main"]);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        git(
            dest.parent().unwrap(),
            &[
                "clone",
                "-q",
                upstream.to_str().unwrap(),
                dest.to_str().unwrap(),
            ],
        );
        git(dest, &["checkout", "-qb", "main"]);
        git(dest, &["commit", "-q", "--allow-empty", "-m", "init"]);
        git(dest, &["push", "-q", "-u", "origin", "main"]);
        git(dest, &["remote", "set-head", "origin", "main"]);
    };

    let project = root.join("proj/sikemux");
    let nested = project.join("marketing");
    let external = root.join("projects/sikemux-front");
    let other_project = root.join("proj/eqrs");
    let non_git = root.join("scratch");
    std::fs::create_dir_all(&non_git).unwrap();

    make_repo("sikemux", &project);
    make_repo("marketing", &nested);
    make_repo("sikemux-front", &external);
    make_repo("eqrs", &other_project);

    let worktree = root.join("proj/sikemux.worktrees/feat");
    std::fs::create_dir_all(worktree.parent().unwrap()).unwrap();
    git(
        &project,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/worktree",
            worktree.to_str().unwrap(),
        ],
    );

    let managed = [
        canonical_path(&project.join(".git")),
        canonical_path(&other_project.join(".git")),
    ];
    let others = |_: &Path, _: &[String]| Some(Vec::new());
    let in_project = |dir: &Path| Some(managed.contains(&canonical_path(dir)));

    assert!(refusal("git push origin main", &project, &others, &in_project).is_some());
    assert!(refusal("git push origin main", &other_project, &others, &in_project).is_some());
    assert!(refusal(
        &format!("git -C '{}' push origin main", other_project.display()),
        &project,
        &others,
        &in_project,
    )
    .is_some());

    assert_eq!(
        refusal("git push origin main", &external, &others, &in_project),
        None
    );
    assert_eq!(
        refusal(
            &format!("git -C '{}' push origin main", external.display()),
            &project,
            &others,
            &in_project,
        ),
        None
    );
    assert_eq!(
        refusal("git push origin main", &nested, &others, &in_project),
        None
    );
    assert_eq!(
        refusal(
            &format!("git -C '{}' push origin main", nested.display()),
            &project,
            &others,
            &in_project,
        ),
        None
    );

    for from in [&non_git, &external] {
        assert!(refusal(
            &format!("git -C '{}' push origin main", project.display()),
            from,
            &others,
            &in_project,
        )
        .is_some());
        assert!(refusal(
            &format!(
                "git --git-dir='{}' push origin main",
                project.join(".git").display()
            ),
            from,
            &others,
            &in_project,
        )
        .is_some());
        assert!(refusal(
            &format!(
                "git --git-dir '{}' push origin main",
                project.join(".git").display()
            ),
            from,
            &others,
            &in_project,
        )
        .is_some());
    }

    assert_eq!(
        refusal(
            "git push origin HEAD:refs/heads/main",
            &worktree,
            &others,
            &in_project,
        ),
        None
    );
    assert_eq!(
        refusal(
            &format!(
                "git -C '{}' push origin HEAD:refs/heads/main",
                worktree.display()
            ),
            &non_git,
            &others,
            &in_project,
        ),
        None
    );

    #[cfg(unix)]
    {
        let symlinked = root.join("link-to-sikemux");
        std::os::unix::fs::symlink(&project, &symlinked).unwrap();
        assert!(refusal(
            &format!("git -C '{}' push origin main", symlinked.display()),
            &non_git,
            &others,
            &in_project,
        )
        .is_some());
    }
}
