#![cfg(unix)]
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::string_slice,
    clippy::panic,
    reason = "a failing test helper is meant to panic"
)]

//! A real core, git shim and fake agent: an agent's commits stay its own after
//! a rebase by hand, a landing and a push, a footer copied onto another commit
//! still counts for nothing, an agent can wake one held by a stop, and a file a shell command
//! wrote reads as the turn's uncommitted work, and a worker that ends waiting with nothing set to
//! wake it is sent back rather than reported as done, and one that ends on its own background
//! command wakes no lead, and a land drops the merge queue's old builds, and a message to a closed
//! worker starts its turn at once.

mod folded;

use sikemux_process::command::{Child, Stdio};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use folded::Chat;
use serde_json::{json, Value};
use sikemux_client::client::CoreClient;
use sikemux_core::client::probe;
use sikemux_view::chat::{ChatMessage, ChatRole};
use sikemux_wire::protocol::{ask, ChatLaunch, PermissionMode};

const CORE: &str = env!("CARGO_BIN_EXE_sikemux-core");
const FAKE_CLAUDE: &str = env!("CARGO_BIN_EXE_sikemux-fake-claude");
const FAKE_AGENT: &str = env!("CARGO_BIN_EXE_sikemux-fake-acp-agent");
const WAIT: Duration = Duration::from_secs(90);

