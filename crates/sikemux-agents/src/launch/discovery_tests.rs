#[cfg(unix)]
use super::unix_fallback_dirs;
use super::{
    first_healthy, probe_agent_executable, probe_agent_executable_with_timeout,
    push_windows_candidate, windows_fallback_dirs, WindowsDiscoveryEnv,
};
use crate::agent_catalog::agent as catalog_agent;

fn agent(name: &str) -> &'static crate::agent_catalog::AgentEntry {
    catalog_agent(name).unwrap()
}
#[cfg(unix)]
use std::io::Write;

#[cfg(unix)]
#[tokio::test]
async fn executable_probe_rejects_broken_wrappers() {
    use std::os::unix::fs::PermissionsExt;

    let mut healthy = tempfile::NamedTempFile::new().unwrap();
    writeln!(healthy, "#!/bin/sh\nprintf 'codex-cli test\\n'").unwrap();
    let mut permissions = healthy.as_file().metadata().unwrap().permissions();
    permissions.set_mode(0o755);
    healthy.as_file().set_permissions(permissions).unwrap();
    let healthy = healthy.into_temp_path();

    let mut broken = tempfile::NamedTempFile::new().unwrap();
    writeln!(
        broken,
        "#!/bin/sh\nprintf 'saved launcher missing\\n' >&2\nexit 127"
    )
    .unwrap();
    let mut permissions = broken.as_file().metadata().unwrap().permissions();
    permissions.set_mode(0o755);
    broken.as_file().set_permissions(permissions).unwrap();
    let broken = broken.into_temp_path();

    assert!(probe_agent_executable(agent("codex"), &healthy)
        .await
        .is_ok());
    assert!(probe_agent_executable(agent("codex"), &broken)
        .await
        .unwrap_err()
        .contains("saved launcher missing"));

    let (selected, failures) = first_healthy(
        agent("codex"),
        vec![broken.to_path_buf(), healthy.to_path_buf()],
    )
    .await;
    assert_eq!(selected, Some(healthy.to_path_buf()));
    assert_eq!(failures.len(), 1);
}

