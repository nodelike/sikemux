#![cfg(unix)]
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::string_slice,
    clippy::panic,
    reason = "a failing test helper is meant to panic"
)]

//! A core replacing itself with another binary in the same process. These run
//! the standalone core binary, since the core under test has to `exec`.

mod folded;

use sikemux_process::command::{Child, Stdio};
use sikemux_wire::protocol::ask;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use folded::Folded;
use serde_json::{json, Value};
use sikemux_client::client::{ClientEvent, CoreClient};
use sikemux_core::build::BUILD_ID_OVERRIDE_ENV;
use sikemux_core::cli::auth::new_nonce;
use sikemux_core::cli::protocol::{
    CliClientCommand, CliClientHello, CliEndpointDescriptor, CliServerResponse, HarnessRequest,
    CLI_PROTOCOL_VERSION,
};
use sikemux_core::client::{await_deferred_upgrade, await_upgrade, frozen_request, probe};
use sikemux_core::frozen::{
    FrozenReply, FrozenRequest, UpgradeInfo, READS_FORMATS, UPGRADE_INFO_ARG,
};
use sikemux_grid::{decode_frame, Screen};
use sikemux_view::chat::{PermissionKind, StopReason};
use sikemux_wire::protocol::{
    BuildIdentity, ChatAttachment, ChatLaunch, ChatMark, Event, LaunchIdentity, PermissionMode,
    SessionId, SpawnTarget, StreamId, TerminalSpawn,
};
use tokio::sync::mpsc::UnboundedReceiver;

const CORE: &str = env!("CARGO_BIN_EXE_sikemux-core");
const WAIT: Duration = Duration::from_secs(30);
/// A hand-over starts a new core and every chat's agent again, which takes this long at load 40.
const UPDATE_WAIT: Duration = Duration::from_secs(120);
/// How long a forced update waits for a starting chat, short so the tests need not wait out a released core's.
const HANDOVER_SETTLE: Duration = Duration::from_millis(500);
/// How long an update nobody forced waits for its chats, short for the same reason.
const UPDATE_PATIENCE: Duration = Duration::from_secs(5);

struct CoreProcess {
    child: Child,
    dir: tempfile::TempDir,
    socket: PathBuf,
    endpoint: PathBuf,
    project: PathBuf,
}

impl CoreProcess {
    fn start(build: &str) -> Self {
        Self::start_from(Path::new(CORE), build)
    }

