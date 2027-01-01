//! A chat agent's process, talked to one JSON message per line over its
//! standard input and output. Its pipes and pid can be let go of whole, for
//! a core that replaces this one in the same process to take up.

use sikemux_process::command::Stdio;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use sikemux_process::sync::Locked;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::agent_accounts::antigravity::withheld;
use crate::git_guard;
use sikemux_wire::protocol::ChatLaunch;

#[cfg(unix)]
#[path = "process/unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "process/windows.rs"]
mod platform;

pub use platform::{kill_and_reap, AgentRecord, Released};
use platform::{AgentInput, AgentOutput, Exit, Pipes};

/// How much of what the agent printed to its error stream is kept, to say why
/// it stopped.
const STDERR_TAIL: usize = 16 * 1024;
const READ_CHUNK: usize = 64 * 1024;

#[cfg_attr(windows, allow(dead_code))]
enum Input {
    Line(String),
    /// Stop writing once everything before this is written, and give the
    /// pipe back. None when the agent stopped reading.
    Release(oneshot::Sender<Option<AgentInput>>),
}

#[cfg(test)]
pub struct TestInput(mpsc::UnboundedReceiver<Input>);

#[cfg(test)]
impl TestInput {
    pub async fn recv(&mut self) -> Option<Value> {
        match self.0.recv().await? {
            Input::Line(line) => serde_json::from_str(&line).ok(),
            Input::Release(_) => None,
        }
    }
}

/// Writes one message per line to the agent. Clones share the same pipe.
#[derive(Clone)]
pub struct Writer {
    tx: mpsc::UnboundedSender<Input>,
    open: Arc<AtomicBool>,
}

impl Writer {
    #[cfg(test)]
    pub fn test_pipe() -> (Self, TestInput) {
        let (tx, rx) = mpsc::unbounded_channel();
        (
            Self {
                tx,
                open: Arc::new(AtomicBool::new(true)),
            },
            TestInput(rx),
        )
    }

    pub fn send(&self, message: &Value) -> Result<(), String> {
        if !self.open.load(Ordering::Acquire) {
            return Err("The agent is no longer reading its input".to_owned());
        }
        let line = serde_json::to_string(message).map_err(|error| error.to_string())?;
        self.tx
            .send(Input::Line(line))
            .map_err(|_| "The agent is no longer reading its input".to_owned())
    }
}

/// Whether the agent's exit is still this run's to collect.
struct Reaping {
    released: bool,
    #[cfg(unix)]
    active: bool,
}

/// What letting go of the agent needs, which only Mac and Linux do.
#[cfg_attr(windows, allow(dead_code))]
struct HandOver {
    reaping: Arc<Mutex<Reaping>>,
    exited: Arc<watch::Sender<Option<String>>>,
    input: mpsc::UnboundedSender<Input>,
    stop_stderr: Option<oneshot::Sender<()>>,
}

/// The agent's process. Dropping it kills the agent and everything it
/// started, unless it was released.
pub struct Process {
    pid: u32,
    leaf: Option<PathBuf>,
    exit: watch::Receiver<Option<String>>,
    stderr: Arc<Mutex<VecDeque<u8>>>,
    #[cfg_attr(windows, allow(dead_code))]
    hand_over: HandOver,
    stderr_task: JoinHandle<Option<AgentOutput>>,
    released: bool,
    stopped: AtomicBool,
    /// Whether what it writes to its error stream stays out of the chat, since it can name the
    /// account it runs on.
    private: bool,
    /// How long the agent gets to shut down by itself before it is killed.
    grace: Option<Duration>,
}

