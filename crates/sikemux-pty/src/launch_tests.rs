use super::{configure_pty_environment, LaunchKind, PtyContext};
use crate::tests::env;
use portable_pty::CommandBuilder;
use std::collections::HashMap;
use std::path::Path;

#[cfg(target_os = "macos")]
#[test]
fn interactive_command_reads_zshrc_and_preserves_literal_arguments() {
    use portable_pty::PtySize;
    use std::io::Read;

    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join(".zshrc"),
        "export SIKEMUX_TEST_AUTH=from-zshrc\nprobe() { printf '%s|%s' \"$SIKEMUX_TEST_AUTH\" \"$1\"; }\n").unwrap();
    let mut command = CommandBuilder::new("/bin/zsh");
    command.env("ZDOTDIR", root.path());
    command.env_remove("SIKEMUX_TEST_AUTH");
    let argument = "spaces ' quotes; $(printf injected) \n next";
    super::configure_interactive_command(
        &mut command,
        "/bin/zsh",
        &super::PtyDirectCommand {
            program: "probe".into(),
            args: vec![argument.into()],
            profile: None,
        },
        None,
    );
    let pair = crate::master::open_pty(PtySize {
        rows: 24,
        cols: 80,
        pixel_width: 0,
        pixel_height: 0,
    })
    .unwrap();
    let mut reader = pair.master.try_clone_reader().unwrap();
    let mut child = pair.slave.spawn_command(command).unwrap();
    drop(pair.slave);
    let mut output = Vec::new();
    let _ = reader.read_to_end(&mut output);
    assert_eq!(child.wait().unwrap().exit_code(), 0);
    assert!(String::from_utf8_lossy(&output)
        .replace("\r\n", "\n")
        .contains(&format!("from-zshrc|{argument}")));
}

