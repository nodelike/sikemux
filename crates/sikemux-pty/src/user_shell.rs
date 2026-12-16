#[cfg(unix)]
use sikemux_process::command::Command;
use std::collections::HashMap;
use std::sync::OnceLock;

/// Opens the payload, fencing it off from whatever an interactive rc file
/// prints on the way past — banners, `clear`, prompt-init escapes. Only bytes
/// after the last occurrence are parsed, so an rc file that echoes the command
/// line back cannot inject entries.
#[cfg(unix)]
const LOGIN_ENV_SENTINEL: &str = "@@SIKEMUX_ENV@@";

/// Closes the payload. `env -0` terminates its last record with a NUL, so
/// anything a `zshexit`/`precmd` hook prints afterwards would otherwise become
/// a trailing record — and parse as a real entry if it happened to contain an
/// `=`. Fencing both ends means only what the capture itself emitted is read.
#[cfg(unix)]
const LOGIN_ENV_SENTINEL_END: &str = "@@SIKEMUX_ENV_END@@";

/// A profile that blocks forever must never stop the app from starting. The
/// capture runs on its own thread and drains the pipe, so the child cannot
/// deadlock on a full one; past this deadline we launch with what we have.
#[cfg(unix)]
const LOGIN_ENV_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Keys the PTY layer owns. Importing these would let a profile rename the
/// terminal, redirect shell integration, or hand a pane the capture shell's
/// own working directory and launchd-scoped temp dir. `PATH` is excluded
/// because `login_shell_path` carries it.
///
/// This list is about keys whose *values* would be wrong in a pane, not about
/// identity: `configure_pty_environment` scrubs `OPTIONAL_PTY_ENV` after the
/// fill, and that is what stops a profile forging a pane's identity.
///
/// `EDITOR`/`VISUAL` are deliberately absent — the PTY layer already installs
/// its own editor only when neither is set, so importing them keeps a user who
/// exports one in their profile from getting different behaviour depending on
/// whether the app was launched from a terminal or from the Dock.
#[cfg(unix)]
const LOGIN_ENV_SIKEMUX_OWNED: &[&str] = &[
    "COLORTERM",
    "COLUMNS",
    "LINES",
    "OLDPWD",
    "PATH",
    "PWD",
    "SHELL",
    "SHLVL",
    "TERM",
    "TERM_PROGRAM",
    "TERM_PROGRAM_VERSION",
    "TERM_SESSION_ID",
    "TMPDIR",
    "ZDOTDIR",
    "_",
];

/// What the user's shell profile exports, captured once per app run.
///
/// A macOS GUI app inherits launchd's environment, never the user's profile.
/// `login_shell_path` recovers `PATH` from it; this recovers the
/// rest. That matters most for a PTY launched with a direct command — an agent
/// CLI running as the PTY's own process with no shell in between — because it
/// reads no profile at all. An API key or token the user keeps in `.zshrc` is
/// simply absent there, so the CLI comes up asking them to log in while the
/// very same CLI works in their own terminal.
///
/// `-i` is the load-bearing flag: zsh sources `.zshrc` only when interactive,
/// and that is where people put exports. `-l` alone reads `.zprofile` and
/// misses them.
pub fn login_shell_environment() -> &'static HashMap<String, String> {
    #[cfg(unix)]
    {
        &login_shell_capture().environment
    }
    // Windows desktop apps already inherit the user's environment.
    #[cfg(windows)]
    {
        static EMPTY: OnceLock<HashMap<String, String>> = OnceLock::new();
        EMPTY.get_or_init(HashMap::new)
    }
}

/// The locale variables from `login_shell_environment`, for processes that
/// otherwise get only the app's own environment, which has no locale.
pub fn login_shell_locale() -> impl Iterator<Item = (&'static String, &'static String)> {
    login_shell_environment()
        .iter()
        .filter(|(key, _)| *key == "LANG" || key.starts_with("LC_"))
}

/// What one run of the user's login shell told us: the `PATH` it resolves and
/// everything else it exports. Both come out of the same `env -0` payload, so
/// startup pays for one interactive shell rather than two.
#[cfg(unix)]
#[derive(Default)]
struct LoginShellCapture {
    path: Option<String>,
    environment: HashMap<String, String>,
}

/// The `PATH` the user's login shell resolves, if the capture produced one.
#[cfg(unix)]
pub fn login_shell_path() -> Option<&'static str> {
    login_shell_capture().path.as_deref()
}

/// A capture that arrived after startup stopped waiting for it. A slow
/// profile then costs the first few seconds rather than the whole run.
#[cfg(unix)]
static LATE_CAPTURE: OnceLock<LoginShellCapture> = OnceLock::new();

/// Moves on when a late capture lands, so anything built from the first one
/// knows to build again.
static CAPTURE_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn login_shell_generation() -> u64 {
    CAPTURE_GENERATION.load(std::sync::atomic::Ordering::Acquire)
}

#[cfg(unix)]
fn login_shell_capture() -> &'static LoginShellCapture {
    static CACHE: OnceLock<LoginShellCapture> = OnceLock::new();
    let first = CACHE.get_or_init(capture_login_shell);
    LATE_CAPTURE.get().unwrap_or(first)
}