impl Process {
    /// Starts `launch`'s program with `args` after its own, in the chat's
    /// folder, and answers with the process, its writer and its output lines.
    pub fn spawn(
        launch: &ChatLaunch,
        args: impl IntoIterator<Item = String>,
        env: impl IntoIterator<Item = (String, String)>,
    ) -> Result<(Self, Writer, Lines), String> {
        #[cfg(target_os = "macos")]
        if let Some(refusal) = kept_out_by_macos(&launch.cwd) {
            return Err(refusal);
        }
        git_guard::shim::stand_in_for_heavy(&launch.cwd);
        let extra_env: Vec<(String, String)> = env.into_iter().collect();
        let preserve_browser =
            launch.env.contains_key("BROWSER") || extra_env.iter().any(|(key, _)| key == "BROWSER");
        let mut command =
            sikemux_process::user_environment::agent_command_in_own_cgroup(&launch.program);
        command
            .args(git_guard::shim::arguments(&launch.provider))
            .args(&launch.args)
            .args(args)
            .current_dir(&launch.cwd)
            .envs(sikemux_process::user_shell::login_shell_locale())
            .envs(&launch.env)
            .envs(extra_env)
            .envs(git_guard::shim::environment_for(
                launch.env.get("PATH").map(String::as_str),
                preserve_browser,
            ))
            .envs(git_guard::homes::environment(
                &launch.provider,
                &launch.agent_id,
                false,
                |key| launch.env.get(key).map(String::as_str),
            ))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for name in withheld(&launch.provider, &launch.env) {
            command.env_remove(name);
        }
        if git_guard::identity::note(&launch.cwd) {
            for name in sikemux_process::vars::PERSON_GITHUB_TOKENS {
                command.env_remove(name);
            }
            command.env(sikemux_process::vars::GITHUB_TOKENS_WITHHELD, "1");
        }
        let (pid, pipes, exit) =
            platform::start(&mut command).map_err(|error| match launch.cwd.is_dir() {
                true => format!("{} could not be started: {error}", launch.program.display()),
                false => format!(
                    "the agent's folder {} is gone, so it could not be started there",
                    launch.cwd.display()
                ),
            })?;
        crate::server::callers::started(pid, &launch.agent_id);
        Ok(Self::take_up(
            launch,
            pid,
            pipes,
            exit,
            Vec::new(),
            Vec::new(),
        ))
    }

