use super::*;

#[cfg(unix)]
#[test]
fn the_system_folders_stay_on_path_when_the_login_shell_cannot_be_read() {
    let path = join_user_path(Some("/Users/me/.config/sikemux/bin"), "", "/Users/me", "");
    let parts: Vec<&str> = path.split(':').collect();
    assert_eq!(parts.first(), Some(&"/Users/me/.config/sikemux/bin"));
    for system in ["/usr/bin", "/bin", "/usr/sbin", "/sbin"] {
        assert!(parts.contains(&system), "{system} missing from {path}");
    }
}

#[cfg(unix)]
#[test]
fn the_login_shell_path_leads_and_nothing_repeats() {
    let path = join_user_path(
        None,
        "/Users/me/.nvm/bin:/usr/bin:/bin",
        "/Users/me",
        "/usr/bin:/bin:/usr/sbin:/sbin",
    );
    let parts: Vec<&str> = path.split(':').collect();
    assert_eq!(&parts[..3], ["/Users/me/.nvm/bin", "/usr/bin", "/bin"]);
    let mut seen = std::collections::HashSet::new();
    assert!(parts.iter().all(|part| seen.insert(*part)), "{path}");
}

#[cfg(unix)]
#[test]
fn linux_non_login_path_includes_node_managers_and_package_bins() {
    let home = tempfile::tempdir().unwrap();
    let nvm_old = home.path().join(".nvm/versions/node/v20.11.0/bin");
    let nvm_new = home.path().join(".nvm/versions/node/v22.14.0/bin");
    let fnm_old = home
        .path()
        .join(".local/share/fnm/node-versions/v20.0.0/installation/bin");
    let fnm_new = home
        .path()
        .join(".local/share/fnm/node-versions/v22.9.0/installation/bin");
    for dir in [&nvm_old, &nvm_new, &fnm_old, &fnm_new] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let home_str = home.path().to_str().unwrap();
    let path = join_user_path(None, "", home_str, "/usr/bin:/bin");
    let parts: Vec<&str> = path.split(':').collect();

    for expected in [
        format!("{home_str}/.local/bin"),
        format!("{home_str}/.npm-global/bin"),
        format!("{home_str}/.local/share/pnpm"),
        format!("{home_str}/.volta/bin"),
        format!("{home_str}/.local/share/mise/shims"),
        format!("{home_str}/.mise/shims"),
        format!("{home_str}/.asdf/shims"),
        format!("{home_str}/.local/share/fnm/aliases/default/bin"),
        format!("{home_str}/.fnm/aliases/default/bin"),
        format!("{home_str}/.bun/bin"),
        format!("{home_str}/.cargo/bin"),
        format!("{home_str}/.opencode/bin"),
        format!("{home_str}/.claude/local"),
        format!("{home_str}/.claude/local/bin"),
        format!("{home_str}/.claude/bin"),
        nvm_new.to_string_lossy().into_owned(),
        fnm_new.to_string_lossy().into_owned(),
        "/usr/local/bin".to_string(),
        "/snap/bin".to_string(),
        "/home/linuxbrew/.linuxbrew/bin".to_string(),
    ] {
        assert!(
            parts.contains(&expected.as_str()),
            "missing {expected} from {path}"
        );
    }
    assert!(!parts.contains(&nvm_old.to_str().unwrap()));
    assert!(!parts.contains(&fnm_old.to_str().unwrap()));
}

#[test]
fn windows_extra_paths_cover_npm_pnpm_scoop_node_managers_and_agents() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("Users/me");
    let app_data = home.join("AppData/Roaming");
    let local_app_data = home.join("AppData/Local");
    let nvm_home = app_data.join("nvm");
    let nvm_old = nvm_home.join("v20.10.0");
    let nvm_new = nvm_home.join("v22.14.0");
    let fnm_dir = app_data.join("fnm");
    let fnm_new = fnm_dir.join("node-versions/v22.12.0/installation");
    for dir in [&nvm_old, &nvm_new, &fnm_new] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let env = WindowsPathEnv {
        user_profile: Some(home.clone()),
        app_data: Some(app_data.clone()),
        local_app_data: Some(local_app_data.clone()),
        program_files: Some(root.path().join("Program Files")),
        pnpm_home: None,
        scoop: None,
        volta_home: None,
        nvm_symlink: Some(root.path().join("nvm4w/nodejs")),
        nvm_home: Some(nvm_home),
        fnm_dir: Some(fnm_dir.clone()),
        npm_prefix: None,
    };
    let dirs = windows_extra_paths(&env);
    for expected in [
        app_data.join("npm"),
        local_app_data.join("pnpm"),
        home.join(".local").join("bin"),
        home.join(".claude").join("local"),
        home.join(".claude").join("local").join("bin"),
        home.join(".opencode").join("bin"),
        home.join(".bun").join("bin"),
        home.join(".cargo").join("bin"),
        home.join("scoop").join("shims"),
        local_app_data.join("Volta").join("bin"),
        home.join(".volta").join("bin"),
        root.path().join("nvm4w/nodejs"),
        nvm_new,
        fnm_dir.join("aliases").join("default"),
        fnm_new,
        local_app_data.join("mise").join("shims"),
        local_app_data
            .join("Microsoft")
            .join("WinGet")
            .join("Links"),
    ] {
        assert!(dirs.contains(&expected), "missing {}", expected.display());
    }
    assert!(!dirs.contains(&nvm_old));
}

#[test]
fn windows_path_merge_deduplicates_case_insensitively_and_preserves_order() {
    let merged = merge_windows_paths(
        Some(std::path::PathBuf::from(r"C:\Sikemux\bin")),
        [std::path::PathBuf::from(r"C:\Users\Me\AppData\Roaming\npm")],
        [
            std::path::PathBuf::from(r"c:\users\me\appdata\roaming\npm"),
            std::path::PathBuf::from(r"C:\Users\Me\scoop\shims"),
        ],
        [
            std::path::PathBuf::from(r"C:\USERS\ME\SCOOP\SHIMS"),
            std::path::PathBuf::from(r"C:\Users\Me\.opencode\bin"),
        ],
    );
    assert_eq!(
        merged,
        vec![
            std::path::PathBuf::from(r"C:\Sikemux\bin"),
            std::path::PathBuf::from(r"C:\Users\Me\AppData\Roaming\npm"),
            std::path::PathBuf::from(r"C:\Users\Me\scoop\shims"),
            std::path::PathBuf::from(r"C:\Users\Me\.opencode\bin"),
        ]
    );
}
