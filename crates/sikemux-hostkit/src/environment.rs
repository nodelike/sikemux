//! The environment every process the app or the core starts gets: the PATH,
//! locale and SSH agent of the person's login shell.

use std::collections::HashMap;

use sikemux_process::user_environment::UserEnvironment;
use sikemux_process::user_shell::login_shell_environment;
#[cfg(unix)]
use sikemux_process::user_shell::login_shell_path;

/// macOS GUI apps launched from Finder/Dock inherit launchd's minimal PATH
/// (`/usr/bin:/bin:/usr/sbin:/sbin`), missing `~/.local/bin`,
/// `/opt/homebrew/bin`, `~/.cargo/bin`, `~/.opencode/bin`, etc. that the
/// user actually has tools in. `make dev` works because the dev binary is
/// launched from a terminal that already has the right PATH.
///
/// So every child gets the `PATH` the user's login shell resolves, its
/// locale and the SSH agent it points at. Reading the shell takes as long as
/// the user's rc files do, so it runs beside window creation rather than ahead
/// of it.
pub fn user_environment() -> UserEnvironment {
    let shell = login_shell_environment();
    let mut variables = HashMap::new();
    // An app opened from the Dock has no locale, so tools fall back to ASCII.
    for (key, value) in sikemux_process::user_shell::login_shell_locale() {
        variables.insert(key.clone(), value.clone());
    }
    // 1Password, Secretive and gpg-agent are set up by exporting the socket in
    // the shell profile, which launchd's own agent would otherwise shadow.
    if let Some(socket) = shell
        .get("SSH_AUTH_SOCK")
        .filter(|socket| !socket.is_empty())
    {
        variables.insert("SSH_AUTH_SOCK".to_string(), socket.clone());
    }
    if let Some(path) = user_path() {
        variables.insert("PATH".to_string(), path);
    }
    UserEnvironment {
        variables,
        shell: shell.clone(),
    }
}

#[cfg(unix)]
fn user_path() -> Option<String> {
    let home = std::env::var("HOME").unwrap_or_default();
    let inherited = std::env::var("PATH").unwrap_or_default();
    if sikemux_process::user_environment::search_path_only() {
        return Some(inherited);
    }
    let cli = crate::cli_paths::cli_link_directory().and_then(std::path::Path::to_str);
    Some(join_user_path(
        cli,
        login_shell_path().unwrap_or_default(),
        &home,
        &inherited,
    ))
}

/// The login shell's PATH when it could be read, then the common user-local
/// folders, which can live in rc files a login shell does not source, then
/// whatever the app was started with and the system folders. Reading the
/// shell can time out, so the last two are what keep children working then.
#[cfg(unix)]
fn join_user_path(cli: Option<&str>, shell_path: &str, home: &str, inherited: &str) -> String {
    let extra = unix_extra_paths(home);
    let mut parts: Vec<&str> = cli.into_iter().collect();
    let candidates = shell_path
        .split(':')
        .chain(extra.iter().map(String::as_str))
        .chain(inherited.split(':'))
        .chain(sikemux_process::paths::SYSTEM_PATH);
    for part in candidates.filter(|part| !part.is_empty()) {
        if !parts.contains(&part) {
            parts.push(part);
        }
    }
    parts.join(":")
}

#[cfg(unix)]
fn unix_extra_paths(home: &str) -> Vec<String> {
    let mut extra = vec![
        format!("{home}/.local/bin"),
        format!("{home}/.cargo/bin"),
        format!("{home}/.opencode/bin"),
        format!("{home}/.claude/local"),
        format!("{home}/.claude/local/bin"),
        format!("{home}/.claude/bin"),
        format!("{home}/.grok/bin"),
        format!("{home}/.config/shell/bin"),
        format!("{home}/go/bin"),
        format!("{home}/.npm-global/bin"),
        format!("{home}/.npm/bin"),
        format!("{home}/.local/share/pnpm"),
        format!("{home}/Library/pnpm"),
        format!("{home}/.bun/bin"),
        format!("{home}/.pyenv/shims"),
        format!("{home}/.volta/bin"),
        format!("{home}/.local/share/mise/shims"),
        format!("{home}/.mise/shims"),
        format!("{home}/.asdf/shims"),
        format!("{home}/Library/Application Support/fnm/aliases/default/bin"),
        format!("{home}/.local/share/fnm/aliases/default/bin"),
        format!("{home}/.fnm/aliases/default/bin"),
        format!("{home}/.nix-profile/bin"),
    ];
    if let Some(nvm) = newest_nvm_bin(home) {
        extra.push(nvm);
    }
    if let Some(fnm) = newest_fnm_bin(home) {
        extra.push(fnm);
    }
    extra.extend([
        "/opt/homebrew/bin".to_string(),
        "/opt/homebrew/sbin".to_string(),
        "/home/linuxbrew/.linuxbrew/bin".to_string(),
        "/home/linuxbrew/.linuxbrew/sbin".to_string(),
        "/usr/local/bin".to_string(),
        "/snap/bin".to_string(),
        "/nix/var/nix/profiles/default/bin".to_string(),
        "/opt/local/bin".to_string(),
    ]);
    extra
}