    fn take_up(
        launch: &ChatLaunch,
        pid: u32,
        pipes: Pipes,
        agent: Exit,
        stderr_tail: Vec<u8>,
        unread: Vec<u8>,
    ) -> (Self, Writer, Lines) {
        let Pipes {
            stdin,
            stdout,
            stderr,
        } = pipes;
        let (input, queue) = mpsc::unbounded_channel();
        let open = Arc::new(AtomicBool::new(true));
        tokio::spawn(write_lines(stdin, queue, open.clone()));

        let tail = Arc::new(Mutex::new(VecDeque::from(stderr_tail)));
        let (stop_stderr, stopped) = oneshot::channel();
        let stderr_task = tokio::spawn(keep_tail(stderr, tail.clone(), stopped));

        let reaping = Arc::new(Mutex::new(Reaping {
            released: false,
            #[cfg(unix)]
            active: true,
        }));
        let (exited, exit) = watch::channel(None);
        let exited = Arc::new(exited);
        // Capture the worker's cgroup leaf while `pid` is guaranteed unreaped so teardown never
        // resolves `/proc/{pid}/cgroup` against a reused PID.
        let leaf = sikemux_process::cgroups::leaf_of(pid);
        tokio::spawn(platform::reap(pid, agent, reaping.clone(), exited.clone()));

        (
            Self {
                pid,
                leaf,
                exit,
                stderr: tail,
                hand_over: HandOver {
                    reaping,
                    exited,
                    input: input.clone(),
                    stop_stderr: Some(stop_stderr),
                },
                stderr_task,
                released: false,
                stopped: AtomicBool::new(false),
                private: !withheld(&launch.provider, &launch.env).is_empty(),
                grace: None,
            },
            Writer { tx: input, open },
            Lines {
                pipe: stdout,
                buffer: unread,
                pos: 0,
                scanned: 0,
                closed: false,
            },
        )
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// A watch handle that resolves once the agent process has been reaped.
    pub fn exit_watch(&self) -> watch::Receiver<Option<String>> {
        self.exit.clone()
    }

    /// When stopped, the agent is asked to quit and only killed if it has not
    /// after `grace`, for an agent that writes what it must keep as it quits.
    pub fn stop_gently(&mut self, grace: Duration) {
        self.grace = Some(grace);
    }

    /// Resolves once the process has exited, with how it ended.
    pub async fn exited(&self) -> String {
        let mut exit = self.exit.clone();
        let status = match exit.wait_for(Option::is_some).await {
            Ok(status) => status.clone().unwrap_or_default(),
            Err(_) => "The agent stopped".to_owned(),
        };
        status
    }

    /// Waits briefly for the process's exit status when stdout closed before reaping finished.
    pub async fn exit_or(&self, fallback: String) -> String {
        const EXIT_GRACE: Duration = Duration::from_secs(2);
        tokio::time::timeout(EXIT_GRACE, self.exited())
            .await
            .unwrap_or(fallback)
    }

    /// Stops the agent and waits until it has exited.
    pub async fn stop(&self) {
        const STOP_WAIT: Duration = Duration::from_secs(5);
        if self.exit.borrow().is_some() {
            // The direct child exited already, but wrapper-spawned descendants (such as
            // `codex.cmd` -> `node.exe` -> `codex.exe` on Windows) may still hold thread locks.
            sikemux_process::terminate_owned_tree(self.pid);
            wait_owned_tree(self.pid, tokio::time::Instant::now() + STOP_WAIT).await;
            if let Some(leaf) = self.leaf.as_deref() {
                sikemux_process::cgroups::kill_leaf(leaf);
            }
            self.stopped.store(true, Ordering::Release);
            return;
        }
        if let Some(grace) = self.grace {
            sikemux_process::terminate_tree(self.pid, false);
            if tokio::time::timeout(grace, self.exited()).await.is_err() {
                kill_group(self.pid);
                let deadline = tokio::time::Instant::now() + STOP_WAIT;
                let _ = tokio::time::timeout_at(deadline, self.exited()).await;
                wait_owned_tree(self.pid, deadline).await;
            } else {
                sikemux_process::terminate_owned_tree(self.pid);
                wait_owned_tree(self.pid, tokio::time::Instant::now() + STOP_WAIT).await;
            }
        } else {
            kill_group(self.pid);
            let deadline = tokio::time::Instant::now() + STOP_WAIT;
            let _ = tokio::time::timeout_at(deadline, self.exited()).await;
            wait_owned_tree(self.pid, deadline).await;
        }
        if let Some(leaf) = self.leaf.as_deref() {
            sikemux_process::cgroups::kill_leaf(leaf);
        }
        self.stopped.store(true, Ordering::Release);
    }

    /// The last lines the agent wrote to its error stream.
    pub fn stderr(&self) -> String {
        strip_ansi(&String::from_utf8_lossy(&self.stderr_bytes()))
            .trim()
            .to_owned()
    }

    fn stderr_bytes(&self) -> Vec<u8> {
        self.stderr.locked().iter().copied().collect()
    }

    /// `error`, with the last lines the agent wrote to its error stream before a blank one. The
    /// source lines a config parse error quotes are left out, since they can hold a secret.
    pub fn start_error(&self, error: String) -> String {
        let error = strip_ansi(&error);
        if self.private {
            return error;
        }
        let stderr = self.stderr();
        let mut said: Vec<&str> = stderr
            .lines()
            .rev()
            .map(str::trim)
            .filter(|line| !quotes_source(line))
            .take_while(|line| !line.is_empty())
            .take(SAID_LINES)
            .collect();
        if said.is_empty() {
            return error;
        }
        said.reverse();
        format!("{error}: {}", said.join(" "))
    }

    /// Why the agent stopped, in words for the chat.
    pub async fn ended(&self) -> String {
        self.start_error(self.exited().await)
    }
}

const SAID_LINES: usize = 4;

fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            Some('[') => {
                chars.next();
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                while let Some(next) = chars.next() {
                    if next == '\u{07}' || (next == '\u{1b}' && chars.peek() == Some(&'\\')) {
                        if next == '\u{1b}' {
                            chars.next();
                        }
                        break;
                    }
                }
            }
            Some(_) => {
                chars.next();
            }
            None => {}
        }
    }
    out
}

/// Whether `line` is one of the numbered source lines a parse error quotes, such as `2 | url = "`.
fn quotes_source(line: &str) -> bool {
    line.trim_start_matches(|c: char| c.is_ascii_digit())
        .trim_start()
        .starts_with('|')
}

