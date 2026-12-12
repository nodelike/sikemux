use std::path::{Path, PathBuf};

use portable_pty::CommandBuilder;
use sikemux_process::vars;

use crate::error::{PtyError, PtyResult};
use crate::launch::{LaunchKind, PtyContext};

/// Explicitly loads Windows PowerShell 5.1's standard modules before a command runs.
/// With `-NoProfile`, implicit module discovery on Windows 11 can stall 20-60s on
/// common commands like `echo` or `Start-Sleep`, while explicit `Import-Module` takes ~100ms.
pub const WINDOWS_POWERSHELL_PRELOAD: &str =
    "Import-Module Microsoft.PowerShell.Utility,Microsoft.PowerShell.Management -ErrorAction SilentlyContinue";

/// Has `shell` run `startup` first, as a shell argument rather than PTY input: text
/// sent to readline shows in the terminal, and multi-line commands are fragile there.
/// With `stay`, the person's shell then takes over, so they always land at a usable
/// prompt; without it the terminal ends with the startup command.
pub fn configure_startup(
    cmd: &mut CommandBuilder,
    shell: &str,
    startup: &str,
    stay: bool,
    login_shell: bool,
) {
    cmd.env(vars::SHELL, shell);
    match detect_shell_kind(shell) {
        Some(ShellKind::PowerShell) => {
            let preload = if is_windows_powershell(shell) {
                format!("{WINDOWS_POWERSHELL_PRELOAD}\n")
            } else {
                String::new()
            };
            let script = if stay {
                format!("{preload}{startup}")
            } else {
                format!(
                    "{preload}$global:LASTEXITCODE = 0\n{startup}\nif (-not $?) {{ if ($LASTEXITCODE -and $LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }} else {{ exit 1 }} }}\nif ($LASTEXITCODE -and $LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }}\nexit 0"
                )
            };
            if stay {
                cmd.arg("-NoExit");
            }
            cmd.args(["-NoLogo", "-Command", &script]);
        }
        None if cfg!(windows) => {
            cmd.args(["/D", if stay { "/K" } else { "/C" }, startup]);
        }
        _ => {
            cmd.arg("-c");
            if stay {
                cmd.arg(startup_bootstrap(startup, login_shell));
            } else {
                cmd.arg(format!("exec {startup}"));
            }
        }
    }
}

fn startup_bootstrap(startup: &str, login_shell: bool) -> String {
    let login = if login_shell { " -l" } else { "" };
    format!("{startup}\nexec \"$SIKEMUX_SHELL\"{login}")
}

/// Shells launched without an injected rc file need `-l` to read their profile,
/// the way a normal terminal emulator starts them. Shells that do get an
/// injected rc file are already reading the user's chain through it.
pub fn shell_wants_login_flag(shell: &str) -> bool {
    matches!(detect_shell_kind(shell), Some(ShellKind::Zsh))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellKind {
    Zsh,
    Bash,
    Fish,
    PowerShell,
}

/// Lifetime guard for startup files. Fish and PowerShell use argv hooks and
/// therefore have no directory, but still return a guard to mark parsing active.
pub struct ShellLaunchIntegration {
    files: Option<IntegrationFiles>,
}

enum IntegrationFiles {
    Created(tempfile::TempDir),
    Adopted(AdoptedDirectory),
}

/// A startup directory made by an earlier process, removed when dropped.
struct AdoptedDirectory(PathBuf);

impl Drop for AdoptedDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl ShellLaunchIntegration {
    pub fn files_directory(&self) -> Option<&Path> {
        match self.files.as_ref()? {
            IntegrationFiles::Created(directory) => Some(directory.path()),
            IntegrationFiles::Adopted(directory) => Some(&directory.0),
        }
    }

    /// Takes over the guard of a shell that another process launched.
    pub fn adopt(files_directory: Option<PathBuf>) -> Self {
        Self {
            files: files_directory.map(|path| IntegrationFiles::Adopted(AdoptedDirectory(path))),
        }
    }
}

const BASH_INTEGRATION: &str = r#"# Sikemux ephemeral shell integration; generated per PTY.
[[ -r "$HOME/.bashrc" ]] && source "$HOME/.bashrc"

__sikemux_emit_cwd() {
  local path="${PWD//[[:cntrl:]]/}"
  path="${path//%/%25}"
  path="${path//\\/%5C}"
  path="${path// /%20}"
  path="${path//#/%23}"
  path="${path//\?/%3F}"
  builtin printf '\e]7;file://localhost%s\a' "$path"
}
__sikemux_prompt() {
  local command_status=$?
  builtin printf '\e]133;D;%d\a' "$command_status"
  __sikemux_emit_cwd
  builtin printf '\e]133;A\a'
  return "$command_status"
}
case "$(declare -p PROMPT_COMMAND 2>/dev/null)" in
  "declare -a"*) PROMPT_COMMAND=(__sikemux_prompt "${PROMPT_COMMAND[@]}") ;;
  *) PROMPT_COMMAND="__sikemux_prompt${PROMPT_COMMAND:+;$PROMPT_COMMAND}" ;;
