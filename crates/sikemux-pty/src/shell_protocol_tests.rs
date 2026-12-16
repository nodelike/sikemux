use super::{
    parse_shell_cwd, ShellBoundary, ShellPhase, ShellProtocolParser, MAX_SHELL_OSC_BYTES,
    MAX_SHELL_PATH_BYTES, SHELL_EVENT_MIN_INTERVAL,
};
use crate::screen::Screen;
use sikemux_grid::TerminalColors;
use std::path::PathBuf;

#[cfg(target_os = "macos")]
#[test]
fn shell_protocol_parses_chunked_cwd_and_command_boundaries() {
    let mut parser = ShellProtocolParser::default();
    let cwd = if cfg!(windows) {
        PathBuf::from(r"C:\tmp\repo root")
    } else {
        PathBuf::from("/tmp/repo root")
    };
    let cwd_uri = url::Url::from_file_path(&cwd)
        .expect("native absolute path becomes a file URL")
        .to_string();
    let cwd_signal = format!("plain\x1b]7;{cwd_uri}");
    let split = cwd_signal.len() - 2;
    let first = parser.process(&cwd_signal.as_bytes()[..split]);
    assert!(first.latest.is_none());

    let mut second_chunk = cwd_signal.as_bytes()[split..].to_vec();
    second_chunk
        .extend_from_slice(b"\x1b\\\x1b]133;A\x07\x1b]133;B\x07\x1b]133;C\x1b\\\x1b]133;D;7\x07");
    let second = parser.process(&second_chunk);
    assert_eq!(second.dropped, 0);
    assert_eq!(second.coalesced, 4);
    let latest = second.latest.expect("latest coalesced update");
    assert_eq!(latest.boundary, ShellBoundary::CommandFinished);
    assert_eq!(latest.metadata.revision, 5);
    assert_eq!(latest.metadata.cwd.as_deref(), cwd.to_str());
    assert_eq!(latest.metadata.phase, ShellPhase::Finished);
    assert_eq!(latest.metadata.last_exit_code, Some(7));

    for (signal, expected) in [
        (b"\x1b]133;A\x07".as_slice(), ShellBoundary::PromptStart),
        (b"\x1b]133;B\x07".as_slice(), ShellBoundary::CommandStart),
        (b"\x1b]133;C\x07".as_slice(), ShellBoundary::CommandExecuted),
        (
            b"\x1b]133;D;0\x07".as_slice(),
            ShellBoundary::CommandFinished,
        ),
    ] {
        assert_eq!(
            ShellProtocolParser::default()
                .process(signal)
                .latest
                .expect("boundary update")
                .boundary,
            expected
        );
    }
}

#[test]
fn shell_protocol_rejects_remote_and_bounds_untrusted_state() {
    assert_eq!(parse_shell_cwd(b"https://localhost/tmp"), None);
    assert_eq!(parse_shell_cwd(b"file://remote-host/tmp"), None);

    assert_eq!(parse_shell_cwd(b"file:///tmp/a%0Ab"), None);

    let oversized_path = format!("file:///{}", "a".repeat(MAX_SHELL_PATH_BYTES + 1));
    assert_eq!(parse_shell_cwd(oversized_path.as_bytes()), None);

    let mut parser = ShellProtocolParser::default();
    let mut oversized_osc = b"\x1b]7;file:///".to_vec();
    oversized_osc.extend(std::iter::repeat_n(b'a', MAX_SHELL_OSC_BYTES + 1));
    let partial = parser.process(&oversized_osc);
    assert!(partial.latest.is_none());
    assert!(parser.osc.len() <= MAX_SHELL_OSC_BYTES);
    let recovered = parser.process(b"\x07\x1b]133;A\x07");
    assert_eq!(recovered.dropped, 1);
    assert_eq!(
        recovered.latest.expect("recovered update").boundary,
        ShellBoundary::PromptStart
    );
}

#[test]
fn shell_protocol_coalesces_hostile_batches_to_latest_headless_state() {
    let mut parser = ShellProtocolParser::default();
    let signal_count = 1_000usize;
    let signals = b"\x1b]133;A\x07".repeat(signal_count);
    let batch = parser.process(&signals);
    assert!(batch.latest.is_some());
    assert_eq!(batch.coalesced, signal_count - 1);
    assert_eq!(batch.dropped, 0);
    assert_eq!(parser.snapshot().revision, signal_count as u64);
    assert_eq!(parser.snapshot().phase, ShellPhase::Prompt);
}

#[test]
fn shell_event_gate_rate_limits_and_flushes_one_bounded_pending_update() {
    let mut parser = ShellProtocolParser::default();
    let first = parser.process_for_events(b"\x1b]133;A\x07", 1_000);
    assert_eq!(
        first.ready.expect("first update is immediate").boundary,
        ShellBoundary::PromptStart
    );

    let second = parser.process_for_events(b"\x1b]133;B\x07", 1_001);
    assert!(second.ready.is_none());
    assert_eq!(second.coalesced, 0);
    let third = parser.process_for_events(b"\x1b]133;C\x07", 1_050);
    assert!(third.ready.is_none());
    assert_eq!(third.coalesced, 1, "newest update replaces one pending");
    assert!(parser.take_due_event(1_099).is_none());
    assert_eq!(
        parser
            .take_due_event(1_000 + SHELL_EVENT_MIN_INTERVAL.as_millis() as u64)
            .expect("latest pending update becomes due")
            .boundary,
        ShellBoundary::CommandExecuted
    );
    assert!(parser.events.pending.is_none());
}

