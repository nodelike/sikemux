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