esac
if (( BASH_VERSINFO[0] > 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] >= 4) )); then
  PS0="${PS0-}"$'\e]133;B\a\e]133;C\a'
else
  PS1="${PS1-}"'\[\e]133;B\a\]'
fi
"#;

const FISH_INTEGRATION: &str = r#"# Sikemux post-config init command; no config paths are replaced.
function __sikemux_emit_cwd
    set -l path (string replace -ar '[[:cntrl:]]' '' -- "$PWD")
    set path (string replace -a '%' '%25' -- "$path")
    set path (string replace -a '\\' '%5C' -- "$path")
    set path (string replace -a ' ' '%20' -- "$path")
    set path (string replace -a '#' '%23' -- "$path")
    set path (string replace -a '?' '%3F' -- "$path")
    printf '\e]7;file://localhost%s\a' "$path"
end
function __sikemux_prompt --on-event fish_prompt
    set -l command_status $status
    __sikemux_emit_cwd
    printf '\e]133;A\a'
    return $command_status
end
function __sikemux_preexec --on-event fish_preexec
    printf '\e]133;B\a\e]133;C\a'
end
function __sikemux_postexec --on-event fish_postexec
    set -l command_status $status
    printf '\e]133;D;%d\a' $command_status
    return $command_status
end
"#;

const POWERSHELL_INTEGRATION: &str = r#"$global:__sikemux_original_prompt = $function:global:prompt
if ($null -eq $global:__sikemux_original_prompt) {
    $global:__sikemux_original_prompt = { "PS $($ExecutionContext.SessionState.Path.CurrentLocation)> " }
}
function global:prompt {
    $sikemux_ok = $?
    $sikemux_text = & $global:__sikemux_original_prompt
    $sikemux_code = if ($sikemux_ok) { 0 } else { 1 }
    [Console]::Write("$([char]27)]133;D;$sikemux_code$([char]7)")
    try {
        $sikemux_path = [string]$ExecutionContext.SessionState.Path.CurrentFileSystemLocation.Path
        $sikemux_encoded = (($sikemux_path -split '[\\/]') | ForEach-Object { [Uri]::EscapeDataString($_) }) -join '/'
        $sikemux_encoded = $sikemux_encoded -replace '^([A-Za-z])%3A', '$1:'
        if (-not $sikemux_encoded.StartsWith('/')) { $sikemux_encoded = '/' + $sikemux_encoded }
        [Console]::Write("$([char]27)]7;file://localhost$sikemux_encoded$([char]7)")
    } catch {}
    [Console]::Write("$([char]27)]133;A$([char]7)")
    return "$sikemux_text$([char]27)]133;B$([char]7)"
}"#;

pub fn detect_shell_kind(shell: &str) -> Option<ShellKind> {
    let name = shell.rsplit(['/', '\\']).next()?.to_ascii_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    match name {
        "zsh" => Some(ShellKind::Zsh),
        "bash" => Some(ShellKind::Bash),
        "fish" => Some(ShellKind::Fish),
        "powershell" | "pwsh" => Some(ShellKind::PowerShell),
        _ => None,
    }
}

