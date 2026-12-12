use sikemux_process::command::{Child, Command, Stdio};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;
use std::time::Instant;

use super::*;

const TEST: &str = "crash_reports::tests::crashes_under_the_crash_handler_end";
const ABORT_TEST: &str = "crash_reports::tests::aborts_report_sigabrt_below_signal_handler";
const FD_TEST: &str =
    "crash_reports::tests::crash_reporter_closes_inherited_fds_and_exits_with_parent";
const ROLE: &str = "SIKEMUX_TEST_CRASH_ROLE";
const PORT: &str = "SIKEMUX_TEST_CRASH_PORT";
const IN_MEMORY: &[u8] = b"what the memory held when it crashed";

#[test]
fn crash_reporter_closes_inherited_fds_and_exits_with_parent() {
    if std::env::var(ROLE).as_deref() == Ok("fd-parent") {
        fd_parent_process();
    }
    let home = tempfile::tempdir().unwrap();
    let log_dir = home
        .path()
        .join("Library/Logs")
        .join(sikemux_process::names::APP_IDENTIFIER);
    std::fs::create_dir_all(&log_dir).unwrap();
    std::fs::write(
        log_dir.join("app.log"),
        "{\"level\":\"uncaught\",\"at\":\"2026-12-07T10:37:09.000Z\",\"text\":\"Assertion failed: (ctx != NULL), function new_metal_context\"}\n",
    )
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = answer(stream);
        }
    });
    let mut child = test_process_for(FD_TEST, "fd-parent")
        .env("HOME", home.path())
        .env(PORT, port.to_string())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let ended = wait_for(&mut child, Duration::from_secs(20));
    let mut out = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut out)
        .unwrap();
    let mut err = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut err)
        .unwrap();
    assert!(
        ended.is_some_and(|status| status.success()),
        "fd-parent failed: {ended:?}\nstdout={out}\nstderr={err}"
    );
    assert!(out.contains("PIPE_EOF_OK"), "unexpected output: {out}");

    // Also verify event-driven wait_for_parent_exit returns immediately once a process exits.
    let mut sleeper = sikemux_process::user_environment::command("/bin/sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let pid = sleeper.id() as libc::pid_t;
    let started = Instant::now();
    let _ = sleeper.kill();
    let _ = sleeper.wait();
    wait_for_parent_exit(pid);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "wait_for_parent_exit took too long: {:?}",
        started.elapsed()
    );
}