    fn start_from(program: &Path, build: &str) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let socket = dir.path().join("core.sock");
        let endpoint = dir.path().join("cli.json");
        let project = sikemux_process::files::real_path(dir.path())
            .expect("canonical")
            .join("project");
        std::fs::create_dir(&project).expect("project");
        let child = Self::spawn(program, dir.path(), &socket, &endpoint, build);
        let mut core = Self {
            child,
            dir,
            socket,
            endpoint,
            project,
        };
        core.until_answering();
        core
    }

    fn spawn(program: &Path, dir: &Path, socket: &Path, endpoint: &Path, build: &str) -> Child {
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("core.log"))
            .expect("log");
        sikemux_process::user_environment::command(program)
            .arg("core")
            .arg("--socket")
            .arg(socket)
            .arg("--cli-endpoint")
            .arg(endpoint)
            .arg("--data-dir")
            .arg(dir.join("data"))
            .arg("--idle-exit-secs")
            .arg("600")
            .arg("--handover-settle-ms")
            .arg(HANDOVER_SETTLE.as_millis().to_string())
            .arg("--update-patience-ms")
            .arg(UPDATE_PATIENCE.as_millis().to_string())
            .env(BUILD_ID_OVERRIDE_ENV, build)
            .env(sikemux_process::vars::AGENT_SEARCH, "path")
            .env("HOME", dir.join("home"))
            .env("SHELL", "/bin/sh")
            .env("PATH", "/usr/bin:/bin")
            .env("PS1", "$ ")
            .env_remove("ENV")
            .env_remove("SIKEMUX_SHELL")
            .stdin(Stdio::null())
            .stdout(log.try_clone().expect("log"))
            .stderr(log)
            .spawn()
            .expect("start the core")
    }

    fn until_answering(&mut self) {
        let deadline = Instant::now() + WAIT;
        loop {
            let answer = probe(&self.socket, Duration::from_secs(1));
            if answer.is_ok() && self.endpoint.exists() {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the core never answered: {answer:?}, tools ready: {}, ended: {:?}\n{}",
                self.endpoint.exists(),
                self.child.try_wait(),
                self.log()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Kills the core with no warning, as a crash does, and starts another on
    /// the same socket and data folder, as launchd or the app would.
    fn crash_and_start_again(&mut self) {
        self.child.kill().expect("kill the core");
        self.child.wait().expect("reap the core");
        self.child = Self::spawn(
            Path::new(CORE),
            self.dir.path(),
            &self.socket,
            &self.endpoint,
            "first",
        );
        self.until_answering();
    }

    /// Waits for `files` of the core's own files inside `place` (a file or folder in the data
    /// folder) to hold `text`, since a crash loses what it has not written down yet.
    async fn until_written_in(&self, place: &str, files: usize, text: &str) {
        fn holding(path: &Path, text: &str) -> usize {
            // The folder also holds links to the core's binary, which takes seconds to read.
            match std::fs::symlink_metadata(path) {
                Ok(kind) if kind.is_dir() => std::fs::read_dir(path)
                    .map(|entries| {
                        // A name starting with a dot is a file still being written.
                        entries
                            .flatten()
                            .filter(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
                            .map(|entry| holding(&entry.path(), text))
                            .sum()
                    })
                    .unwrap_or(0),
                Ok(kind) if kind.is_file() => {
                    let bytes = std::fs::read(path).unwrap_or_default();
                    usize::from(String::from_utf8_lossy(&bytes).contains(text))
                }
                _ => 0,
            }
        }
        let data = self.dir.path().join("data").join(place);
        let deadline = Instant::now() + WAIT;
        while holding(&data, text) < files {
            assert!(
                Instant::now() < deadline,
                "the core never wrote down {text}\n{}",
                self.log()
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Waits for the core's log to hold `text`. A thread of the core's copies each line into
    /// the log after it is written, so an answer can arrive before the line it follows.
    async fn until_logged(&self, text: &str) {
        let deadline = Instant::now() + WAIT;
        while !self.log().contains(text) {
            assert!(
                Instant::now() < deadline,
                "the core never logged {text}\n{}",
                self.log()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("core.log")).unwrap_or_default()
    }

    /// A script that runs the same core binary as another build, after
    /// `before`, which sees the core's arguments.
    fn binary(&self, name: &str, build: &str, before: &str) -> PathBuf {
        let path = self.dir.path().join(name);
        std::fs::write(
            &path,
            format!(
                "#!/bin/sh\n{before}\n{BUILD_ID_OVERRIDE_ENV}='{build}' exec '{CORE}' \"$@\"\n"
            ),
        )
        .expect("write the binary");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        path
    }

    async fn frozen(&self, request: FrozenRequest) -> FrozenReply {
        let socket = self.socket.clone();
        tokio::task::spawn_blocking(move || frozen_request(&socket, &request, WAIT))
            .await
            .expect("join")
            .expect("the core answered")
    }

    async fn upgrade(&self, binary: &Path, from: &str) -> BuildIdentity {
        let reply = self
            .frozen(FrozenRequest::Upgrade {
                binary: binary.to_path_buf(),
                force: false,
            })
            .await;
        assert_eq!(reply, FrozenReply::Accepted, "{}", self.log());
        let socket = self.socket.clone();
        let pid = self.pid();
        let old = BuildIdentity {
            version: env!("CARGO_PKG_VERSION").into(),
            commit: from.into(),
            built_at: 0,
            source: from.into(),
        };
        let hello = tokio::task::spawn_blocking(move || {
            await_upgrade(&socket, pid, Some(&old), UPDATE_WAIT)
        })
        .await
        .expect("join")
        .unwrap_or_else(|error| panic!("{error}\n{}", self.log()));
        assert_eq!(hello.pid, self.pid());
        hello.build
    }
}

impl Drop for CoreProcess {
    fn drop(&mut self) {
        let _ = frozen_request(
            &self.socket,
            &FrozenRequest::StopEverything,
            Duration::from_secs(5),
        );
        let deadline = Instant::now() + WAIT;
        while self.child.try_wait().ok().flatten().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

struct Stream {
    events: UnboundedReceiver<ClientEvent>,
    /// What each attached session shows now.
    output: HashMap<SessionId, Vec<u8>>,
    screens: HashMap<StreamId, (SessionId, Screen)>,
    exits: HashMap<SessionId, Option<u32>>,
}

fn screen_of(frame: &[u8]) -> Screen {
    let mut screen = Screen::default();
    screen.apply(decode_frame(frame).expect("a frame"));
    screen
}

impl Stream {
    async fn attach(&mut self, client: &CoreClient, id: SessionId) {
        let attached = client.attach(id).await.expect("attach");
        let screen = screen_of(&attached.frame);
        client.ack(attached.stream, screen.header.frame);
        self.output.insert(id, screen.text().into_bytes());
        self.screens.insert(attached.stream, (id, screen));
    }

    async fn pump(&mut self, client: &CoreClient) {
        let event = tokio::time::timeout(WAIT, self.events.recv())
            .await
            .expect("timed out waiting for the core")
            .expect("the core disconnected");
        match event {
            ClientEvent::Grid { stream, frame } => {
                if let Some((id, screen)) = self.screens.get_mut(&stream) {
                    screen.apply(decode_frame(&frame).expect("a frame"));
                    client.ack(stream, screen.header.frame);
                    self.output.insert(*id, screen.text().into_bytes());
                }
            }
            ClientEvent::Event(Event::Exited { id, code, .. }) => {
                self.exits.insert(id, code);
            }
            _ => {}
        }
    }

    async fn until_output(&mut self, client: &CoreClient, id: SessionId, needle: &str) {
        while !String::from_utf8_lossy(self.output.get(&id).map(Vec::as_slice).unwrap_or_default())
            .contains(needle)
        {
            self.pump(client).await;
        }
    }

    async fn until_exit(&mut self, client: &CoreClient, id: SessionId) -> Option<u32> {
        loop {
            if let Some(code) = self.exits.get(&id) {
                return *code;
            }
            self.pump(client).await;
        }
    }
}

async fn connect(core: &CoreProcess) -> (CoreClient, Stream) {
    let (client, events) = CoreClient::connect(&core.socket).await.expect("connect");
    (
        client,
        Stream {
            events,
            output: HashMap::new(),
            screens: HashMap::new(),
            exits: HashMap::new(),
        },
    )
}

async fn spawn_shell(client: &CoreClient) -> SessionId {
    client
        .spawn(
            LaunchIdentity::default(),
            SpawnTarget::Terminal(TerminalSpawn {
                cols: 80,
                rows: 24,
                ..TerminalSpawn::default()
            }),
        )
        .await
        .expect("spawn a shell")
}

fn descriptor(endpoint: &Path) -> CliEndpointDescriptor {
    serde_json::from_slice(&std::fs::read(endpoint).expect("endpoint file")).expect("endpoint")
}

fn send(reader: &mut BufReader<TcpStream>, message: &impl serde::Serialize) {
    let mut line = serde_json::to_vec(message).expect("encode");
    line.push(b'\n');
    reader.get_mut().write_all(&line).expect("send");
}

fn receive(reader: &mut BufReader<TcpStream>) -> CliServerResponse {
    let mut line = Vec::new();
    reader
        .by_ref()
        .take(8 * 1024 * 1024)
        .read_until(b'\n', &mut line)
        .expect("receive");
    serde_json::from_slice(&line).expect("readable answer")
}

fn tool(endpoint: &Path, project: &Path, method: &str, params: Value) -> Result<Value, String> {
    let descriptor = descriptor(endpoint);
    let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, descriptor.port)).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(70)))
        .expect("timeout");
    let mut reader = BufReader::new(stream);
    send(
        &mut reader,
        &CliClientHello::Hello {
            protocol: CLI_PROTOCOL_VERSION,
            nonce: new_nonce(),
        },
    );
    assert!(matches!(
        receive(&mut reader),
        CliServerResponse::Hello { .. }
    ));
    send(
        &mut reader,
        &CliClientCommand::Harness {
            protocol: CLI_PROTOCOL_VERSION,
            token: descriptor.token,
            request: HarnessRequest {
                id: uuid::Uuid::new_v4().to_string(),
                project: project.to_string_lossy().into_owned(),
                agent_id: Some("agent-1".into()),
                method: method.into(),
                params,
            },
        },
    );
    match receive(&mut reader) {
        CliServerResponse::Result { value } => Ok(value),
        CliServerResponse::Error { message } => Err(message),
        other => panic!("unexpected answer: {other:?}"),
    }
}

async fn call(core: &CoreProcess, method: &str, params: Value) -> Result<Value, String> {
    let (endpoint, project, method) = (
        core.endpoint.clone(),
        core.project.clone(),
        method.to_owned(),
    );
    tokio::task::spawn_blocking(move || tool(&endpoint, &project, &method, params))
        .await
        .expect("tool call")
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upgrade_keeps_every_session_and_the_harness() {
    let core = CoreProcess::start("first");
    let pid = core.pid();

    let (client, mut stream) = connect(&core).await;
    let shell = spawn_shell(&client).await;
    stream.attach(&client, shell).await;
    client
        .write(shell, b"echo before-$((6*7))\r")
        .await
        .expect("write");
    stream.until_output(&client, shell, "before-42").await;

    let running = call(
        &core,
        "process.start",
        json!({ "command": "printf 'task-out\\n'; sleep 30", "idempotencyKey": "keep", "readyWhen": "task-out" }),
    )
    .await
    .expect("start a task");
    assert_eq!(running["ready"], true, "{running}");
    let running_id = running["executionId"].as_str().expect("id").to_owned();
    let finished = call(
        &core,
        "process.start",
        json!({ "command": "printf 'done-out\\n'; exit 3", "idempotencyKey": "done" }),
    )
    .await
    .expect("start a task that ends");
    let finished_id = finished["executionId"].as_str().expect("id").to_owned();
    let deadline = Instant::now() + WAIT;
    while call(&core, "process.read", json!({ "executionId": finished_id }))
        .await
        .expect("read")["exitCode"]
        != 3
    {
        assert!(Instant::now() < deadline, "the task never ended");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let cursor = call(&core, "workspace.inspect", json!({}))
        .await
        .expect("inspect")["cursor"]
        .as_str()
        .expect("cursor")
        .to_owned();
    let before = client.ask(ask::List).await.expect("list");
    let shell_pid = before
        .iter()
        .find(|session| session.id == shell)
        .and_then(|session| session.pid)
        .expect("shell pid");
    let endpoint_file = std::fs::read(&core.endpoint).expect("endpoint file");

    let build = core
        .upgrade(&core.binary("second-build", "second", ""), "first")
        .await;
    assert_eq!(build.commit, "second");
    assert!(core.child.id() == pid && alive(pid));
    assert!(alive(shell_pid), "the shell died in the update");

    let (client, mut stream) = connect(&core).await;
    let after = client.ask(ask::List).await.expect("list");
    assert_eq!(
        after
            .iter()
            .map(|session| (
                session.id,
                session.pid,
                session.running,
                session.exit.clone()
            ))
            .collect::<Vec<_>>(),
        before
            .iter()
            .map(|session| (
                session.id,
                session.pid,
                session.running,
                session.exit.clone()
            ))
            .collect::<Vec<_>>()
    );
    let attached = client.attach(shell).await.expect("attach after the update");
    let text = screen_of(&attached.frame).text();
    assert!(text.contains("before-42"), "{text:?}");
    client
        .ask(ask::Detach {
            stream: attached.stream,
        })
        .await
        .expect("detach");
    stream.attach(&client, shell).await;
    client
        .write(shell, b"echo after-$((6*7))\r")
        .await
        .expect("write");
    stream.until_output(&client, shell, "after-42").await;

    let running_pty = after
        .iter()
        .find(|session| session.task_execution_id.as_deref() == Some(running_id.as_str()))
        .expect("the running task")
        .id;
    let text = client
        .ask(ask::TerminalText {
            id: running_pty,
            range: None,
        })
        .await
        .expect("task output");
    assert!(text.contains("task-out"));

    assert_eq!(
        descriptor(&core.endpoint),
        serde_json::from_slice(&endpoint_file).expect("old endpoint")
    );
    assert_eq!(
        std::fs::read(&core.endpoint).expect("endpoint"),
        endpoint_file
    );
    let read = call(
        &core,
        "process.read",
        json!({ "executionId": running_id, "plain": true }),
    )
    .await
    .expect("read after the update");
    assert!(read["output"]
        .as_str()
        .expect("output")
        .contains("task-out"));
    assert_eq!(read["status"], "running");
    let ended = call(
        &core,
        "process.read",
        json!({ "executionId": finished_id, "plain": true }),
    )
    .await
    .expect("read the ended task");
    assert_eq!(ended["exitCode"], 3);
    assert!(ended["output"]
        .as_str()
        .expect("output")
        .contains("done-out"));
    let again = call(
        &core,
        "process.start",
        json!({ "command": "printf 'task-out\\n'; sleep 30", "idempotencyKey": "keep" }),
    )
    .await
    .expect("the key still names its run");
    assert_eq!(again["executionId"], running_id.as_str());
    let events = call(
        &core,
        "events.wait",
        json!({ "cursor": cursor, "timeoutMs": 0 }),
    )
    .await
    .expect("an old cursor still works");
    assert_eq!(events["truncated"], false, "{events}");
    let resumed_at: u64 = events["cursor"]
        .as_str()
        .expect("cursor")
        .parse()
        .expect("number");
    assert!(
        resumed_at >= cursor.parse::<u64>().expect("number"),
        "{events}"
    );
    let history = call(
        &core,
        "events.wait",
        json!({ "cursor": "0", "timeoutMs": 0, "executionId": running_id }),
    )
    .await
    .expect("history");
    assert_eq!(history["events"][1]["kind"], "process.running");

    client.write(shell, b"exit 5\r").await.expect("write");
    assert_eq!(stream.until_exit(&client, shell).await, Some(5));
    core.until_logged("took over from").await;
    let prefix = format!("sikemux-core-handover-{pid}-");
    let left: Vec<_> = std::fs::read_dir(std::env::temp_dir())
        .expect("temp dir")
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .collect();
    assert!(left.is_empty(), "the hand-over was left behind: {left:?}");
}

/// On nexus, `sikemux restart` after pacman replaced the core's binary failed with
/// "/usr/lib/sikemux/sikemux-host (deleted) cannot be read".
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn a_restart_after_the_binary_was_replaced_runs_the_new_file() {
    use std::os::unix::fs::MetadataExt;
    let installed = tempfile::tempdir().expect("temp dir");
    let binary = installed.path().join("sikemux-host");
    std::fs::copy(CORE, &binary).expect("install the core");
    let core = CoreProcess::start_from(&binary, "first");
    let update = installed.path().join("sikemux-host.new");
    std::fs::copy(CORE, &update).expect("download the update");
    std::fs::rename(&update, &binary).expect("replace the core");
    let exe = format!("/proc/{}/exe", core.pid());
    assert!(std::fs::read_link(&exe)
        .expect("exe")
        .to_string_lossy()
        .ends_with(" (deleted)"));

    let socket = core.socket.clone();
    let restart =
        tokio::task::spawn_blocking(move || sikemux_core::client::restart(&socket, UPDATE_WAIT))
            .await
            .expect("join")
            .unwrap_or_else(|error| panic!("{error}\n{}", core.log()));
    assert!(
        matches!(restart, sikemux_core::client::Restart::Done { pid } if pid == core.pid()),
        "{}",
        core.log()
    );
    assert_eq!(std::fs::read_link(&exe).expect("exe"), binary);
    assert_eq!(
        std::fs::metadata(&exe).expect("exe").ino(),
        std::fs::metadata(&binary).expect("binary").ino()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upgrade_is_refused_for_a_binary_that_cannot_take_over() {
    let core = CoreProcess::start("first");
    let refusal = |reply: FrozenReply| match reply {
        FrozenReply::Refused { message } => message,
        other => panic!("{other:?}"),
    };
    let plain = core.dir.path().join("plain");
    std::fs::write(&plain, "not a program").expect("write");
    let cases = [
        (plain.clone(), "not an executable"),
        (core.dir.path().join("missing"), "cannot be read"),
        (PathBuf::from("relative/core"), "not an absolute path"),
        (PathBuf::from(CORE), "already runs"),
        (
            core.binary("chatty", "other", "echo nonsense; exit 0"),
            "unreadable",
        ),
    ];
    for (binary, expected) in cases {
        let message = refusal(
            core.frozen(FrozenRequest::Upgrade {
                binary,
                force: false,
            })
            .await,
        );
        assert!(message.contains(expected), "{message}");
    }
    let hello = probe(&core.socket, WAIT).expect("still serving");
    assert_eq!(hello.pid, core.pid());
    assert_eq!(hello.build.commit, "first");

    let (client, _stream) = connect(&core).await;
    let shell = spawn_shell(&client).await;
    let shell_pid = client
        .ask(ask::List)
        .await
        .expect("list")
        .into_iter()
        .find(|session| session.id == shell)
        .and_then(|session| session.pid)
        .expect("pid");
    assert_eq!(
        core.frozen(FrozenRequest::StopEverything).await,
        FrozenReply::Accepted
    );
    let deadline = Instant::now() + WAIT;
    while alive(shell_pid) {
        assert!(
            Instant::now() < deadline,
            "stopping everything left the shell"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Two installed builds once moved one core back and forth between them every few seconds,
/// each app pulling it to its own build, the older one included.
#[tokio::test(flavor = "multi_thread")]
async fn an_upgrade_to_an_older_release_is_refused() {
    let core = CoreProcess::start("newer");
    let older = UpgradeInfo {
        version: "0.0.1".into(),
        commit: "older".into(),
        built_at: 0,
        source: "older".into(),
        resume_format: READS_FORMATS[0],
        reads_formats: READS_FORMATS.to_vec(),
    };
    let info = serde_json::to_string(&older).expect("json");
    let binary = core.binary(
        "older",
        "older",
        &format!("[ \"$2\" = '{UPGRADE_INFO_ARG}' ] && {{ printf '%s' '{info}'; exit 0; }}"),
    );
    let reply = core
        .frozen(FrozenRequest::Upgrade {
            binary,
            force: false,
        })
        .await;
    let FrozenReply::Refused { message } = reply else {
        panic!("{reply:?}\n{}", core.log());
    };
    assert!(
        message.contains("a newer Sikemux is already running"),
        "{message}"
    );
    core.until_logged("not handing over").await;
    let hello = probe(&core.socket, WAIT).expect("still serving");
    assert_eq!(hello.pid, core.pid());
    assert_eq!(hello.build.commit, "newer");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_damaged_hand_over_keeps_the_sessions_it_can_adopt() {
    let core = CoreProcess::start("first");
    let (client, mut stream) = connect(&core).await;
    let shell = spawn_shell(&client).await;
    stream.attach(&client, shell).await;
    client.write(shell, b"echo kept\r").await.expect("write");
    stream.until_output(&client, shell, "kept").await;
    let shell_pid = client
        .ask(ask::List)
        .await
        .expect("list")
        .into_iter()
        .find(|session| session.id == shell)
        .and_then(|session| session.pid)
        .expect("pid");
    let old_token = descriptor(&core.endpoint).token;

    let damaging = core.binary("damaging", "second", "printf garbage > \"$3/state.json\"");
    assert_eq!(core.upgrade(&damaging, "first").await.commit, "second");
    assert!(alive(shell_pid));
    core.until_logged("UPDATE STATE DAMAGED").await;

    let (client, mut stream) = connect(&core).await;
    let kept = client
        .ask(ask::List)
        .await
        .expect("list")
        .into_iter()
        .find(|session| session.id == shell)
        .expect("the shell was kept");
    assert_eq!(kept.pid, Some(shell_pid));
    assert!(kept.running);
    stream.attach(&client, shell).await;
    client
        .write(shell, b"echo still-$((2*21))\r")
        .await
        .expect("write");
    stream.until_output(&client, shell, "still-42").await;
    let republished = descriptor(&core.endpoint);
    assert_ne!(republished.token, old_token);
    assert_eq!(republished.pid, core.pid());
}

const FAKE_AGENT: &str = env!("CARGO_BIN_EXE_sikemux-fake-acp-agent");

fn chat_launch(core: &CoreProcess, agent_id: &str) -> ChatLaunch {
    let history = core.dir.path().join("agent-history");
    std::fs::create_dir_all(&history).expect("history");
    ChatLaunch {
        agent_id: agent_id.into(),
        provider: "omp".into(),
        cwd: core.project.clone(),
        program: PathBuf::from(FAKE_AGENT),
        args: vec!["acp".into()],
        env: [(
            "FAKE_ACP_DIR".to_owned(),
            history.to_string_lossy().into_owned(),
        )]
        .into(),
        mcp_servers: Vec::new(),
        resume_id: None,
        permission_mode: PermissionMode::WorkspaceWrite,
        model: None,
        model_provider: None,
        effort: None,
        account: None,
        fallbacks: Vec::new(),
    }
}

const FAKE_CLAUDE: &str = env!("CARGO_BIN_EXE_sikemux-fake-claude");
const FAKE_CODEX: &str = env!("CARGO_BIN_EXE_sikemux-fake-codex");
const FAKE_OPENCODE: &str = env!("CARGO_BIN_EXE_sikemux-fake-opencode");

/// A chat of `provider`'s stand-in agent, asking before it acts.
fn agent_launch(core: &CoreProcess, provider: &str, agent_id: &str) -> ChatLaunch {
    let home = core.dir.path().join(format!("{provider}-home"));
    std::fs::create_dir_all(&home).expect("home");
    let home = home.to_string_lossy().into_owned();
    let (program, variable) = match provider {
        "claude" => (FAKE_CLAUDE, "CLAUDE_CONFIG_DIR"),
        "codex" => (FAKE_CODEX, "CODEX_HOME"),
        "opencode" => {
            return ChatLaunch {
                provider: provider.into(),
                program: PathBuf::from(FAKE_OPENCODE),
                args: Vec::new(),
                env: Default::default(),
                model: Some("fake/fake-model".into()),
                ..chat_launch(core, agent_id)
            }
        }
        _ => return chat_launch(core, agent_id),
    };
    ChatLaunch {
        provider: provider.into(),
        program: PathBuf::from(program),
        args: Vec::new(),
        env: [(variable.to_owned(), home)].into(),
        ..chat_launch(core, agent_id)
    }
}

/// The stand-in agents `pid` started that are still its children, without those it only ran to
/// name their version.
fn children(pid: u32) -> Vec<u32> {
    let listed = sikemux_process::user_environment::command("ps")
        .args(["-A", "-o", "pid=,ppid=,command="])
        .output()
        .expect("ps");
    let mut pids: Vec<u32> = String::from_utf8_lossy(&listed.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let child = fields.next()?.parse().ok()?;
            let parent: u32 = fields.next()?.parse().ok()?;
            let command = fields.next()?;
            let names_its_version = fields.next() == Some("--version");
            let exiting = command.starts_with(['(', '[']);
            (parent == pid && command.contains("sikemux-fake") && !names_its_version && !exiting)
                .then_some(child)
        })
        .collect();
    pids.sort_unstable();
    pids
}

/// Folds what each of `chats` says until `found` accepts every one of them.
async fn until_chats(
    events: &mut UnboundedReceiver<ClientEvent>,
    chats: &mut HashMap<String, Folded>,
    mut found: impl FnMut(&str, &Folded) -> bool,
) {
    let mut waiting: Vec<String> = chats
        .iter()
        .filter(|(agent_id, chat)| !found(agent_id, chat))
        .map(|(agent_id, _)| agent_id.clone())
        .collect();
    while !waiting.is_empty() {
        let event = tokio::time::timeout(WAIT, events.recv())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {waiting:?}"))
            .expect("the core disconnected");
        let ClientEvent::Event(Event::Chat {
            agent_id, changes, ..
        }) = event
        else {
            continue;
        };
        let Some(chat) = chats.get_mut(&agent_id) else {
            continue;
        };
        chat.apply(&changes);
        if found(&agent_id, chat) {
            waiting.retain(|waiting| *waiting != agent_id);
        }
    }
}

/// The chat a client attaching is sent, when it is still running there.
async fn attached(client: &CoreClient, agent_id: &str, since: Option<ChatMark>) -> Option<Folded> {
    let attachment = client
        .ask(ask::AcpAttach {
            agent_id: agent_id.into(),
            since,
        })
        .await
        .expect("attach");
    if !matches!(attachment, ChatAttachment::Live { .. }) {
        return None;
    }
    let mut chat = Folded::default();
    chat.attached(&attachment);
    Some(chat)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upgrade_carries_running_chats_over_with_their_agents() {
    let core = CoreProcess::start("first");
    let (client, mut events) = CoreClient::connect(&core.socket).await.expect("connect");
    let providers = ["omp", "claude", "codex", "opencode"];
    let asking: Vec<String> = providers.iter().map(|p| format!("{p}-ask")).collect();
    let holding: Vec<String> = providers.iter().map(|p| format!("{p}-hold")).collect();
    let mut sessions = HashMap::new();
    for provider in providers {
        for agent_id in [format!("{provider}-ask"), format!("{provider}-hold")] {
            let started = client
                .acp_start(agent_launch(&core, provider, &agent_id))
                .await
                .unwrap_or_else(|error| panic!("start {agent_id}: {error}\n{}", core.log()));
            sessions.insert(agent_id, started.session_id);
        }
    }
    for agent_id in &asking {
        client
            .ask(ask::AcpPrompt {
                agent_id: agent_id.clone(),
                message_id: None,
                text: "ask".into(),
                paths: Vec::new(),
                context: Vec::new(),
            })
            .await
            .expect("prompt");
    }
    let gate = core.dir.path().join("holding");
    std::fs::write(&gate, b"").expect("gate");
    for agent_id in &holding {
        client
            .ask(ask::AcpPrompt {
                agent_id: agent_id.clone(),
                message_id: None,
                text: format!("hold {}", gate.display()),
                paths: Vec::new(),
                context: Vec::new(),
            })
            .await
            .expect("prompt");
    }
    let mut asked: HashMap<String, Folded> = asking
        .iter()
        .chain(&holding)
        .map(|agent_id| (agent_id.clone(), Folded::default()))
        .collect();
    until_chats(&mut events, &mut asked, |agent_id, chat| {
        if asking.iter().any(|asking| asking == agent_id) {
            !chat.head().permissions.is_empty()
        } else {
            chat.text().contains("holding")
        }
    })
    .await;
    let agents = children(core.pid());
    assert_eq!(agents.len(), 8, "{agents:?}");
    drop(client);
    drop(events);

    let binary = core.binary("second-build", "second", "");
    let build = core.upgrade(&binary, "first").await;
    assert_eq!(build.commit, "second");
    assert_eq!(children(core.pid()), agents, "{}", core.log());

    let (client, mut events) = CoreClient::connect(&core.socket).await.expect("connect");
    let chats = client.ask(ask::AcpList).await.expect("list");
    assert_eq!(chats.len(), 8, "{}", core.log());
    for chat in &chats {
        assert!(
            chat.running,
            "{} stopped in the update\n{}",
            chat.agent_id,
            core.log()
        );
        assert_eq!(
            chat.session_id.as_ref(),
            sessions.get(&chat.agent_id),
            "{} moved to another session",
            chat.agent_id
        );
    }
    let mut carried = HashMap::new();
    for agent_id in asking.iter().chain(&holding) {
        let chat = attached(&client, agent_id, None)
            .await
            .unwrap_or_else(|| panic!("{agent_id} was not carried over\n{}", core.log()));
        assert!(chat.head().running, "{agent_id}");
        if holding.contains(agent_id) {
            assert!(chat.text().contains("holding"), "{}", chat.text());
        } else {
            assert!(
                !chat.head().permissions.is_empty(),
                "{agent_id} lost its question"
            );
        }
        carried.insert(agent_id.clone(), chat);
    }
    for agent_id in &asking {
        let request = &asked[agent_id].head().permissions[0];
        let allow = request
            .options
            .iter()
            .find(|option| option.kind == PermissionKind::AllowOnce)
            .expect("an allow option")
            .option_id
            .clone();
        client
            .ask(ask::AcpPermissionReply {
                agent_id: agent_id.clone(),
                request_id: request.request_id.clone(),
                option_id: Some(allow),
            })
            .await
            .unwrap_or_else(|error| panic!("{agent_id}: {error}\n{}", core.log()));
    }
    std::fs::remove_file(&gate).expect("the held turns end");
    until_chats(&mut events, &mut carried, |_, chat| chat.turns_ended() >= 1).await;
    for (agent_id, chat) in &carried {
        assert_eq!(chat.ends[0], Some(StopReason::EndTurn), "{agent_id}");
    }
    for agent_id in &holding {
        let text = carried[agent_id].text();
        assert!(text.contains("held"), "{agent_id}: {text}");
    }
    for agent_id in &asking {
        let answer = carried[agent_id].text();
        assert!(
            answer.contains("allow"),
            "{agent_id} was not told the answer: {answer}"
        );
    }
    assert_eq!(children(core.pid()), agents);
}

/// Read in #228: an update scrubs the words an earlier core kept, marked hidden, of what the
/// person typed while a secret or an access call waited. It does so in a running chat's record
/// in place, so the core taking the chat over reads on from where the last one stopped.
#[tokio::test(flavor = "multi_thread")]
async fn an_update_scrubs_words_kept_as_hidden_and_the_chat_reads_on() {
    let core = CoreProcess::start("first");
    let (client, mut events) = CoreClient::connect(&core.socket).await.expect("connect");
    let agent_id = "omp-words".to_owned();
    client
        .acp_start(agent_launch(&core, "omp", &agent_id))
        .await
        .unwrap_or_else(|error| panic!("start: {error}\n{}", core.log()));
    let words = "the passphrase is correct horse battery staple, and the vault is staging";
    let mut chats: HashMap<String, Folded> = [(agent_id.clone(), Folded::default())].into();
    client
        .ask(ask::AcpPrompt {
            agent_id: agent_id.clone(),
            message_id: None,
            text: words.into(),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("prompt");
    until_chats(&mut events, &mut chats, |_, chat| chat.turns_ended() >= 1).await;

    let history = core.dir.path().join("data").join("chat-history");
    let record = (std::fs::read_dir(&history).expect("the records").flatten())
        .map(|entry| entry.path())
        .find(|path| std::fs::read_to_string(path).is_ok_and(|text| text.contains(words)))
        .expect("the record holding the words");
    let kept = std::fs::read_to_string(&record).expect("the record");
    let mark = "\"answered\":\"hiddenCall\",";
    let marked = kept.replacen(
        &format!("\"text\":\"{words}\""),
        &format!("{mark}\"text\":\"{}\"", &words[..words.len() - mark.len()]),
        1,
    );
    assert_eq!(marked.len(), kept.len());
    std::fs::write(&record, &marked).expect("marked as an earlier core did");
    std::fs::write(
        core.dir.path().join("data").join("data-format.json"),
        json!({ "format": 3 }).to_string(),
    )
    .expect("the earlier format");
    drop(client);
    drop(events);

    let binary = core.binary("second-build", "second", "");
    core.upgrade(&binary, "first").await;
    let (client, mut events) = CoreClient::connect(&core.socket).await.expect("connect");
    let mut chats: HashMap<String, Folded> = [(
        agent_id.clone(),
        attached(&client, &agent_id, None)
            .await
            .unwrap_or_else(|| panic!("the chat was not carried over\n{}", core.log())),
    )]
    .into();
    client
        .ask(ask::AcpPrompt {
            agent_id: agent_id.clone(),
            message_id: None,
            text: "read on".into(),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("prompt");
    until_chats(&mut events, &mut chats, |_, chat| {
        chat.text().contains("echo: read on")
    })
    .await;

    let scrubbed = std::fs::read_to_string(&record).expect("the record");
    assert!(scrubbed.starts_with(&marked[..marked.find(mark).expect("the mark")]));
    assert!(!scrubbed.contains("hiddenCall"), "{scrubbed}");
    let lines: Vec<Value> = (scrubbed.lines())
        .map(|line| serde_json::from_str(line).unwrap_or_else(|error| panic!("{error}: {line}")))
        .collect();
    let prompts: Vec<&Value> = (lines.iter())
        .filter(|line| line["event"]["kind"] == "prompt")
        .map(|line| &line["event"]["payload"]["text"])
        .collect();
    assert_eq!(prompts, [&json!(""), &json!("read on")], "{scrubbed}");
    let indexes: Vec<u64> = (lines.iter())
        .filter_map(|line| line["index"].as_u64())
        .collect();
    assert!(
        indexes.windows(2).all(|pair| pair[1] == pair[0] + 1),
        "{scrubbed}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_core_that_crashes_mid_turn_carries_the_turn_on_when_it_starts_again() {
    let mut core = CoreProcess::start("first");
    let (client, mut events) = CoreClient::connect(&core.socket).await.expect("connect");
    let mut chats = Vec::new();
    for provider in ["omp", "claude", "codex"] {
        let agent_id = format!("{provider}-crash");
        client
            .acp_start(agent_launch(&core, provider, &agent_id))
            .await
            .unwrap_or_else(|error| panic!("start {agent_id}: {error}\n{}", core.log()));
        chats.push(agent_id);
    }
    for agent_id in &chats {
        client
            .ask(ask::AcpPrompt {
                agent_id: agent_id.clone(),
                message_id: None,
                text: "hold 600000".into(),
                paths: Vec::new(),
                context: Vec::new(),
            })
            .await
            .expect("prompt");
    }
    let mut holding: HashMap<String, Folded> = chats
        .iter()
        .map(|agent_id| (agent_id.clone(), Folded::default()))
        .collect();
    until_chats(&mut events, &mut holding, |_, chat| {
        chat.text().contains("holding")
    })
    .await;
    let mut marks = HashMap::new();
    for agent_id in &chats {
        let ChatAttachment::Live { mark, .. } =
            client.acp_attach(agent_id.clone()).await.expect("attach")
        else {
            panic!("{agent_id} is not running");
        };
        marks.insert(agent_id.clone(), mark);
    }
    drop(client);
    drop(events);
    core.until_written_in("chat-history", chats.len(), "holding")
        .await;
    core.until_written_in("chats", chats.len(), "\"working\":true")
        .await;

    core.crash_and_start_again();

    let deadline = Instant::now() + WAIT * 2;
    loop {
        let (client, _events) = CoreClient::connect(&core.socket).await.expect("connect");
        let listed = client.ask(ask::AcpList).await.expect("list");
        let finished = chats.iter().all(|agent_id| {
            listed.iter().any(|chat| {
                chat.agent_id == *agent_id && chat.session_id.is_some() && !chat.running
            })
        });
        if finished {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the turns never finished: {listed:?}\n{}",
            core.log()
        );
        drop(client);
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    let (client, _events) = CoreClient::connect(&core.socket).await.expect("connect");
    for agent_id in &chats {
        let chat = attached(&client, agent_id, marks.remove(agent_id))
            .await
            .unwrap_or_else(|| panic!("{agent_id} was not taken up again\n{}", core.log()));
        let head = chat.head();
        assert!(!head.running, "{agent_id}");
        let text = chat.text();
        assert_eq!(
            text.matches("holding").count(),
            1,
            "{agent_id}: {:#?}\n{}",
            chat.view,
            core.log()
        );
        assert!(text.contains("Sikemux restarted"), "{agent_id}: {text}");
        assert_eq!(
            chat.prompts(),
            ["hold 600000"],
            "{agent_id}: {:#?}",
            chat.view
        );
        assert_eq!(
            head.stop_reason,
            Some(StopReason::EndTurn),
            "{agent_id}: {:#?}\n{}",
            chat.view,
            core.log()
        );
        assert_eq!(
            chat.notices()
                .iter()
                .filter(|title| *title == "Sikemux restarted while this agent was working")
                .count(),
            1,
            "{agent_id}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_core_that_crashes_while_a_turn_waits_on_a_background_shell_wakes_the_agent() {
    let mut core = CoreProcess::start("first");
    let (client, mut events) = CoreClient::connect(&core.socket).await.expect("connect");
    let agent_id = "claude-waits".to_owned();
    client
        .acp_start(agent_launch(&core, "claude", &agent_id))
        .await
        .unwrap_or_else(|error| panic!("start: {error}\n{}", core.log()));
    client
        .ask(ask::AcpPrompt {
            agent_id: agent_id.clone(),
            message_id: None,
            text: "background".into(),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("prompt");
    let mut waiting = HashMap::from([(agent_id.clone(), Folded::default())]);
    until_chats(&mut events, &mut waiting, |_, chat| {
        chat.text().contains("waiting on the render") && !chat.head().running
    })
    .await;
    drop(client);
    drop(events);
    core.until_written_in("chat-history", 1, "Poll the render")
        .await;
    core.until_written_in("chat-history", 1, "waiting on the render")
        .await;
    core.until_written_in("chats", 1, "\"resumeId\":\"").await;

    core.crash_and_start_again();

    let deadline = Instant::now() + WAIT * 2;
    loop {
        let (client, _events) = CoreClient::connect(&core.socket).await.expect("connect");
        let chat = attached(&client, &agent_id, None).await;
        if chat.as_ref().is_some_and(|chat| {
            chat.text().contains("wait was lost in the restart") && !chat.head().running
        }) {
            let chat = chat.expect("the chat");
            assert!(
                chat.text().contains("\"Poll the render\""),
                "{}",
                chat.text()
            );
            assert!(chat
                .notices()
                .iter()
                .any(|title| title
                    == "Sikemux restarted while this agent waited on a background task"));
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the agent was never woken: {:?}\n{}",
            chat.map(|chat| chat.text()),
            core.log()
        );
        drop(client);
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// A chat saved asleep on a profile running `program`, shown without starting its agent.
async fn show_asleep_chat(core: &CoreProcess, client: &CoreClient, program: &str) -> String {
    show_chat(core, client, program, Some("ses-saved")).await
}

/// Shows a chat whose agent has not started, on `resume_id` if it has a conversation.
async fn show_chat(
    core: &CoreProcess,
    client: &CoreClient,
    program: &str,
    resume_id: Option<&str>,
) -> String {
    let accounts = json!({
        "profiles": [{
            "id": "fake",
            "name": "Fake",
            "provider": "omp",
            "accent": "#a277ff",
            "executablePath": program,
        }],
    });
    client
        .call("setAgentAccounts", accounts)
        .await
        .expect("the accounts");
    let project = json!({ "id": "held", "name": "held", "path": core.project });
    client
        .call("addProject", project)
        .await
        .expect("the project");
    let agent_id = "agent-held".to_owned();
    let agent = json!({
        "id": agent_id,
        "provider": "omp",
        "project": "held",
        "cwd": core.project,
        "title": "Saved",
        "renamed": true,
        "permissionMode": "bypass",
        "profileId": "fake",
        "resumeId": resume_id,
        "asleep": true,
    });
    client
        .call("createAgent", json!({ "agent": agent }))
        .await
        .expect("the agent");
    assert!(
        matches!(
            client.acp_attach(agent_id.clone()).await,
            Ok(ChatAttachment::Live { .. })
        ),
        "the asleep chat is shown\n{}",
        core.log()
    );
    agent_id
}

/// A chat shown on its saved session, still waiting for the person when its core crashes,
/// waits again once the core is back: nothing starts its agent but the person.
#[tokio::test(flavor = "multi_thread")]
async fn a_chat_waiting_for_the_person_still_waits_after_a_crash() {
    let mut core = CoreProcess::start("first");
    let (client, _events) = CoreClient::connect(&core.socket).await.expect("connect");
    let agent_id = show_asleep_chat(&core, &client, FAKE_AGENT).await;
    assert_eq!(
        children(core.pid()),
        Vec::<u32>::new(),
        "showing it started nothing"
    );
    drop(client);
    core.until_written_in("chats", 1, &agent_id).await;
    core.until_written_in("workspace.json", 1, "\"asleep\":false")
        .await;

    core.crash_and_start_again();

    let (client, _events) = CoreClient::connect(&core.socket).await.expect("connect");
    let deadline = Instant::now() + WAIT;
    while !client
        .ask(ask::AcpList)
        .await
        .expect("list")
        .iter()
        .any(|chat| chat.agent_id == agent_id)
    {
        assert!(
            Instant::now() < deadline,
            "the chat was not taken up again\n{}",
            core.log()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(
        children(core.pid()),
        Vec::<u32>::new(),
        "no agent started\n{}",
        core.log()
    );

    client
        .call("composing", json!({ "agentId": agent_id }))
        .await
        .expect("the person begins writing");
    let deadline = Instant::now() + WAIT;
    while children(core.pid()).is_empty() {
        assert!(
            Instant::now() < deadline,
            "writing started the agent\n{}",
            core.log()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// A new chat the app started early stops with the app. On 2026-11-16, 24 such chats' Claude
/// processes were still running 60 s after quitting the app.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_chat_started_early_stops_when_its_app_leaves() {
    let core = CoreProcess::start("first");
    let (app, _events) = CoreClient::connect(&core.socket).await.expect("connect");
    let agent_id = show_chat(&core, &app, FAKE_AGENT, None).await;
    app.call("composing", json!({ "agentId": agent_id }))
        .await
        .expect("the app opens the chat");
    let deadline = Instant::now() + WAIT;
    while children(core.pid()).is_empty() {
        assert!(
            Instant::now() < deadline,
            "opening did not start the agent\n{}",
            core.log()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    drop(app);

    let deadline = Instant::now() + WAIT;
    while !children(core.pid()).is_empty() {
        assert!(
            Instant::now() < deadline,
            "the agent outlived the app\n{}",
            core.log()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// A program too busy to name its version in time is not a broken one: under load this left
/// a person writing in a chat with no agent and nothing said.
#[tokio::test(flavor = "multi_thread")]
async fn a_chat_starts_though_its_program_was_too_busy_to_name_its_version() {
    let core = CoreProcess::start("first");
    let (client, _events) = CoreClient::connect(&core.socket).await.expect("connect");
    let slow = core.dir.path().join("slow-to-answer");
    std::fs::write(
        &slow,
        format!("#!/bin/sh\n[ \"$1\" = --version ] && exec sleep 30\nexec '{FAKE_AGENT}' \"$@\"\n"),
    )
    .expect("the program");
    std::fs::set_permissions(&slow, std::fs::Permissions::from_mode(0o755)).expect("executable");
    let agent_id = show_asleep_chat(&core, &client, slow.to_str().expect("a path")).await;

    client
        .call("composing", json!({ "agentId": agent_id }))
        .await
        .expect("the person begins writing");

    let deadline = Instant::now() + WAIT;
    while children(core.pid()).is_empty() {
        assert!(
            Instant::now() < deadline,
            "writing did not start the agent\n{}",
            core.log()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// A chat whose agent does not finish starting while `gate` exists, started
/// in the background since starting waits for it.
async fn start_held_chat(core: &CoreProcess, client: &Arc<CoreClient>, gate: &Path) {
    std::fs::write(gate, b"").expect("gate");
    let mut launch = chat_launch(core, "slow");
    launch.env.insert(
        "FAKE_ACP_START_GATE".into(),
        gate.to_string_lossy().into_owned(),
    );
    let starting = client.clone();
    tokio::spawn(async move {
        let _ = starting.acp_start(launch).await;
    });
    let deadline = Instant::now() + WAIT;
    loop {
        let reply = core.frozen(FrozenRequest::UpdateBlockers).await;
        let FrozenReply::UpdateBlockers { chats } = reply else {
            panic!("{reply:?}");
        };
        if chats
            .iter()
            .any(|chat| chat.agent_id == "slow" && chat.reason == "starting")
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the starting chat was never named"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Waits for a deferred update to finish, and answers with the build the
/// core runs after it.
async fn after_deferred_update(core: &CoreProcess) -> BuildIdentity {
    let socket = core.socket.clone();
    let pid = core.pid();
    let old = BuildIdentity {
        version: env!("CARGO_PKG_VERSION").into(),
        commit: "first".into(),
        built_at: 0,
        source: "first".into(),
    };
    let hello = tokio::task::spawn_blocking(move || {
        await_deferred_upgrade(&socket, pid, Some(&old), UPDATE_WAIT)
    })
    .await
    .expect("join")
    .unwrap_or_else(|error| panic!("{error}\n{}", core.log()));
    assert_eq!(hello.pid, core.pid());
    hello.build
}

/// The update notice a chat shows when it was started again rather than
/// carried over.
fn restarted(chat: &Folded) -> bool {
    chat.notices()
        .iter()
        .any(|title| title.contains("Sikemux restarted this agent"))
}

#[tokio::test(flavor = "multi_thread")]
async fn an_update_waits_for_a_starting_chat_and_then_carries_it_over() {
    let core = CoreProcess::start("first");
    let (client, _events) = CoreClient::connect(&core.socket).await.expect("connect");
    let client = Arc::new(client);
    let gate = core.dir.path().join("gate");
    start_held_chat(&core, &client, &gate).await;

    let binary = core.binary("second-build", "second", "");
    let reply = core
        .frozen(FrozenRequest::Upgrade {
            binary,
            force: false,
        })
        .await;
    assert!(matches!(reply, FrozenReply::Deferred { .. }), "{reply:?}");
    // Longer than a forced update waits before it stops a chat.
    tokio::time::sleep(HANDOVER_SETTLE * 3).await;
    let (still, _) = CoreClient::connect(&core.socket).await.expect("connect");
    assert_eq!(still.hello().build.commit, "first", "{}", core.log());
    drop(still);
    std::fs::remove_file(&gate).expect("open the gate");
    assert_eq!(after_deferred_update(&core).await.commit, "second");

    let (client, _events) = CoreClient::connect(&core.socket).await.expect("connect");
    let chat = attached(&client, "slow", None)
        .await
        .unwrap_or_else(|| panic!("the chat was lost\n{}", core.log()));
    assert!(!restarted(&chat), "{}", core.log());
    core.until_logged("1 of them still running").await;
}

/// Waits for the chat "slow" to say it was started again rather than carried over.
async fn until_restarted(core: &CoreProcess) {
    let (client, _events) = CoreClient::connect(&core.socket).await.expect("connect");
    let deadline = Instant::now() + WAIT;
    loop {
        let chat = attached(&client, "slow", None)
            .await
            .unwrap_or_else(|| panic!("the chat was not started again\n{}", core.log()));
        if restarted(&chat) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the chat never said it was restarted\n{}",
            core.log()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// On 15 Nov an update with 33 chats waited 44 minutes for a moment when none was busy.
#[tokio::test(flavor = "multi_thread")]
async fn an_update_stops_waiting_on_a_busy_chat_after_a_while_and_restarts_it() {
    let core = CoreProcess::start("first");
    let (client, _events) = CoreClient::connect(&core.socket).await.expect("connect");
    let client = Arc::new(client);
    let gate = core.dir.path().join("gate");
    start_held_chat(&core, &client, &gate).await;

    let binary = core.binary("second-build", "second", "");
    let reply = core
        .frozen(FrozenRequest::Upgrade {
            binary,
            force: false,
        })
        .await;
    assert!(matches!(reply, FrozenReply::Deferred { .. }), "{reply:?}");
    assert_eq!(after_deferred_update(&core).await.commit, "second");
    std::fs::remove_file(&gate).expect("open the gate");

    until_restarted(&core).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_forced_update_restarts_a_starting_chat_and_says_so() {
    let core = CoreProcess::start("first");
    let (client, _events) = CoreClient::connect(&core.socket).await.expect("connect");
    let client = Arc::new(client);
    let gate = core.dir.path().join("gate");
    start_held_chat(&core, &client, &gate).await;

    let binary = core.binary("second-build", "second", "");
    let reply = core
        .frozen(FrozenRequest::Upgrade {
            binary,
            force: true,
        })
        .await;
    assert!(matches!(reply, FrozenReply::Deferred { .. }), "{reply:?}");
    assert_eq!(after_deferred_update(&core).await.commit, "second");
    std::fs::remove_file(&gate).expect("open the gate");

    until_restarted(&core).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_core_takes_over_from_the_oldest_hand_over_a_stable_release_wrote() {
    let core = CoreProcess::start("first");
    let (client, mut stream) = connect(&core).await;
    let shell = spawn_shell(&client).await;
    stream.attach(&client, shell).await;
    client
        .write(shell, b"echo older-$((3*3))\r")
        .await
        .expect("write");
    stream.until_output(&client, shell, "older-9").await;

    let older = core.binary(
        "older",
        "second",
        "sed -e 's/\"format\":[0-9]*/\"format\":4/' -e 's/,\"liveChats\":\\[[^]]*\\]//' \"$3/state.json\" > \"$3/older.json\" && mv \"$3/older.json\" \"$3/state.json\" && grep -q '\"format\":4' \"$3/state.json\"",
    );
    assert_eq!(core.upgrade(&older, "first").await.commit, "second");
    assert!(!core.log().contains("DAMAGED"), "{}", core.log());

    let (client, _stream) = connect(&core).await;
    let frame = client.attach(shell).await.expect("attach").frame;
    assert!(screen_of(&frame).text().contains("older-9"));
}

#[tokio::test(flavor = "multi_thread")]
async fn upgrade_refuses_a_symlink_to_the_running_core() {
    let core = CoreProcess::start("first");
    let link = core.dir.path().join("current-sikemux-core");
    std::os::unix::fs::symlink(CORE, &link).expect("symlink");

    let reply = core
        .frozen(FrozenRequest::Upgrade {
            binary: link,
            force: false,
        })
        .await;
    match reply {
        FrozenReply::Refused { message } => {
            assert!(message.contains("already runs"), "{message}");
        }
        other => panic!("expected Refused for symlink to running core, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn sigterm_exits_core_within_bounded_shutdown_budget() {
    let mut core = CoreProcess::start("first");
    let pid = core.pid();
    let started = Instant::now();
    // SAFETY: signaling this test's own child pid with SIGTERM.
    unsafe {
        assert_eq!(libc::kill(pid as libc::pid_t, libc::SIGTERM), 0);
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(status) = core.child.try_wait().expect("poll child") {
            let elapsed = started.elapsed();
            assert!(
                status.success(),
                "expected clean exit on SIGTERM, got {status:?}\n{}",
                core.log()
            );
            assert!(
                elapsed < Duration::from_millis(2500),
                "SIGTERM shutdown took {elapsed:?}, expected < 2.5s\n{}",
                core.log()
            );
            assert!(
                !core.socket.exists(),
                "socket should be removed on clean SIGTERM exit"
            );
            assert!(
                !core.log().contains("panicked at"),
                "core logged a panic during startup/shutdown:\n{}",
                core.log()
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "core pid {pid} did not exit within 3s of SIGTERM\n{}",
            core.log()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