fn is_windows_powershell(shell: &str) -> bool {
    let Some(name) = shell.rsplit(['/', '\\']).next() else {
        return false;
    };
    let name = name.to_ascii_lowercase();
    matches!(name.as_str(), "powershell" | "powershell.exe")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TaskShellPlatform {
    Unix,
    Windows,
}

const CURRENT_TASK_SHELL_PLATFORM: TaskShellPlatform = if cfg!(windows) {
    TaskShellPlatform::Windows
} else {
    TaskShellPlatform::Unix
};

fn task_shell_arguments(
    shell: &str,
    command: &str,
    platform: TaskShellPlatform,
) -> PtyResult<Vec<String>> {
    if matches!(detect_shell_kind(shell), Some(ShellKind::PowerShell)) {
        let script = if is_windows_powershell(shell) {
            format!("{WINDOWS_POWERSHELL_PRELOAD}; {command}")
        } else {
            command.into()
        };
        return Ok(vec![
            "-NoLogo".into(),
            "-NoProfile".into(),
            "-NonInteractive".into(),
            "-InputFormat".into(),
            "None".into(),
            "-Command".into(),
            script,
        ]);
    }
    if platform == TaskShellPlatform::Unix
        || matches!(
            detect_shell_kind(shell),
            Some(ShellKind::Zsh | ShellKind::Bash | ShellKind::Fish)
        )
    {
        return Ok(vec!["-c".into(), command.into()]);
    }
    let executable = shell
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if matches!(executable.as_str(), "cmd" | "cmd.exe") {
        return Ok(vec!["/D".into(), "/S".into(), "/C".into(), command.into()]);
    }
    Err(PtyError::BadArg(
        "configured shell does not support task execution",
    ))
}

pub fn configure_task_command(
    command: &mut CommandBuilder,
    shell: &str,
    task: &str,
) -> PtyResult<()> {
    command.args(task_shell_arguments(
        shell,
        task,
        CURRENT_TASK_SHELL_PLATFORM,
    )?);
    Ok(())
}

pub fn shell_integration_requested(
    context: Option<&PtyContext>,
    has_startup: bool,
    inherited_ssh: bool,
) -> bool {
    let Some(context) = context else {
        return false;
    };
    context.shell_integration
        && !has_startup
        && !inherited_ssh
        && context.agent_id.is_none()
        && context.agent_type.is_none()
        && matches!(
            context.session_kind,
            LaunchKind::Project | LaunchKind::Command
        )
}

pub fn inherited_ssh_environment() -> bool {
    ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"]
        .iter()
        .any(|key| std::env::var_os(key).is_some_and(|value| !value.is_empty()))
}

fn temporary_shell_file(
    relative: &Path,
    contents: &str,
) -> std::io::Result<(tempfile::TempDir, PathBuf)> {
    let directory = temporary_shell_directory()?;
    let path = write_temporary_shell_file(&directory, relative, contents)?;
    Ok((directory, path))
}

fn temporary_shell_directory() -> std::io::Result<tempfile::TempDir> {
    tempfile::Builder::new().prefix("sikemux-shell-").tempdir()
}

fn write_temporary_shell_file(
    directory: &tempfile::TempDir,
    relative: &Path,
    contents: &str,
) -> std::io::Result<PathBuf> {
    let path = directory.path().join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, contents)?;
    Ok(path)
}

pub fn configure_shell_integration(
    cmd: &mut CommandBuilder,
    shell: &str,
) -> std::io::Result<Option<ShellLaunchIntegration>> {
    let Some(kind) = detect_shell_kind(shell) else {
        return Ok(None);
    };
    match kind {
        // zsh gets no integration: it is driven by ZDOTDIR, and pointing that
        // at a scratch directory silently redirects everything a user's config
        // derives from it — `HISTFILE` above all, so a session's history was
        // written into a temp dir and deleted on exit. zsh is launched exactly
        // as Terminal, Ghostty and Alacritty launch it, and the cwd/exit
        // metadata is given up rather than paid for with the user's shell.
        ShellKind::Zsh => Ok(None),
        ShellKind::Bash => {
            let (directory, path) = temporary_shell_file(Path::new("bashrc"), BASH_INTEGRATION)?;
            cmd.env(vars::SHELL_INTEGRATION, "1");
            cmd.arg("--rcfile");
            cmd.arg(path);
            Ok(Some(ShellLaunchIntegration {
                files: Some(IntegrationFiles::Created(directory)),
            }))
        }
        ShellKind::Fish => {
            cmd.env(vars::SHELL_INTEGRATION, "1");
            // Fish's native init command runs after its normal configuration
            // chain, preserving user/vendor conf.d scripts and autoload paths.
            cmd.args(["--init-command", FISH_INTEGRATION]);
            Ok(Some(ShellLaunchIntegration { files: None }))
        }
        ShellKind::PowerShell => {
            cmd.env(vars::SHELL_INTEGRATION, "1");
            cmd.args(["-NoExit", "-Command", POWERSHELL_INTEGRATION]);
            Ok(Some(ShellLaunchIntegration { files: None }))
        }
    }
}

#[cfg(test)]
#[path = "shell_tests.rs"]
mod tests;