fn fd_parent_process() -> ! {
    clear_inherited_handlers();
    let home = sikemux_process::paths::home().unwrap();
    std::fs::create_dir_all(home.join("data")).unwrap();
    std::fs::write(
        home.join("data/preferences.json"),
        r#"{"onboardingComplete":true}"#,
    )
    .unwrap();

    let mut fds = [0 as libc::c_int; 2];
    // SAFETY: `fds` is a valid 2-element array for `pipe`.
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    let [read_fd, write_fd] = fds;
    // Clear FD_CLOEXEC on `write_fd` to simulate an inherited non-CLOEXEC core descriptor.
    // SAFETY: `write_fd` is open; clearing FD_CLOEXEC sets only descriptor flags.
    unsafe {
        let flags = libc::fcntl(write_fd, libc::F_GETFD);
        assert!(flags >= 0);
        assert_eq!(
            libc::fcntl(write_fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC),
            0
        );
    }

    let dsn = format!("http://public@127.0.0.1:{}/1", std::env::var(PORT).unwrap());
    start_sending_to(
        dsn.leak(),
        Process::Core,
        Some(home.join("data")),
        Some(home.join("core.sock")),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while Hub::main().client().is_none() {
        assert!(Instant::now() < deadline, "crash reports never started");
        std::thread::sleep(Duration::from_millis(20));
    }

    // Closing `write_fd` in the parent must yield immediate EOF on `read_fd` only if the
    // spawned crash reporter did NOT inherit `write_fd`.
    // SAFETY: `write_fd` is owned by this test and closed once.
    unsafe {
        libc::close(write_fd);
    }
    let mut pfd = libc::pollfd {
        fd: read_fd,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: `pfd` points to a valid `pollfd` for `read_fd`.
    let ready = unsafe { libc::poll(&mut pfd, 1, 2000) };
    assert!(
        ready > 0,
        "crash reporter inherited parent's non-CLOEXEC fd"
    );
    let mut byte = [0u8; 1];
    // SAFETY: `read_fd` is open and `byte` is valid writable storage.
    let n = unsafe { libc::read(read_fd, byte.as_mut_ptr().cast(), 1) };
    assert_eq!(n, 0, "expected immediate EOF on read_fd, got {n}");
    // SAFETY: `read_fd` is owned by this test and closed once.
    unsafe {
        libc::close(read_fd);
    }

    println!("PIPE_EOF_OK");
    std::io::stdout().flush().unwrap();
    std::process::exit(0);
}

/// A `SIGABRT` on macOS must report as `SIGABRT` starting at the abort site, without the
/// crash handler's own signal-wait frames (`__psynch_cvwait` .. `_sigtramp`) that would
/// otherwise collapse every abort into one Sentry issue.
#[test]
fn aborts_report_sigabrt_below_signal_handler() {
    if std::env::var(ROLE).as_deref() == Ok("abort") {
        abort_with_crash_reports();
    }
    let home = tempfile::tempdir().unwrap();
    let log_dir = home
        .path()
        .join("Library/Logs")
        .join(sikemux_process::names::APP_IDENTIFIER);
    std::fs::create_dir_all(&log_dir).unwrap();
    std::fs::write(
        log_dir.join("app.log"),
        "{\"level\":\"uncaught\",\"at\":\"2026-12-07T10:37:09.000Z\",\"text\":\"Assertion failed: (ctx != NULL), function new_metal_context\"}\n",
    )
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let envelopes = Arc::new(Mutex::new(Vec::new()));
    let received = envelopes.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            if let Some(body) = answer(stream) {
                received.locked().push(body);
            }
        }
    });

    let mut child = test_process_for(ABORT_TEST, "abort")
        .env("HOME", home.path())
        .env(PORT, port.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let ended = wait_for(&mut child, Duration::from_secs(30));
    assert!(
        ended.is_some_and(|status| !status.success()),
        "the aborted child did not terminate: {ended:?}"
    );

    let crash_event = || {
        envelopes
            .locked()
            .iter()
            .find_map(|body| parse_crash_event(body))
    };
    let deadline = Instant::now() + Duration::from_secs(15);
    let event = loop {
        if let Some(event) = crash_event() {
            break event;
        }
        assert!(
            Instant::now() < deadline,
            "aborting under the crash handler sent no crash event"
        );
        std::thread::sleep(Duration::from_millis(100));
    };

    let exception = event
        .pointer("/exception/values/0")
        .expect("crash event carries an exception");
    assert_eq!(
        exception.get("type").and_then(Value::as_str),
        Some("SIGABRT"),
        "abort should report SIGABRT instead of EXC_SOFTWARE: {event}"
    );
    let frames = exception
        .pointer("/stacktrace/frames")
        .and_then(Value::as_array)
        .expect("SIGABRT event carries stack frames");
    assert!(!frames.is_empty(), "SIGABRT stacktrace must not be empty");
    let innermost = frames
        .last()
        .and_then(|frame| frame.get("instruction_addr"))
        .and_then(Value::as_str)
        .and_then(|addr| u64::from_str_radix(addr.trim_start_matches("0x"), 16).ok())
        .expect("innermost frame has hex instruction_addr");
    let innermost_symbol = crate::crash_stacks::symbol_name_at(innermost);
    assert!(
        !matches!(
            innermost_symbol.as_deref(),
            Some("__psynch_cvwait" | "_pthread_cond_wait" | "_sigtramp")
        ),
        "innermost frame should not be inside the signal handler wait: {innermost_symbol:?} (event={event})"
    );
    for frame in frames {
        if let Some(addr) = frame
            .get("instruction_addr")
            .and_then(Value::as_str)
            .and_then(|addr| u64::from_str_radix(addr.trim_start_matches("0x"), 16).ok())
        {
            let symbol = crate::crash_stacks::symbol_name_at(addr);
            assert_ne!(
                symbol.as_deref(),
                Some("_sigtramp"),
                "signal trampoline frame should be stripped from SIGABRT stacks"
            );
        }
    }

    let autopsy_dir = home.path().join(".config/sikemux/autopsy.dev");
    let autopsies: Vec<PathBuf> = std::fs::read_dir(&autopsy_dir)
        .expect("autopsy dir created on crash")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| is_crash_autopsy(path))
        .collect();
    assert_eq!(
        autopsies.len(),
        1,
        "expected one local crash autopsy in {autopsy_dir:?}, got {autopsies:?}"
    );
    let autopsy: CrashAutopsy =
        serde_json::from_slice(&std::fs::read(&autopsies[0]).expect("read local crash autopsy"))
            .expect("parse local crash autopsy");
    assert_eq!(autopsy.signal, "SIGABRT");
    assert_eq!(autopsy.release, release(env!("CARGO_PKG_VERSION")));
    assert!(!autopsy.captured_at.is_empty());
    assert!(!autopsy.frames.is_empty());
    let sent_event_id = event
        .get("event_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .replace('-', "");
    assert_eq!(autopsy.event_id.replace('-', ""), sent_event_id);
    assert!(
        autopsy
            .app_log_tail
            .iter()
            .any(|line| line.contains("Assertion failed: (ctx != NULL)")),
        "local crash autopsy missing app.log tail: {autopsy:?}"
    );
}

