use std::collections::HashMap;
use std::path::Path;

use portable_pty::CommandBuilder;
use sikemux_process::vars;
pub use sikemux_wire::pty::launch::{LaunchKind, PtyAgentProfile, PtyContext, PtyDirectCommand};

use crate::error::{PtyError, PtyResult};
use crate::shell::{detect_shell_kind, ShellKind};

pub fn validate_direct_command(
    command: &PtyDirectCommand,
    context: Option<&PtyContext>,
) -> PtyResult<()> {
    if context
        .and_then(|value| value.agent_id.as_deref())
        .is_none()
        || context
            .and_then(|value| value.agent_type.as_deref())
            .is_none()
    {
        return Err(PtyError::BadArg(
            "direct PTY commands require an explicit agent context",
        ));
    }
    if command.program.is_empty()
        || command.program.len() > 4_096
        || command.program.contains('\0')
        || command.args.len() > 128
    {
        return Err(PtyError::BadArg("invalid direct PTY command"));
    }
    let mut total = command.program.len();
    for argument in &command.args {
        if argument.len() > 8_192 || argument.contains('\0') {
            return Err(PtyError::BadArg("invalid direct PTY command argument"));
        }
        total = total.saturating_add(argument.len());
    }
    if let Some(profile) = command.profile.as_ref() {
        if profile
            .config_path
            .as_deref()
            .is_some_and(|path| path.len() > 4_096 || path.contains('\0'))
            || profile.environment_keys.len() > 64
            || profile.environment_keys.iter().any(|key| {
                key.len() > 128
                    || !key.chars().enumerate().all(|(index, character)| {
                        character == '_'
                            || character.is_ascii_alphanumeric()
                                && (index > 0 || !character.is_ascii_digit())
                    })
            })
        {
            return Err(PtyError::BadArg("invalid direct PTY agent profile"));
        }
    }
    if total > 64 * 1_024 {
        return Err(PtyError::BadArg("direct PTY command is too large"));
    }
    Ok(())
}

/// Runs `launch` in `shell`, as the person's interactive login shell would,
/// with `path_first` put ahead on PATH again after their profile has run.
pub fn configure_interactive_command(
    command: &mut CommandBuilder,
    shell: &str,
    launch: &PtyDirectCommand,
    path_first: Option<&Path>,
) {
    let kind = detect_shell_kind(shell);
    let mut invocation = std::iter::once(&launch.program)
        .chain(launch.args.iter())
        .map(|value| quote_shell_word(value, kind))
        .collect::<Vec<_>>()
        .join(" ");
    if let Some(folder) = path_first {
        let folder = folder.to_string_lossy();
        #[cfg(windows)]
        let folder = match kind {
            Some(ShellKind::Bash | ShellKind::Zsh | ShellKind::Fish) => posix_path(&folder).into(),
            _ => folder,
        };
        let separator = if cfg!(windows) { ';' } else { ':' };
        let put_first = match kind {
            Some(ShellKind::Fish) => {
                format!("set -gx PATH {} $PATH; ", quote_shell_word(&folder, kind))
            }
            Some(ShellKind::PowerShell) => format!(
                "$env:PATH = {} + '{separator}' + $env:PATH; ",
                quote_shell_word(&folder, kind)
            ),
            None if cfg!(windows) => format!("set \"PATH={folder};%PATH%\" & "),
            _ => format!(
                "export PATH={}:\"$PATH\"; ",
                quote_shell_word(&folder, kind)
            ),
        };
        invocation.insert_str(0, &put_first);
    }
    #[cfg(unix)]
    command.args(["-l", "-i", "-c", &invocation]);
    #[cfg(windows)]
    match kind {
        Some(ShellKind::PowerShell) => {
            command.args(["-NoLogo", "-Command", &format!("& {invocation}")]);
        }
        Some(ShellKind::Bash | ShellKind::Zsh | ShellKind::Fish) => {
            command.args(["-l", "-i", "-c", &invocation]);
        }
        None => {
            command.args(["/D", "/S", "/C", &format!("\"{invocation}\"")]);
        }
    }
}

/// `C:\Users\me` as Git Bash names it, `/c/Users/me`.
#[cfg(windows)]
fn posix_path(path: &str) -> String {
    let path = path.replace('\\', "/");
    let mut characters = path.chars();
    match (characters.next(), characters.next()) {
        (Some(drive), Some(':')) if drive.is_ascii_alphabetic() => {
            format!("/{}{}", drive.to_ascii_lowercase(), characters.as_str())
        }
        _ => path,
    }
}

