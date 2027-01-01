use super::*;
use crate::server::edits::tests_git::git_in;

fn commit(dir: &Path, file: &str, text: &str, subject: &str) {
    std::fs::write(dir.join(file), text).unwrap();
    git_in(dir, &["add", file]);
    git_in(dir, &["commit", "-qm", subject]);
}

/// `git_commit` with push failed with "couldn't find remote ref" on
/// bench/compare-compilers and others, which were not on the remote yet.
#[test]
fn a_branch_the_remote_lacks_is_published_with_only_the_callers_commits() {
    let root = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(root.path()).unwrap();
    let remote = root.join("remote.git");
    let work = root.join("work");
    git_in(&root, &["init", "-q", "--bare", "-b", "main", "remote.git"]);
    git_in(&root, &["clone", "-q", &remote.to_string_lossy(), "work"]);
    git_in(&work, &["checkout", "-q", "-b", "main"]);
    commit(&work, "base.txt", "base\n", "base");
    git_in(&work, &["push", "-q", "origin", "main"]);
    git_in(&work, &["checkout", "-q", "-b", "fresh"]);
    commit(&work, "a.txt", "a\n", "mine: a");
    commit(&work, "b.txt", "b\n", "theirs: b");
    let whose = |commit: &str| {
        let subject = git_in(&work, &["log", "-1", "--format=%s", commit]);
        Ok((subject.starts_with("mine"), "someone".to_owned()))
    };
    let signing = Signing {
        key: None,
        hosts: Vec::new(),
    };
    let pushed = push_as(&work, "origin", whose, &signing).unwrap();
    assert_eq!(pushed.pushed.len(), 1);
    assert_eq!(pushed.kept.len(), 1);
    assert_eq!(
        git_in(&remote, &["log", "--format=%s", "fresh"]),
        "mine: a\nbase"
    );
    assert_eq!(
        git_in(&work, &["rev-parse", "--abbrev-ref", "fresh@{upstream}"]).trim(),
        "origin/fresh"
    );

    git_in(
        &work,
        &["remote", "set-url", "origin", "/nowhere/remote.git"],
    );
    assert!(push_as(&work, "origin", whose, &signing).is_err());
}