#[cfg(any(windows, test))]
#[derive(Default)]
struct WindowsPathEnv {
    user_profile: Option<std::path::PathBuf>,
    app_data: Option<std::path::PathBuf>,
    local_app_data: Option<std::path::PathBuf>,
    program_files: Option<std::path::PathBuf>,
    pnpm_home: Option<std::path::PathBuf>,
    scoop: Option<std::path::PathBuf>,
    volta_home: Option<std::path::PathBuf>,
    nvm_symlink: Option<std::path::PathBuf>,
    nvm_home: Option<std::path::PathBuf>,
    fnm_dir: Option<std::path::PathBuf>,
    npm_prefix: Option<std::path::PathBuf>,
}

#[cfg(windows)]
impl WindowsPathEnv {
    fn from_env() -> Self {
        let env_dir = |name: &str| {
            std::env::var_os(name)
                .filter(|value| !value.is_empty())
                .map(std::path::PathBuf::from)
        };
        Self {
            user_profile: env_dir("USERPROFILE").or_else(sikemux_process::paths::home),
            app_data: env_dir("APPDATA"),
            local_app_data: env_dir("LOCALAPPDATA"),
            program_files: env_dir("ProgramFiles"),
            pnpm_home: env_dir("PNPM_HOME"),
            scoop: env_dir("SCOOP"),
            volta_home: env_dir("VOLTA_HOME"),
            nvm_symlink: env_dir("NVM_SYMLINK"),
            nvm_home: env_dir("NVM_HOME"),
            fnm_dir: env_dir("FNM_DIR"),
            npm_prefix: env_dir("NPM_CONFIG_PREFIX"),
        }
    }
}

#[cfg(any(windows, test))]
fn windows_extra_paths(env: &WindowsPathEnv) -> Vec<std::path::PathBuf> {
    let mut dirs = Vec::new();
    let mut push = |dir: std::path::PathBuf| {
        if !dir.as_os_str().is_empty() {
            dirs.push(dir);
        }
    };
    if let Some(app_data) = &env.app_data {
        push(app_data.join("npm"));
    }
    if let Some(npm_prefix) = &env.npm_prefix {
        push(npm_prefix.clone());
        push(npm_prefix.join("bin"));
    }
    if let Some(pnpm_home) = &env.pnpm_home {
        push(pnpm_home.clone());
    }
    if let Some(local_app_data) = &env.local_app_data {
        push(local_app_data.join("pnpm"));
        push(local_app_data.join("Volta").join("bin"));
        push(local_app_data.join("mise").join("shims"));
        push(
            local_app_data
                .join("Microsoft")
                .join("WinGet")
                .join("Links"),
        );
        push(local_app_data.join("agy").join("bin"));
        push(local_app_data.join("hermes").join("bin"));
    }
    if let Some(home) = &env.user_profile {
        push(home.join(".local").join("bin"));
        push(home.join(".claude").join("local"));
        push(home.join(".claude").join("local").join("bin"));
        push(home.join(".claude").join("bin"));
        push(home.join(".opencode").join("bin"));
        push(home.join(".grok").join("bin"));
        push(home.join(".bun").join("bin"));
        push(home.join(".cargo").join("bin"));
        push(home.join("scoop").join("shims"));
        push(home.join(".volta").join("bin"));
        push(home.join(".local").join("share").join("mise").join("shims"));
        push(home.join(".mise").join("shims"));
        push(home.join(".npm-global"));
        push(home.join(".npm-global").join("bin"));
    }
    if let Some(scoop) = &env.scoop {
        push(scoop.join("shims"));
    }
    if let Some(volta_home) = &env.volta_home {
        push(volta_home.join("bin"));
    }
    if let Some(nvm_symlink) = &env.nvm_symlink {
        push(nvm_symlink.clone());
    }
    for nvm_root in env
        .nvm_home
        .iter()
        .cloned()
        .chain(env.app_data.iter().map(|dir| dir.join("nvm")))
        .chain(env.local_app_data.iter().map(|dir| dir.join("nvm")))
    {
        if let Some(dir) = newest_semver_child(&nvm_root, &[]) {
            push(dir);
        }
    }
    for fnm_root in env
        .fnm_dir
        .iter()
        .cloned()
        .chain(env.app_data.iter().map(|dir| dir.join("fnm")))
        .chain(env.local_app_data.iter().map(|dir| dir.join("fnm")))
    {
        push(fnm_root.join("aliases").join("default"));
        if let Some(dir) = newest_semver_child(&fnm_root.join("node-versions"), &["installation"]) {
            push(dir);
        }
    }
    if let Some(program_files) = &env.program_files {
        push(program_files.join("nodejs"));
    }
    dirs
}