impl Drop for Process {
    fn drop(&mut self) {
        self.stderr_task.abort();
        if self.released || self.stopped.load(Ordering::Acquire) {
            return;
        }
        self.resume_reaping();
        let leaf = self.leaf.take();
        if self.exit.borrow().is_some() {
            sikemux_process::terminate_owned_tree(self.pid);
            if let Some(leaf) = leaf {
                sikemux_process::cgroups::kill_leaf(&leaf);
            }
            return;
        }
        let waits = self.grace.zip(tokio::runtime::Handle::try_current().ok());
        let Some((grace, runtime)) = waits else {
            kill_group(self.pid);
            if let Some(leaf) = leaf {
                sikemux_process::cgroups::kill_leaf(&leaf);
            }
            return;
        };
        sikemux_process::terminate_tree(self.pid, false);
        let (pid, mut exit) = (self.pid, self.exit.clone());
        runtime.spawn(async move {
            if tokio::time::timeout(grace, exit.wait_for(Option::is_some))
                .await
                .is_err()
            {
                kill_group(pid);
            } else {
                sikemux_process::terminate_owned_tree(pid);
            }
            // Mop up any detached `start_new_session` descendants that survived the agent's exit.
            if let Some(leaf) = leaf {
                sikemux_process::cgroups::kill_leaf(&leaf);
            }
        });
    }
}

/// The agent leads its own process group, so this reaches the tools and
/// helpers it started as well as the agent itself.
pub fn kill_group(pid: u32) {
    sikemux_process::terminate_tree(pid, true);
}

/// Waits until all processes in a tracked Windows job tree for `pid` have exited, or `deadline`
/// elapses. Instant no-op on Unix.
pub async fn wait_owned_tree(pid: u32, deadline: tokio::time::Instant) {
    const POLL: Duration = Duration::from_millis(15);
    while sikemux_process::owned_tree_running(pid) {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            break;
        }
        tokio::time::sleep(POLL.min(deadline - now)).await;
    }
}

async fn write_lines(
    mut pipe: AgentInput,
    mut queue: mpsc::UnboundedReceiver<Input>,
    open: Arc<AtomicBool>,
) {
    while let Some(input) = queue.recv().await {
        match input {
            Input::Line(mut line) => {
                if !open.load(Ordering::Acquire) {
                    continue;
                }
                line.push('\n');
                if let Err(error) = pipe.write_all(line.as_bytes()).await {
                    eprintln!("sikemux: agent stdin write failed: {error}");
                    open.store(false, Ordering::Release);
                }
            }
            Input::Release(reply) => {
                let _ = reply.send(open.load(Ordering::Acquire).then_some(pipe));
                return;
            }
        }
    }
}

async fn keep_tail(
    mut pipe: AgentOutput,
    tail: Arc<Mutex<VecDeque<u8>>>,
    mut stop: oneshot::Receiver<()>,
) -> Option<AgentOutput> {
    let mut buffer = [0u8; 4096];
    loop {
        tokio::select! {
            stopped = &mut stop => return stopped.ok().map(|()| pipe),
            read = pipe.read(&mut buffer) => match read {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    let mut kept = tail.locked();
                    kept.extend(buffer.get(..read).unwrap_or_default());
                    let excess = kept.len().saturating_sub(STDERR_TAIL);
                    kept.drain(..excess);
                }
            },
        }
    }
    stop.await.ok().map(|()| pipe)
}

/// The agent runs as Sikemux Core in macOS's privacy settings, so a folder macOS keeps it out
/// of, such as Desktop, Documents or Downloads, stops it before its first message.
#[cfg(target_os = "macos")]
fn kept_out_by_macos(folder: &std::path::Path) -> Option<String> {
    let refused = std::fs::read_dir(folder).err()?.raw_os_error() == Some(libc::EPERM);
    refused.then(|| {
        format!(
            "macOS does not let Sikemux read {}. Turn on Sikemux Core in System Settings > \
             Privacy & Security > Files and Folders, or add it under Full Disk Access, then \
             start the chat again. If it is already on, run `sikemux restart` in a terminal.",
            folder.display()
        )
    })
}

fn exit_words(code: Option<i32>) -> String {
    match code {
        Some(0) => "The agent exited".to_owned(),
        Some(code) => format!("The agent exited with status {code}"),
        None => "The agent was stopped by a signal".to_owned(),
    }
}