fn git(dir: &Path, args: &[&str]) -> String {
    let output = sikemux_process::user_environment::command("/usr/bin/git")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn commit_file(dir: &Path, file: &str, text: &str, subject: &str) {
    std::fs::write(dir.join(file), text).expect("write");
    git(dir, &["add", file]);
    git(dir, &["commit", "--quiet", "-m", subject]);
}

struct KilledOnDrop(Child);

impl Drop for KilledOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start_core(dir: &Path, socket: &Path) -> KilledOnDrop {
    let log = std::fs::File::create(dir.join("core.log")).expect("log");
    let endpoint = dir.join("cli.json");
    let child = sikemux_process::user_environment::command(CORE)
        .arg("core")
        .arg("--socket")
        .arg(socket)
        .arg("--cli-endpoint")
        .arg(&endpoint)
        .arg("--data-dir")
        .arg(dir.join("data"))
        .arg("--idle-exit-secs")
        .arg("600")
        .env("HOME", dir.join("home"))
        .env("SHELL", "/bin/sh")
        .env("PATH", "/usr/bin:/bin")
        .env(sikemux_process::vars::AGENT_SEARCH, "path")
        .stdin(Stdio::null())
        .stdout(log.try_clone().expect("log"))
        .stderr(log)
        .spawn()
        .expect("start the core");
    let core = KilledOnDrop(child);
    let deadline = Instant::now() + WAIT;
    while probe(socket, Duration::from_secs(1)).is_err() || !endpoint.exists() {
        assert!(Instant::now() < deadline, "the core never answered");
        std::thread::sleep(Duration::from_millis(10));
    }
    core
}

/// What the agent said to each message that reads `prompt`, in order. A lead's chat also holds
/// what it says to its worker's reports, which quote the worker's own answers. A turn starts only
/// at what the person sent, so a worker's message shown in it stays inside.
fn answers<'a>(rows: &'a [ChatMessage], prompt: &'a str) -> impl Iterator<Item = String> + 'a {
    let sent = |row: &ChatMessage| row.role == ChatRole::User && row.letters.is_empty();
    rows.chunk_by(move |_, next| !sent(next))
        .filter(move |turn| folded::prompts(&turn[..1]) == [prompt])
        .map(folded::said)
}

/// What other agents sent this one.
fn letters(rows: &[ChatMessage]) -> impl Iterator<Item = &str> {
    (rows.iter()).flat_map(|row| row.letters.iter().map(|letter| letter.text.as_str()))
}

/// One agent's chat, which a test prompts as the person does.
struct Agent {
    client: CoreClient,
    chat: Chat,
    id: String,
}

impl Agent {
    async fn open(socket: &Path, id: &str) -> Self {
        let (client, events) = CoreClient::connect(socket).await.expect("connect");
        let mut chat = Chat::new(events, id);
        chat.wait = WAIT;
        chat.attached(&client.acp_attach(id.to_owned()).await.expect("attach"));
        Self {
            client,
            chat,
            id: id.to_owned(),
        }
    }

    /// Sends `text` and answers what the agent said to it, once that holds `reply`.
    async fn says(&mut self, text: String, reply: &str) -> String {
        let before = answers(&self.chat.view.rows, &text).count();
        self.client
            .ask(ask::AcpPrompt {
                agent_id: self.id.clone(),
                message_id: None,
                text: text.clone(),
                paths: Vec::new(),
                context: Vec::new(),
            })
            .await
            .expect("prompt");
        let mut said = String::new();
        self.chat
            .until(|chat| {
                said = answers(&chat.view.rows, &text)
                    .nth(before)
                    .unwrap_or_default();
                said.contains(reply)
            })
            .await;
        said
    }

    async fn run(&mut self, command: &str) {
        let said = self.says(format!("run {command}"), "ran with").await;
        assert!(said.contains("status 0"), "{command}: {said}");
    }

    async fn tool(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let said = self.says(format!("tool {method} {params}"), "tool ").await;
        match said.split_once("tool answered: ") {
            Some((_, answer)) => Ok(serde_json::Deserializer::from_str(answer)
                .into_iter()
                .next()
                .expect("an answer")
                .expect("the answer is JSON")),
            None => Err(said),
        }
    }
}

/// Waits for `rev` in `dir` to leave `from`, as a queued land or push does once its check passes.
async fn moved(dir: &Path, rev: &str, from: &str) -> String {
    let deadline = Instant::now() + WAIT;
    loop {
        let now = git(dir, &["rev-parse", rev]);
        if now != from {
            return now;
        }
        assert!(Instant::now() < deadline, "{rev} never moved from {from}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn owners(answer: &Value) -> Vec<(String, String)> {
    answer["commits"][0]["owners"]
        .as_array()
        .unwrap_or_else(|| panic!("no owners in {answer}"))
        .iter()
        .map(|owner| {
            (
                owner["kind"].as_str().unwrap_or_default().to_owned(),
                owner["name"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_landed_commit_stays_its_agents_after_a_rebase_by_hand() {
    let root = tempfile::tempdir().expect("temp dir");
    let root = sikemux_process::files::real_path(root.path()).expect("canonical");
    let project = root.join("project");
    let origin = root.join("origin.git");
    std::fs::create_dir_all(root.join("home")).expect("home");
    std::fs::create_dir(&project).expect("project");
    git(
        &root,
        &["init", "--quiet", "--bare", "-b", "main", "origin.git"],
    );
    git(&project, &["init", "--quiet", "-b", "main"]);
    git(&project, &["config", "user.name", "Test"]);
    git(&project, &["config", "user.email", "test@example.com"]);
    git(
        &project,
        &["remote", "add", "origin", &origin.to_string_lossy()],
    );
    commit_file(&project, "base.txt", "base\n", "base");
    git(&project, &["push", "--quiet", "origin", "main"]);

    let socket: PathBuf = root.join("core.sock");
    let _core = start_core(&root, &socket);
    let (app, _events) = CoreClient::connect(&socket).await.expect("connect");
    let accounts = json!({
        "profiles": [{
            "id": "fake",
            "name": "Fake",
            "provider": "omp",
            "accent": "#a277ff",
            "executablePath": FAKE_AGENT,
        }],
    });
    app.call("setAgentAccounts", accounts)
        .await
        .expect("accounts");
    let added = json!({ "id": "widget", "name": "widget", "path": project });
    app.call("addProject", added).await.expect("the project");
    app.call("setAgentDefaults", json!({ "permissionMode": "bypass" }))
        .await
        .expect("the defaults");
    let (lead, _) = app
        .start_chat("omp:fake".into(), "widget".into(), None)
        .await
        .expect("the lead starts");
    let mut lead = Agent::open(&socket, &lead).await;
    let spawned = lead
        .tool(
            "agent.spawn",
            json!({ "cli": "omp", "checkout": "own", "title": "Say hello", "prompt": "hello" }),
        )
        .await
        .expect("a worker");
    let worker_id = spawned["agentId"].as_str().expect("its id");
    let worker_name = spawned["name"].as_str().expect("its name").to_owned();
    let mut worker = Agent::open(&socket, worker_id).await;
    worker.chat.until_said("hello").await;

    worker
        .run("printf 'one\\n' > one.txt && git add one.txt && git commit -qm 'worker: one'")
        .await;
    worker
        .run("printf 'worker\\n' > shared.txt && git add shared.txt && git commit -qm 'worker: clash'")
        .await;
    commit_file(&project, "shared.txt", "main\n", "main moves on");
    git(&project, &["push", "--quiet", "origin", "main"]);

    worker
        .run("git rebase main; printf 'both\\n' > shared.txt && git add shared.txt && GIT_EDITOR=true git rebase --continue")
        .await;
    worker
        .run(
            "git switch -qc side && printf 'picked\\n' > picked.txt && git add picked.txt && git commit -qm 'worker: picked' \
             && git switch -q - && git cherry-pick side",
        )
        .await;
    worker
        .run(
            "printf 'fixed\\n' > one.txt && git add one.txt && git commit -q --fixup HEAD~2 \
             && GIT_SEQUENCE_EDITOR=true git rebase -q -i --autosquash main",
        )
        .await;
    let before = git(&project, &["rev-parse", "main"]);
    let queued = worker
        .tool("git.commit", json!({ "land": true }))
        .await
        .expect("it lands");
    assert_eq!(
        queued["queued"]["commits"].as_array().map(Vec::len),
        Some(3),
        "{queued}"
    );
    moved(&project, "main", &before).await;

    for commit in ["main", "main~1", "main~2"] {
        let found = git(&project, &["rev-parse", commit]);
        let wrote = lead
            .tool("agent.wrote", json!({ "target": found }))
            .await
            .expect("who wrote it");
        assert_eq!(
            owners(&wrote),
            [("agent".to_owned(), worker_name.clone())],
            "{commit}: {wrote}"
        );
    }

    let led = lead
        .tool("git.commit", json!({ "push": true }))
        .await
        .expect("the lead pushes what its worker landed");
    assert_eq!(
        led["pushed"]["pushed"].as_array().map(Vec::len),
        Some(3),
        "{led}"
    );
    assert_eq!(
        git(&origin, &["log", "--format=%s", "main"]),
        "worker: picked\nworker: clash\nworker: one\nmain moves on\nbase"
    );
    commit_file(
        &project,
        "theirs.txt",
        "theirs\n",
        "the person's, pushed with the rest",
    );
    worker
        .run("printf 'last\\n' > last.txt && git add last.txt && git commit -qm 'worker: last'")
        .await;
    let before = git(&origin, &["rev-parse", "main"]);
    let queued = worker
        .tool("git.commit", json!({ "land": true, "push": true }))
        .await
        .expect("it pushes");
    assert_eq!(
        queued["queued"]["commits"].as_array().map(Vec::len),
        Some(1),
        "{queued}"
    );
    moved(&origin, "main", &before).await;
    assert_eq!(
        git(&origin, &["log", "--format=%s", "main"]),
        "worker: last\nthe person's, pushed with the rest\nworker: picked\nworker: clash\nworker: one\nmain moves on\nbase"
    );
    let tip = git(&origin, &["rev-parse", "main"]);
    let wrote = lead
        .tool("agent.wrote", json!({ "target": tip }))
        .await
        .expect("who wrote it");
    assert_eq!(
        owners(&wrote),
        [("agent".to_owned(), worker_name.clone())],
        "{wrote}"
    );
}

/// Everything stopped, the person writes to one agent, and that agent messages another that is
/// still held asleep: it wakes for the message rather than waiting for the person to open it.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_the_person_set_going_again_wakes_one_held_by_stopping_everything() {
    let root = tempfile::tempdir().expect("temp dir");
    let root = sikemux_process::files::real_path(root.path()).expect("canonical");
    let project = root.join("project");
    std::fs::create_dir_all(root.join("home")).expect("home");
    std::fs::create_dir(&project).expect("project");
    let socket: PathBuf = root.join("core.sock");

    let mut stopping = start_core(&root, &socket);
    let (app, _events) = CoreClient::connect(&socket).await.expect("connect");
    let accounts = json!({
        "profiles": [{
            "id": "fake",
            "name": "Fake",
            "provider": "omp",
            "accent": "#a277ff",
            "executablePath": FAKE_AGENT,
        }],
    });
    app.call("setAgentAccounts", accounts)
        .await
        .expect("accounts");
    let added = json!({ "id": "widget", "name": "widget", "path": project });
    app.call("addProject", added).await.expect("the project");
    let (lead, _) = app
        .start_chat("omp:fake".into(), "widget".into(), None)
        .await
        .expect("the lead starts");
    let (held, _) = app
        .start_chat("omp:fake".into(), "widget".into(), None)
        .await
        .expect("the other starts");
    let _ = app.ask(ask::Shutdown { stop_all: true }).await;
    stopping.0.wait().expect("the core stops");
    drop(app);

    let _core = start_core(&root, &socket);
    let (app, _events) = CoreClient::connect(&socket).await.expect("connect");
    app.ask(ask::RegisterWindow).await.expect("the window");
    let mut lead = Agent::open(&socket, &lead).await;
    let answer = lead
        .tool("agent.send", json!({ "to": held, "text": "carry on" }))
        .await
        .expect("the message");
    assert!(answer.to_string().contains("woke it first"), "{answer}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_that_ends_waiting_on_nothing_is_sent_back_and_its_lead_not_told() {
    let root = tempfile::tempdir().expect("temp dir");
    let root = sikemux_process::files::real_path(root.path()).expect("canonical");
    let project = root.join("project");
    std::fs::create_dir_all(root.join("home")).expect("home");
    std::fs::create_dir(&project).expect("project");
    git(&project, &["init", "--quiet", "-b", "main"]);
    commit_file(&project, "base.txt", "base\n", "base");
    let socket: PathBuf = root.join("core.sock");
    let _core = start_core(&root, &socket);
    let (app, _events) = CoreClient::connect(&socket).await.expect("connect");
    let accounts = json!({
        "profiles": [{
            "id": "fake",
            "name": "Fake",
            "provider": "omp",
            "accent": "#a277ff",
            "executablePath": FAKE_AGENT,
        }],
    });
    app.call("setAgentAccounts", accounts)
        .await
        .expect("accounts");
    let added = json!({ "id": "widget", "name": "widget", "path": project });
    app.call("addProject", added).await.expect("the project");
    let (lead, _) = app
        .start_chat("omp:fake".into(), "widget".into(), None)
        .await
        .expect("the lead starts");
    let mut lead = Agent::open(&socket, &lead).await;
    let waits = "I'll run the build test once the person signs in on sanctum.";
    let spawned = lead
        .tool(
            "agent.spawn",
            json!({ "cli": "omp", "title": "Say hello", "prompt": "hello" }),
        )
        .await
        .expect("a worker");
    let worker_id = spawned["agentId"].as_str().expect("its id");
    let mut worker = Agent::open(&socket, worker_id).await;
    worker.chat.until_said("hello").await;
    worker
        .says(format!("tool trigger.list {{}}\n{waits}"), waits)
        .await;
    worker.chat.until_said("nothing is set to wake you").await;
    worker.chat.until(|chat| !chat.view.head.running).await;

    let heard = folded::prompts(&lead.chat.view.rows);
    assert!(
        !(heard.iter())
            .filter(|prompt| !prompt.starts_with("tool "))
            .any(|prompt| prompt.contains(waits)),
        "{heard:#?}"
    );
}

/// A worker's session was resumed in the mode it once ran in, YOLO, by a lead now in Normal.
#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_worker_starts_in_no_stronger_mode_than_its_lead() {
    let root = tempfile::tempdir().expect("temp dir");
    let root = sikemux_process::files::real_path(root.path()).expect("canonical");
    let project = root.join("project");
    std::fs::create_dir_all(root.join("home")).expect("home");
    std::fs::create_dir(&project).expect("project");
    let socket = root.join("core.sock");
    let _core = start_core(&root, &socket);
    let (app, _events) = CoreClient::connect(&socket).await.expect("connect");
    let accounts = json!({
        "profiles": [{
            "id": "fake",
            "name": "Fake",
            "provider": "grok",
            "accent": "#a277ff",
            "executablePath": FAKE_AGENT,
        }],
    });
    app.call("setAgentAccounts", accounts)
        .await
        .expect("accounts");
    let added = json!({ "id": "widget", "name": "widget", "path": project });
    app.call("addProject", added).await.expect("the project");
    app.call("setAgentDefaults", json!({ "permissionMode": "bypass" }))
        .await
        .expect("the defaults");
    let (lead, _) = app
        .start_chat("grok:fake".into(), "widget".into(), None)
        .await
        .expect("the lead starts");
    let mut lead = Agent::open(&socket, &lead).await;
    let spawned = lead
        .tool(
            "agent.spawn",
            json!({ "cli": "grok", "title": "Say hello", "prompt": "hello" }),
        )
        .await
        .expect("a worker");
    let worker_id = spawned["agentId"].as_str().expect("its id");
    let mut worker = Agent::open(&socket, worker_id).await;
    worker.chat.until_said("hello").await;
    worker.chat.until(|chat| !chat.view.head.running).await;
    assert_eq!(
        worker.chat.view.head.permission_mode,
        PermissionMode::Bypass
    );
    let session = (worker.chat.view.head.session_id.clone()).expect("the worker's session");

    let group = root.join("home/.grok/sessions/project");
    let kept = group.join(&session);
    std::fs::create_dir_all(&kept).expect("the session's folder");
    std::fs::write(group.join(".cwd"), project.to_string_lossy().as_bytes()).expect("its project");
    let summary = json!({ "info": { "id": session, "cwd": project } });
    std::fs::write(kept.join("summary.json"), summary.to_string()).expect("its summary");
    let said = json!({ "type": "user", "content": "hello" });
    std::fs::write(kept.join("chat_history.jsonl"), format!("{said}\n")).expect("its history");

    lead.tool("agent.close", json!({ "agents": [spawned["name"]] }))
        .await
        .expect("the worker closes");
    app.ask(ask::AcpSetPermissionMode {
        agent_id: lead.id.clone(),
        mode: PermissionMode::WorkspaceWrite,
    })
    .await
    .expect("the lead asks from now on");
    let resumed = lead
        .tool(
            "agent.spawn",
            json!({ "resume": session, "title": "Say hello", "prompt": "hello again" }),
        )
        .await
        .expect("the worker again");
    let worker = Agent::open(&socket, resumed["agentId"].as_str().expect("its id")).await;
    assert_eq!(
        worker.chat.view.head.permission_mode,
        PermissionMode::WorkspaceWrite
    );
}

/// An OMP chat in Normal ran commands through Sikemux's tools with nobody asked, since OMP asks
/// before its own shell only.
#[tokio::test(flavor = "multi_thread")]
async fn a_command_an_omp_chat_starts_follows_the_chats_mode() {
    let root = tempfile::tempdir().expect("temp dir");
    let root = sikemux_process::files::real_path(root.path()).expect("canonical");
    let project = root.join("project");
    std::fs::create_dir_all(root.join("home")).expect("home");
    std::fs::create_dir(&project).expect("project");
    let socket = root.join("core.sock");
    let _core = start_core(&root, &socket);
    let (app, _events) = CoreClient::connect(&socket).await.expect("connect");
    let added = json!({ "id": "widget", "name": "widget", "path": project });
    app.call("addProject", added).await.expect("the project");
    let launch: ChatLaunch = serde_json::from_value(json!({
        "agentId": "agent-1",
        "provider": "omp",
        "cwd": project,
        "program": FAKE_AGENT,
        "args": ["acp"],
        "env": {},
        "mcpServers": [],
        "resumeId": null,
        "permissionMode": "workspace-write",
        "model": null,
        "modelProvider": null,
        "effort": null,
        "account": null,
        "fallbacks": [],
    }))
    .expect("launch");
    app.acp_start(launch).await.expect("the chat");
    let mut agent = Agent::open(&socket, "agent-1").await;

    let start = |command: &str| json!({ "command": command, "idempotencyKey": command });
    let waiting = agent
        .tool("process.start", start("touch started"))
        .await
        .expect("a run");
    assert_eq!(waiting["status"], "awaiting-trust", "{waiting}");
    assert!(!project.join("started").exists());
    let ask = trust_ask(&app).await;
    assert_eq!(ask["commands"][0]["command"], "touch started", "{ask}");
    answer_trust(&app, &ask, true).await;
    exists(&project.join("started")).await;

    let check = json!({ "title": "t", "prompt": "p", "every": 3600, "check": "touch checked" });
    let (refused, ()) = tokio::join!(agent.tool("trigger.add", check.clone()), async {
        let ask = trust_ask(&app).await;
        assert_eq!(ask["commands"][0]["command"], "touch checked", "{ask}");
        answer_trust(&app, &ask, false).await;
    });
    let refused = refused.expect_err("a refusal");
    assert!(refused.contains("did not approve"), "{refused}");
    assert!(!project.join("checked").exists());

    app.ask(ask::AcpSetPermissionMode {
        agent_id: "agent-1".into(),
        mode: PermissionMode::Bypass,
    })
    .await
    .expect("YOLO");
    agent
        .tool("process.start", start("touch freely"))
        .await
        .expect("a run");
    exists(&project.join("freely")).await;
    agent.tool("trigger.add", check).await.expect("a trigger");
    assert!(project.join("checked").exists());
}

async fn trust_ask(app: &CoreClient) -> Value {
    let deadline = Instant::now() + WAIT;
    loop {
        let asks = app.call("trustAsks", Value::Null).await.expect("asks");
        if let Some(ask) = asks.get(0) {
            return ask.clone();
        }
        assert!(Instant::now() < deadline, "nobody was asked");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn answer_trust(app: &CoreClient, ask: &Value, trust: bool) {
    let answer = json!({ "id": ask["id"], "trust": trust });
    app.call("answerTrust", answer).await.expect("answered");
}

async fn exists(path: &Path) {
    let deadline = Instant::now() + WAIT;
    while !path.exists() {
        assert!(Instant::now() < deadline, "{} never came", path.display());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A worker ended its turn on a build left running in the background, which wakes it as it ends,
/// and its lead was told it had finished.
#[tokio::test(flavor = "multi_thread")]
async fn a_worker_that_ends_on_its_own_background_command_does_not_wake_its_lead() {
    let root = tempfile::tempdir().expect("temp dir");
    let root = sikemux_process::files::real_path(root.path()).expect("canonical");
    let (project, claude) = (root.join("project"), root.join("claude"));
    for dir in [&root.join("home"), &project, &claude] {
        std::fs::create_dir_all(dir).expect("a folder");
    }
    std::fs::write(
        claude.join("fake-account.json"),
        json!({ "loggedIn": true, "authMethod": "claude.ai", "email": "qa@example.com", "subscriptionType": "max" }).to_string(),
    )
    .expect("an account");
    git(&project, &["init", "--quiet", "-b", "main"]);
    commit_file(&project, "base.txt", "base\n", "base");
    let socket: PathBuf = root.join("core.sock");
    let _core = start_core(&root, &socket);
    let (app, _events) = CoreClient::connect(&socket).await.expect("connect");
    let accounts = json!({ "profiles": [
        { "id": "builtin-claude", "name": "Claude", "provider": "claude", "accent": "#d97757", "executablePath": FAKE_CLAUDE, "configPath": claude },
        { "id": "fake", "name": "Fake", "provider": "omp", "accent": "#a277ff", "executablePath": FAKE_AGENT },
    ] });
    app.call("setAgentAccounts", accounts)
        .await
        .expect("accounts");
    let added = json!({ "id": "widget", "name": "widget", "path": project });
    app.call("addProject", added).await.expect("the project");
    let (lead, _) = app
        .start_chat("omp:fake".into(), "widget".into(), None)
        .await
        .expect("the lead starts");
    let mut lead = Agent::open(&socket, &lead).await;
    let spawned = lead
        .tool(
            "agent.spawn",
            json!({ "cli": "claude", "title": "Render", "prompt": "hello" }),
        )
        .await
        .expect("a worker");
    let mut worker = Agent::open(&socket, spawned["agentId"].as_str().expect("its id")).await;
    lead.chat
        .until(|chat| letters(&chat.view.rows).any(|text| text.contains("hello")))
        .await;

    worker
        .says("background".to_owned(), "waiting on the render")
        .await;
    worker.chat.until(|chat| !chat.view.head.running).await;
    let listed = lead.tool("agent.list", json!({})).await.expect("the list");
    assert!(listed.to_string().contains("Poll the render"), "{listed}");

    let asks = "Should I render it again?";
    worker
        .says(format!("shell echo '{asks}'; exit #"), asks)
        .await;
    lead.chat
        .until(|chat| letters(&chat.view.rows).any(|text| text.contains(asks)))
        .await;
    let heard: Vec<&str> = letters(&lead.chat.view.rows).collect();
    assert!(
        !(heard.iter()).any(|text| text.contains("waiting on the render")),
        "{heard:#?}"
    );
}

/// A worker's repeating check fired, its turn ended still waiting on it, and the worker was told
/// nothing was set to wake it.
#[tokio::test(flavor = "multi_thread")]
async fn a_worker_still_waiting_on_its_repeating_check_once_that_fired_is_not_sent_back() {
    let root = tempfile::tempdir().expect("temp dir");
    let root = sikemux_process::files::real_path(root.path()).expect("canonical");
    let project = root.join("project");
    std::fs::create_dir_all(root.join("home")).expect("home");
    std::fs::create_dir(&project).expect("project");
    git(&project, &["init", "--quiet", "-b", "main"]);
    commit_file(&project, "base.txt", "base\n", "base");
    let says = root.join("says");
    std::fs::write(&says, "busy, and a stray folder").expect("what the check says");
    let socket: PathBuf = root.join("core.sock");
    let _core = start_core(&root, &socket);
    let (app, _events) = CoreClient::connect(&socket).await.expect("connect");
    let accounts = json!({
        "profiles": [{
            "id": "fake",
            "name": "Fake",
            "provider": "omp",
            "accent": "#a277ff",
            "executablePath": FAKE_AGENT,
        }],
    });
    app.call("setAgentAccounts", accounts)
        .await
        .expect("accounts");
    let added = json!({ "id": "widget", "name": "widget", "path": project });
    app.call("addProject", added).await.expect("the project");
    let (lead, _) = app
        .start_chat("omp:fake".into(), "widget".into(), None)
        .await
        .expect("the lead starts");
    let mut lead = Agent::open(&socket, &lead).await;
    let spawned = lead
        .tool(
            "agent.spawn",
            json!({ "cli": "omp", "title": "Say hello", "prompt": "hello" }),
        )
        .await
        .expect("a worker");
    let worker_id = spawned["agentId"].as_str().expect("its id");
    let mut worker = Agent::open(&socket, worker_id).await;
    worker.chat.until_said("hello").await;
    worker
        .tool(
            "trigger.add",
            json!({
                "title": "checkout free",
                "prompt": "Take the pictures.",
                "every": 60,
                "check": format!("cat '{}'", says.display()),
            }),
        )
        .await
        .expect("the trigger");
    std::fs::write(&says, "I'm waiting for the other run to end.").expect("what the check says");

    worker.chat.until_said("for the other run to end").await;
    worker.chat.until(|chat| !chat.view.head.running).await;
    reads(
        &mut lead,
        worker_id,
        "waiting on a repeating check: checkout free",
    )
    .await;
    let heard = folded::prompts(&worker.chat.view.rows);
    assert!(
        !(heard.iter()).any(|prompt| prompt.contains("nothing is set to wake you")),
        "{heard:#?}"
    );
}

/// A file a shell command wrote is credited to its agent only once the write settles, after the
/// turn ended, and the turn read "done, no changes" for good.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_whose_shell_command_wrote_a_file_reads_uncommitted() {
    let root = tempfile::tempdir().expect("temp dir");
    let root = sikemux_process::files::real_path(root.path()).expect("canonical");
    let project = root.join("project");
    std::fs::create_dir_all(root.join("home")).expect("home");
    std::fs::create_dir(&project).expect("project");
    git(&project, &["init", "--quiet", "-b", "main"]);
    commit_file(&project, "base.txt", "base\n", "base");

    let socket: PathBuf = root.join("core.sock");
    let _core = start_core(&root, &socket);
    let (app, _events) = CoreClient::connect(&socket).await.expect("connect");
    let accounts = json!({
        "profiles": [{
            "id": "fake",
            "name": "Fake",
            "provider": "omp",
            "accent": "#a277ff",
            "executablePath": FAKE_AGENT,
        }],
    });
    app.call("setAgentAccounts", accounts)
        .await
        .expect("accounts");
    let added = json!({ "id": "widget", "name": "widget", "path": project });
    app.call("addProject", added).await.expect("the project");
    app.call("setAgentDefaults", json!({ "permissionMode": "bypass" }))
        .await
        .expect("the defaults");
    let (writer, _) = app
        .start_chat("omp:fake".into(), "widget".into(), None)
        .await
        .expect("the writer starts");
    let (onlooker, _) = app
        .start_chat("omp:fake".into(), "widget".into(), None)
        .await
        .expect("the onlooker starts");
    let mut writer = Agent::open(&socket, &writer).await;
    let mut onlooker = Agent::open(&socket, &onlooker).await;
    writer.run("echo hello > notes.txt").await;
    writer.chat.until(|chat| chat.turns_ended() >= 1).await;

    reads(&mut onlooker, &writer.id, "done, uncommitted").await;

    // Told of that turn along with it, Claude took `/autocompact 1m` for plain words.
    let heard = writer.says("/context".into(), "/context").await;
    assert_eq!(heard.trim(), "/context");
}

/// Waits for `agent_list` to say the turn of agent `id` stands as `stands`.
async fn reads(onlooker: &mut Agent, id: &str, stands: &str) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let listed = onlooker
            .tool("agent.list", json!({ "full": true }))
            .await
            .expect("the agents");
        let turn = (listed["agents"].as_array().into_iter().flatten())
            .find(|agent| agent["agentId"] == id)
            .map(|agent| agent["turn"].as_str().unwrap_or_default().to_owned())
            .unwrap_or_default();
        if turn.starts_with(stands) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the turn reads {turn:?}, not {stands:?}"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// An agent in a folder that is not a git checkout itself read "committed, not landed" after
/// every turn that followed an edit, whatever git said in the repository it worked in.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_in_a_folder_of_repositories_reads_the_one_it_changed() {
    let root = tempfile::tempdir().expect("temp dir");
    let root = sikemux_process::files::real_path(root.path()).expect("canonical");
    let project = root.join("project");
    let inner = project.join("inner");
    std::fs::create_dir_all(root.join("home")).expect("home");
    std::fs::create_dir_all(&inner).expect("inner");
    git(&inner, &["init", "--quiet", "-b", "main"]);
    commit_file(&inner, "base.txt", "base\n", "base");

    let socket: PathBuf = root.join("core.sock");
    let _core = start_core(&root, &socket);
    let (app, _events) = CoreClient::connect(&socket).await.expect("connect");
    let accounts = json!({
        "profiles": [{
            "id": "fake",
            "name": "Fake",
            "provider": "omp",
            "accent": "#a277ff",
            "executablePath": FAKE_AGENT,
        }],
    });
    app.call("setAgentAccounts", accounts)
        .await
        .expect("accounts");
    let added = json!({ "id": "widget", "name": "widget", "path": project });
    app.call("addProject", added).await.expect("the project");
    app.call("setAgentDefaults", json!({ "permissionMode": "bypass" }))
        .await
        .expect("the defaults");
    let (writer, _) = app
        .start_chat("omp:fake".into(), "widget".into(), None)
        .await
        .expect("the writer starts");
    let (onlooker, _) = app
        .start_chat("omp:fake".into(), "widget".into(), None)
        .await
        .expect("the onlooker starts");
    let mut writer = Agent::open(&socket, &writer).await;
    let mut onlooker = Agent::open(&socket, &onlooker).await;
    let commit = "git -C inner -c user.name=Test -c user.email=test@example.com commit --quiet";

    let notes = inner.join("notes.txt");
    let said = writer
        .says(format!("edit {}", notes.display()), "edited")
        .await;
    assert!(said.contains("Ok"), "{said}");

    writer
        .run(&format!("git -C inner add notes.txt && {commit} -m notes"))
        .await;
    reads(&mut onlooker, &writer.id, "done, landed").await;

    writer
        .run(&format!(
            "git -C inner checkout --quiet -b side && echo more >> inner/notes.txt && {commit} -am more"
        ))
        .await;
    reads(&mut onlooker, &writer.id, "done, committed, not landed").await;
}

/// A file in `deps` last read, and changed, `hours` ago.
fn built(deps: &Path, name: &str, hours: u64) {
    let file = deps.join(name);
    std::fs::write(&file, "built").expect("the build output");
    let at = std::time::SystemTime::now() - Duration::from_secs(hours * 3600);
    let times = std::fs::FileTimes::new().set_accessed(at).set_modified(at);
    (std::fs::File::options().write(true).open(&file))
        .and_then(|opened| opened.set_times(times))
        .expect("its times");
}

/// The merge queue's checkout reached 170 GB: every land built there in a new copy of each crate,
/// and nothing ever dropped the old ones.
#[tokio::test(flavor = "multi_thread")]
async fn a_land_trims_the_merge_queues_old_builds_and_keeps_the_newest() {
    let root = tempfile::tempdir().expect("temp dir");
    let root = sikemux_process::files::real_path(root.path()).expect("canonical");
    let project = root.join("project");
    std::fs::create_dir_all(root.join("home")).expect("home");
    std::fs::create_dir(&project).expect("project");
    git(&project, &["init", "--quiet", "-b", "main"]);
    commit_file(&project, ".gitignore", "/target\n", "base");
    commit_file(
        &project,
        "sikemux.json",
        r#"{"version":1,"landChecks":[{"label":"noop","command":"true","when":["*.txt"]}]}"#,
        "land check",
    );

    let socket: PathBuf = root.join("core.sock");
    let _core = start_core(&root, &socket);
    let (app, _events) = CoreClient::connect(&socket).await.expect("connect");
    let accounts = json!({
        "profiles": [{
            "id": "fake",
            "name": "Fake",
            "provider": "omp",
            "accent": "#a277ff",
            "executablePath": FAKE_AGENT,
        }],
    });
    app.call("setAgentAccounts", accounts)
        .await
        .expect("accounts");
    let added = json!({ "id": "widget", "name": "widget", "path": project });
    app.call("addProject", added).await.expect("the project");
    app.call("setAgentDefaults", json!({ "permissionMode": "bypass" }))
        .await
        .expect("the defaults");
    let (lead, _) = app
        .start_chat("omp:fake".into(), "widget".into(), None)
        .await
        .expect("the lead starts");
    let mut lead = Agent::open(&socket, &lead).await;
    let spawned = lead
        .tool(
            "agent.spawn",
            json!({ "cli": "omp", "checkout": "own", "title": "Say hello", "prompt": "hello" }),
        )
        .await
        .expect("a worker");
    let mut worker = Agent::open(&socket, spawned["agentId"].as_str().expect("its id")).await;
    worker.chat.until_said("hello").await;

    for change in ["one", "two"] {
        if change == "two" {
            let target = root.join("project.worktrees/.merge-queue/target");
            let (deps, fingerprints) =
                (target.join("debug/deps"), target.join("debug/.fingerprint"));
            std::fs::create_dir_all(&deps).expect("deps");
            std::fs::write(target.join(".rustc_info.json"), "{}").expect("cargo's mark");
            for (hash, hours) in [("a", 1), ("b", 2), ("c", 3), ("d", 30), ("e", 40)] {
                built(&deps, &format!("libwidget-{hash}.rlib"), hours);
                built(&deps, &format!("libwidget-{hash}.rmeta"), hours);
                let fingerprint = fingerprints.join(format!("widget-{hash}"));
                std::fs::create_dir_all(&fingerprint).expect("fingerprint");
                std::fs::write(fingerprint.join("lib-widget"), "0").expect("fingerprint");
            }
        }
        worker
            .run(&format!(
                "printf '{change}\\n' > {change}.txt && git add {change}.txt && git -c user.name=Test -c user.email=test@example.com commit -qm 'worker: {change}'"
            ))
            .await;
        let before = git(&project, &["rev-parse", "main"]);
        worker
            .tool("git.commit", json!({ "land": true }))
            .await
            .expect("it lands");
        moved(&project, "main", &before).await;
    }

    let target = root.join("project.worktrees/.merge-queue/target/debug");
    let left = |dir: &str| {
        let mut names: Vec<String> = std::fs::read_dir(target.join(dir))
            .expect("the folder")
            .map(|entry| {
                entry
                    .expect("an entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    };
    let deadline = Instant::now() + WAIT;
    while left("deps").len() > 6 {
        assert!(
            Instant::now() < deadline,
            "never trimmed: {:?}",
            left("deps")
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        left("deps"),
        [
            "libwidget-a.rlib",
            "libwidget-a.rmeta",
            "libwidget-b.rlib",
            "libwidget-b.rmeta",
            "libwidget-c.rlib",
            "libwidget-c.rmeta"
        ]
    );
    assert_eq!(left(".fingerprint"), ["widget-a", "widget-b", "widget-c"]);
}

/// A lead's message to its closed worker reopens it and starts its turn at once: the reopen is no
/// turn the worker needs to rest after.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_to_a_closed_agent_starts_its_turn_at_once() {
    let root = tempfile::tempdir().expect("temp dir");
    let root = sikemux_process::files::real_path(root.path()).expect("canonical");
    let project = root.join("project");
    std::fs::create_dir_all(root.join("home")).expect("home");
    std::fs::create_dir(&project).expect("project");
    let socket: PathBuf = root.join("core.sock");
    let mut stopping = start_core(&root, &socket);
    let (app, _events) = CoreClient::connect(&socket).await.expect("connect");
    let accounts = json!({
        "profiles": [{
            "id": "fake",
            "name": "Fake",
            "provider": "omp",
            "accent": "#a277ff",
            "executablePath": FAKE_AGENT,
        }],
    });
    app.call("setAgentAccounts", accounts)
        .await
        .expect("accounts");
    let added = json!({ "id": "widget", "name": "widget", "path": project });
    app.call("addProject", added).await.expect("the project");
    let (lead_id, _) = app
        .start_chat("omp:fake".into(), "widget".into(), None)
        .await
        .expect("the lead starts");
    let mut lead = Agent::open(&socket, &lead_id).await;
    let spawned = lead
        .tool(
            "agent.spawn",
            json!({ "cli": "omp", "title": "Say hello", "prompt": "hello" }),
        )
        .await
        .expect("a worker");
    let closed = spawned["agentId"].as_str().expect("its id").to_owned();
    let mut worker = Agent::open(&socket, &closed).await;
    worker.chat.until_said("hello").await;
    worker.chat.until(|chat| !chat.view.head.running).await;
    app.call("closeChat", json!({ "agentId": closed }))
        .await
        .expect("close");
    let workspace = root.join("data").join("workspace.json");
    let deadline = Instant::now() + WAIT;
    let open = |saved: String| {
        let saved: Value = serde_json::from_str(&saved).unwrap_or_default();
        (saved["agents"].as_array().into_iter().flatten()).any(|agent| agent["id"] == closed)
    };
    while std::fs::read_to_string(&workspace).is_ok_and(open) {
        assert!(Instant::now() < deadline, "the close was never saved");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    drop((lead, worker));
    let _ = app.ask(ask::Shutdown { stop_all: true }).await;
    stopping.0.wait().expect("the core stops");
    drop(app);

    let _core = start_core(&root, &socket);
    let (app, _events) = CoreClient::connect(&socket).await.expect("connect");
    app.ask(ask::RegisterWindow).await.expect("the window");
    let mut lead = Agent::open(&socket, &lead_id).await;
    let sent = Instant::now();
    let answer = lead
        .tool(
            "agent.send",
            json!({ "to": closed, "text": "pick this up" }),
        )
        .await
        .expect("the message");
    assert_eq!(answer["delivery"], "reopened", "{answer}");
    let mut reopened = Agent::open(&socket, &closed).await;
    reopened.chat.until_said("pick this up").await;
    let took = sent.elapsed();
    assert!(
        took < Duration::from_secs(10),
        "its turn started {took:?} after the send"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn git_shim_skips_trailers_in_external_repos_honors_opt_out_and_keeps_dco_last() {
    let root = tempfile::tempdir().expect("temp dir");
    let root = sikemux_process::files::real_path(root.path()).expect("canonical");
    let project = root.join("project");
    let external = root.join("external-oss");
    std::fs::create_dir_all(root.join("home")).expect("home");
    std::fs::create_dir(&project).expect("project");
    std::fs::create_dir(&external).expect("external");

    for repo in [&project, &external] {
        git(repo, &["init", "--quiet", "-b", "main"]);
        git(repo, &["config", "user.name", "Test"]);
        git(repo, &["config", "user.email", "test@example.com"]);
        commit_file(repo, "base.txt", "base\n", "base");
    }

    let socket: PathBuf = root.join("core.sock");
    let _core = start_core(&root, &socket);
    let (app, _events) = CoreClient::connect(&socket).await.expect("connect");
    let accounts = json!({
        "profiles": [{
            "id": "fake",
            "name": "Fake",
            "provider": "omp",
            "accent": "#a277ff",
            "executablePath": FAKE_AGENT,
        }],
    });
    app.call("setAgentAccounts", accounts)
        .await
        .expect("accounts");
    let added = json!({ "id": "widget", "name": "widget", "path": project });
    app.call("addProject", added).await.expect("the project");
    app.call("setAgentDefaults", json!({ "permissionMode": "bypass" }))
        .await
        .expect("the defaults");

    let (lead_id, _) = app
        .start_chat("omp:fake".into(), "widget".into(), None)
        .await
        .expect("the lead starts");
    let mut lead = Agent::open(&socket, &lead_id).await;
    let spawned = lead
        .tool(
            "agent.spawn",
            json!({ "cli": "omp", "checkout": "own", "title": "Check trailers", "prompt": "hello" }),
        )
        .await
        .expect("a worker");
    let worker_id = spawned["agentId"].as_str().expect("its id");
    let worker_name = spawned["name"].as_str().expect("its name").to_owned();
    let mut worker = Agent::open(&socket, worker_id).await;
    worker.chat.until_said("hello").await;

    // 1. Raw git commit inside external repo -> ZERO Agent / Agent-Signature trailers.
    let ext = external.display();
    worker
        .run(&format!(
            "cd '{ext}' && printf 'fix\\n' > patch.txt && git add patch.txt && git commit -qs -m 'upstream fix'"
        ))
        .await;
    let ext_msg = git(&external, &["log", "-1", "--format=%B"]);
    assert!(
        !ext_msg.contains("Agent:") && !ext_msg.contains("Agent-Signature:"),
        "external git commit leaked trailers: {ext_msg}"
    );
    assert_eq!(
        ext_msg.lines().last(),
        Some("Signed-off-by: Test <test@example.com>"),
        "{ext_msg}"
    );

    // 2. Raw git commit -s inside project worktree -> Agent + Agent-Signature BEFORE Signed-off-by.
    let wt_file = root.join("wt-top.txt");
    worker
        .run(&format!(
            "git rev-parse --show-toplevel > '{}' && printf 'in-project\\n' > work.txt && git add work.txt && git commit -qs -m 'project dco fix'",
            wt_file.display()
        ))
        .await;
    let wt_top = std::fs::read_to_string(&wt_file).expect("worktree path");
    let wt_path = PathBuf::from(wt_top.trim());
    let dco_sha = git(&wt_path, &["rev-parse", "HEAD"]);
    let wt_msg = git(&wt_path, &["log", "-1", "--format=%B"]);
    let wt_trailers: Vec<&str> = wt_msg
        .trim_end()
        .rsplit("\n\n")
        .next()
        .unwrap_or_default()
        .lines()
        .collect();
    assert!(
        wt_trailers.iter().any(|line| line.starts_with("Agent: ")),
        "project worktree commit missing Agent trailer: {wt_msg}"
    );
    assert!(
        wt_trailers
            .iter()
            .any(|line| line.starts_with("Agent-Signature: ")),
        "project worktree commit missing Agent-Signature trailer: {wt_msg}"
    );
    assert_eq!(
        wt_trailers.last().copied(),
        Some("Signed-off-by: Test <test@example.com>"),
        "Signed-off-by was buried above Agent trailers: {wt_msg}"
    );
    let wrote_dco = lead
        .tool("agent.wrote", json!({ "target": dco_sha }))
        .await
        .expect("who wrote dco commit");
    assert_eq!(
        owners(&wrote_dco),
        [("agent".to_owned(), worker_name.clone())],
        "{wrote_dco}"
    );

    // 3. Raw git commit inside project worktree with sikemux.trailers = false -> ZERO Agent trailers,
    //    while who_wrote still tracks the agent via the local signed note.
    worker
        .run("git config --bool sikemux.trailers false && printf 'quiet\\n' > quiet.txt && git add quiet.txt && git commit -qm 'opt out'")
        .await;
    let opt_out_sha = git(&wt_path, &["rev-parse", "HEAD"]);
    let opt_out_msg = git(&wt_path, &["log", "-1", "--format=%B"]);
    assert!(
        !opt_out_msg.contains("Agent:") && !opt_out_msg.contains("Agent-Signature:"),
        "sikemux.trailers=false still injected trailers: {opt_out_msg}"
    );
    let wrote_opt_out = lead
        .tool("agent.wrote", json!({ "target": opt_out_sha }))
        .await
        .expect("who wrote opt-out commit");
    assert_eq!(
        owners(&wrote_opt_out),
        [("agent".to_owned(), worker_name)],
        "{wrote_opt_out}"
    );
}
