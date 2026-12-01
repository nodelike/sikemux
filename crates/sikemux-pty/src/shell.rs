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
mod tests {
    use super::startup_bootstrap;
    use super::{
        configure_shell_integration, configure_task_command, detect_shell_kind,
        shell_wants_login_flag, ShellKind,
    };
    use crate::tests::env;
    use portable_pty::CommandBuilder;

    #[test]
    fn shell_detection_claims_only_exact_supported_executables() {
        assert_eq!(detect_shell_kind("/bin/zsh"), Some(ShellKind::Zsh));
        assert_eq!(detect_shell_kind("bash"), Some(ShellKind::Bash));
        assert_eq!(
            detect_shell_kind("/opt/homebrew/bin/fish"),
            Some(ShellKind::Fish)
        );
        assert_eq!(
            detect_shell_kind(r"C:\Program Files\PowerShell\7\pwsh.exe"),
            Some(ShellKind::PowerShell)
        );
        assert_eq!(
            detect_shell_kind("powershell.exe"),
            Some(ShellKind::PowerShell)
        );
        assert_eq!(detect_shell_kind("/bin/sh"), None);
        assert_eq!(detect_shell_kind("/usr/local/bin/my-zsh-wrapper"), None);
    }

    #[test]
    fn supported_shells_receive_ephemeral_hooks_without_dotfile_writes() {
        // zsh is deliberately left alone: hooking it means owning ZDOTDIR, and
        // a user's config derives real paths from that.
        let mut zsh = CommandBuilder::new("/bin/zsh");
        let original_zdotdir = env(&zsh, "ZDOTDIR");
        assert!(configure_shell_integration(&mut zsh, "/bin/zsh")
            .expect("configure zsh")
            .is_none());
        assert_eq!(env(&zsh, "ZDOTDIR"), original_zdotdir);
        assert_eq!(env(&zsh, "SIKEMUX_SHELL_INTEGRATION"), None);
        assert!(shell_wants_login_flag("/bin/zsh"));

        let mut bash = CommandBuilder::new("/bin/bash");
        let bash_guard = configure_shell_integration(&mut bash, "/bin/bash")
            .expect("configure bash")
            .expect("supported bash");
        let bash_args: Vec<String> = bash
            .get_argv()
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(bash_args.get(1).map(String::as_str), Some("--rcfile"));
        let bash_hook = std::fs::read_to_string(&bash_args[2]).expect("read bash hook");
        assert!(bash_hook.contains("PROMPT_COMMAND"));
        assert!(bash_hook.contains("PS0="));

        let mut fish = CommandBuilder::new("fish");
        let original_fish_xdg = env(&fish, "XDG_CONFIG_HOME");
        let fish_guard = configure_shell_integration(&mut fish, "fish")
            .expect("configure fish")
            .expect("supported fish");
        assert_eq!(env(&fish, "XDG_CONFIG_HOME"), original_fish_xdg);
        let fish_args: Vec<String> = fish
            .get_argv()
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(fish_args.get(1).map(String::as_str), Some("--init-command"));
        assert!(fish_args[2].contains("fish_preexec"));
        assert!(fish_args[2].contains("fish_postexec"));
        assert!(!fish_args[2].contains("XDG_CONFIG_HOME"));

        let mut powershell = CommandBuilder::new("pwsh");
        let powershell_guard = configure_shell_integration(&mut powershell, "pwsh")
            .expect("configure PowerShell")
            .expect("supported PowerShell");
        let powershell_args: Vec<String> = powershell
            .get_argv()
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            &powershell_args[1..3],
            &["-NoExit".to_string(), "-Command".to_string()]
        );
        assert!(powershell_args[3].contains("function global:prompt"));

        let mut unsupported = CommandBuilder::new("/bin/sh");
        assert!(configure_shell_integration(&mut unsupported, "/bin/sh")
            .expect("unsupported shell is not an error")
            .is_none());
        assert_eq!(unsupported.get_argv().len(), 1);
        assert_eq!(env(&unsupported, "SIKEMUX_SHELL_INTEGRATION"), None);