/// The agent's output, one JSON message per line. What has been read but not
/// yet made a whole line is kept here, so a read given up part way loses
/// nothing and a release hands it on.
pub struct Lines {
    pipe: AgentOutput,
    buffer: Vec<u8>,
    pos: usize,
    /// How far into `buffer` holds no line break.
    scanned: usize,
    closed: bool,
}

impl Lines {
    fn take_line(&mut self) -> Option<&[u8]> {
        let found = self
            .buffer
            .get(self.scanned..)
            .and_then(|unscanned| unscanned.iter().position(|byte| *byte == b'\n'));
        match found {
            Some(at) => {
                let start = self.pos;
                let end = self.scanned + at;
                self.pos = end + 1;
                self.scanned = self.pos;
                self.buffer.get(start..end)
            }
            None if self.closed && self.pos < self.buffer.len() => {
                let start = self.pos;
                let end = self.buffer.len();
                self.pos = end;
                self.scanned = end;
                self.buffer.get(start..end)
            }
            None => {
                self.scanned = self.buffer.len();
                None
            }
        }
    }

    fn compact(&mut self) {
        if self.pos == 0 {
            return;
        }
        if self.pos >= self.buffer.len() {
            self.buffer.clear();
            self.pos = 0;
            self.scanned = 0;
            if self.buffer.capacity() > 4 * READ_CHUNK {
                self.buffer.shrink_to(READ_CHUNK);
            }
        } else {
            let remaining = self.buffer.len() - self.pos;
            self.buffer.copy_within(self.pos.., 0);
            self.buffer.truncate(remaining);
            self.scanned -= self.pos;
            self.pos = 0;
        }
    }

    #[cfg(unix)]
    pub(super) fn into_parts(mut self) -> (AgentOutput, Vec<u8>) {
        self.compact();
        (self.pipe, self.buffer)
    }

    /// The next message, skipping lines that are not one, with what is wrong
    /// with them. None once the agent's output has closed.
    pub async fn next<M: DeserializeOwned>(&mut self) -> Option<M> {
        self.next_with(|line| match serde_json::from_slice(line) {
            Ok(message) => Some(message),
            Err(error) => {
                eprintln!(
                    "sikemux core: an agent wrote a line Sikemux cannot read ({error}): {}",
                    String::from_utf8_lossy(line)
                        .chars()
                        .take(200)
                        .collect::<String>()
                );
                None
            }
        })
        .await
    }

    pub(super) async fn next_with<M>(&mut self, parse: impl Fn(&[u8]) -> Option<M>) -> Option<M> {
        loop {
            while let Some(line) = self.take_line() {
                let trimmed = line.trim_ascii();
                if trimmed.is_empty() {
                    continue;
                }
                if let Some(message) = parse(trimmed) {
                    return Some(message);
                }
            }
            if self.closed {
                self.compact();
                return None;
            }
            self.compact();
            self.buffer.reserve(READ_CHUNK);
            if let Ok(0) | Err(_) = self.pipe.read_buf(&mut self.buffer).await {
                self.closed = true;
            }
        }
    }
}

/// What reads an agent's output, one message at a time.
pub trait Reads: Send + 'static {
    /// Something the chat's side hands the reader to act on between messages.
    type Nudge: Send + 'static;
    /// What each line of the agent's output is read as.
    type Message: DeserializeOwned;

    fn message(&mut self, message: Self::Message);

    fn nudged(&mut self, _nudge: Self::Nudge) {}

    /// The agent's output closed.
    fn closed(&mut self);
}

/// A task reading an agent's output, which can be stopped between messages
/// to have the reader and the output back.
pub struct Reading<R> {
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<Option<(R, Lines)>>,
}

impl<R: Reads> Reading<R> {
    pub fn start(mut reader: R, mut lines: Lines) -> (Self, mpsc::UnboundedSender<R::Nudge>) {
        let (nudge, mut nudges) = mpsc::unbounded_channel();
        let (stop, mut stopped) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = &mut stopped => return Some((reader, lines)),
                    Some(nudge) = nudges.recv() => reader.nudged(nudge),
                    message = lines.next() => match message {
                        Some(message) => reader.message(message),
                        None => break,
                    },
                }
            }
            reader.closed();
            None
        });
        (
            Self {
                stop: Some(stop),
                task,
            },
            nudge,
        )
    }

    /// Stops reading after the message being read now, answering with the
    /// reader and what is still to be read. None once the output has closed.
    pub async fn stop(mut self) -> Option<(R, Lines)> {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        (&mut self.task).await.ok().flatten()
    }
}