/// A push Bitbucket's branch rules refused said only "failed to push some refs".
#[test]
fn a_refused_push_says_what_the_remote_said() {
    let root = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(root.path()).unwrap();
    let remote = root.join("remote.git");
    let work = root.join("work");
    git_in(&root, &["init", "-q", "--bare", "-b", "main", "remote.git"]);
    git_in(&root, &["clone", "-q", &remote.to_string_lossy(), "work"]);
    git_in(&work, &["checkout", "-q", "-b", "main"]);
    commit(&work, "base.txt", "base\n", "mine: base");
    let hook = |at: PathBuf, said: &str| {
        std::fs::write(&at, format!("#!/bin/sh\necho '{said}'\nexit 1\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    };
    hook(
        work.join(".git/hooks/pre-push"),
        "typecheck failed in app/page.tsx",
    );
    let whose = |_: &str| Ok((true, "someone".to_owned()));
    let signing = Signing {
        key: None,
        hosts: Vec::new(),
    };
    let Err(why) = push_as(&work, "origin", whose, &signing) else {
        panic!("the remote refuses every push");
    };
    assert!(why.contains("typecheck failed in app/page.tsx"), "{why}");
    std::fs::remove_file(work.join(".git/hooks/pre-push")).unwrap();
    hook(
        remote.join("hooks/pre-receive"),
        "Branch main only takes pull requests.",
    );
    let Err(why) = push_as(&work, "origin", whose, &signing) else {
        panic!("the remote refuses every push");
    };
    assert!(
        why.contains("Branch main only takes pull requests."),
        "{why}"
    );
}

/// On 2026-11-12 a land moved the project's main onto stale commits, and only then did its
/// push refuse one whose authorship record was lost; main had to be put back by hand.
#[test]
fn a_refused_landing_push_leaves_main_as_it_was() {
    let root = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(root.path()).unwrap();
    let remote = root.join("remote.git");
    let work = root.join("work");
    git_in(&root, &["init", "-q", "--bare", "-b", "main", "remote.git"]);
    git_in(&root, &["clone", "-q", &remote.to_string_lossy(), "work"]);
    git_in(&work, &["checkout", "-q", "-b", "main"]);
    commit(&work, "base.txt", "base\n", "base");
    git_in(&work, &["push", "-q", "-u", "origin", "main"]);
    let from = line(git_in(&work, &["rev-parse", "HEAD"]));
    git_in(&work, &["checkout", "-q", "-b", "agent"]);
    commit(&work, "landed.txt", "landed\n", "lost its authorship");
    let to = line(git_in(&work, &["rev-parse", "HEAD"]));
    git_in(&work, &["checkout", "-q", "main"]);
    let landing = Landing {
        branch: "main",
        from: &from,
        to: &to,
    };
    let signing = Signing {
        key: None,
        hosts: Vec::new(),
    };
    let unknown = |_: &str| Err("no authorship record".to_owned());
    let refused = push_holding(
        &work,
        "origin",
        unknown,
        true,
        false,
        &signing,
        Some(&landing),
    );
    assert!(refused.is_err());
    let as_it_was = || {
        assert_eq!(line(git_in(&work, &["rev-parse", "main"])), from);
        assert!(!work.join("landed.txt").exists());
        assert_eq!(line(git_in(&remote, &["rev-parse", "main"])), from);
    };
    as_it_was();

    let hook = remote.join("hooks/pre-receive");
    std::fs::write(&hook, "#!/bin/sh\necho 'main is protected'\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let known = |_: &str| Ok((true, "someone".to_owned()));
    let refused = push_holding(
        &work,
        "origin",
        known,
        true,
        false,
        &signing,
        Some(&landing),
    );
    assert!(refused.is_err_and(|why| String::from(why).contains("main is protected")));
    as_it_was();

    std::fs::remove_file(&hook).unwrap();
    push_holding(
        &work,
        "origin",
        known,
        true,
        false,
        &signing,
        Some(&landing),
    )
    .unwrap();
    assert_eq!(line(git_in(&work, &["rev-parse", "main"])), to);
    assert_eq!(line(git_in(&remote, &["rev-parse", "main"])), to);
    assert!(work.join("landed.txt").exists());
}

#[test]
fn only_the_callers_commits_are_pushed_and_the_branch_keeps_its_files() {
    let root = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(root.path()).unwrap();
    let remote = root.join("remote.git");
    let work = root.join("work");
    git_in(&root, &["init", "-q", "--bare", "-b", "main", "remote.git"]);
    git_in(&root, &["clone", "-q", &remote.to_string_lossy(), "work"]);
    git_in(&work, &["checkout", "-q", "-b", "main"]);
    commit(&work, "base.txt", "base\n", "base");
    git_in(&work, &["push", "-q", "origin", "main"]);
    commit(&work, "a.txt", "a\n", "mine: a");
    commit(&work, "b.txt", "b\n", "theirs: b");
    commit(&work, "c.txt", "c\n", "mine: c");
    let files = git_in(&work, &["rev-parse", "HEAD^{tree}"]);
    let whose = |commit: &str| {
        let subject = git_in(&work, &["log", "-1", "--format=%s", commit]);
        Ok((subject.starts_with("mine"), "someone".to_owned()))
    };
    let signing = Signing {
        key: None,
        hosts: Vec::new(),
    };
    let pushed = push_as(&work, "origin", whose, &signing).unwrap();
    assert_eq!(pushed.pushed.len(), 2);
    assert_eq!(pushed.kept.len(), 1);
    assert!(pushed.note.is_none());
    let subjects = |dir: &Path, rev: &str| git_in(dir, &["log", "--format=%s", rev]);
    assert_eq!(subjects(&remote, "main"), "mine: c\nmine: a\nbase");
    assert_eq!(subjects(&work, "main"), "theirs: b\nmine: c\nmine: a\nbase");
    assert_eq!(git_in(&work, &["rev-parse", "HEAD^{tree}"]), files);
    assert_eq!(
        git_in(&work, &["rev-parse", "HEAD^"]),
        git_in(&remote, &["rev-parse", "main"])
    );

    commit(&work, "b.txt", "b and more\n", "mine: builds on b");
    let whose = |commit: &str| {
        let subject = git_in(&work, &["log", "-1", "--format=%s", commit]);
        Ok((subject.starts_with("mine"), "someone".to_owned()))
    };
    assert!(push_as(&work, "origin", whose, &signing).is_err());
    assert_eq!(subjects(&remote, "main"), "mine: c\nmine: a\nbase");
}

/// Main stopped pushing on 2026-11-15: GitHub took a rustfmt pass while a landed commit
/// changed one of its lines, and that one commit failed every push after it.
#[test]
fn a_landed_commit_that_clashes_with_the_remote_comes_off_and_the_rest_push() {
    let root = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(root.path()).unwrap();
    let remote = root.join("remote.git");
    let (work, other) = (root.join("work"), root.join("other"));
    git_in(&root, &["init", "-q", "--bare", "-b", "main", "remote.git"]);
    git_in(&root, &["clone", "-q", &remote.to_string_lossy(), "work"]);
    git_in(&work, &["checkout", "-q", "-b", "main"]);
    commit(&work, "x.txt", "one\n", "base");
    git_in(&work, &["push", "-q", "origin", "main"]);
    git_in(&root, &["clone", "-q", &remote.to_string_lossy(), "other"]);
    commit(&other, "x.txt", "formatted\n", "fmt");
    git_in(&other, &["push", "-q", "origin", "main"]);
    commit(&work, "x.txt", "changed\n", "clashes");
    commit(&work, "y.txt", "y\n", "fine");
    let pre_fine = line(git_in(&work, &["rev-parse", "HEAD"]));
    let signing = Signing {
        key: None,
        hosts: Vec::new(),
    };
    let whose = |_: &str| Ok((true, "someone".to_owned()));
    let pushed = push_holding(&work, "origin", whose, true, false, &signing, None).unwrap();
    let subjects = |dir: &Path, rev: &str| git_in(dir, &["log", "--format=%s", rev]);
    assert_eq!(subjects(&remote, "main"), "fine\nfmt\nbase");
    assert_eq!(subjects(&work, "main"), "fine\nfmt\nbase");
    assert_eq!(pushed.blocked.len(), 1);
    assert_eq!(pushed.blocked[0].subject, "clashes");
    assert_eq!(pushed.blocked[0].files, ["x.txt"]);
    let post_fine = line(git_in(&remote, &["rev-parse", "main"]));
    assert_ne!(post_fine, pre_fine);
    assert_eq!(pushed.rebased.get(&pre_fine), Some(&post_fine));
    assert_eq!(pushed.tip.as_deref(), Some(post_fine.as_str()));
    assert!(
        pushed.pushed[0].starts_with(short(&post_fine)),
        "pushed list must name post-rebase SHA: {:?}",
        pushed.pushed
    );
}

/// On 2026-11-20 `git_commit` refused a release merge commit on `release/0.6` with
/// `MERGES_STAY_OFF`, while `main` must stay linear and `release/*` must still refuse force.
#[test]
fn release_lines_allow_merge_commits_while_main_stays_linear_and_protected() {
    let root = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(root.path()).unwrap();
    let remote = root.join("remote.git");
    let work = root.join("work");
    git_in(&root, &["init", "-q", "--bare", "-b", "main", "remote.git"]);
    git_in(&root, &["clone", "-q", &remote.to_string_lossy(), "work"]);
    git_in(&work, &["checkout", "-q", "-b", "main"]);
    commit(&work, "base.txt", "base\n", "base");
    git_in(&work, &["push", "-q", "-u", "origin", "main"]);
    git_in(&work, &["checkout", "-q", "-b", "release/0.6"]);
    commit(&work, "rel.txt", "0.6\n", "cut 0.6");
    git_in(&work, &["push", "-q", "-u", "origin", "release/0.6"]);

    git_in(&work, &["checkout", "-q", "main"]);
    commit(&work, "nightly.txt", "nightly\n", "nightly change");
    git_in(&work, &["push", "-q", "origin", "main"]);

    git_in(&work, &["checkout", "-q", "release/0.6"]);
    git_in(
        &work,
        &["merge", "-q", "--no-ff", "main", "-m", "promote nightly"],
    );
    let signing = Signing {
        key: None,
        hosts: Vec::new(),
    };
    let whose = |_: &str| Ok((true, "someone".to_owned()));
    let pushed = push_as(&work, "origin", whose, &signing).unwrap();
    assert_eq!(pushed.branch, "release/0.6");
    assert_eq!(
        git_in(&remote, &["rev-parse", "release/0.6"]),
        git_in(&work, &["rev-parse", "release/0.6"])
    );
    assert!(protected(&work, "origin", "release/0.6"));
    assert!(!default_branch(&work, "origin", "release/0.6"));

    git_in(&work, &["checkout", "-q", "-b", "side", "main"]);
    commit(&work, "side.txt", "side\n", "side work");
    git_in(&work, &["checkout", "-q", "main"]);
    git_in(
        &work,
        &["merge", "-q", "--no-ff", "side", "-m", "merge side"],
    );
    let Err(why) = push_as(&work, "origin", whose, &signing) else {
        panic!("main must refuse merge commits");
    };
    assert_eq!(why, MERGES_STAY_OFF);
    assert!(protected(&work, "origin", "main"));
    assert!(default_branch(&work, "origin", "main"));

    // A feature branch tracking origin/release/0.6 must NOT be treated as a release line.
    git_in(
        &work,
        &["checkout", "-q", "-b", "feat/hotfix", "origin/release/0.6"],
    );
    assert_eq!(release_line(&work), None);
    assert!(!protected(&work, "origin", "feat/hotfix"));
}

#[cfg(unix)]
fn install_once_racing_pre_push_hook(work: &Path, marker: &Path, peer_script: &str) {
    use std::os::unix::fs::PermissionsExt;
    let hook = work.join(".git/hooks/pre-push");
    let script = format!(
        "#!/bin/sh\nset -eu\nif [ ! -f '{}' ]; then\n  touch '{}'\n  unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_COMMON_DIR GIT_OBJECT_DIRECTORY GIT_ALTERNATE_OBJECT_DIRECTORIES GIT_PREFIX\n  {}\nfi\nexit 0\n",
        marker.display(),
        marker.display(),
        peer_script
    );
    std::fs::write(&hook, script).unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[test]
fn concurrent_disjoint_push_race_retries_and_converges_without_divergence() {
    let root = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(root.path()).unwrap();
    let remote = root.join("remote.git");
    let work = root.join("work");
    let peer = root.join("peer");
    git_in(&root, &["init", "-q", "--bare", "-b", "main", "remote.git"]);
    git_in(&root, &["clone", "-q", &remote.to_string_lossy(), "work"]);
    git_in(&work, &["checkout", "-q", "-b", "main"]);
    commit(&work, "base.txt", "base\n", "base");
    git_in(&work, &["push", "-q", "-u", "origin", "main"]);
    let m0 = line(git_in(&work, &["rev-parse", "main"]));

    // Prepare peer with a disjoint commit ready to race during work's first push attempt.
    git_in(&root, &["clone", "-q", &remote.to_string_lossy(), "peer"]);
    commit(&peer, "peer.txt", "from peer\n", "peer: disjoint");
    let peer_sha = line(git_in(&peer, &["rev-parse", "main"]));

    // Worker cuts a branch from m0 and adds a disjoint commit, while main checkout keeps dirty wip.
    git_in(&work, &["checkout", "-q", "-b", "worker"]);
    commit(&work, "worker.txt", "from worker\n", "worker: disjoint");
    let worker_sha = line(git_in(&work, &["rev-parse", "HEAD"]));
    git_in(&work, &["checkout", "-q", "main"]);
    std::fs::write(work.join("dirty.txt"), "local wip\n").unwrap();

    // Inject a true mid-push non-fast-forward race on the first push attempt.
    let marker = root.join("raced-once");
    install_once_racing_pre_push_hook(
        &work,
        &marker,
        &format!("git -C '{}' push -q origin main", peer.display()),
    );

    let landing = Landing {
        branch: "main",
        from: &m0,
        to: &worker_sha,
    };
    let signing = Signing {
        key: None,
        hosts: Vec::new(),
    };
    let pushed = push_holding(
        &work,
        "origin",
        |_| Ok((true, "worker".to_owned())),
        true,
        false,
        &signing,
        Some(&landing),
    )
    .unwrap();

    assert!(
        marker.exists(),
        "racing hook should have fired on attempt 1"
    );
    let remote_tip = line(git_in(&remote, &["rev-parse", "refs/heads/main"]));
    let local_tip = line(git_in(&work, &["rev-parse", "refs/heads/main"]));
    let tracking_tip = line(git_in(&work, &["rev-parse", "refs/remotes/origin/main"]));
    assert_eq!(local_tip, remote_tip);
    assert_eq!(tracking_tip, remote_tip);
    assert_eq!(
        git_in(
            &work,
            &[
                "rev-list",
                "--left-right",
                "--count",
                "refs/heads/main...refs/remotes/origin/main"
            ]
        ),
        "0\t0"
    );
    assert_ne!(remote_tip, worker_sha, "commit should have been rebased");
    assert_eq!(
        line(git_in(&remote, &["rev-parse", "refs/heads/main^"])),
        peer_sha
    );
    assert_eq!(pushed.rebased.get(&worker_sha), Some(&remote_tip));
    assert_eq!(pushed.tip.as_deref(), Some(remote_tip.as_str()));
    assert_eq!(
        std::fs::read_to_string(work.join("worker.txt")).unwrap(),
        "from worker\n"
    );
    assert_eq!(
        std::fs::read_to_string(work.join("peer.txt")).unwrap(),
        "from peer\n"
    );
    assert_eq!(
        std::fs::read_to_string(work.join("dirty.txt")).unwrap(),
        "local wip\n"
    );
}

#[cfg(unix)]
#[test]
fn concurrent_identical_patch_push_race_converges_local_main_to_origin() {
    let root = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(root.path()).unwrap();
    let remote = root.join("remote.git");
    let work = root.join("work");
    let peer = root.join("peer");
    git_in(&root, &["init", "-q", "--bare", "-b", "main", "remote.git"]);
    git_in(&root, &["clone", "-q", &remote.to_string_lossy(), "work"]);
    git_in(&work, &["checkout", "-q", "-b", "main"]);
    commit(
        &work,
        "ctx.txt",
        "line1\nline2\nline3\nline4\nline5\nline6\n",
        "base",
    );
    git_in(&work, &["push", "-q", "-u", "origin", "main"]);
    let m0 = line(git_in(&work, &["rev-parse", "main"]));

    // Variant A: mid-push race where origin/main receives a newer commit + identical patch.
    git_in(&root, &["clone", "-q", &remote.to_string_lossy(), "peer"]);
    commit(&peer, "other.txt", "other\n", "peer: earlier commit");
    commit(&peer, "same.txt", "identical patch\n", "peer: same fix");
    let peer_tip = line(git_in(&peer, &["rev-parse", "main"]));

    git_in(&work, &["checkout", "-q", "-b", "worker-same"]);
    commit(&work, "same.txt", "identical patch\n", "worker: same fix");
    let worker_sha = line(git_in(&work, &["rev-parse", "HEAD"]));
    git_in(&work, &["checkout", "-q", "main"]);
    std::fs::write(work.join("dirty.txt"), "keep dirty\n").unwrap();

    let marker = root.join("raced-identical");
    install_once_racing_pre_push_hook(
        &work,
        &marker,
        &format!("git -C '{}' push -q origin main", peer.display()),
    );

    let landing = Landing {
        branch: "main",
        from: &m0,
        to: &worker_sha,
    };
    let signing = Signing {
        key: None,
        hosts: Vec::new(),
    };
    let pushed = push_holding(
        &work,
        "origin",
        |_| Ok((true, "worker".to_owned())),
        true,
        false,
        &signing,
        Some(&landing),
    )
    .unwrap();

    assert!(marker.exists());
    assert_eq!(
        line(git_in(&work, &["rev-parse", "refs/heads/main"])),
        peer_tip
    );
    assert_eq!(
        line(git_in(&work, &["rev-parse", "refs/remotes/origin/main"])),
        peer_tip
    );
    assert_eq!(
        git_in(
            &work,
            &[
                "rev-list",
                "--left-right",
                "--count",
                "refs/heads/main...refs/remotes/origin/main"
            ]
        ),
        "0\t0",
        "local main must converge to origin/main rather than stranding duplicate commit"
    );
    assert_eq!(pushed.tip.as_deref(), Some(peer_tip.as_str()));
    assert_eq!(
        std::fs::read_to_string(work.join("dirty.txt")).unwrap(),
        "keep dirty\n"
    );
    let _ = std::fs::remove_file(work.join(".git/hooks/pre-push"));

    // Variant B: shifted-context identical tree change (patch-id differs, replay produces empty).
    let m1 = line(git_in(&work, &["rev-parse", "refs/heads/main"]));
    git_in(&work, &["checkout", "-q", "-b", "worker-ctx"]);
    commit(
        &work,
        "ctx.txt",
        "line1\nline2\nline3\nline4\nLINE5\nline6\n",
        "worker: line5",
    );
    let worker_ctx_sha = line(git_in(&work, &["rev-parse", "HEAD"]));
    git_in(&work, &["checkout", "-q", "main"]);

    commit(
        &peer,
        "ctx.txt",
        "LINE1\nline2\nline3\nline4\nLINE5\nline6\n",
        "peer: line1 and line5",
    );
    git_in(&peer, &["push", "-q", "origin", "main"]);
    let peer_ctx_tip = line(git_in(&peer, &["rev-parse", "main"]));

    let ctx_landing = Landing {
        branch: "main",
        from: &m1,
        to: &worker_ctx_sha,
    };
    let pushed_ctx = push_holding(
        &work,
        "origin",
        |_| Ok((true, "worker".to_owned())),
        true,
        false,
        &signing,
        Some(&ctx_landing),
    )
    .unwrap();
    assert_eq!(
        line(git_in(&work, &["rev-parse", "refs/heads/main"])),
        peer_ctx_tip
    );
    assert_eq!(
        git_in(
            &work,
            &[
                "rev-list",
                "--left-right",
                "--count",
                "refs/heads/main...refs/remotes/origin/main"
            ]
        ),
        "0\t0"
    );
    assert_eq!(pushed_ctx.tip.as_deref(), Some(peer_ctx_tip.as_str()));
    assert!(pushed_ctx.pushed.is_empty());

    // Variant C: local main already holds an unpushed duplicate commit when push runs.
    commit(&peer, "extra.txt", "extra\n", "peer: extra");
    commit(&peer, "dup.txt", "dup body\n", "peer: dup");
    git_in(&peer, &["push", "-q", "origin", "main"]);
    let peer_dup_tip = line(git_in(&peer, &["rev-parse", "main"]));

    commit(&work, "dup.txt", "dup body\n", "local: dup");
    let pushed_local = push_holding(
        &work,
        "origin",
        |_| Ok((true, "worker".to_owned())),
        true,
        false,
        &signing,
        None,
    )
    .unwrap();
    assert_eq!(
        line(git_in(&work, &["rev-parse", "refs/heads/main"])),
        peer_dup_tip
    );
    assert_eq!(
        git_in(
            &work,
            &[
                "rev-list",
                "--left-right",
                "--count",
                "refs/heads/main...refs/remotes/origin/main"
            ]
        ),
        "0\t0"
    );
    assert_eq!(pushed_local.tip.as_deref(), Some(peer_dup_tip.as_str()));
    assert_eq!(
        std::fs::read_to_string(work.join("dirty.txt")).unwrap(),
        "keep dirty\n"
    );
}

#[cfg(unix)]
#[test]
fn conflicting_push_race_and_unrelated_local_commits_fail_closed_safely() {
    let root = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(root.path()).unwrap();
    let remote = root.join("remote.git");
    let work = root.join("work");
    let peer = root.join("peer");
    git_in(&root, &["init", "-q", "--bare", "-b", "main", "remote.git"]);
    git_in(&root, &["clone", "-q", &remote.to_string_lossy(), "work"]);
    git_in(&work, &["checkout", "-q", "-b", "main"]);
    commit(&work, "shared.txt", "base\n", "base");
    commit(&work, "peer_dirty.txt", "base\n", "peer dirty base");
    git_in(&work, &["push", "-q", "-u", "origin", "main"]);
    let m0 = line(git_in(&work, &["rev-parse", "main"]));

    git_in(&root, &["clone", "-q", &remote.to_string_lossy(), "peer"]);
    commit(&peer, "shared.txt", "remote change\n", "peer: conflict");
    let peer_conflict_sha = line(git_in(&peer, &["rev-parse", "main"]));

    // Subcase A: mid-push conflict race leaves local main at pre-land m0 and dirty files intact.
    git_in(&work, &["checkout", "-q", "-b", "worker-conflict"]);
    commit(&work, "shared.txt", "worker change\n", "worker: conflict");
    let worker_sha = line(git_in(&work, &["rev-parse", "HEAD"]));
    git_in(&work, &["checkout", "-q", "main"]);
    std::fs::write(work.join("dirty.txt"), "do not touch\n").unwrap();

    let marker = root.join("raced-conflict");
    install_once_racing_pre_push_hook(
        &work,
        &marker,
        &format!("git -C '{}' push -q origin main", peer.display()),
    );

    let landing = Landing {
        branch: "main",
        from: &m0,
        to: &worker_sha,
    };
    let signing = Signing {
        key: None,
        hosts: Vec::new(),
    };
    let err = push_holding(
        &work,
        "origin",
        |_| Ok((true, "worker".to_owned())),
        true,
        false,
        &signing,
        Some(&landing),
    )
    .err()
    .expect("conflicting push race must fail closed");
    let err_msg = String::from(err);
    assert!(
        err_msg.contains("shared.txt"),
        "expected conflicting file in error: {err_msg}"
    );
    assert!(marker.exists());
    assert_eq!(line(git_in(&work, &["rev-parse", "refs/heads/main"])), m0);
    assert_eq!(
        line(git_in(&remote, &["rev-parse", "refs/heads/main"])),
        peer_conflict_sha
    );
    assert_eq!(
        git_in(
            &work,
            &[
                "rev-list",
                "--left-right",
                "--count",
                "refs/heads/main...refs/remotes/origin/main"
            ]
        ),
        "0\t1",
        "local main must stay cleanly behind origin/main, never diverged"
    );
    assert_eq!(
        std::fs::read_to_string(work.join("dirty.txt")).unwrap(),
        "do not touch\n"
    );
    let _ = std::fs::remove_file(work.join(".git/hooks/pre-push"));

    // Subcase B: dirty file clash with origin/main on identical-patch race fails closed.
    commit(&peer, "peer_dirty.txt", "remote edit\n", "peer: dirty file");
    commit(&peer, "same_b.txt", "same b\n", "peer: same b");
    git_in(&peer, &["push", "-q", "origin", "main"]);

    git_in(&work, &["checkout", "-q", "-b", "worker-same-b", &m0]);
    commit(&work, "same_b.txt", "same b\n", "worker: same b");
    let worker_same_b = line(git_in(&work, &["rev-parse", "HEAD"]));
    git_in(&work, &["checkout", "-q", "main"]);
    std::fs::write(work.join("peer_dirty.txt"), "my uncommitted edit\n").unwrap();

    let dirty_landing = Landing {
        branch: "main",
        from: &m0,
        to: &worker_same_b,
    };
    assert!(push_holding(
        &work,
        "origin",
        |_| Ok((true, "worker".to_owned())),
        true,
        false,
        &signing,
        Some(&dirty_landing),
    )
    .is_err());
    assert_eq!(line(git_in(&work, &["rev-parse", "refs/heads/main"])), m0);
    assert_eq!(
        std::fs::read_to_string(work.join("peer_dirty.txt")).unwrap(),
        "my uncommitted edit\n"
    );
    // Restore clean peer_dirty.txt before Subcase C.
    git_in(&work, &["checkout", "--", "peer_dirty.txt"]);

    // Subcase C: pre-existing unrelated local commit on main is never destroyed on conflict.
    commit(
        &work,
        "shared.txt",
        "precious local commit\n",
        "local: unrelated",
    );
    let local_commit = line(git_in(&work, &["rev-parse", "refs/heads/main"]));
    git_in(&work, &["checkout", "-q", "-b", "worker-on-local"]);
    commit(&work, "extra_w.txt", "worker on top\n", "worker: on top");
    let worker_on_local = line(git_in(&work, &["rev-parse", "HEAD"]));
    git_in(&work, &["checkout", "-q", "main"]);

    let on_local_landing = Landing {
        branch: "main",
        from: &local_commit,
        to: &worker_on_local,
    };
    let err = push_holding(
        &work,
        "origin",
        |_| Ok((true, "worker".to_owned())),
        true,
        false,
        &signing,
        Some(&on_local_landing),
    )
    .err()
    .expect("clashing pre-existing local commit must fail closed without dropping it");
    let err_msg = String::from(err);
    assert!(
        err_msg.contains("does not apply"),
        "unexpected error: {err_msg}"
    );
    assert_eq!(
        line(git_in(&work, &["rev-parse", "refs/heads/main"])),
        local_commit,
        "pre-existing local commit must remain intact on main"
    );
    assert_eq!(
        std::fs::read_to_string(work.join("shared.txt")).unwrap(),
        "precious local commit\n"
    );
    assert_eq!(
        std::fs::read_to_string(work.join("dirty.txt")).unwrap(),
        "do not touch\n"
    );
}