#[cfg(any(windows, test))]
fn merge_windows_paths(
    cli: Option<std::path::PathBuf>,
    existing: impl IntoIterator<Item = std::path::PathBuf>,
    saved: impl IntoIterator<Item = std::path::PathBuf>,
    extras: impl IntoIterator<Item = std::path::PathBuf>,
) -> Vec<std::path::PathBuf> {
    let mut paths = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for path in cli.into_iter().chain(existing).chain(saved).chain(extras) {
        if path.as_os_str().is_empty() {
            continue;
        }
        let key = path.to_string_lossy().to_ascii_lowercase();
        if seen.insert(key) {
            paths.push(path);
        }
    }
    paths
}

/// A desktop app inherits the person's PATH. A High core runs on a fixed one, and only the
/// programs it starts, which run at Medium, get the PATH the person signs in with. Saved
/// registry entries and common Windows tool folders follow, so CLIs installed before or after
/// Explorer started are still found.
#[cfg(windows)]
fn user_path() -> Option<String> {
    let own = std::env::var_os("PATH").unwrap_or_default();
    let existing = sikemux_trust::child()
        .ok()
        .flatten()
        .and_then(|child| path_of(&child.environment))
        .unwrap_or(own);
    let saved = saved_path().unwrap_or_default();
    let directory = crate::cli_paths::cli_link_directory().map(std::path::Path::to_path_buf);
    let extras = windows_extra_paths(&WindowsPathEnv::from_env())
        .into_iter()
        .filter(|dir| dir.is_dir());
    let paths = merge_windows_paths(
        directory,
        std::env::split_paths(&existing),
        std::env::split_paths(&saved),
        extras,
    );
    std::env::join_paths(paths).ok()?.into_string().ok()
}

/// The PATH the person signs in with now, read from their saved settings.
#[cfg(windows)]
fn saved_path() -> Option<std::ffi::OsString> {
    let own;
    let token = match sikemux_trust::child().ok()? {
        Some(child) => &child.token,
        None => {
            own = sikemux_trust::Token::own().ok()?;
            &own
        }
    };
    path_of(&sikemux_trust::person_environment(token).ok()?)
}

#[cfg(windows)]
fn path_of(environment: &[(std::ffi::OsString, std::ffi::OsString)]) -> Option<std::ffi::OsString> {
    environment
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("PATH"))
        .map(|(_, path)| path.clone())
}

fn parse_semver_dir(name: &str) -> Option<(u64, u64, u64)> {
    let trimmed = name.strip_prefix('v').unwrap_or(name);
    let mut parts = trimmed.split('.').map(|part| part.parse().ok());
    Some((parts.next()??, parts.next()??, parts.next()??))
}

fn newest_semver_child(root: &std::path::Path, suffix: &[&str]) -> Option<std::path::PathBuf> {
    let versions = std::fs::read_dir(root).ok()?;
    versions
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let mut path = entry.path();
            for segment in suffix {
                path = path.join(segment);
            }
            Some((parse_semver_dir(&name)?, path))
        })
        .filter(|(_, candidate)| candidate.is_dir())
        .max_by_key(|(version, _)| *version)
        .map(|(_, candidate)| candidate)
}

/// nvm keeps each Node it installed in its own folder and puts one on PATH
/// only in a shell that loaded it, so the newest stands in for it.
#[cfg(unix)]
fn newest_nvm_bin(home: &str) -> Option<String> {
    let root = std::path::Path::new(home).join(".nvm/versions/node");
    newest_semver_child(&root, &["bin"]).map(|bin| bin.to_string_lossy().into_owned())
}

#[cfg(unix)]
fn newest_fnm_bin(home: &str) -> Option<String> {
    let home = std::path::Path::new(home);
    let roots = [
        home.join(".local/share/fnm/node-versions"),
        home.join(".fnm/node-versions"),
        home.join("Library/Application Support/fnm/node-versions"),
    ];
    roots
        .iter()
        .filter_map(|root| {
            let versions = std::fs::read_dir(root).ok()?;
            versions
                .flatten()
                .filter_map(|entry| {
                    let name = entry.file_name().into_string().ok()?;
                    let bin = entry.path().join("installation/bin");
                    let version = parse_semver_dir(&name)?;
                    bin.is_dir().then_some((version, bin))
                })
                .max_by_key(|(version, _)| *version)
        })
        .max_by_key(|(version, _)| *version)
        .map(|(_, bin)| bin.to_string_lossy().into_owned())
}

/// The PATH this app worked out for the person's tools, for a process the
/// background core starts. The core keeps the environment it first started
/// with through every update, so the app names the PATH on each launch.
pub fn child_path() -> Option<String> {
    sikemux_process::user_environment::var_os("PATH")
        .map(|path| path.to_string_lossy().into_owned())
}

#[cfg(test)]
#[path = "environment_tests.rs"]
mod tests;