#[test]
fn crash_autopsies_are_bounded_and_keep_non_crash_files() {
    let dir = tempfile::tempdir().unwrap();
    let panic_file = dir.path().join("panic-1-app-1.json");
    std::fs::write(&panic_file, "{}").unwrap();
    let log_file = dir.path().join("app.log");
    std::fs::write(&log_file, "line-1\nline-2\n").unwrap();
    for _ in 0..(KEPT_CRASH_AUTOPSIES + 3) {
        write_crash_autopsy_to(
            dir.path(),
            Some(&log_file),
            Process::App,
            Uuid::new_v4(),
            None,
            &["[stderr] Assertion failed: test".to_owned()],
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    let kept: Vec<PathBuf> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| is_crash_autopsy(path))
        .collect();
    assert_eq!(kept.len(), KEPT_CRASH_AUTOPSIES);
    assert!(panic_file.exists(), "pruning must not delete panic reports");
}

fn abort_with_crash_reports() -> ! {
    clear_inherited_handlers();
    let home = sikemux_process::paths::home().unwrap();
    std::fs::create_dir_all(home.join("data")).unwrap();
    std::fs::write(
        home.join("data/preferences.json"),
        r#"{"onboardingComplete":true}"#,
    )
    .unwrap();
    let dsn = format!("http://public@127.0.0.1:{}/1", std::env::var(PORT).unwrap());
    start_sending_to(
        dsn.leak(),
        Process::Core,
        Some(home.join("data")),
        Some(home.join("core.sock")),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while Hub::main().client().is_none() {
        assert!(Instant::now() < deadline, "crash reports never started");
        std::thread::sleep(Duration::from_millis(20));
    }
    // SAFETY: this test process intentionally aborts to exercise the macOS SIGABRT path.
    unsafe { libc::abort() }
}

fn parse_crash_event(body: &[u8]) -> Option<Value> {
    let text = std::str::from_utf8(body).ok()?;
    for line in text.lines() {
        if let Ok(value) = serde_json::from_str::<Value>(line) {
            if value
                .pointer("/exception/values/0/stacktrace/frames")
                .is_some()
            {
                return Some(value);
            }
        }
    }
    None
}

/// A core with crash reports on, and the programs it starts, which inherit its handler. Each
/// crash must end its process: the core's own after sending its stack and none of its memory. Reports go to a
/// listener in this test, never to Sentry.
#[test]
fn crashes_under_the_crash_handler_end() {
    match std::env::var(ROLE).as_deref() {
        Ok("core") => core(),
        Ok("overflow") => overflow_a_tokio_worker(),
        Ok("segfault") => segfault(),
        _ => {}
    }
    let home = tempfile::tempdir().unwrap();
    let log_dir = home
        .path()
        .join("Library/Logs")
        .join(sikemux_process::names::APP_IDENTIFIER);
    std::fs::create_dir_all(&log_dir).unwrap();
    std::fs::write(
        log_dir.join("app.log"),
        "{\"level\":\"uncaught\",\"at\":\"2026-12-07T10:37:09.000Z\",\"text\":\"Assertion failed: (ctx != NULL), function new_metal_context\"}\n",
    )
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let envelopes = Arc::new(Mutex::new(Vec::new()));
    let received = envelopes.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            if let Some(body) = answer(stream) {
                received.locked().push(body);
            }
        }
    });

    let mut core = test_process("core")
        .env("HOME", home.path())
        .env(PORT, port.to_string())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let ended = wait_for(&mut core, Duration::from_secs(60));
    let mut printed = String::new();
    core.stdout
        .take()
        .unwrap()
        .read_to_string(&mut printed)
        .unwrap();
    for role in ["overflow", "segfault"] {
        assert!(
            printed.contains(&format!("{role} ended by a signal")),
            "a program the core started did not end of its {role}:\n{printed}"
        );
    }
    assert!(
        ended.is_some_and(|status| !status.success()),
        "the core did not end of its own stack overflow: {ended:?}\n{printed}"
    );

    let crash_sent = || {
        let crash = |body: &&Vec<u8>| {
            contains(body, b"instruction_addr") && contains(body, b"\"process\":\"core\"")
        };
        envelopes.locked().iter().any(|body| crash(&body))
    };
    let deadline = Instant::now() + Duration::from_secs(15);
    while !crash_sent() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(crash_sent(), "the core's crash sent no stack");
    for memory in [IN_MEMORY, b"MDMP", b"event.minidump"] {
        assert!(
            !envelopes.locked().iter().any(|body| contains(body, memory)),
            "the core's crash sent its memory"
        );
    }
}