impl<R> Drop for Reading<R> {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Lets go of an agent without stopping it: stops reading it, turns what the
/// reader leaves into `state`, and hands the process over. On failure the agent
/// is stopped. `name` says who stopped, should its output already have closed.
pub async fn hand_over<R: Reads, State: Serialize>(
    process: Process,
    reading: Reading<R>,
    name: &str,
    state: impl FnOnce(R) -> State + Send,
) -> Result<(Value, Released), String> {
    let (reader, lines) = reading
        .stop()
        .await
        .ok_or_else(|| format!("{name} stopped"))?;
    let state = serde_json::to_value(state(reader)).map_err(|error| error.to_string())?;
    let released = process.release(lines).await?;
    Ok((state, released))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn writer_reports_error_after_stdin_pipe_breaks() {
        let (stdin, reader) = tokio::net::unix::pipe::pipe().expect("unix pipe");
        drop(reader);
        let (tx, rx) = mpsc::unbounded_channel();
        let open = Arc::new(AtomicBool::new(true));
        let task = tokio::spawn(write_lines(stdin, rx, open.clone()));
        let writer = Writer {
            tx,
            open: open.clone(),
        };

        // First write triggers EPIPE inside `write_lines` and closes `open`.
        let _ = writer.send(&serde_json::json!({ "type": "user", "text": "first" }));
        tokio::time::timeout(Duration::from_secs(2), async {
            while open.load(Ordering::Acquire) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("broken stdin pipe should mark writer closed");

        let error = writer
            .send(&serde_json::json!({ "type": "user", "text": "second" }))
            .expect_err("subsequent send must fail instead of silently discarding");
        assert!(
            error.contains("no longer reading its input"),
            "unexpected error: {error}"
        );

        drop(writer);
        let _ = task.await;
    }

    #[test]
    fn strip_ansi_cleans_colored_stderr_logs() {
        let raw = "\x1b[2m2026-12-26T23:26:33.481290Z\x1b[0m \x1b[31mERROR\x1b[0m \x1b[2mcodex_core::session::session\x1b[0m: failed to initialize thread persistence: thread-store conflict";
        assert_eq!(
            strip_ansi(raw),
            "2026-12-26T23:26:33.481290Z ERROR codex_core::session::session: failed to initialize thread persistence: thread-store conflict"
        );
    }

    #[tokio::test]
    async fn start_error_strips_ansi_from_stderr_and_message() {
        let dir = tempfile::tempdir().unwrap();
        let launch = ChatLaunch {
            agent_id: "agent-ansi".into(),
            provider: "codex".into(),
            program: std::path::PathBuf::from("/bin/sh"),
            args: vec![
                "-c".into(),
                "printf '\\033[2m2026-12-26Z\\033[0m \\033[31mERROR\\033[0m: thread-store conflict\\n' >&2; exit 1".into(),
            ],
            cwd: dir.path().to_path_buf(),
            env: std::collections::BTreeMap::new(),
            mcp_servers: Vec::new(),
            resume_id: None,
            permission_mode: crate::launch::PermissionMode::Auto,
            model: None,
            model_provider: None,
            effort: None,
            account: None,
            fallbacks: Vec::new(),
        };
        let (process, _writer, _lines) = Process::spawn(&launch, [], []).unwrap();
        let _ = process.exited().await;
        tokio::time::timeout(Duration::from_secs(2), async {
            while process.stderr().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("stderr should arrive");

        let formatted =
            process.start_error("\x1b[31mthread already has an active writer\x1b[0m".into());
        assert!(!formatted.contains('\x1b'), "ANSI leaked: {formatted:?}");
        assert!(formatted.contains("thread already has an active writer"));
        assert!(formatted.contains("2026-12-26Z ERROR: thread-store conflict"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn exit_watch_resolves_when_dropped_process_exits() {
        let dir = tempfile::tempdir().unwrap();
        let launch = ChatLaunch {
            agent_id: "agent-exit-watch".into(),
            provider: "codex".into(),
            program: std::path::PathBuf::from("/bin/sh"),
            args: vec!["-c".into(), "sleep 60".into()],
            cwd: dir.path().to_path_buf(),
            env: std::collections::BTreeMap::new(),
            mcp_servers: Vec::new(),
            resume_id: None,
            permission_mode: crate::launch::PermissionMode::Auto,
            model: None,
            model_provider: None,
            effort: None,
            account: None,
            fallbacks: Vec::new(),
        };
        let (process, _writer, _lines) = Process::spawn(&launch, [], []).unwrap();
        let mut exit = process.exit_watch();
        assert!(exit.borrow().is_none());

        drop(process);
        let status = tokio::time::timeout(Duration::from_secs(2), exit.wait_for(Option::is_some))
            .await
            .expect("exit watch should resolve once dropped process is reaped")
            .expect("watch channel should stay open until reap sends status");
        assert!(status.is_some());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failed_release_keeps_exit_watch_wired_until_reap() {
        let dir = tempfile::tempdir().unwrap();
        let launch = ChatLaunch {
            agent_id: "agent-release-fail".into(),
            provider: "codex".into(),
            program: std::path::PathBuf::from("/bin/sh"),
            args: vec!["-c".into(), "sleep 60".into()],
            cwd: dir.path().to_path_buf(),
            env: std::collections::BTreeMap::new(),
            mcp_servers: Vec::new(),
            resume_id: None,
            permission_mode: crate::launch::PermissionMode::Auto,
            model: None,
            model_provider: None,
            effort: None,
            account: None,
            fallbacks: Vec::new(),
        };
        let (process, _writer, lines) = Process::spawn(&launch, [], []).unwrap();
        let mut exit = process.exit_watch();
        let reaping = process.hand_over.reaping.clone();

        // Force the original reap task to observe `released == true` and return before release fails.
        reaping.locked().released = true;
        let _ = sikemux_process::user_environment::command("/bin/true").status();
        tokio::time::timeout(Duration::from_secs(2), async {
            while reaping.locked().active {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("original reap task should exit once released");

        // Abort stderr_task so `Process::release` takes the `unrelease()` error path.
        process.stderr_task.abort();
        let err = process
            .release(lines)
            .await
            .err()
            .expect("aborted stderr task should fail release");
        assert!(err.contains("closed its input"), "unexpected error: {err}");

        let status = tokio::time::timeout(Duration::from_secs(2), exit.wait_for(Option::is_some))
            .await
            .expect("exit watch should resolve once failed release kills and reaps process")
            .expect("watch channel must remain connected across unrelease");
        assert!(status.is_some());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancelled_release_drop_resumes_reaping_on_existing_exit_watch() {
        let dir = tempfile::tempdir().unwrap();
        let launch = ChatLaunch {
            agent_id: "agent-release-cancel".into(),
            provider: "codex".into(),
            program: std::path::PathBuf::from("/bin/sh"),
            args: vec!["-c".into(), "sleep 60".into()],
            cwd: dir.path().to_path_buf(),
            env: std::collections::BTreeMap::new(),
            mcp_servers: Vec::new(),
            resume_id: None,
            permission_mode: crate::launch::PermissionMode::Auto,
            model: None,
            model_provider: None,
            effort: None,
            account: None,
            fallbacks: Vec::new(),
        };
        let (process, _writer, _lines) = Process::spawn(&launch, [], []).unwrap();
        let mut exit = process.exit_watch();
        let reaping = process.hand_over.reaping.clone();

        // Simulate `Process::release` timing out / being aborted after setting `reaping.released`.
        reaping.locked().released = true;
        let _ = sikemux_process::user_environment::command("/bin/true").status();
        tokio::time::timeout(Duration::from_secs(2), async {
            while reaping.locked().active {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("original reap task should exit once released");

        drop(process);
        let status = tokio::time::timeout(Duration::from_secs(2), exit.wait_for(Option::is_some))
            .await
            .expect("exit watch should resolve once dropped process is reaped")
            .expect("watch channel must remain connected when drop resumes reaping");
        assert!(status.is_some());
    }
}
