use super::*;
use crate::codehost::asks::FilesQuery;
use serde_json::json;

struct Host;

impl Service for Host {
    const ID: &'static str = "host";
    const NAME: &'static str = "Host";
}

fn picked(
    files: Vec<ChangedFile>,
    query: &PatchQuery,
) -> Result<Vec<ChangedFile>, ServiceError<Host>> {
    pick_patches(files, query, "pull request")
}

fn changed(path: &str, patch: Option<&str>) -> ChangedFile {
    ChangedFile {
        path: path.into(),
        status: "modified".into(),
        additions: 1,
        deletions: 1,
        previous_path: None,
        patch: patch.map(Into::into),
        note: None,
    }
}

fn asking(paths: &[&str]) -> PatchQuery {
    PatchQuery {
        paths: paths.iter().map(|path| path.to_string()).collect(),
        ..PatchQuery::default()
    }
}

#[test]
fn lists_the_files_without_their_patches_by_default() {
    let mut renamed = changed("new.rs", Some("@@ -1 +1 @@\n-a\n+b"));
    renamed.status = "renamed".into();
    renamed.previous_path = Some("old.rs".into());
    let listed = picked(
        vec![renamed, changed("b.rs", Some("@@"))],
        &PatchQuery::default(),
    )
    .unwrap();
    assert!(listed
        .iter()
        .all(|file| file.patch.is_none() && file.note.is_none()));
    assert_eq!(
        serde_json::to_value(&listed[0]).unwrap(),
        json!({ "path": "new.rs", "status": "renamed", "additions": 1, "deletions": 1, "previousPath": "old.rs" })
    );
    assert_eq!(
        serde_json::to_value(&listed[1]).unwrap(),
        json!({ "path": "b.rs", "status": "modified", "additions": 1, "deletions": 1 })
    );
}

#[test]
fn named_paths_come_back_alone_with_their_patches() {
    let files = vec![
        changed("a.rs", Some("@@ -1 +1 @@\n-a\n+b")),
        changed("b.rs", Some("@@")),
        changed("logo.png", None),
    ];
    let some = picked(files.clone(), &asking(&["a.rs", "logo.png"])).unwrap();
    assert_eq!(some.len(), 2);
    assert_eq!(some[0].patch.as_deref(), Some("@@ -1 +1 @@\n-a\n+b"));
    assert_eq!(some[0].note, None);
    assert!(some[1].patch.is_none());
    assert!(some[1].note.as_deref().unwrap().contains("git diff"));

    assert!(matches!(
        picked(files.clone(), &asking(&["missing.rs"])),
        Err(ServiceError::BadArg(_))
    ));
    let full = PatchQuery {
        full_patches: true,
        ..PatchQuery::default()
    };
    assert_eq!(picked(files.clone(), &full).unwrap(), files);
}

#[test]
fn reads_the_patch_arguments_beside_the_pull_request() {
    let query: FilesQuery = serde_json::from_value(json!({
        "owner": "a", "name": "b", "number": 3, "paths": ["x.rs"], "offset": 400, "lines": 50,
    }))
    .unwrap();
    assert_eq!(query.pull.number, 3);
    assert_eq!(query.patches.paths, ["x.rs"]);
    assert_eq!((query.patches.offset, query.patches.lines), (400, Some(50)));
    assert!(!query.patches.full_patches);
    let view: FilesQuery = serde_json::from_value(
        json!({ "owner": "a", "name": "b", "number": 3, "fullPatches": true }),
    )
    .unwrap();
    assert!(view.patches.full_patches);
}

#[test]
fn a_rename_is_found_by_its_old_path_too() {
    let mut renamed = changed("new.rs", Some("@@"));
    renamed.previous_path = Some("old.rs".into());
    let found = picked(vec![renamed, changed("b.rs", None)], &asking(&["old.rs"])).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].path, "new.rs");
}

#[test]
fn a_long_patch_is_cut_and_says_how_to_read_the_rest() {
    let patch: Vec<String> = (1..=1000).map(|line| format!("+line {line}")).collect();
    let patch = patch.join("\n");
    let (shown, note) = window(&patch, 0, None);
    assert_eq!(shown.lines().count(), PATCH_LINES);
    assert_eq!(shown.lines().last(), Some("+line 400"));
    assert_eq!(
        note.as_deref(),
        Some("Lines 1-400 of 1000. 600 more lines left out: pass offset 400 for the next part, or run git diff locally.")
    );

    let (shown, note) = window(&patch, 990, None);
    assert_eq!(shown.lines().next(), Some("+line 991"));
    assert_eq!(note.as_deref(), Some("Lines 991-1000 of 1000."));

    let (shown, _) = window(&patch, 0, Some(5));
    assert_eq!(shown.lines().count(), 5);

    let (shown, note) = window(&patch, 5000, None);
    assert!(shown.is_empty());
    assert!(note.unwrap().contains("past its end"));
}

#[test]
fn a_patch_stops_at_its_byte_budget() {
    let wide = format!("+{}", "é".repeat(PATCH_BYTES));
    let patch = format!("@@ -1 +1 @@\n{wide}\n+after");
    let (shown, note) = window(&patch, 0, None);
    assert_eq!(shown, "@@ -1 +1 @@");
    assert!(note.unwrap().contains("pass offset 1"));

    let (shown, note) = window(&patch, 1, None);
    assert!(shown.len() <= PATCH_BYTES);
    assert!(shown.starts_with("+é"));
    assert!(note.unwrap().contains("Line 2 was cut at 32 KB"));
}

#[test]
fn an_excerpt_keeps_the_end_and_the_lines_that_mention_something() {
    let whole = JobLog {
        lines: (1..=5)
            .map(|number| LogLine {
                number,
                timestamp: None,
                text: if number == 3 { "Error" } else { "fine" }.into(),
            })
            .collect(),
        expired: false,
        truncated: false,
    };
    let found = log_excerpt(
        whole,
        LinePick {
            grep: Some("error".into()),
            tail: Some(10),
            ..LinePick::default()
        },
    );
    assert_eq!(found.lines.len(), 1);
    assert_eq!(found.lines[0].number, 3);
    assert!(!found.truncated);
}

#[test]
fn a_remote_is_read_in_every_way_it_can_be_written() {
    for remote in [
        "git@GitLab.com:group/app.git",
        "https://gitlab.com/group/app.git/",
        "ssh://git@gitlab.com:22/group/app",
    ] {
        assert_eq!(
            split_remote(remote),
            Some(("gitlab.com".to_string(), "group/app"))
        );
    }
    assert_eq!(split_remote("not a remote"), None);
}