        drop((bash_guard, fish_guard, powershell_guard));
    }

    #[test]
    fn startup_runs_before_the_interactive_shell_without_pty_input() {
        let bootstrap = startup_bootstrap("ssh prod-db", false);
        assert_eq!(bootstrap, "ssh prod-db\nexec \"$SIKEMUX_SHELL\"");

        // A shell that reads its profile keeps doing so after the startup
        // command hands over, or the user lands in a stripped environment.
        let login = startup_bootstrap("ssh prod-db", true);
        assert_eq!(login, "ssh prod-db\nexec \"$SIKEMUX_SHELL\" -l");
    }

    #[cfg(unix)]
    #[test]
    fn task_command_runs_noninteractive_with_exact_cwd_env_output_and_status() {
        use portable_pty::PtySize;

        let root = tempfile::tempdir().expect("task root");
        let cwd = root.path().join("project with spaces");
        std::fs::create_dir(&cwd).expect("task cwd");
        let pair = crate::master::open_pty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .expect("open task pty");
        let mut command = CommandBuilder::new("/bin/sh");
        command.cwd(&cwd);
        command.env("TASK_TEST_VALUE", "value with spaces");
        configure_task_command(
            &mut command,
            "/bin/sh",
            "printf '%s|%s' \"$PWD\" \"$TASK_TEST_VALUE\"; exit 7",
        )
        .expect("configure task command");
        let mut reader = pair.master.try_clone_reader().expect("clone task reader");
        let mut child = pair
            .slave
            .spawn_command(command)
            .expect("spawn task command");
        drop(pair.slave);

        let mut bytes = Vec::new();
        let mut chunk = [0u8; 512];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => bytes.extend_from_slice(&chunk[..read]),
                Err(_) => break,
            }
        }
        let status = child.wait().expect("wait for task command");
        let output = String::from_utf8_lossy(&bytes);
        assert_eq!(status.exit_code(), 7);
        assert!(output.contains(cwd.to_string_lossy().as_ref()));
        assert!(output.contains("value with spaces"));
    }

    #[cfg(windows)]
    #[test]
    fn task_command_runs_in_cmd_with_exact_cwd_env_output_and_status() {
        use portable_pty::PtySize;

        let root = tempfile::tempdir().expect("task root");
        let cwd = root.path().join("project with spaces");
        std::fs::create_dir(&cwd).expect("task cwd");
        let pair = crate::master::open_pty(PtySize {
            rows: 24,
            cols: 500,
            pixel_width: 0,
            pixel_height: 0,
        })
        .expect("open task pty");
        let mut command = CommandBuilder::new("cmd.exe");
        command.cwd(&cwd);
        command.env("TASK_TEST_VALUE", "value with spaces");
        configure_task_command(
            &mut command,
            "cmd.exe",
            "echo %CD%^|%TASK_TEST_VALUE%& exit 7",
        )
        .expect("configure task command");
        let output = crate::pseudoconsole_output::pseudoconsole_output(&*pair.master);
        let mut child = pair
            .slave
            .spawn_command(command)
            .expect("spawn task command");
        drop(pair.slave);
        let status = child.wait().expect("wait for task command");
        // A pseudoconsole ends its output only once it is closed, after the task exits.
        drop(pair.master);
        let output =
            String::from_utf8_lossy(&output.iter().flatten().collect::<Vec<_>>()).into_owned();
        assert_eq!(status.exit_code(), 7);
        assert!(
            output.contains(&format!("{}|value with spaces", cwd.display())),
            "{output:?}"
        );
    }

    #[test]
    fn windows_powershell_tasks_preload_core_modules() {
        let mut ps5 = CommandBuilder::new("powershell.exe");
        configure_task_command(
            &mut ps5,
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
            "echo ok",
        )
        .expect("configure Windows PowerShell task");
        let ps5_args: Vec<String> = ps5
            .get_argv()
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let ps5_command = ps5_args.last().expect("command arg");
        assert!(ps5_command.starts_with(super::WINDOWS_POWERSHELL_PRELOAD));
        assert!(ps5_command.ends_with("; echo ok"));

        let mut pwsh = CommandBuilder::new("pwsh.exe");
        configure_task_command(
            &mut pwsh,
            r"C:\Program Files\PowerShell\7\pwsh.exe",
            "echo ok",
        )
        .expect("configure PowerShell 7 task");
        let pwsh_args: Vec<String> = pwsh
            .get_argv()
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(pwsh_args.last().map(String::as_str), Some("echo ok"));

        let mut startup_ps5 = CommandBuilder::new("powershell.exe");
        super::configure_startup(&mut startup_ps5, "powershell.exe", "echo ok", false, false);
        let startup_args: Vec<String> = startup_ps5
            .get_argv()
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(startup_args
            .last()
            .expect("startup command")
            .starts_with(super::WINDOWS_POWERSHELL_PRELOAD));
    }

    #[cfg(windows)]
    #[test]
    fn powershell_task_streams_output_without_cursor_query_handshake() {
        use std::io::Read;
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        use portable_pty::PtySize;

        let pair = crate::master::open_pty(PtySize {
            rows: 24,
            cols: 120,
            pixel_width: 0,
            pixel_height: 0,
        })
        .expect("open task pty");
        let mut command = CommandBuilder::new("powershell.exe");
        configure_task_command(
            &mut command,
            "powershell.exe",
            "Start-Sleep -Milliseconds 100; echo 'sikemux smoke ok'; Start-Sleep -Seconds 2",
        )
        .expect("configure powershell task");
        let mut reader = pair.master.try_clone_reader().expect("clone reader");
        let mut child = pair
            .slave
            .spawn_command(command)
            .expect("spawn powershell task");
        drop(pair.slave);

        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n @ 1..) = reader.read(&mut buf) {
                if tx.send(buf[..n].to_vec()).is_err() {
                    return;
                }
            }
        });

        let ready_deadline = Instant::now() + Duration::from_secs(10);
        let mut output = Vec::new();
        loop {
            let left = ready_deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                let _ = child.kill();
                panic!(
                    "powershell task did not stream output within 10s; output: {:?}",
                    String::from_utf8_lossy(&output)
                );
            }
            if let Ok(chunk) = rx.recv_timeout(left.min(Duration::from_millis(100))) {
                output.extend_from_slice(&chunk);
                if String::from_utf8_lossy(&output).contains("sikemux smoke ok") {
                    break;
                }
            }
        }
        assert!(
            child.try_wait().expect("poll powershell task").is_none(),
            "output should arrive before the trailing sleep exits"
        );

        let exit_deadline = Instant::now() + Duration::from_secs(10);
        let status = loop {
            if let Some(status) = child.try_wait().expect("poll powershell task") {
                break status;
            }
            assert!(
                Instant::now() < exit_deadline,
                "powershell task hung without exiting"
            );
            std::thread::sleep(Duration::from_millis(50));
        };
        drop(pair.master);

        while let Ok(chunk) = rx.recv_timeout(Duration::from_millis(250)) {
            output.extend_from_slice(&chunk);
        }
        let text = String::from_utf8_lossy(&output);
        assert_eq!(status.exit_code(), 0, "output: {text:?}");
        assert!(text.contains("sikemux smoke ok"), "output: {text:?}");
    }

    #[cfg(windows)]
    #[test]
    fn ctrl_c_interrupts_running_command_in_pseudoconsole() {
        use std::io::{Read, Write};
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        use portable_pty::PtySize;

        let pair = crate::master::open_pty(PtySize {
            rows: 24,
            cols: 120,
            pixel_width: 0,
            pixel_height: 0,
        })
        .expect("open pty");
        let mut command = CommandBuilder::new("cmd.exe");
        command.args(["/D", "/C", "ping -n 30 127.0.0.1"]);
        let mut reader = pair.master.try_clone_reader().expect("clone reader");
        let mut writer = pair.master.take_writer().expect("take writer");
        let mut child = pair.slave.spawn_command(command).expect("spawn ping");
        drop(pair.slave);

        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n @ 1..) = reader.read(&mut buf) {
                if tx.send(buf[..n].to_vec()).is_err() {
                    return;
                }
            }
        });

        let start_deadline = Instant::now() + Duration::from_secs(10);
        let mut output = Vec::new();
        loop {
            let left = start_deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "ping never started printing");
            let chunk = rx
                .recv_timeout(left)
                .expect("ping exited or timed out before printing");
            output.extend_from_slice(&chunk);
            if String::from_utf8_lossy(&output).contains("127.0.0.1") {
                break;
            }
        }

        let interrupted = Instant::now();
        writer.write_all(&[0x03]).expect("send Ctrl+C");
        writer.flush().expect("flush Ctrl+C");

        let exit_deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if child.try_wait().expect("poll ping").is_some() {
                break;
            }
            if Instant::now() >= exit_deadline {
                let _ = child.kill();
                panic!("Ctrl+C did not interrupt ping within 10s");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            interrupted.elapsed() < Duration::from_secs(10),
            "Ctrl+C took {:?} to stop ping",
            interrupted.elapsed()
        );
        drop(pair.master);
    }
}
