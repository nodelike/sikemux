use super::startup_bootstrap;
use super::{
    configure_shell_integration, configure_task_command, detect_shell_kind, shell_wants_login_flag,
    ShellKind,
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
    let output = String::from_utf8_lossy(&output.iter().flatten().collect::<Vec<_>>()).into_owned();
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