#[cfg(unix)]
#[tokio::test]
async fn a_mise_shim_of_an_uninstalled_tool_is_missing_and_never_run() {
    use std::fs;
    use std::os::unix::fs::{symlink, PermissionsExt};

    let dir = tempfile::tempdir().unwrap();
    let mise = dir.path().join("mise");
    let downloaded = dir.path().join("downloaded");
    fs::write(
        &mise,
        format!(
            "#!/bin/sh\n[ \"$1\" = which ] && exit 1\ntouch '{}'\nsleep 30\n",
            downloaded.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&mise, fs::Permissions::from_mode(0o755)).unwrap();
    let shim = dir.path().join("codex");
    symlink(&mise, &shim).unwrap();

    let (selected, failures) = first_healthy(agent("codex"), vec![shim]).await;

    assert_eq!(selected, None);
    assert_eq!(failures, Vec::<String>::new());
    assert!(!downloaded.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn executable_probe_reuses_success_and_invalidates_changed_files() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let executable = dir.path().join("agent");
    let count = dir.path().join("count");
    fs::write(
        &executable,
        format!(
            "#!/bin/sh\necho x >> '{}'\necho version-one\n",
            count.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        probe_agent_executable(agent("codex"), &executable)
            .await
            .unwrap(),
        "version-one"
    );
    assert_eq!(
        probe_agent_executable(agent("codex"), &executable)
            .await
            .unwrap(),
        "version-one"
    );
    assert_eq!(fs::read_to_string(&count).unwrap(), "x\n");
    fs::write(&executable, "#!/bin/sh\necho version-two-changed\n").unwrap();
    assert_eq!(
        probe_agent_executable(agent("codex"), &executable)
            .await
            .unwrap(),
        "version-two-changed"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn executable_probe_bounds_temporarily_busy_updaters() {
    use std::os::unix::fs::PermissionsExt;

    let mut busy = tempfile::NamedTempFile::new().unwrap();
    writeln!(busy, "#!/bin/sh\nsleep 1\nprintf 'claude test\\n'").unwrap();
    let mut permissions = busy.as_file().metadata().unwrap().permissions();
    permissions.set_mode(0o755);
    busy.as_file().set_permissions(permissions).unwrap();
    let busy = busy.into_temp_path();

    assert_eq!(
        probe_agent_executable_with_timeout(
            agent("claude"),
            &busy,
            std::time::Duration::from_millis(20)
        )
        .await
        .unwrap_err(),
        "version check timed out"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn hermes_probe_skips_the_networked_version_check() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    // Mirrors the real CLI: `--version` blocks on an update check, while
    // `--help` answers immediately.
    let dir = tempfile::tempdir().unwrap();
    let executable = dir.path().join("hermes");
    fs::write(
        &executable,
        "#!/bin/sh\ncase \"$1\" in\n--help) printf 'usage: hermes\\n';;\n*) sleep 30;;\nesac\n",
    )
    .unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();

    assert_eq!(
        probe_agent_executable(agent("hermes"), &executable)
            .await
            .unwrap(),
        "usage: hermes"
    );
    assert!(
        probe_agent_executable_with_timeout(
            agent("claude"),
            &executable,
            std::time::Duration::from_millis(20)
        )
        .await
        .is_err(),
        "other agents keep probing --version"
    );
}

#[cfg(windows)]
fn script(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
    let path = dir.join(format!("{name}.cmd"));
    std::fs::write(&path, format!("@echo off\r\n{body}\r\n")).unwrap();
    path
}

#[cfg(windows)]
#[tokio::test]
async fn executable_probe_rejects_broken_wrappers_on_windows() {
    let dir = tempfile::tempdir().unwrap();
    let healthy = script(dir.path(), "healthy", "echo codex-cli test");
    let broken = script(
        dir.path(),
        "broken",
        "echo saved launcher missing 1>&2\r\nexit /b 127",
    );

    assert!(probe_agent_executable(agent("codex"), &healthy)
        .await
        .is_ok());
    assert!(probe_agent_executable(agent("codex"), &broken)
        .await
        .unwrap_err()
        .contains("saved launcher missing"));

    let (selected, failures) =
        first_healthy(agent("codex"), vec![broken.clone(), healthy.clone()]).await;
    assert_eq!(selected, Some(healthy));
    assert_eq!(failures.len(), 1);
}

#[cfg(windows)]
#[tokio::test]
async fn executable_probe_reuses_success_and_invalidates_changed_files_on_windows() {
    let dir = tempfile::tempdir().unwrap();
    let count = dir.path().join("count");
    let body = format!("echo x>>\"{}\"\r\necho version-one", count.display());
    let executable = script(dir.path(), "agent", &body);
    for _ in 0..2 {
        assert_eq!(
            probe_agent_executable(agent("codex"), &executable)
                .await
                .unwrap(),
            "version-one"
        );
    }
    assert_eq!(std::fs::read_to_string(&count).unwrap().lines().count(), 1);
    script(dir.path(), "agent", "echo version-two-changed");
    assert_eq!(
        probe_agent_executable(agent("codex"), &executable)
            .await
            .unwrap(),
        "version-two-changed"
    );
}

#[cfg(windows)]
#[tokio::test]
async fn executable_probe_bounds_temporarily_busy_updaters_on_windows() {
    let dir = tempfile::tempdir().unwrap();
    let busy = script(
        dir.path(),
        "busy",
        "ping -n 3 127.0.0.1 >nul\r\necho claude test",
    );

    assert_eq!(
        probe_agent_executable_with_timeout(
            agent("claude"),
            &busy,
            std::time::Duration::from_millis(20)
        )
        .await
        .unwrap_err(),
        "version check timed out"
    );
}

#[cfg(windows)]
#[tokio::test]
async fn hermes_probe_skips_the_networked_version_check_on_windows() {
    let dir = tempfile::tempdir().unwrap();
    let executable = script(
        dir.path(),
        "hermes",
        "if \"%1\"==\"--help\" (echo usage: hermes) else (ping -n 31 127.0.0.1 >nul)",
    );

    assert_eq!(
        probe_agent_executable(agent("hermes"), &executable)
            .await
            .unwrap(),
        "usage: hermes"
    );
    assert!(
        probe_agent_executable_with_timeout(
            agent("claude"),
            &executable,
            std::time::Duration::from_millis(20)
        )
        .await
        .is_err(),
        "other agents keep probing --version"
    );
}

#[test]
fn windows_candidate_prefers_cmd_and_exe_over_extensionless_npm_posix_shim() {
    let dir = tempfile::tempdir().unwrap();
    let npm = dir.path().join("npm");
    std::fs::create_dir_all(&npm).unwrap();
    let posix_shim = npm.join("claude");
    let cmd_wrapper = npm.join("claude.cmd");
    std::fs::write(&posix_shim, "#!/bin/sh\nexec node claude.js\n").unwrap();
    std::fs::write(&cmd_wrapper, "@echo off\r\nnode claude.js %*\r\n").unwrap();

    let mut candidates = Vec::new();
    push_windows_candidate(&mut candidates, &npm.join("claude"));
    assert_eq!(candidates, vec![cmd_wrapper.clone()]);

    let exe = npm.join("claude.exe");
    std::fs::write(&exe, b"MZ").unwrap();
    let mut with_exe = Vec::new();
    push_windows_candidate(&mut with_exe, &npm.join("claude"));
    assert_eq!(with_exe, vec![exe, cmd_wrapper]);
}

#[test]
fn windows_fallback_probe_finds_appdata_pnpm_scoop_nvm_fnm_volta_and_native_bins() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("Users/me");
    let app_data = home.join("AppData/Roaming");
    let local_app_data = home.join("AppData/Local");
    let npm_dir = app_data.join("npm");
    let pnpm_dir = local_app_data.join("pnpm");
    let scoop_shims = home.join("scoop/shims");
    let opencode_bin = home.join(".opencode/bin");
    let claude_local = home.join(".claude/local");
    let volta_bin = local_app_data.join("Volta/bin");
    let nvm_dir = app_data.join("nvm/v22.14.0");
    let fnm_dir = app_data.join("fnm/aliases/default");
    for dir in [
        &npm_dir,
        &pnpm_dir,
        &scoop_shims,
        &opencode_bin,
        &claude_local,
        &volta_bin,
        &nvm_dir,
        &fnm_dir,
    ] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let claude_cmd = npm_dir.join("claude.cmd");
    let codex_cmd = pnpm_dir.join("codex.cmd");
    let opencode_exe = opencode_bin.join("opencode.exe");
    let scoop_codex = scoop_shims.join("codex.exe");
    let nvm_claude = nvm_dir.join("claude.cmd");
    let volta_claude = volta_bin.join("claude.exe");
    for file in [
        &claude_cmd,
        &codex_cmd,
        &opencode_exe,
        &scoop_codex,
        &nvm_claude,
        &volta_claude,
    ] {
        std::fs::write(file, b"stub").unwrap();
    }

    let env = WindowsDiscoveryEnv {
        home: Some(home),
        app_data: Some(app_data),
        local_app_data: Some(local_app_data),
        ..WindowsDiscoveryEnv::default()
    };
    let dirs = windows_fallback_dirs(&env);

    let probe = |name: &str| {
        let mut found = Vec::new();
        for dir in &dirs {
            push_windows_candidate(&mut found, &dir.join(name));
        }
        found
    };

    assert_eq!(probe("claude"), vec![claude_cmd, volta_claude, nvm_claude]);
    assert_eq!(probe("codex"), vec![codex_cmd, scoop_codex]);
    assert_eq!(probe("opencode"), vec![opencode_exe]);
}

#[cfg(unix)]
#[test]
fn unix_fallback_dirs_cover_linux_node_and_package_manager_paths() {
    let home = tempfile::tempdir().unwrap();
    let nvm_bin = home.path().join(".nvm/versions/node/v22.14.0/bin");
    let fnm_bin = home
        .path()
        .join(".local/share/fnm/node-versions/v22.9.0/installation/bin");
    std::fs::create_dir_all(&nvm_bin).unwrap();
    std::fs::create_dir_all(&fnm_bin).unwrap();

    let dirs = unix_fallback_dirs(home.path());
    for expected in [
        home.path().join(".local/bin"),
        home.path().join(".npm-global/bin"),
        home.path().join(".local/share/pnpm"),
        home.path().join(".volta/bin"),
        home.path().join(".local/share/mise/shims"),
        home.path().join(".mise/shims"),
        home.path().join(".asdf/shims"),
        home.path().join(".local/share/fnm/aliases/default/bin"),
        home.path().join(".fnm/aliases/default/bin"),
        home.path().join(".bun/bin"),
        home.path().join(".cargo/bin"),
        home.path().join(".opencode/bin"),
        home.path().join(".claude/local"),
        home.path().join(".claude/local/bin"),
        home.path().join(".claude/bin"),
        nvm_bin,
        fnm_bin,
        std::path::PathBuf::from("/usr/local/bin"),
        std::path::PathBuf::from("/snap/bin"),
        std::path::PathBuf::from("/home/linuxbrew/.linuxbrew/bin"),
    ] {
        assert!(dirs.contains(&expected), "missing {}", expected.display());
    }
}