/// Populate the `login_shell_environment` cache from the startup thread. The
/// first terminal spawn would otherwise fill it on an async runtime worker,
/// parking it for up to `LOGIN_ENV_TIMEOUT` with concurrent spawns queued
/// behind it.
pub fn warm_login_shell_environment() {
    let _ = login_shell_environment();
}

#[cfg(unix)]
fn capture_login_shell() -> LoginShellCapture {
    if sikemux_process::user_environment::search_path_only() {
        return LoginShellCapture {
            path: std::env::var("PATH").ok(),
            environment: std::env::vars()
                .filter(|(key, _)| {
                    !sikemux_process::vars::LAUNCHING_SESSION.contains(&key.as_str())
                })
                .collect(),
        };
    }
    let shell = configured_shell();
    // `env -0` rather than newline records: a value may contain a newline, but
    // never a NUL.
    let script =
        format!("printf %s '{LOGIN_ENV_SENTINEL}'; env -0; printf %s '{LOGIN_ENV_SENTINEL_END}'");
    let (sender, receiver) = std::sync::mpsc::channel();
    let started = std::time::Instant::now();
    std::thread::spawn(move || {
        // The user's environment is read from this shell, so it cannot wait for it.
        #[allow(clippy::disallowed_methods)]
        let mut command = Command::new(&shell);
        command
            .args(["-l", "-i", "-c", &script])
            // An rc file that reads stdin sees EOF instead of blocking.
            .stdin(sikemux_process::command::Stdio::null())
            .stderr(sikemux_process::command::Stdio::null());
        for key in crate::launch::OPTIONAL_PTY_ENV
            .iter()
            .chain(&sikemux_process::vars::LAUNCHING_SESSION)
        {
            command.env_remove(key);
        }
        let output = command.output();
        let Err(std::sync::mpsc::SendError(output)) = sender.send(output) else {
            return;
        };
        // Startup gave up waiting; what the shell says now still counts.
        match output.ok().and_then(|output| captured(&output)) {
            Some(capture) => {
                eprintln!(
                    "sikemux: the login shell answered after {:.1}s; using its environment from now on",
                    started.elapsed().as_secs_f32()
                );
                if LATE_CAPTURE.set(capture).is_ok() {
                    CAPTURE_GENERATION.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                }
            }
            None => eprintln!("sikemux: the login shell never printed its environment"),
        }
    });
    // On timeout the capture thread stays parked in `output()` until the shell
    // it is waiting on exits, then keeps what it printed. A profile that blocks
    // forever leaks one thread and one process for the life of the app, which
    // is bounded: this runs once.
    match receiver.recv_timeout(LOGIN_ENV_TIMEOUT) {
        Ok(Ok(output)) => captured(&output).unwrap_or_else(|| {
            eprintln!(
                "sikemux: the login shell exited ({}) without printing its environment",
                output.status
            );
            fallback_capture()
        }),
        Ok(Err(error)) => {
            eprintln!("sikemux: could not start the login shell to read its environment: {error}");
            fallback_capture()
        }
        Err(_) => {
            eprintln!(
                "sikemux: the login shell took over {}s to start; carrying on without its environment until it answers",
                LOGIN_ENV_TIMEOUT.as_secs()
            );
            fallback_capture()
        }
    }
}

/// What a finished shell printed, whatever it exited with: a profile that ends
/// in `exec tmux` or a failing command still printed both fences, and they are
/// what say the payload is whole.
#[cfg(unix)]
fn captured(output: &std::process::Output) -> Option<LoginShellCapture> {
    login_shell_payload(&output.stdout)?;
    let mut capture = LoginShellCapture {
        path: parse_login_shell_path(&output.stdout),
        environment: parse_login_shell_environment(&output.stdout),
    };
    ensure_utf8_locale(&mut capture.environment);
    Some(capture)
}

#[cfg(unix)]
fn fallback_capture() -> LoginShellCapture {
    let mut capture = LoginShellCapture::default();
    ensure_utf8_locale(&mut capture.environment);
    capture
}

/// Terminals set a UTF-8 locale when the shell leaves it unset, and tools
/// such as Ruby fall back to ASCII without one. macOS's own zsh profile picks
/// `C.UTF-8`, so a shell that sets nothing gets the same.
#[cfg(unix)]
fn ensure_utf8_locale(environment: &mut HashMap<String, String>) {
    let has_locale = ["LC_ALL", "LC_CTYPE", "LANG"]
        .iter()
        .any(|key| environment.get(*key).is_some_and(|value| !value.is_empty()));
    if !has_locale {
        // Older macOS releases ship no C.UTF-8 locale; Linux C libraries always have it.
        let lang = if cfg!(target_os = "linux")
            || std::path::Path::new("/usr/share/locale/C.UTF-8").exists()
        {
            "C.UTF-8"
        } else {
            "en_US.UTF-8"
        };
        environment.insert("LANG".to_string(), lang.to_string());
    }
}

