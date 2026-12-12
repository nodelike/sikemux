use super::{
    should_signal_process_on_drain, task_process_needs_force_backstop, task_reclamation_plan,
    validate_task_environment, validate_task_request, TaskProcessExit, TaskRetentionCandidate,
    TaskSource, TaskSpawnRequest, MAX_RETAINED_EXITED_TASK_PTYS, MAX_TASK_COMMAND_BYTES,
    MAX_TASK_ENV_ENTRIES, MAX_TASK_ENV_TOTAL_BYTES, TASK_EXIT_RETENTION,
};
use std::collections::HashMap;
use std::path::Path;

fn task_request(cwd: &Path) -> TaskSpawnRequest {
    TaskSpawnRequest {
        execution_id: "[\"task\",1]".into(),
        terminal_key: "[\"task\",\"/repo\",\"test\"]".into(),
        task_id: "test:unit".into(),
        label: "Unit tests".into(),
        project: cwd.to_string_lossy().into_owned(),
        source: TaskSource::Project,
        command: "printf '%s' \"$TOKEN\"".into(),
        cwd: cwd.to_string_lossy().into_owned(),
        env: HashMap::from([("TOKEN".into(), "not-logged".into())]),
        cols: 120,
        rows: 40,
        agent_id: None,
    }
}

#[test]
fn task_request_is_camel_case_bounded_and_requires_a_real_absolute_cwd() {
    let directory = tempfile::tempdir().expect("task cwd");
    let value = serde_json::json!({
        "executionId": "[\"task\",1]",
        "terminalKey": "[\"task\",\"repo\",\"check\"]",
        "taskId": "check:all",
        "label": "Check all",
        "project": directory.path(),
        "source": "built-in",
        "command": "cargo test\nprintf done",
        "cwd": directory.path(),
        "env": { "TOKEN": "secret\nvalue" },
        "cols": 132,
        "rows": 43
    });
    let request: TaskSpawnRequest =
        serde_json::from_value(value.clone()).expect("deserialize task request");
    validate_task_request(&request).expect("valid task request");
    assert_eq!(request.source, TaskSource::BuiltIn);

    let mut unknown = value;
    unknown["unexpected"] = serde_json::Value::Bool(true);
    assert!(serde_json::from_value::<TaskSpawnRequest>(unknown).is_err());

    let mut invalid = task_request(directory.path());
    invalid.task_id = "bad/id".into();
    assert!(validate_task_request(&invalid).is_err());
    invalid = task_request(directory.path());
    invalid.command = "\0".repeat(MAX_TASK_COMMAND_BYTES);
    assert!(validate_task_request(&invalid).is_err());
    invalid = task_request(directory.path());
    invalid.cwd = "relative/path".into();
    assert!(validate_task_request(&invalid).is_err());
    invalid = task_request(directory.path());
    invalid.cols = 0;
    assert!(validate_task_request(&invalid).is_err());
}

#[test]
fn task_environment_caps_entries_bytes_and_windows_aliases_without_exposing_values() {
    let too_many = (0..=MAX_TASK_ENV_ENTRIES)
        .map(|index| (format!("KEY_{index}"), String::new()))
        .collect();
    assert!(validate_task_environment(&too_many, false).is_err());

    let oversized = (0..9)
        .map(|index| {
            (
                format!("KEY_{index}"),
                "x".repeat(MAX_TASK_ENV_TOTAL_BYTES / 8),
            )
        })
        .collect();
    assert!(validate_task_environment(&oversized, false).is_err());

    let aliases = HashMap::from([("Path".into(), "one".into()), ("PATH".into(), "two".into())]);
    validate_task_environment(&aliases, false).expect("Unix keys are case-sensitive");
    assert!(validate_task_environment(&aliases, true).is_err());
    let unicode_aliases = HashMap::from([
        ("Ä_KEY".into(), "one".into()),
        ("ä_key".into(), "two".into()),
    ]);
    assert!(validate_task_environment(&unicode_aliases, true).is_err());

    for key in ["BAD=KEY", "bad\nkey", "__proto__"] {
        assert!(
            validate_task_environment(&HashMap::from([(key.into(), "value".into())]), false)
                .is_err()
        );
    }
}

