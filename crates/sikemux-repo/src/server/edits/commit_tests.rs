use super::*;

#[test]
fn a_line_others_may_have_written_does_not_split_an_agents_change() {
    let old = b".a {\n  color: red;\n}\n";
    let new = b".a {\n  color: red;\n}\n.b {\n  color: blue;\n}\n";
    let hunks = [Hunk {
        start: 4,
        count: 3,
        removed: 0,
    }];
    let (me, unsure) = (0, 1);
    let owner = |line| Some(if line == 6 { unsure } else { me });
    let mut tally = Tally::default();
    let content = splice(
        old,
        new,
        &hunks,
        &mut tally,
        owner,
        |_| None,
        |author| author == Some(me),
        |_| false,
    );
    assert_eq!(content.as_deref(), Some(&new[..]));
    assert!(tally.left.is_empty());
}

/// 13 `git_commit` calls from ~/proj/swishx, whose repositories lie one level down, failed with
/// ".../lib/ads/ads.types.ts is not in a git checkout".
fn author(agent_id: &str, shared: &[&str]) -> super::super::owners::Author {
    super::super::owners::Author {
        agent_id: agent_id.to_owned(),
        name: agent_id.to_owned(),
        cli: "claude".to_owned(),
        model: None,
        feed: String::new(),
        shared: shared.iter().map(|id| (*id).to_owned()).collect(),
        open: true,
    }
}

fn appended(path: &str, author: usize) -> FileOwners {
    FileOwners {
        path: path.to_owned(),
        lines: vec![super::super::owners::Run {
            start: 2,
            count: 1,
            author,
            over: None,
        }],
        removed: Vec::new(),
        notes: Vec::new(),
    }
}

#[test]
fn named_paths_limit_the_commit_and_take_the_lockfile_along() {
    let top = tempfile::tempdir().unwrap();
    let top = sikemux_process::files::real_path(top.path()).unwrap();
    let files = ["Cargo.toml", "Cargo.lock", "a.rs", "b.rs"];
    for file in files {
        std::fs::write(top.join(file), "x\n").unwrap();
    }
    let git = |args: &[&str]| run(&top, args, None, None).unwrap();
    git(&["init", "-q"]);
    git(&["add", "."]);
    git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@t",
        "commit",
        "-qm",
        "base",
    ]);
    for file in files {
        std::fs::write(top.join(file), "x\ny\n").unwrap();
    }
    let owners = Owners {
        authors: vec![author("me", &[]), author("", &["birch", "quartz"])],
        files: vec![
            appended("Cargo.lock", 1),
            appended("Cargo.toml", 0),
            appended("a.rs", 0),
            appended("b.rs", 0),
        ],
    };
    let diff = super::super::owners::read_diff(&top, false, false, None, false).unwrap();
    let mine = HashSet::from([0]);
    let changes = plan(&owners, &diff, mine, &["Cargo.toml".to_owned()], &[], false)
        .unwrap()
        .changes;
    let taken: Vec<&str> = changes.iter().map(|change| change.path.as_str()).collect();
    assert_eq!(taken, ["Cargo.toml", "Cargo.lock"]);
}

#[test]
fn lines_others_may_have_written_go_in_only_from_a_named_file() {
    let top = tempfile::tempdir().unwrap();
    let top = sikemux_process::files::real_path(top.path()).unwrap();
    let files = ["seen.rs", "protocol.rs"];
    for file in files {
        std::fs::write(top.join(file), "x\n").unwrap();
    }
    let git = |args: &[&str]| run(&top, args, None, None).unwrap();
    git(&["init", "-q"]);
    git(&["add", "."]);
    git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@t",
        "commit",
        "-qm",
        "base",
    ]);
    for file in files {
        std::fs::write(top.join(file), "x\ny\n").unwrap();
    }
    let owners = Owners {
        authors: vec![author("towhee", &[]), author("", &["towhee", "dolphin"])],
        files: vec![appended("protocol.rs", 1), appended("seen.rs", 0)],
    };
    let diff = super::super::owners::read_diff(&top, false, false, None, false).unwrap();
    let taken = |named: &[&str]| {
        let named: Vec<String> = named.iter().map(|path| (*path).to_owned()).collect();
        let changes = plan(&owners, &diff, HashSet::from([0, 1]), &named, &[], false)
            .unwrap()
            .changes;
        changes
            .into_iter()
            .map(|change| change.path)
            .collect::<Vec<_>>()
    };
    assert_eq!(taken(&[]), ["seen.rs"]);
    assert_eq!(taken(&["protocol.rs"]), ["protocol.rs"]);
}