/// The fenced `env -0` payload, split into key/value records.
///
/// Work on bytes, not `from_utf8_lossy`: a value that is not valid UTF-8 would
/// otherwise have replacement characters substituted into it and be read in
/// corrupted form, which is a silent way to break a token. Each record is
/// converted individually so one bad value drops itself instead of the whole
/// capture.
#[cfg(unix)]
fn login_shell_records(stdout: &[u8]) -> impl Iterator<Item = (&str, &str)> {
    let payload = login_shell_payload(stdout).unwrap_or(&[]);
    payload
        .split(|byte| *byte == 0)
        .filter_map(|record| std::str::from_utf8(record).ok())
        .filter_map(|record| record.split_once('='))
        .filter(|(key, _)| !key.is_empty() && !key.contains(char::is_whitespace))
}

#[cfg(unix)]
fn login_shell_payload(stdout: &[u8]) -> Option<&[u8]> {
    let start = rfind_bytes(stdout, LOGIN_ENV_SENTINEL.as_bytes())? + LOGIN_ENV_SENTINEL.len();
    let payload = stdout.get(start..)?;
    // Without the closing fence we cannot tell the payload from whatever an
    // exit hook printed after it, so refuse rather than guess.
    let end = rfind_bytes(payload, LOGIN_ENV_SENTINEL_END.as_bytes())?;
    payload.get(..end)
}

#[cfg(unix)]
fn parse_login_shell_environment(stdout: &[u8]) -> HashMap<String, String> {
    login_shell_records(stdout)
        .filter(|(key, _)| !LOGIN_ENV_SIKEMUX_OWNED.contains(key))
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

#[cfg(unix)]
fn parse_login_shell_path(stdout: &[u8]) -> Option<String> {
    login_shell_records(stdout)
        .filter(|(key, _)| *key == "PATH")
        .map(|(_, value)| value.trim().to_string())
        .last()
        .filter(|path| !path.is_empty())
}

#[cfg(unix)]
fn rfind_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .rposition(|window| window == needle)
}

/// The executable a newly spawned interactive PTY will use. Keep health
/// reporting and PTY launch on this one platform policy so a client never
/// configures integration for a different shell than the one that runs.
#[cfg(unix)]
pub fn configured_shell() -> String {
    if let Ok(shell) = std::env::var("SHELL") {
        let shell = shell.trim();
        if !shell.is_empty() {
            return shell.to_string();
        }
    }
    default_unix_shell(|path| std::path::Path::new(path).is_file())
}

#[cfg(unix)]
fn default_unix_shell(exists: impl Fn(&str) -> bool) -> String {
    let candidates: &[&str] = if cfg!(target_os = "macos") {
        &["/bin/zsh", "/bin/bash", "/bin/sh"]
    } else {
        &[
            "/bin/bash",
            "/usr/bin/bash",
            "/bin/zsh",
            "/usr/bin/zsh",
            "/bin/sh",
        ]
    };
    candidates
        .iter()
        .copied()
        .find(|path| exists(path))
        .unwrap_or("/bin/sh")
        .to_string()
}

/// The executable a newly spawned interactive PTY will use: `SIKEMUX_SHELL`, else the
/// first of [`offered_shells`].
#[cfg(windows)]
pub fn configured_shell() -> String {
    static DEFAULT: OnceLock<String> = OnceLock::new();
    std::env::var("SIKEMUX_SHELL")
        .ok()
        .filter(|shell| !shell.is_empty())
        .unwrap_or_else(|| {
            DEFAULT
                .get_or_init(|| {
                    offered_shells()
                        .into_iter()
                        .next()
                        .unwrap_or_else(|| "powershell.exe".to_string())
                })
                .clone()
        })
}

/// The shells this computer has for a terminal, the default first: PowerShell 7, else
/// Windows PowerShell, then cmd and Git Bash.
#[cfg(windows)]
pub fn offered_shells() -> Vec<String> {
    use sikemux_process::user_environment::find_executable;
    use std::path::PathBuf;

    let folder = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let system = folder("SystemRoot").map(|root| root.join("System32"));
    let program_files = folder("ProgramFiles");
    let pwsh = find_executable("pwsh").or_else(|| {
        program_files
            .as_ref()
            .map(|folder| folder.join(r"PowerShell\7\pwsh.exe"))
    });
    let powershell = system
        .as_ref()
        .map(|system| system.join(r"WindowsPowerShell\v1.0\powershell.exe"));
    let cmd = folder("ComSpec").or_else(|| system.as_ref().map(|system| system.join("cmd.exe")));
    // Git's own bash, never System32's, which starts WSL.
    let git_bash = find_executable("git")
        .and_then(|git| Some(git.parent()?.parent()?.join(r"bin\bash.exe")))
        .filter(|bash| bash.is_file())
        .or_else(|| program_files.map(|folder| folder.join(r"Git\bin\bash.exe")));
    [pwsh, powershell, cmd, git_bash]
        .into_iter()
        .flatten()
        .filter(|shell| shell.is_file())
        .map(|shell| shell.to_string_lossy().into_owned())
        .collect()
}

#[cfg(all(test, unix))]
#[path = "user_shell_tests.rs"]
mod tests;