#[test]
fn hostile_osc_stream_cannot_exceed_the_per_pty_event_rate() {
    let mut parser = ShellProtocolParser::default();
    let mut emitted = 0usize;
    for now in 0..1_000u64 {
        let output = parser.process_for_events(b"\x1b]133;A\x07", now);
        emitted += usize::from(output.ready.is_some());
    }
    let maximum = 1_000usize / SHELL_EVENT_MIN_INTERVAL.as_millis() as usize;
    assert_eq!(emitted, maximum);
    assert!(parser.events.pending.is_some());
}

#[test]
fn shell_protocol_side_parse_preserves_visible_terminal_output() {
    let mut screen = Screen::new(24, 80, true);
    let cwd = if cfg!(windows) {
        PathBuf::from(r"C:\tmp\project")
    } else {
        PathBuf::from("/tmp/project")
    };
    let cwd_uri = url::Url::from_file_path(&cwd)
        .expect("native absolute path becomes a file URL")
        .to_string();
    let output = format!("before\x1b]7;{cwd_uri}\x07after");
    let split = output.len() / 2;
    for chunk in [&output.as_bytes()[..split], &output.as_bytes()[split..]] {
        let batch = screen
            .shell
            .as_mut()
            .expect("enabled shell parser")
            .process(chunk);
        screen.process(chunk, &TerminalColors::default());
        assert_eq!(batch.dropped, 0);
    }
    assert_eq!(screen.terminal.contents().trim(), "beforeafter");
    assert_eq!(
        screen
            .shell
            .as_ref()
            .expect("enabled shell parser")
            .snapshot()
            .cwd
            .as_deref(),
        cwd.to_str()
    );
}

#[test]
fn shell_metadata_event_is_typed_bounded_frontend_payload() {
    let mut parser = ShellProtocolParser::default();
    let cwd = if cfg!(windows) {
        PathBuf::from(r"C:\tmp\project")
    } else {
        PathBuf::from("/tmp/project")
    };
    let cwd_uri = url::Url::from_file_path(&cwd)
        .expect("native absolute path becomes a file URL")
        .to_string();
    let update = parser
        .process(format!("\x1b]7;{cwd_uri}\x07").as_bytes())
        .latest
        .expect("cwd update");
    let value =
        serde_json::to_value(update.into_event(42)).expect("serialize shell metadata event");
    assert_eq!(value["ptyId"], 42);
    assert_eq!(value["revision"], 1);
    assert_eq!(value["boundary"], "cwd");
    assert_eq!(value["cwd"], cwd.to_string_lossy().as_ref());
    assert_eq!(value["phase"], "unknown");
    assert!(value.get("exitCode").is_none());
}

/// The prompt Sikemux gives PowerShell must reach the parser through a pseudoconsole,
/// which drops escape sequences it does not pass on.
#[cfg(windows)]
#[test]
fn powershell_reports_its_folder_and_prompt_through_the_pseudoconsole() {
    use portable_pty::{CommandBuilder, PtySize};
    use std::time::{Duration, Instant};

    let root = tempfile::tempdir().expect("shell root");
    let cwd = root.path().join("repo root");
    std::fs::create_dir(&cwd).expect("shell cwd");
    let pair = crate::master::open_pty(PtySize {
        rows: 24,
        cols: 200,
        pixel_width: 0,
        pixel_height: 0,
    })
    .expect("open pty");
    let mut command = CommandBuilder::new("powershell.exe");
    command.arg("-NoProfile");
    command.cwd(&cwd);
    let _integration = crate::shell::configure_shell_integration(&mut command, "powershell.exe")
        .expect("configure PowerShell")
        .expect("PowerShell is supported");
    let arrivals = crate::pseudoconsole_output::pseudoconsole_output(&*pair.master);
    let mut child = pair.slave.spawn_command(command).expect("spawn PowerShell");
    drop(pair.slave);

    let mut parser = ShellProtocolParser::default();
    let mut seen = Vec::new();
    let mut reported = None;
    let deadline = Instant::now() + Duration::from_secs(60);
    while reported.is_none() && Instant::now() < deadline {
        let Ok(chunk) = arrivals.recv_timeout(Duration::from_millis(200)) else {
            continue;
        };
        seen.extend_from_slice(&chunk);
        reported = parser
            .process(&chunk)
            .latest
            .and_then(|update| update.metadata.cwd);
    }
    let _ = crate::process::kill_and_reap_child(&mut child, None);
    drop(pair.master);
    let reported = reported
        .unwrap_or_else(|| panic!("no folder reported: {:?}", String::from_utf8_lossy(&seen)));
    // The temporary folder may be named by its short 8.3 form, which the shell spells out.
    assert_eq!(
        sikemux_process::files::real_path(&reported).expect("reported folder exists"),
        sikemux_process::files::real_path(&cwd).expect("shell cwd exists"),
    );
}
