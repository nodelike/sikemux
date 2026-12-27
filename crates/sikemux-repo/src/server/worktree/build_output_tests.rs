use super::*;
use std::fs::File;

fn write_plist(dir: &Path, workspace_path: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    let xml = format!(
        concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
            "<plist version=\"1.0\">\n",
            "<dict>\n",
            "    <key>WorkspacePath</key>\n",
            "    <string>{}</string>\n",
            "</dict>\n",
            "</plist>\n"
        ),
        workspace_path.display()
    );
    std::fs::write(dir.join("info.plist"), xml).unwrap();
}

#[test]
fn derived_data_sweep_removes_only_deleted_worktrees_without_active_processes() {
    let root = tempfile::tempdir().unwrap();
    let root_real = sikemux_process::files::real_path(root.path()).unwrap();
    let worktrees = root_real.join("sikemux.worktrees");
    let live_tree = worktrees.join("feat-live");
    let deleted_tree = worktrees.join("feat-deleted");
    let busy_deleted_tree = worktrees.join("feat-busy");
    let main_repo = root_real.join("sikemux");
    let unrelated_repo = root_real.join("other-app");
    std::fs::create_dir_all(&live_tree).unwrap();
    std::fs::create_dir_all(&main_repo).unwrap();
    std::fs::create_dir_all(&unrelated_repo).unwrap();

    let derived = root_real.join("DerivedData");
    let dd_deleted = derived.join("Sikemux-deleted");
    let dd_live = derived.join("Sikemux-live");
    let dd_main = derived.join("Sikemux-main");
    let dd_unrelated = derived.join("Other-app");
    let dd_busy = derived.join("Sikemux-busy");
    let dd_unmounted = derived.join("Sikemux-unmounted");
    let dd_cache = derived.join("ModuleCache.noindex");

    write_plist(
        &dd_deleted,
        &deleted_tree.join("mobile/ios/Sikemux.xcodeproj"),
    );
    write_plist(&dd_live, &live_tree.join("mobile/ios/Sikemux.xcodeproj"));
    write_plist(&dd_main, &main_repo.join("mobile/ios/Sikemux.xcodeproj"));
    write_plist(&dd_unrelated, &unrelated_repo.join("Other.xcodeproj"));
    write_plist(
        &dd_busy,
        &busy_deleted_tree.join("mobile/ios/Sikemux.xcodeproj"),
    );
    write_plist(
        &dd_unmounted,
        Path::new("/nonexistent-volume-xyz/repo.worktrees/old/App.xcodeproj"),
    );
    std::fs::create_dir_all(&dd_cache).unwrap();

    let places = vec![Place {
        pid: 99999,
        kind: PlaceKind::WorkingDir,
        path: dd_busy.join("Build"),
    }];
    let removed = sweep_orphaned_derived_data_in(&derived, &places);

    assert_eq!(removed.len(), 1);
    assert_eq!(removed.first().map(|(path, _)| path), Some(&dd_deleted));
    assert!(!dd_deleted.exists());
    assert!(dd_live.exists(), "must never touch existing worktree");
    assert!(dd_main.exists(), "must never touch main checkout");
    assert!(dd_unrelated.exists(), "must never touch unrelated project");
    assert!(
        dd_busy.exists(),
        "must never touch DerivedData used by a process"
    );
    assert!(
        dd_unmounted.exists(),
        "must never touch unmounted volume path"
    );
    assert!(
        dd_cache.exists(),
        "must never touch entries without info.plist"
    );

    assert_eq!(
        derived_data_for_tree_in(&derived, &live_tree, Some(&live_tree)),
        vec![dd_live]
    );
}