fn core() -> ! {
    clear_inherited_handlers();
    let home = sikemux_process::paths::home().unwrap();
    std::fs::create_dir_all(home.join("data")).unwrap();
    std::fs::write(
        home.join("data/preferences.json"),
        r#"{"onboardingComplete":true}"#,
    )
    .unwrap();
    let dsn = format!("http://public@127.0.0.1:{}/1", std::env::var(PORT).unwrap());
    start_sending_to(
        dsn.leak(),
        Process::Core,
        Some(home.join("data")),
        Some(home.join("core.sock")),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while Hub::main().client().is_none() {
        assert!(Instant::now() < deadline, "crash reports never started");
        std::thread::sleep(Duration::from_millis(20));
    }
    for role in ["overflow", "segfault"] {
        let mut child = test_process(role)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        match wait_for(&mut child, Duration::from_secs(10)) {
            Some(status) if status.signal().is_some() => println!("{role} ended by a signal"),
            other => println!("{role} did not end by a signal: {other:?}"),
        }
        std::io::stdout().flush().unwrap();
    }
    overflow_a_tokio_worker()
}

/// Whatever started this test, such as a Sikemux already running, may have a crash handler
/// these processes would inherit. A core started at login inherits none.
fn clear_inherited_handlers() {
    unsafe extern "C" {
        static mach_task_self_: u32;
        fn task_set_exception_ports(
            task: u32,
            mask: u32,
            port: u32,
            behavior: i32,
            flavor: i32,
        ) -> i32;
    }
    const ALL_EXCEPTIONS: u32 = 0x1ffe;
    const DEFAULT_BEHAVIOR: i32 = 1;
    // SAFETY: sets this task's exception ports to none, which takes no memory of ours.
    let result = unsafe {
        task_set_exception_ports(mach_task_self_, ALL_EXCEPTIONS, 0, DEFAULT_BEHAVIOR, 0)
    };
    assert_eq!(result, 0);
}

fn overflow_a_tokio_worker() -> ! {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .build()
        .unwrap()
        .block_on(async {
            let _ = tokio::spawn(async { deep(u64::MAX) }).await;
        });
    panic!("the stack did not overflow")
}

#[inline(never)]
fn deep(depth: u64) -> u64 {
    let mut frame = [depth as u8; 8192];
    frame[8..][..IN_MEMORY.len()].copy_from_slice(IN_MEMORY);
    let frame = std::hint::black_box(frame);
    if depth == 0 {
        0
    } else {
        deep(depth - 1) + u64::from(frame[7])
    }
}

fn segfault() -> ! {
    // SAFETY: this process is meant to crash here, and nothing runs after the write.
    unsafe { std::ptr::null_mut::<u8>().write_volatile(1) };
    panic!("writing to null did not crash")
}

fn test_process(role: &str) -> Command {
    test_process_for(TEST, role)
}

fn test_process_for(test_name: &str, role: &str) -> Command {
    let mut command = sikemux_process::user_environment::command(std::env::current_exe().unwrap());
    command
        .args([test_name, "--exact", "--nocapture", "--test-threads=1"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env(ROLE, role);
    for name in ["HOME", PORT] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command
}

fn wait_for(child: &mut Child, limit: Duration) -> Option<ExitStatus> {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait().unwrap() {
            return Some(status);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

/// Reads one request and answers it as Sentry would, returning its body.
fn answer(mut stream: TcpStream) -> Option<Vec<u8>> {
    let mut request = Vec::new();
    let mut chunk = [0; 8192];
    let head_end = loop {
        let read = stream.read(&mut chunk).ok().filter(|read| *read > 0)?;
        request.extend_from_slice(&chunk[..read]);
        if let Some(at) = request.windows(4).position(|window| window == b"\r\n\r\n") {
            break at + 4;
        }
    };
    let head = String::from_utf8_lossy(&request[..head_end]).to_lowercase();
    let length: usize = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|value| value.trim().parse().ok())?;
    while request.len() < head_end + length {
        let read = stream.read(&mut chunk).ok().filter(|read| *read > 0)?;
        request.extend_from_slice(&chunk[..read]);
    }
    let _ =
        stream.write_all(b"HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: 2\r\n\r\n{}");
    Some(request.split_off(head_end))
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}