fn quote_shell_word(value: &str, kind: Option<ShellKind>) -> String {
    match kind {
        Some(ShellKind::Fish) => {
            format!("'{}'", value.replace('\\', "\\\\").replace('\'', "\\'"))
        }
        Some(ShellKind::PowerShell) => format!("'{}'", value.replace('\'', "''")),
        None if cfg!(windows) => format!("\"{}\"", value.replace('"', "\"\"")),
        _ => sikemux_process::single_quoted(value),
    }
}

/// Removed from every terminal before its own are set, so none inherits the
/// identity of the terminal the app was started from.
pub const OPTIONAL_PTY_ENV: &[&str] = &[
    "GPUI_X11_SCALE_FACTOR",
    vars::SHELL,
    vars::SESSION_ID,
    vars::SESSION_NAME,
    vars::SESSION_KIND,
    vars::PROJECT,
    vars::WINDOW_ID,
    vars::PANE_ID,
    vars::AGENT_ID,
    vars::AGENT_TYPE,
    vars::BIN_PATH,
    vars::CORE_SOCKET,
    vars::CLI_ENDPOINT,
    vars::CLI_ENDPOINT_PUBLISH,
    vars::SHELL_INTEGRATION,
    vars::TASK_EXECUTION_ID,
    vars::TASK_TERMINAL_KEY,
    vars::TASK_ID,
    vars::TASK_SOURCE,
    vars::TOOLS_MCP_COMMAND,
    vars::TOOLS_MCP_ARGS,
    vars::TOOLS_AGENT_ID,
    vars::TOOLS_TOKEN,
];

fn non_empty(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|value| !value.is_empty())
}

fn editor_command(path: &Path) -> String {
    format!("{} open --wait", shell_word(path))
}

fn shell_word(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let shell_safe = raw.bytes().all(|byte| {
        byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'\\' | b':' | b'.' | b'_' | b'-')
    });
    if shell_safe {
        return raw.into_owned();
    }
    #[cfg(windows)]
    {
        format!("\"{}\"", raw.replace('"', "\\\""))
    }
    #[cfg(not(windows))]
    {
        sikemux_process::single_quoted(&raw)
    }
}

/// Apply a clean, typed Sikemux identity to a PTY command. Optional fields are
/// removed before being rebuilt so a terminal can never inherit the identity
/// of the app's parent terminal (or a Codex thread that launched the app).
pub fn configure_pty_environment(
    cmd: &mut CommandBuilder,
    context: Option<&PtyContext>,
    version: &str,
    cli_executable: Option<&Path>,
    cli_endpoint: Option<&Path>,
    profile_env: &HashMap<String, String>,
) {
    for key in vars::LAUNCHING_SESSION {
        cmd.env_remove(key);
    }
    for (key, value) in profile_env {
        if cmd.get_env(key).is_none() {
            cmd.env(key, value);
        }
    }
    if let Some((key, value)) = sikemux_process::jobs::variable() {
        if cmd.get_env(key).is_none() {
            cmd.env(key, value);
        }
    }

    for key in OPTIONAL_PTY_ENV {
        cmd.env_remove(key);
    }
    for key in vars::LAUNCHING_SESSION
        .into_iter()
        .filter(|key| *key != vars::CLAUDE_HOME)
    {
        cmd.env_remove(key);
    }

    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    cmd.env("TERM_PROGRAM", "Sikemux");
    cmd.env("TERM_PROGRAM_VERSION", version);
    cmd.env("SIKEMUX", "1");
    cmd.env(vars::VERSION, version);

    if let Some(context) = context {
        cmd.env(vars::SESSION_ID, &context.session_id);
        cmd.env(vars::SESSION_NAME, &context.session_name);
        cmd.env(vars::SESSION_KIND, context.session_kind.as_str());
        if let Some(project) = non_empty(&context.project) {
            cmd.env(vars::PROJECT, project);
        }
        if let Some(window_id) = non_empty(&context.window_id) {
            cmd.env(vars::WINDOW_ID, window_id);
        }
        if let Some(pane_id) = non_empty(&context.pane_id) {
            cmd.env(vars::PANE_ID, pane_id);
        }
        if let Some(agent_id) = non_empty(&context.agent_id) {
            cmd.env(vars::AGENT_ID, agent_id);
        }
        if let Some(agent_type) = non_empty(&context.agent_type) {
            cmd.env(vars::AGENT_TYPE, agent_type);
        }
    }

    if let Some(path) = cli_executable {
        cmd.env(vars::BIN_PATH, path);
        if cmd.get_env("EDITOR").is_none() && cmd.get_env("VISUAL").is_none() {
            let editor = editor_command(path);
            cmd.env("EDITOR", &editor);
            cmd.env("VISUAL", &editor);
        }
    }
    if let Some(path) = cli_endpoint {
        cmd.env(vars::CLI_ENDPOINT, path);
    }
}

#[cfg(test)]
#[path = "launch_tests.rs"]
mod tests;