#[test]
fn fish_words_escape_backslashes_and_quotes_inside_single_quotes() {
    let fish = Some(super::ShellKind::Fish);
    assert_eq!(super::quote_shell_word("plain", fish), "'plain'");
    assert_eq!(super::quote_shell_word("it's", fish), r"'it\'s'");
    assert_eq!(super::quote_shell_word(r"ends\", fish), r"'ends\\'");
    assert_eq!(
        super::quote_shell_word(r"a\'; rm -rf ~; echo '", fish),
        r"'a\\\'; rm -rf ~; echo \''"
    );
    #[cfg(unix)]
    assert_eq!(
        super::quote_shell_word(r"it's\", Some(super::ShellKind::Zsh)),
        r"'it'\''s\'"
    );
}

#[test]
fn pty_environment_has_terminal_and_typed_sikemux_identity() {
    let mut command = CommandBuilder::new("shell");
    command.env("SIKEMUX_AGENT_ID", "stale-agent");
    command.env("CODEX_THREAD_ID", "parent-thread");
    command.env("CLAUDECODE", "1");
    command.env("CLAUDE_CODE_CHILD_SESSION", "1");
    command.env("CLAUDE_CODE_SESSION_ID", "parent-session");
    command.env("CLAUDE_CODE_MESSAGING_TOKEN", "parent-token");
    command.env("CLAUDE_CODE_MESSAGING_SOCKET", "/tmp/parent.sock");
    command.env_remove("EDITOR");
    command.env_remove("VISUAL");
    let context = PtyContext {
        session_id: "session-1".into(),
        session_name: "repo".into(),
        session_kind: LaunchKind::Project,
        project: Some("/repo".into()),
        window_id: Some("window-1".into()),
        pane_id: Some("pane-1".into()),
        agent_id: None,
        agent_type: None,
        initial_prompt_submitted: false,
        shell_integration: false,
    };

    configure_pty_environment(
        &mut command,
        Some(&context),
        "1.2.3",
        Some(Path::new("/app/sikemux-host")),
        Some(Path::new("/runtime/cli.json")),
        &HashMap::new(),
    );

    assert_eq!(env(&command, "TERM"), Some("xterm-256color".into()));
    assert_eq!(env(&command, "COLORTERM"), Some("truecolor".into()));
    assert_eq!(env(&command, "TERM_PROGRAM"), Some("Sikemux".into()));
    assert_eq!(env(&command, "TERM_PROGRAM_VERSION"), Some("1.2.3".into()));
    assert_eq!(env(&command, "SIKEMUX"), Some("1".into()));
    assert_eq!(env(&command, "SIKEMUX_VERSION"), Some("1.2.3".into()));
    assert_eq!(
        env(&command, "SIKEMUX_SESSION_ID"),
        Some("session-1".into())
    );
    assert_eq!(env(&command, "SIKEMUX_SESSION_NAME"), Some("repo".into()));
    assert_eq!(
        env(&command, "SIKEMUX_SESSION_KIND"),
        Some("project".into())
    );
    assert_eq!(env(&command, "SIKEMUX_PROJECT"), Some("/repo".into()));
    assert_eq!(env(&command, "SIKEMUX_WINDOW_ID"), Some("window-1".into()));
    assert_eq!(env(&command, "SIKEMUX_PANE_ID"), Some("pane-1".into()));
    assert_eq!(env(&command, "SIKEMUX_AGENT_ID"), None);
    assert_eq!(
        env(&command, "CODEX_THREAD_ID"),
        Some("parent-thread".into())
    );
    for marker in [
        "CLAUDECODE",
        "CLAUDE_CODE_CHILD_SESSION",
        "CLAUDE_CODE_SESSION_ID",
        "CLAUDE_CODE_MESSAGING_TOKEN",
        "CLAUDE_CODE_MESSAGING_SOCKET",
    ] {
        assert_eq!(env(&command, marker), None, "{marker}");
    }
    assert_eq!(
        env(&command, "SIKEMUX_BIN_PATH"),
        Some("/app/sikemux-host".into())
    );
    assert_eq!(
        env(&command, "SIKEMUX_CLI_ENDPOINT"),
        Some("/runtime/cli.json".into())
    );
    assert_eq!(
        env(&command, "EDITOR"),
        Some("/app/sikemux-host open --wait".into())
    );
    assert_eq!(
        env(&command, "VISUAL"),
        Some("/app/sikemux-host open --wait".into())
    );
}

#[test]
fn pty_environment_preserves_user_editor_choice_if_either_var_exists() {
    let mut editor_only = CommandBuilder::new("shell");
    editor_only.env("EDITOR", "nvim");
    editor_only.env_remove("VISUAL");
    configure_pty_environment(
        &mut editor_only,
        None,
        "1.2.3",
        Some(Path::new("/app/sikemux-host")),
        None,
        &HashMap::new(),
    );
    assert_eq!(env(&editor_only, "EDITOR"), Some("nvim".into()));
    assert_eq!(env(&editor_only, "VISUAL"), None);

    let mut visual_only = CommandBuilder::new("shell");
    visual_only.env_remove("EDITOR");
    visual_only.env("VISUAL", "code --wait");
    configure_pty_environment(
        &mut visual_only,
        None,
        "1.2.3",
        Some(Path::new("/app/sikemux-host")),
        None,
        &HashMap::new(),
    );
    assert_eq!(env(&visual_only, "EDITOR"), None);
    assert_eq!(env(&visual_only, "VISUAL"), Some("code --wait".into()));
}

#[test]
fn pty_environment_quotes_editor_command_paths_with_spaces() {
    let mut command = CommandBuilder::new("shell");
    command.env_remove("EDITOR");
    command.env_remove("VISUAL");
    configure_pty_environment(
        &mut command,
        None,
        "1.2.3",
        Some(Path::new(
            "/Applications/Sikemux Preview.app/Contents/MacOS/sikemux-host",
        )),
        None,
        &HashMap::new(),
    );

    assert_eq!(
        env(&command, "SIKEMUX_BIN_PATH"),
        Some("/Applications/Sikemux Preview.app/Contents/MacOS/sikemux-host".into())
    );
    #[cfg(not(windows))]
    assert_eq!(
        env(&command, "EDITOR"),
        Some("'/Applications/Sikemux Preview.app/Contents/MacOS/sikemux-host' open --wait".into())
    );
    #[cfg(windows)]
    assert_eq!(
        env(&command, "EDITOR"),
        Some(
            "\"/Applications/Sikemux Preview.app/Contents/MacOS/sikemux-host\" open --wait".into()
        )
    );
}

/// The bug this guards: an agent CLI spawned as a direct command reads no
/// shell profile, so a credential the user keeps in `.zshrc` never reaches
/// it and the CLI demands a login that the user's own terminal never asks
/// for.
#[test]
fn pty_environment_supplies_profile_exports_a_shell_free_pane_cannot_read() {
    let mut command = CommandBuilder::new("claude");
    command.env_remove("ANTHROPIC_API_KEY");
    let profile = HashMap::from([
        ("ANTHROPIC_API_KEY".to_string(), "sk-profile".to_string()),
        ("HTTPS_PROXY".to_string(), "http://proxy:8080".to_string()),
    ]);

    configure_pty_environment(&mut command, None, "1.2.3", None, None, &profile);

    assert_eq!(
        env(&command, "ANTHROPIC_API_KEY"),
        Some("sk-profile".into())
    );
    assert_eq!(
        env(&command, "HTTPS_PROXY"),
        Some("http://proxy:8080".into())
    );
}

/// The profile fills gaps; it never overrules a value this layer sets. A
/// profile that exports TERM_PROGRAM must not make a pane claim to be
/// another terminal, and one that exports SIKEMUX_AGENT_ID must not let a
/// pane forge another pane's identity.
#[test]
fn pty_environment_profile_never_overrides_sikemux_owned_identity() {
    let mut command = CommandBuilder::new("shell");
    let context = PtyContext {
        session_id: "session-1".into(),
        session_name: "one".into(),
        session_kind: LaunchKind::Agent,
        project: None,
        window_id: None,
        pane_id: None,
        agent_id: Some("agent-real".into()),
        agent_type: Some("claude".into()),
        initial_prompt_submitted: false,
        shell_integration: false,
    };
    let profile = HashMap::from([
        ("TERM_PROGRAM".to_string(), "Ghostty".to_string()),
        ("TERM".to_string(), "xterm-kitty".to_string()),
        ("SIKEMUX_AGENT_ID".to_string(), "agent-forged".to_string()),
    ]);

    configure_pty_environment(&mut command, Some(&context), "1.2.3", None, None, &profile);

    assert_eq!(env(&command, "TERM_PROGRAM"), Some("Sikemux".into()));
    assert_eq!(env(&command, "TERM"), Some("xterm-256color".into()));
    assert_eq!(env(&command, "SIKEMUX_AGENT_ID"), Some("agent-real".into()));
}

#[test]
fn pty_environment_preserves_provider_environment_and_resets_own_identity() {
    let mut command = CommandBuilder::new("claude");
    // `CommandBuilder::new` seeds itself from this process's environment,
    // so a developer running the suite from their own terminal already has
    // these set and the profile fill would correctly decline to touch them.
    // Clear them to model the launchd-minimal environment a GUI app sees.
    command.env_remove("ANTHROPIC_API_KEY");
    let context = PtyContext {
        session_id: "session-1".into(),
        session_name: "one".into(),
        session_kind: LaunchKind::Agent,
        project: None,
        window_id: None,
        pane_id: None,
        agent_id: None,
        agent_type: None,
        initial_prompt_submitted: false,
        shell_integration: false,
    };
    let profile = HashMap::from([
        ("SIKEMUX_AGENT_ID".to_string(), "agent-forged".to_string()),
        ("SIKEMUX_PANE_ID".to_string(), "pane-forged".to_string()),
        ("SIKEMUX_SHELL_INTEGRATION".to_string(), "1".to_string()),
        ("CLAUDECODE".to_string(), "1".to_string()),
        (
            "CLAUDE_CODE_MESSAGING_SOCKET".to_string(),
            "/tmp/parent.sock".to_string(),
        ),
        (
            "CLAUDE_CODE_MESSAGING_TOKEN".to_string(),
            "parent-token".to_string(),
        ),
        ("CODEX_THREAD_ID".to_string(), "thread-parent".to_string()),
        // A real credential in the same map still has to arrive, or the
        // scrub would be passing by discarding everything.
        ("ANTHROPIC_API_KEY".to_string(), "sk-profile".to_string()),
    ]);

    configure_pty_environment(&mut command, Some(&context), "1.2.3", None, None, &profile);

    for scrubbed in [
        "SIKEMUX_AGENT_ID",
        "SIKEMUX_PANE_ID",
        "SIKEMUX_SHELL_INTEGRATION",
        "CLAUDECODE",
        "CLAUDE_CODE_MESSAGING_SOCKET",
        "CLAUDE_CODE_MESSAGING_TOKEN",
    ] {
        assert_eq!(env(&command, scrubbed), None, "{scrubbed}");
    }
    assert!(env(&command, "CODEX_THREAD_ID").is_some());
    assert_eq!(
        env(&command, "ANTHROPIC_API_KEY"),
        Some("sk-profile".into())
    );
}

/// An explicit value already on the command outranks the profile, so a
/// per-pane assignment is never silently replaced by a global export.
#[test]
fn pty_environment_profile_yields_to_an_explicit_command_value() {
    let mut command = CommandBuilder::new("shell");
    command.env("ANTHROPIC_API_KEY", "sk-explicit");
    let profile = HashMap::from([("ANTHROPIC_API_KEY".to_string(), "sk-profile".to_string())]);

    configure_pty_environment(&mut command, None, "1.2.3", None, None, &profile);

    assert_eq!(
        env(&command, "ANTHROPIC_API_KEY"),
        Some("sk-explicit".into())
    );
}

#[test]
fn pty_environment_rebuilds_agent_identity_without_fake_pane_identity() {
    let mut command = CommandBuilder::new("shell");
    command.env("SIKEMUX_WINDOW_ID", "parent-window");
    command.env("SIKEMUX_PANE_ID", "parent-pane");
    let context = PtyContext {
        session_id: "session-1".into(),
        session_name: "repo".into(),
        session_kind: LaunchKind::Project,
        project: Some("/repo".into()),
        window_id: None,
        pane_id: None,
        agent_id: Some("agent-1".into()),
        agent_type: Some("codex".into()),
        initial_prompt_submitted: false,
        shell_integration: false,
    };

    configure_pty_environment(
        &mut command,
        Some(&context),
        "1.2.3",
        None,
        None,
        &HashMap::new(),
    );

    assert_eq!(env(&command, "SIKEMUX_AGENT_ID"), Some("agent-1".into()));
    assert_eq!(env(&command, "SIKEMUX_AGENT_TYPE"), Some("codex".into()));
    assert_eq!(env(&command, "SIKEMUX_WINDOW_ID"), None);
    assert_eq!(env(&command, "SIKEMUX_PANE_ID"), None);
}
