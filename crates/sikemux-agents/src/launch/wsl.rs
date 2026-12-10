//! Detects agent CLIs installed inside the default WSL distro on Windows
//! when native Windows has none, so setup can guide the person instead of
//! showing an unexplained blank slate.

#[cfg(any(windows, test))]
use crate::agent_catalog::AGENTS;

#[cfg(windows)]
mod probe {
    use std::path::{Path, PathBuf};
    use std::sync::{LazyLock, Mutex};
    use std::time::Duration;

    use sikemux_process::command::{Command, Stdio};
    use sikemux_process::sync::Locked;
    use sikemux_process::user_environment;

    use super::{decode_wsl_output, has_wsl_distro, parse_detected_agents, wsl_probe_script};

    const LIST_TIMEOUT: Duration = Duration::from_secs(2);
    const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

    static CACHED: LazyLock<Mutex<Option<Vec<String>>>> = LazyLock::new(|| Mutex::new(None));

    pub fn forget() {
        *CACHED.locked() = None;
    }

    fn wsl_executable() -> Option<PathBuf> {
        user_environment::find_executable("wsl.exe").or_else(|| {
            let system_root = std::env::var_os("SystemRoot")?;
            let path = PathBuf::from(system_root).join("System32").join("wsl.exe");
            path.is_file().then_some(path)
        })
    }

    async fn run_wsl(wsl: &Path, args: &[&str], timeout: Duration) -> Option<String> {
        let mut command = Command::into_async(user_environment::agent_command(wsl));
        command
            .args(args)
            .env("WSL_UTF8", "1")
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let output = tokio::time::timeout(timeout, command.output())
            .await
            .ok()?
            .ok()?;
        output
            .status
            .success()
            .then(|| decode_wsl_output(&output.stdout))
    }

    pub async fn installed_agents() -> Vec<String> {
        if user_environment::search_path_only() {
            return Vec::new();
        }
        if let Some(cached) = CACHED.locked().clone() {
            return cached;
        }
        let detected = probe_once().await;
        *CACHED.locked() = Some(detected.clone());
        detected
    }

    async fn probe_once() -> Vec<String> {
        let Some(wsl) = wsl_executable() else {
            return Vec::new();
        };
        let Some(distros) = run_wsl(&wsl, &["--list", "--quiet"], LIST_TIMEOUT).await else {
            return Vec::new();
        };
        if !has_wsl_distro(&distros) {
            return Vec::new();
        }
        let script = wsl_probe_script();
        let Some(output) = run_wsl(&wsl, &["--", "sh", "-lc", &script], PROBE_TIMEOUT).await else {
            return Vec::new();
        };
        parse_detected_agents(&output)
    }
}

/// Labels of agent CLIs installed in the default WSL distro on Windows.
pub async fn installed_agents() -> Vec<String> {
    #[cfg(windows)]
    {
        probe::installed_agents().await
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Drops the cached WSL agent probe so the next check asks WSL again.
pub fn forget() {
    #[cfg(windows)]
    probe::forget();
}

#[cfg(any(windows, test))]
fn wsl_probe_script() -> String {
    let commands: Vec<&str> = AGENTS
        .iter()
        .filter(|agent| agent.install_command().is_some())
        .map(|agent| agent.command)
        .collect();
    let list = commands.join(" ");
    format!(
        r#"PATH="$PATH:$HOME/.local/bin:$HOME/.npm-global/bin:$HOME/.npm/bin:$HOME/.local/share/pnpm:$HOME/.bun/bin:$HOME/.cargo/bin:$HOME/.opencode/bin:$HOME/.claude/local:$HOME/.claude/local/bin:$HOME/.claude/bin:$HOME/.grok/bin:$HOME/.volta/bin:$HOME/.asdf/shims:$HOME/.local/share/mise/shims:$HOME/.mise/shims:$HOME/.fnm/aliases/default/bin:$HOME/.local/share/fnm/aliases/default/bin:$HOME/.nix-profile/bin:/home/linuxbrew/.linuxbrew/bin:/snap/bin:/usr/local/bin"; for d in "$HOME"/.nvm/versions/node/*/bin "$HOME"/.local/share/fnm/node-versions/*/installation/bin "$HOME"/.fnm/node-versions/*/installation/bin; do [ -d "$d" ] && PATH="$d:$PATH"; done; for c in {list}; do command -v "$c" >/dev/null 2>&1 && printf '%s\n' "$c"; done"#
    )
}

/// Older WSL builds emit UTF-16LE even with `WSL_UTF8=1`; decode both cleanly.
#[cfg(any(windows, test))]
fn decode_wsl_output(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.contains(&0) {
        let slice = bytes.strip_prefix(&[0xFF, 0xFE]).unwrap_or(bytes);
        let units: Vec<u16> = slice
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

#[cfg(any(windows, test))]
fn has_wsl_distro(list_output: &str) -> bool {
    list_output.lines().any(|line| {
        !line
            .trim_matches([' ', '\t', '\r', '\0', '\u{feff}'])
            .is_empty()
    })
}

#[cfg(any(windows, test))]
fn parse_detected_agents(output: &str) -> Vec<String> {
    let found: Vec<&str> = output
        .lines()
        .map(|line| line.trim_matches([' ', '\t', '\r', '\0', '\u{feff}']))
        .filter(|line| !line.is_empty())
        .collect();
    AGENTS
        .iter()
        .filter(|agent| found.contains(&agent.command))
        .map(|agent| agent.label.to_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_utf8_and_utf16le_wsl_outputs() {
        assert_eq!(decode_wsl_output(b"Ubuntu\r\n"), "Ubuntu\r\n");

        let mut utf16 = vec![0xFF, 0xFE];
        for unit in "Ubuntu-24.04\r\n".encode_utf16() {
            utf16.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(decode_wsl_output(&utf16), "Ubuntu-24.04\r\n");
        assert!(has_wsl_distro(&decode_wsl_output(&utf16)));
        assert!(!has_wsl_distro("   \r\n\0"));
    }

    #[test]
    fn maps_detected_wsl_commands_to_catalog_labels_in_order() {
        let detected = parse_detected_agents("opencode\r\nclaude\nunknown-tool\nclaude\n");
        assert_eq!(detected, vec!["Claude", "OpenCode"]);
        assert!(wsl_probe_script().contains("claude"));
        assert!(wsl_probe_script().contains("opencode"));
    }
}