/// @Xiaolan merged origin/main into her branch, settled the clash and committed with
/// git_commit, which gave the commit HEAD alone as parent: the PR listed 119 of main's files.
#[test]
fn committing_a_merge_keeps_what_it_merged_as_a_parent() {
    use super::super::tests_git::git_in;
    let top = tempfile::tempdir().unwrap();
    let top = sikemux_process::files::real_path(top.path()).unwrap();
    git_in(&top, &["init", "-q", "-b", "main"]);
    git_in(&top, &["config", "user.name", "t"]);
    git_in(&top, &["config", "user.email", "t@t"]);
    std::fs::write(top.join("a.txt"), "one\n").unwrap();
    git_in(&top, &["add", "."]);
    git_in(&top, &["commit", "-qm", "base"]);
    git_in(&top, &["checkout", "-qb", "feature"]);
    std::fs::write(top.join("a.txt"), "one, the feature's\n").unwrap();
    git_in(&top, &["commit", "-qam", "feature"]);
    git_in(&top, &["checkout", "-q", "main"]);
    std::fs::write(top.join("a.txt"), "one, main's\n").unwrap();
    std::fs::write(top.join("b.txt"), "only on main\n").unwrap();
    git_in(&top, &["add", "."]);
    git_in(&top, &["commit", "-qm", "main"]);
    let main = git_in(&top, &["rev-parse", "main"]);
    git_in(&top, &["checkout", "-q", "feature"]);
    assert!(run(&top, &["merge", "main"], None, None).is_err());
    std::fs::write(top.join("a.txt"), "one, both\n").unwrap();

    let diff = super::super::owners::read_diff(&top, false, false, None, false).unwrap();
    let underway = Underway::of(&top).unwrap();
    assert_eq!(
        underway.message.as_deref(),
        Some("Merge branch 'main' into feature")
    );
    let merging = underway.paths(&diff).unwrap();
    assert_eq!(merging, ["a.txt", "b.txt"]);
    let nobody = Owners {
        authors: Vec::new(),
        files: Vec::new(),
    };
    let changes = plan(&nobody, &diff, HashSet::new(), &[], &merging, false)
        .unwrap()
        .changes;
    let message = underway.message.clone().unwrap();
    let (commit, _, blobs) = build(&diff, &underway.merged, &changes, |_| message).unwrap();
    let head = diff.base.clone().unwrap();
    git_in(&top, &["update-ref", "refs/heads/feature", &commit, &head]);
    underway.finish();
    share(&top, &changes, &blobs, true).unwrap();

    assert_eq!(
        git_in(&top, &["rev-list", "--parents", "-1", "HEAD"]),
        format!("{commit} {head} {main}")
    );
    assert_eq!(git_in(&top, &["status", "--porcelain"]), "");
    assert!(!top.join(".git/MERGE_HEAD").exists());
    assert_eq!(
        git_in(&top, &["diff", "--name-only", "main", "HEAD"]),
        "a.txt"
    );
}

#[test]
fn a_path_in_two_repositories_goes_to_the_one_where_it_changed() {
    let root = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(root.path()).unwrap();
    for repo in ["web", "web-build"] {
        let repo = root.join(repo);
        std::fs::create_dir_all(repo.join("src/[id]")).unwrap();
        std::fs::write(repo.join("src/[id]/api.ts"), "a\n").unwrap();
        std::fs::create_dir_all(repo.join("src/i")).unwrap();
        std::fs::write(repo.join("src/i/api.ts"), "a\n").unwrap();
        let git = |args: &[&str]| run(&repo, args, None, None).unwrap();
        git(&["init", "-q"]);
        git(&["add", "."]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "base",
        ]);
    }
    std::fs::write(root.join("web/src/[id]/api.ts"), "b\n").unwrap();
    std::fs::write(root.join("web-build/src/i/api.ts"), "b\n").unwrap();
    let place = root.join("src/[id]/api.ts");
    assert_eq!(repo_below(&root, &place).unwrap(), Some(root.join("web")));
}
