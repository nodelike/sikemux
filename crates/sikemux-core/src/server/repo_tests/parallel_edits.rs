use std::collections::HashSet;
use std::path::PathBuf;

use serde_json::json;

use crate::server::edits::Change;
use crate::server::names::Starting;
use crate::server::repo_state::RepoParts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::{Core, ServerCore};

fn register_agent(core: &Core, agent_id: &str, project: &str) {
    core.names().give(
        Starting {
            agent_id,
            project: project.to_owned(),
            provider: None,
            resume_id: None,
        },
        HashSet::new(),
    );
}

#[test]
fn parallel_edits_on_distinct_files_do_not_conflict_or_truncate() {
    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(dir.path()).unwrap();
    let cicd = root.join("cicd");
    std::fs::create_dir_all(&cicd).unwrap();
    let project = root.to_string_lossy().into_owned();
    register_agent(&core, "ryou", &project);

    let names = [
        "rundeck-nextjs-step-1.sh",
        "rundeck-nextjs-step-2.sh",
        "rundeck-nextjs-step-3.sh",
        "rundeck-worker-step-1.sh",
        "rundeck-worker-step-2.sh",
        "rundeck-api-step-1.sh",
        "rundeck-api-step-2.sh",
        "rundeck-migrate.sh",
    ];
    let files: Vec<PathBuf> = names.iter().map(|name| cicd.join(name)).collect();

    for (idx, file) in files.iter().enumerate() {
        let initial = format!("#!/bin/sh\nset -e\nSTEP={idx}\necho old-{idx}\n");
        std::fs::write(file, &initial).unwrap();
        let read = json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": format!("read-{idx}"),
            "kind": "read",
            "status": "completed",
            "locations": [{ "path": file }],
        });
        core.collisions().saw("ryou", &root, &read);
    }

    // Files 0..6: tool_call arrives first, then edit_file truncates in place while disk watcher fires.
    for (idx, file) in files.iter().enumerate().take(6) {
        let start = json!({
            "sessionUpdate": "tool_call",
            "toolCallId": format!("edit-{idx}"),
            "kind": "edit",
            "status": "in_progress",
            "locations": [{ "path": file }],
        });
        core.collisions().saw("ryou", &root, &start);
        std::fs::write(file, "").unwrap();
        core.collisions().disk_changed(file);
    }

    // Files 6..8: heard-late race where truncate + disk_changed land before tool_call arrives.
    for (idx, file) in files.iter().enumerate().skip(6) {
        std::fs::write(file, "").unwrap();
        core.collisions().disk_changed(file);
        let start = json!({
            "sessionUpdate": "tool_call",
            "toolCallId": format!("edit-{idx}"),
            "kind": "edit",
            "status": "in_progress",
            "rawInput": { "Path": file },
        });
        core.collisions().saw("ryou", &root, &start);
    }

    // All 8 edits write their new content and complete in parallel.
    let expected: Vec<String> = (0..files.len())
        .map(|idx| format!("#!/bin/sh\nset -e\nSTEP={idx}\necho new-{idx}\n"))
        .collect();
    for (idx, (file, new_text)) in files.iter().zip(&expected).enumerate() {
        std::fs::write(file, new_text).unwrap();
        let done = json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": format!("edit-{idx}"),
            "kind": "edit",
            "status": "completed",
            "locations": [{ "path": file }],
        });
        core.collisions().saw("ryou", &root, &done);
    }

    for (file, new_text) in files.iter().zip(&expected) {
        let mut changes = vec![(
            file.to_string_lossy().into_owned(),
            Change::Text {
                old: None,
                new: new_text.clone(),
            },
        )];
        core.collisions().wrote(&core, "ryou", &root, &mut changes);
    }

    assert!(
        core.collisions().pending_notes().is_empty(),
        "expected no false conflict notes, got {:?}",
        core.collisions().pending_notes()
    );
    for (file, new_text) in files.iter().zip(&expected) {
        let on_disk = std::fs::read_to_string(file).unwrap();
        assert_eq!(on_disk, *new_text, "file {} was corrupted", file.display());
    }
}

#[test]
fn genuine_external_edit_merges_atomically_and_never_truncates_to_empty() {
    let core = Core::new(Default::default(), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = sikemux_process::files::real_path(dir.path()).unwrap();
    let project = root.to_string_lossy().into_owned();
    register_agent(&core, "ryou", &project);

    let script = root.join("deploy.sh");
    let base = "#!/bin/sh\na=1\nb=2\nc=3\n";
    std::fs::write(&script, base).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let read = json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "read-1",
        "kind": "read",
        "status": "completed",
        "locations": [{ "path": &script }],
    });
    core.collisions().saw("ryou", &root, &read);
    std::thread::sleep(std::time::Duration::from_millis(5));

    std::fs::write(&script, "#!/bin/sh\na=10\nb=2\nc=3\n").unwrap();
    core.collisions().disk_changed(&script);

    std::thread::sleep(std::time::Duration::from_millis(5));

    let start = json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "edit-1",
        "kind": "edit",
        "status": "in_progress",
        "locations": [{ "path": &script }],
    });
    core.collisions().saw("ryou", &root, &start);
    let stale_write = "#!/bin/sh\na=1\nb=2\nc=30\n";
    std::fs::write(&script, stale_write).unwrap();
    let done = json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "edit-1",
        "kind": "edit",
        "status": "completed",
        "locations": [{ "path": &script }],
    });
    core.collisions().saw("ryou", &root, &done);

    let mut changes = vec![(
        script.to_string_lossy().into_owned(),
        Change::Text {
            old: Some(base.to_owned()),
            new: stale_write.to_owned(),
        },
    )];
    core.collisions().wrote(&core, "ryou", &root, &mut changes);

    assert_eq!(
        std::fs::read_to_string(&script).unwrap(),
        "#!/bin/sh\na=10\nb=2\nc=30\n"
    );
    assert_eq!(core.collisions().pending_notes().len(), 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&script).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755, "executable bit should be preserved");
    }

    // Even if an unrelated empty snapshot was observed before an edit, mend never wipes a non-empty file to 0 bytes.
    let kept = root.join("keep.sh");
    let kept_base = "#!/bin/sh\necho keep\n";
    std::fs::write(&kept, kept_base).unwrap();
    let read_kept = json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "read-2",
        "kind": "read",
        "status": "completed",
        "locations": [{ "path": &kept }],
    });
    core.collisions().saw("ryou", &root, &read_kept);
    std::thread::sleep(std::time::Duration::from_millis(5));
    std::fs::write(&kept, "").unwrap();
    core.collisions().disk_changed(&kept);
    std::thread::sleep(std::time::Duration::from_millis(5));
    let kept_new = "#!/bin/sh\necho updated\n";
    std::fs::write(&kept, kept_new).unwrap();
    let mut kept_changes = vec![(
        kept.to_string_lossy().into_owned(),
        Change::Text {
            old: Some(kept_base.to_owned()),
            new: kept_new.to_owned(),
        },
    )];
    core.collisions()
        .wrote(&core, "ryou", &root, &mut kept_changes);
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), kept_new);
}
