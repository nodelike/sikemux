//! Regression test for SIKEMUX-DESKTOP-1A: writing CLI output or errors to a closed
//! stdout/stderr pipe must not panic or record a panic report.

#![allow(
    clippy::unwrap_used,
    reason = "a failing test helper is meant to panic"
)]

use std::path::Path;

use sikemux_process::command::Stdio;

fn broken_pipe() -> Stdio {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    Stdio::from(writer)
}

fn has_panic_reports(home: &Path) -> bool {
    let mut stack = vec![home.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    name.starts_with(sikemux_hostkit::panic_reports::FILE_PREFIX)
                        && name.ends_with(".json")
                })
            {
                return true;
            }
        }
    }
    false
}

#[test]
fn cli_error_on_broken_stderr_pipe_exits_without_panicking() {
    let home = tempfile::tempdir().unwrap();
    let status = sikemux_process::user_environment::command(env!("CARGO_BIN_EXE_sikemux-host"))
        .arg("not-a-real-command")
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env(sikemux_process::vars::CONFIG_DIR, home.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(broken_pipe())
        .status()
        .unwrap();

    assert_eq!(status.code(), Some(1));
    assert!(!has_panic_reports(home.path()));
}

#[test]
fn cli_output_on_broken_stdout_pipe_exits_without_panicking() {
    let home = tempfile::tempdir().unwrap();
    let status = sikemux_process::user_environment::command(env!("CARGO_BIN_EXE_sikemux-host"))
        .arg("--help")
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env(sikemux_process::vars::CONFIG_DIR, home.path())
        .stdin(Stdio::null())
        .stdout(broken_pipe())
        .stderr(Stdio::null())
        .status()
        .unwrap();

    assert_eq!(status.code(), Some(0));
    assert!(!has_panic_reports(home.path()));
}

#[test]
fn headless_error_on_broken_stderr_pipe_exits_without_panicking() {
    let home = tempfile::tempdir().unwrap();
    let status = sikemux_process::user_environment::command(env!("CARGO_BIN_EXE_sikemux-host"))
        .arg("plugins")
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env(sikemux_process::vars::CONFIG_DIR, home.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(broken_pipe())
        .status()
        .unwrap();

    assert_eq!(status.code(), Some(1));
    assert!(!has_panic_reports(home.path()));
}

#[test]
fn project_help_on_broken_stdout_pipe_exits_without_panicking() {
    let home = tempfile::tempdir().unwrap();
    let status = sikemux_process::user_environment::command(env!("CARGO_BIN_EXE_sikemux-host"))
        .arg("project")
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env(sikemux_process::vars::CONFIG_DIR, home.path())
        .stdin(Stdio::null())
        .stdout(broken_pipe())
        .stderr(Stdio::null())
        .status()
        .unwrap();

    assert_eq!(status.code(), Some(0));
    assert!(!has_panic_reports(home.path()));
}
