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