#[test]
fn completed_task_reclamation_is_age_and_cardinality_bounded() {
    let grace = TASK_EXIT_RETENTION.as_millis() as u64;
    let now = grace + 1_000;
    let candidate = |id, exited_at_ms, has_subscribers| TaskRetentionCandidate {
        id,
        exited_at_ms,
        has_subscribers,
    };

    // Running and attached tasks are never part of the reclaimable pool.
    // Two expired entries are removed even though only one entry exceeds
    // the cap; the remaining three exactly fill it.
    let plan = task_reclamation_plan(
        vec![
            candidate(9, now - 100, false),
            candidate(1, 1, false),
            candidate(8, now - 200, true),
            candidate(2, 500, false),
            candidate(7, 0, false),
            candidate(4, now - 300, false),
            candidate(3, now - 400, false),
        ],
        now,
        3,
    );
    assert_eq!(plan, vec![1, 2]);

    // Equal completion times use PTY id as a deterministic tie-breaker.
    assert_eq!(
        task_reclamation_plan(
            vec![candidate(9, now, false), candidate(3, now, false)],
            now,
            1,
        ),
        vec![3]
    );

    let fixed_cap = (1..=(MAX_RETAINED_EXITED_TASK_PTYS as u32 + 1))
        .map(|id| candidate(id, now, false))
        .collect();
    assert_eq!(
        task_reclamation_plan(fixed_cap, now, MAX_RETAINED_EXITED_TASK_PTYS),
        vec![1]
    );
}

#[test]
fn drain_never_signals_a_retained_completed_task_pid() {
    assert!(should_signal_process_on_drain(false, 0));
    assert!(should_signal_process_on_drain(false, 42));
    assert!(should_signal_process_on_drain(true, 0));
    assert!(!should_signal_process_on_drain(true, 42));
    assert!(!task_process_needs_force_backstop(false, 0));
    assert!(task_process_needs_force_backstop(true, 0));
    assert!(!task_process_needs_force_backstop(true, 42));
}

#[test]
fn task_cwd_must_resolve_inside_the_real_project_directory() {
    let root = tempfile::tempdir().expect("task roots");
    let project = root.path().join("project");
    let nested = project.join("packages/app");
    let outside = root.path().join("outside");
    std::fs::create_dir_all(&nested).expect("nested task cwd");
    std::fs::create_dir(&outside).expect("outside task cwd");

    let mut request = task_request(&project);
    request.cwd = nested.to_string_lossy().into_owned();
    let paths = validate_task_request(&request).expect("nested cwd is valid");
    assert_eq!(
        paths.project,
        sikemux_process::files::real_path(&project).expect("canonical project")
    );
    assert_eq!(
        paths.cwd,
        sikemux_process::files::real_path(&nested).expect("canonical cwd")
    );

    request.cwd = outside.to_string_lossy().into_owned();
    assert!(validate_task_request(&request).is_err());

    let file = project.join("not-a-directory");
    std::fs::write(&file, b"file").expect("project file");
    request.cwd = file.to_string_lossy().into_owned();
    assert!(validate_task_request(&request).is_err());
}

#[cfg(unix)]
#[test]
fn task_cwd_cannot_symlink_escape_the_project() {
    use std::os::unix::fs::symlink;

    let root = tempfile::tempdir().expect("task roots");
    let project = root.path().join("project");
    let outside = root.path().join("outside");
    std::fs::create_dir(&project).expect("project");
    std::fs::create_dir(&outside).expect("outside");
    let escaped = project.join("escaped");
    symlink(&outside, &escaped).expect("escaped cwd symlink");

    let mut request = task_request(&project);
    request.cwd = escaped.to_string_lossy().into_owned();
    assert!(validate_task_request(&request).is_err());
}

#[test]
fn task_exit_wire_result_is_exact_and_signal_is_optional() {
    assert_eq!(
        serde_json::to_value(TaskProcessExit::from_status(Some(
            &portable_pty::ExitStatus::with_exit_code(0)
        )))
        .expect("serialize success"),
        serde_json::json!({ "code": 0 })
    );
    assert_eq!(
        serde_json::to_value(TaskProcessExit::from_status(Some(
            &portable_pty::ExitStatus::with_signal("SIGTERM")
        )))
        .expect("serialize signal"),
        serde_json::json!({ "code": 1, "signal": "SIGTERM" })
    );
}
