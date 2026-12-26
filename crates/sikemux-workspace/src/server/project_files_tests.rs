use super::*;

fn write(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, contents).unwrap();
}

fn canonical_temp_root(temp: &tempfile::TempDir) -> (String, PathBuf) {
    let repo = repo_key(temp.path().to_string_lossy().as_ref()).unwrap();
    let root = PathBuf::from(&repo);
    (repo, root)
}

fn snapshot(repo: &str) -> (u64, Vec<String>) {
    let answer = read(ProjectFilesParams {
        project: repo.to_owned(),
        since: None,
    })
    .unwrap();
    (answer.scan_id, answer.files.unwrap())
}

#[test]
fn merged_snapshot_keeps_order_drops_removed_runs_and_never_repeats_a_path() {
    let current = vec![
        "a.rs".to_string(),
        "src/one.rs".to_string(),
        "src/two.rs".to_string(),
        "y.rs".to_string(),
        "z.rs".to_string(),
    ];
    let removed = vec![1..3, 4..5];
    let merged = merge_snapshot(
        &current,
        &removed,
        vec![
            "src/two.rs".to_string(),
            "b.rs".to_string(),
            "b.rs".to_string(),
            "z.rs".to_string(),
        ],
    );

    assert_eq!(merged, vec!["a.rs", "b.rs", "src/two.rs", "y.rs", "z.rs"]);
}

#[test]
fn snapshot_is_sorted_deduped_and_scan_ids_are_monotonic() {
    let temp = tempfile::tempdir().unwrap();
    write(&temp.path().join("z.txt"), "z");
    write(&temp.path().join("a.txt"), "a");
    write(&temp.path().join(".DS_Store"), "junk");
    write(&temp.path().join("target/ignored.txt"), "ignored");
    let (repo, _) = canonical_temp_root(&temp);

    let (first, files) = snapshot(&repo);
    assert_eq!(files, vec!["a.txt", "z.txt"]);
    assert_eq!(snapshot(&repo).0, first);

    write(&temp.path().join("b.txt"), "b");
    moved(&repo, Some(&["b.txt".to_owned()]));
    let (second, files) = snapshot(&repo);
    assert!(second > first);
    assert_eq!(files, vec!["a.txt", "b.txt", "z.txt"]);

    write(&temp.path().join("b.txt"), "modified");
    moved(&repo, Some(&["b.txt".to_owned()]));
    let (after_modify, unchanged) = snapshot(&repo);
    assert_eq!(after_modify, second);
    assert_eq!(unchanged, files);
}

#[test]
fn incremental_create_remove_rename_and_directory_subtrees_converge() {
    let temp = tempfile::tempdir().unwrap();
    write(&temp.path().join("old.txt"), "old");
    let (repo, root) = canonical_temp_root(&temp);
    let (initial, _) = snapshot(&repo);

    let directory = root.join("nested");
    write(&directory.join("one.txt"), "one");
    write(&directory.join("deep/two.txt"), "two");
    moved(&repo, Some(&["nested".to_owned()]));
    let (after_directory, files) = snapshot(&repo);
    assert!(after_directory > initial);
    assert_eq!(
        files,
        vec!["nested/deep/two.txt", "nested/one.txt", "old.txt"]
    );

    let old = root.join("old.txt");
    let renamed = root.join("renamed.txt");
    std::fs::rename(&old, &renamed).unwrap();
    moved(
        &repo,
        Some(&["old.txt".to_owned(), "renamed.txt".to_owned()]),
    );
    std::fs::remove_dir_all(&directory).unwrap();
    moved(&repo, Some(&["nested".to_owned()]));

    let (last, files) = snapshot(&repo);
    assert!(last > after_directory);
    assert_eq!(files, vec!["renamed.txt"]);
}

#[test]
fn outside_path_and_forced_batches_use_full_scan_fallback() {
    let temp = tempfile::tempdir().unwrap();
    write(&temp.path().join("initial.txt"), "initial");
    let (repo, _root) = canonical_temp_root(&temp);
    let (initial, _) = snapshot(&repo);

    write(&temp.path().join("missed.txt"), "missed");
    moved(&repo, Some(&["../outside.txt".to_owned()]));
    let (after_outside, files) = snapshot(&repo);
    assert!(after_outside > initial);
    assert_eq!(files, vec!["initial.txt", "missed.txt"]);

    write(&temp.path().join("forced.txt"), "forced");
    moved(&repo, None);
    let (after_forced, files) = snapshot(&repo);
    assert!(after_forced > after_outside);
    assert_eq!(files, vec!["forced.txt", "initial.txt", "missed.txt"]);
}

#[test]
fn project_cache_cap_evicts_only_idle_cells() {
    let caches = ProjectCaches::default();
    let first = project_cache_from(&caches, "first", 2).unwrap();
    let second = project_cache_from(&caches, "second", 2).unwrap();

    // Both cells have active borrowers, so admitting a third cannot split an
    // in-flight scan/invalidation across a replacement lock cell.
    assert!(project_cache_from(&caches, "third", 2).is_err());
    assert_eq!(caches.locked().len(), 2);

    drop(first);
    let third = project_cache_from(&caches, "third", 2).unwrap();
    let held = caches.locked();
    assert!(!held.contains_key("first"));
    assert!(held.contains_key("second"));
    assert!(held.contains_key("third"));
    assert_eq!(held.len(), 2);
    drop(held);

    drop(second);
    drop(third);
}

#[test]
fn full_scan_limits_file_count_and_encoded_path_bytes() {
    let temp = tempfile::tempdir().unwrap();
    write(&temp.path().join("one.txt"), "one");
    write(&temp.path().join("two.txt"), "two");
    let (repo, _) = canonical_temp_root(&temp);
    let file_limit = full_scan_with_limits(
        &repo,
        WalkLimits {
            max_files: 1,
            max_encoded_path_bytes: 128,
            strict_errors: false,
        },
    )
    .expect_err("file limit should reject the scan");
    assert!(file_limit.contains("1-file"));

    let byte_limit = full_scan_with_limits(
        &repo,
        WalkLimits {
            max_files: 10,
            max_encoded_path_bytes: encoded_path_upper_bound("one.txt") - 1,
            strict_errors: false,
        },
    )
    .expect_err("byte limit should reject the scan");
    assert!(byte_limit.contains("byte safety limit"));
}

#[test]
fn encoded_path_budget_covers_json_escaping_and_incremental_rejection() {
    let files = vec![
        "plain.txt".to_owned(),
        "quote\"and\\slash".to_owned(),
        "line\nfeed".to_owned(),
        "snowman-☃".to_owned(),
    ];
    let encoded = snapshot_encoded_path_bytes_with_limit(&files, usize::MAX).unwrap();
    let serialized = serde_json::to_vec(&ProjectFiles {
        scan_id: u64::MAX,
        files: Some(files.clone()),
        added: None,
        removed: None,
        roots: Vec::new(),
        root_indices: None,
        added_root_indices: None,
    })
    .unwrap();
    assert!(serialized.len() <= encoded + 1024);
    assert_eq!(
        snapshot_encoded_path_bytes_with_limit(&files, encoded),
        Some(encoded)
    );
    assert_eq!(
        snapshot_encoded_path_bytes_with_limit(&files, encoded - 1),
        None
    );
}