#[test]
fn orphan_worktree_sweep_reclaims_build_only_leftovers_and_keeps_source_or_busy_dirs() {
    let root = tempfile::tempdir().unwrap();
    let root_real = sikemux_process::files::real_path(root.path()).unwrap();
    let worktrees = root_real.join("sikemux.worktrees");

    let build_only = worktrees.join("feat-orphan-build");
    std::fs::create_dir_all(build_only.join("target/debug/deps")).unwrap();
    std::fs::write(build_only.join("target/.rustc_info.json"), "{}").unwrap();
    std::fs::create_dir_all(build_only.join("mobile/ios/build/derived")).unwrap();
    std::fs::create_dir_all(build_only.join("mobile/android/app/build/intermediates")).unwrap();
    std::fs::create_dir_all(build_only.join("mobile/ios/Sikemux.xcodeproj")).unwrap();
    std::fs::write(
        build_only.join("mobile/ios/Sikemux.xcodeproj/CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55\n",
    )
    .unwrap();

    let partial_target = worktrees.join("feat-orphan-partial-target");
    std::fs::create_dir_all(partial_target.join("target/debug/.fingerprint")).unwrap();

    let with_source = worktrees.join("feat-orphan-with-source");
    std::fs::create_dir_all(with_source.join("target/debug")).unwrap();
    std::fs::write(with_source.join("target/.rustc_info.json"), "{}").unwrap();
    std::fs::write(with_source.join("notes.md"), "keep me").unwrap();

    let with_git = worktrees.join("feat-real-worktree");
    std::fs::create_dir_all(with_git.join("target")).unwrap();
    std::fs::write(with_git.join(".git"), "gitdir: /somewhere").unwrap();
    std::fs::write(with_git.join("target/.rustc_info.json"), "{}").unwrap();

    let busy_orphan = worktrees.join("feat-orphan-busy");
    std::fs::create_dir_all(busy_orphan.join("target")).unwrap();
    std::fs::write(busy_orphan.join("target/.rustc_info.json"), "{}").unwrap();

    let locked_orphan = worktrees.join("feat-orphan-locked");
    std::fs::create_dir_all(locked_orphan.join("target/debug")).unwrap();
    std::fs::write(locked_orphan.join("target/.rustc_info.json"), "{}").unwrap();
    let lock = File::create(locked_orphan.join("target/debug/.cargo-lock")).unwrap();
    lock.lock().unwrap();

    let places = vec![Place {
        pid: 99998,
        kind: PlaceKind::WorkingDir,
        path: busy_orphan.clone(),
    }];
    let removed = reclaim_orphan_worktrees_in(&[worktrees], &[], &places, Duration::ZERO);
    drop(lock);

    let removed_paths: HashSet<PathBuf> = removed.into_iter().map(|(path, _)| path).collect();
    assert!(removed_paths.contains(&build_only));
    assert!(removed_paths.contains(&partial_target));
    assert!(!build_only.exists());
    assert!(!partial_target.exists());
    assert!(
        with_source.join("notes.md").is_file(),
        "must never delete an orphan containing user files"
    );
    assert!(
        with_git.join(".git").is_file(),
        "must never touch .git worktrees"
    );
    assert!(
        busy_orphan.exists(),
        "must never touch orphan with active process"
    );
    assert!(
        locked_orphan.exists(),
        "must never touch orphan with locked Cargo target"
    );
}

fn age_path(path: &Path, age: Duration) {
    let when = SystemTime::now().checked_sub(age).unwrap();
    let times = std::fs::FileTimes::new()
        .set_modified(when)
        .set_accessed(when);
    std::fs::OpenOptions::new()
        .read(true)
        .open(path)
        .unwrap()
        .set_times(times)
        .unwrap();
}

#[test]
fn free_thresholds_scale_cleanly_from_small_to_large_volumes() {
    assert_eq!(free_floor(128 * GB), 12_800_000_000);
    assert_eq!(free_enough(128 * GB), 19_200_000_000);
    assert_eq!(free_floor(256 * GB), 25_600_000_000);
    assert_eq!(free_enough(256 * GB), 38_400_000_000);
    assert_eq!(free_floor(1_000 * GB), 60 * GB);
    assert_eq!(free_enough(1_000 * GB), 90 * GB);
    assert_eq!(free_floor(2_000 * GB), 60 * GB);
    assert_eq!(free_enough(2_000 * GB), 90 * GB);
}

#[test]
fn shots_target_reclamation_respects_active_queue_processes_and_cargo_lock() {
    let root = tempfile::tempdir().unwrap();
    let root_real = sikemux_process::files::real_path(root.path()).unwrap();
    let shots = root_real.join("shots");
    let checkout = shots.join("checkout");
    let target = checkout.join("target");
    std::fs::create_dir_all(target.join("debug/deps")).unwrap();
    std::fs::write(target.join(".rustc_info.json"), "{}").unwrap();
    std::fs::write(target.join("debug/deps/libfoo.rlib"), vec![0u8; 64]).unwrap();

    // Recent build is spared when grace > 0.
    assert!(reclaim_shots_target_in(&checkout, &[], RECENT_BUILD_GRACE).is_none());
    assert!(target.exists());

    // Live shots queue entry spares target.
    let queue = shots.join("queue");
    std::fs::create_dir_all(&queue).unwrap();
    let live_turn = queue.join(format!("1-{}", std::process::id()));
    std::fs::write(&live_turn, "").unwrap();
    assert!(reclaim_shots_target_in(&checkout, &[], Duration::ZERO).is_none());
    std::fs::remove_file(&live_turn).unwrap();

    // Active process in checkout spares target.
    let places = vec![Place {
        pid: 99997,
        kind: PlaceKind::WorkingDir,
        path: checkout.clone(),
    }];
    assert!(reclaim_shots_target_in(&checkout, &places, Duration::ZERO).is_none());

    // Held Cargo lock spares target.
    let lock = File::create(target.join("debug/.cargo-lock")).unwrap();
    lock.lock().unwrap();
    assert!(reclaim_shots_target_in(&checkout, &[], Duration::ZERO).is_none());
    drop(lock);

    // Idle & unlocked target is reclaimed cleanly.
    assert!(reclaim_shots_target_in(&checkout, &[], Duration::ZERO).is_some());
    assert!(!target.exists());
}

#[test]
fn stale_sikemux_derived_data_sweep_spares_xcode_live_agents_recent_and_other_projects() {
    let root = tempfile::tempdir().unwrap();
    let root_real = sikemux_process::files::real_path(root.path()).unwrap();
    let live_tree = root_real.join("sikemux.worktrees/feat-live");
    let closed_tree = root_real.join("sikemux.worktrees/feat-closed");
    let main_repo = root_real.join("sikemux");
    let other_repo = root_real.join("other-app");
    for dir in [&live_tree, &closed_tree, &main_repo, &other_repo] {
        std::fs::create_dir_all(dir).unwrap();
    }

    let derived = root_real.join("DerivedData");
    let dd_stale_main = derived.join("Sikemux-main-stale");
    let dd_stale_closed = derived.join("Sikemux-closed-stale");
    let dd_live_agent = derived.join("Sikemux-live-agent");
    let dd_recent = derived.join("Sikemux-recent");
    let dd_busy = derived.join("Sikemux-busy");
    let dd_other = derived.join("Other-stale");
    let dd_cache = derived.join("ModuleCache.noindex");

    write_plist(
        &dd_stale_main,
        &main_repo.join("mobile/ios/Sikemux.xcodeproj"),
    );
    write_plist(
        &dd_stale_closed,
        &closed_tree.join("mobile/ios/Sikemux.xcodeproj"),
    );
    write_plist(
        &dd_live_agent,
        &live_tree.join("mobile/ios/Sikemux.xcodeproj"),
    );
    write_plist(&dd_recent, &main_repo.join("mobile/ios/Sikemux.xcodeproj"));
    write_plist(&dd_busy, &main_repo.join("mobile/ios/Sikemux.xcodeproj"));
    write_plist(&dd_other, &other_repo.join("Other.xcodeproj"));
    std::fs::create_dir_all(&dd_cache).unwrap();

    let old = Duration::from_secs(48 * 60 * 60);
    for dir in [
        &dd_stale_main,
        &dd_stale_closed,
        &dd_live_agent,
        &dd_busy,
        &dd_other,
    ] {
        age_path(&dir.join("info.plist"), old);
        age_path(dir, old);
    }

    let places = vec![Place {
        pid: 99996,
        kind: PlaceKind::WorkingDir,
        path: dd_busy.clone(),
    }];
    let live = vec![live_tree.clone()];

    // When an Xcode build tool is running anywhere, nothing is removed.
    let skipped =
        sweep_stale_sikemux_derived_data_in(&derived, &places, &live, true, STALE_DERIVED_DATA_AGE);
    assert!(skipped.is_empty());
    assert!(dd_stale_main.exists());
    assert!(dd_stale_closed.exists());

    // When Xcode is idle, only stale non-live Sikemux-* folders go.
    let removed = sweep_stale_sikemux_derived_data_in(
        &derived,
        &places,
        &live,
        false,
        STALE_DERIVED_DATA_AGE,
    );
    let removed_paths: HashSet<PathBuf> = removed.into_iter().map(|(path, _)| path).collect();
    assert!(removed_paths.contains(&dd_stale_main));
    assert!(removed_paths.contains(&dd_stale_closed));
    assert!(!dd_stale_main.exists());
    assert!(!dd_stale_closed.exists());
    assert!(dd_live_agent.exists(), "must spare live agent worktree");
    assert!(dd_recent.exists(), "must spare recently built DerivedData");
    assert!(dd_busy.exists(), "must spare active process DerivedData");
    assert!(dd_other.exists(), "must never touch non-Sikemux projects");
    assert!(dd_cache.exists(), "must never touch ModuleCache");
}

#[test]
fn worktree_registry_records_dedupes_and_prunes_missing_roots() {
    let root = tempfile::tempdir().unwrap();
    let root_real = sikemux_process::files::real_path(root.path()).unwrap();
    let registry_file = root_real.join("worktree-roots.json");
    let repo_a = root_real.join("repo-a");
    let repo_b = root_real.join("repo-b");
    std::fs::create_dir_all(&repo_a).unwrap();
    std::fs::create_dir_all(&repo_b).unwrap();

    super::super::registry::record_in(
        &registry_file,
        &[repo_a.clone(), repo_a.clone(), repo_b.clone()],
    );
    assert_eq!(
        super::super::registry::list_in(&registry_file),
        vec![repo_a.clone(), repo_b.clone()]
    );

    std::fs::remove_dir_all(&repo_b).unwrap();
    assert_eq!(
        super::super::registry::list_in(&registry_file),
        vec![repo_a]
    );
}

#[test]
fn claude_tmp_teardown_sweeps_only_deleted_worktree_when_idle() {
    let root = tempfile::tempdir().unwrap();
    let root_real = sikemux_process::files::real_path(root.path()).unwrap();
    let worktrees = root_real.join("sikemux.worktrees");
    let live_tree = worktrees.join("feat_live.1");
    let deleted_tree = worktrees.join("feat-deleted.2");
    let busy_place_tree = worktrees.join("feat-busy-place");
    let busy_fd_tree = worktrees.join("feat-busy-fd");
    let symlink_tree = worktrees.join("feat-symlink");
    let main_repo = root_real.join("sikemux");
    let outside_target = root_real.join("outside-keep");
    for dir in [&live_tree, &main_repo, &outside_target] {
        std::fs::create_dir_all(dir).unwrap();
    }

    assert_eq!(
        claude_path_slug("/Users/nodelike/proj/pers/sikemux.worktrees/feat_live.1"),
        "-Users-nodelike-proj-pers-sikemux-worktrees-feat-live-1"
    );

    let claude_root = root_real.join("claude-501");
    std::fs::create_dir_all(&claude_root).unwrap();

    let mk_scratch = |tree: &Path| {
        let dir = claude_root.join(claude_slug_for_path(tree));
        std::fs::create_dir_all(dir.join("tasks")).unwrap();
        std::fs::write(dir.join("tasks/out.log"), "big output").unwrap();
        dir
    };

    let tmp_live = mk_scratch(&live_tree);
    let tmp_deleted = mk_scratch(&deleted_tree);
    let tmp_busy_place = mk_scratch(&busy_place_tree);
    let tmp_busy_fd = mk_scratch(&busy_fd_tree);
    let tmp_main = mk_scratch(&main_repo);

    #[cfg(unix)]
    let tmp_symlink = {
        let link = claude_root.join(claude_slug_for_path(&symlink_tree));
        std::os::unix::fs::symlink(&outside_target, &link).unwrap();
        link
    };

    let places = vec![Place {
        pid: 99991,
        kind: PlaceKind::WorkingDir,
        path: busy_place_tree.clone(),
    }];
    let mut open_files = HashMap::new();
    open_files.insert(99992, vec![tmp_busy_fd.join("tasks/out.log")]);

    // Refuses while worktree still exists.
    assert!(
        sweep_claude_tmp_for_worktree_in(&claude_root, &live_tree, &places, &open_files).is_empty()
    );
    assert!(tmp_live.exists());

    // Refuses non-worktree paths (main checkout), even if removed.
    std::fs::remove_dir_all(&main_repo).unwrap();
    assert!(
        sweep_claude_tmp_for_worktree_in(&claude_root, &main_repo, &places, &open_files).is_empty()
    );
    assert!(tmp_main.exists());

    // Refuses when a live process references the worktree path or holds an open handle in tmp.
    assert!(
        sweep_claude_tmp_for_worktree_in(&claude_root, &busy_place_tree, &places, &open_files)
            .is_empty()
    );
    assert!(tmp_busy_place.exists());
    assert!(
        sweep_claude_tmp_for_worktree_in(&claude_root, &busy_fd_tree, &places, &open_files)
            .is_empty()
    );
    assert!(tmp_busy_fd.exists());

    // Never follows or removes symlinks inside claude-<uid>/.
    #[cfg(unix)]
    {
        assert!(sweep_claude_tmp_for_worktree_in(
            &claude_root,
            &symlink_tree,
            &places,
            &open_files
        )
        .is_empty());
        assert!(tmp_symlink.symlink_metadata().is_ok());
        assert!(outside_target.exists());
    }

    // Removes exact scratchpad for a torn-down idle worktree, and tolerates missing dir cleanly.
    let removed =
        sweep_claude_tmp_for_worktree_in(&claude_root, &deleted_tree, &places, &open_files);
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].0, tmp_deleted);
    assert!(!tmp_deleted.exists());
    assert!(
        sweep_claude_tmp_for_worktree_in(&claude_root, &deleted_tree, &places, &open_files)
            .is_empty()
    );
}

#[test]
fn claude_tmp_orphan_sweep_spares_live_sibling_recent_and_busy_dirs() {
    let root = tempfile::tempdir().unwrap();
    let root_real = sikemux_process::files::real_path(root.path()).unwrap();
    let worktrees = root_real.join("sikemux.worktrees");
    let live_tree = worktrees.join("feat-live");
    let orphan_old = worktrees.join("feat-orphan-old");
    let orphan_recent = worktrees.join("feat-orphan-recent");
    let orphan_busy_fd = worktrees.join("feat-orphan-busy");
    let orphan_proc_cwd = worktrees.join("feat-orphan-cwd");
    let sibling_collision = root_real.join("sikemux-worktrees-backup");
    let unrelated = root_real.join("other-project");
    for dir in [&live_tree, &sibling_collision, &unrelated] {
        std::fs::create_dir_all(dir).unwrap();
    }

    let claude_root = root_real.join("claude-501");
    std::fs::create_dir_all(&claude_root).unwrap();

    let mk = |path: &Path| {
        let dir = claude_root.join(claude_slug_for_path(path));
        std::fs::create_dir_all(dir.join("tasks")).unwrap();
        std::fs::write(dir.join("tasks/job.output"), "data").unwrap();
        dir
    };

    let tmp_live = mk(&live_tree);
    let tmp_live_sub = mk(&live_tree.join("server"));
    let tmp_orphan_old = mk(&orphan_old);
    let tmp_orphan_recent = mk(&orphan_recent);
    let tmp_orphan_busy_fd = mk(&orphan_busy_fd);
    let tmp_orphan_proc_cwd = mk(&orphan_proc_cwd);
    let tmp_sibling = mk(&sibling_collision);
    let tmp_unrelated = mk(&unrelated);

    let old = Duration::from_secs(60 * 60);
    for dir in [
        &tmp_live,
        &tmp_live_sub,
        &tmp_orphan_old,
        &tmp_orphan_busy_fd,
        &tmp_orphan_proc_cwd,
        &tmp_sibling,
        &tmp_unrelated,
    ] {
        age_path(&dir.join("tasks/job.output"), old);
        age_path(&dir.join("tasks"), old);
        age_path(dir, old);
    }

    let places = vec![Place {
        pid: 99993,
        kind: PlaceKind::WorkingDir,
        path: orphan_proc_cwd.clone(),
    }];
    let mut open_files = HashMap::new();
    open_files.insert(99994, vec![tmp_orphan_busy_fd.join("tasks/job.output")]);

    let removed = sweep_orphaned_claude_tmp_in(
        &claude_root,
        &[worktrees],
        &[],
        &places,
        &open_files,
        ORPHAN_GRACE,
    );

    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].0, tmp_orphan_old);
    assert!(!tmp_orphan_old.exists());
    assert!(tmp_live.exists(), "must spare active worktree");
    assert!(
        tmp_live_sub.exists(),
        "must spare subdir inside active worktree"
    );
    assert!(
        tmp_orphan_recent.exists(),
        "must spare recently touched scratchpad"
    );
    assert!(
        tmp_orphan_busy_fd.exists(),
        "must spare scratchpad with open fd"
    );
    assert!(
        tmp_orphan_proc_cwd.exists(),
        "must spare scratchpad with process in deleted worktree"
    );
    assert!(
        tmp_sibling.exists(),
        "must spare sibling dir with colliding slug prefix"
    );
    assert!(
        tmp_unrelated.exists(),
        "must spare unrelated project scratchpad"
    );
}
