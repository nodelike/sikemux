#![cfg(unix)]
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::string_slice,
    clippy::panic,
    reason = "a failing test helper is meant to panic"
)]

//! Two cores on this machine standing in for two hosts on one account: they
//! link with a join ticket and the second host's approval, an agent on the
//! first starts a worker on the second from its own checkout, the two message
//! each other, and the worker's commits come back to a branch in the lead's
//! checkout.

mod folded;

use sikemux_wire::protocol::ask;
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use folded::Chat;
use serde_json::{json, Value};
use sikemux_client::client::CoreClient;
use sikemux_client::remote::SecretKey;
use sikemux_core::client::probe;
use sikemux_core::server::{self, ServerConfig, ServerError};
use sikemux_wire::accounts::protocol::JoinTicket;
use sikemux_wire::protocol::{ChatContext, RemoteStatus};

const WAIT: Duration = Duration::from_secs(90);
const FAKE_AGENT: &str = env!("CARGO_BIN_EXE_sikemux-fake-acp-agent");
const ACCOUNT: &str = "user_2test";
const ORIGIN: &str = "https://example.com/acme/widget.git";

/// The shared vector's throwaway signing key, which a debug core trusts as
/// the local accounts server's.
fn signing_key() -> aws_lc_rs::signature::Ed25519KeyPair {
    use base64::Engine;
    let vector: Value =
        serde_json::from_str(include_str!("../../../server/protocol/vectors/join.json"))
            .expect("vector");
    let pem = vector["privateKeyPem"].as_str().expect("pem");
    let body: String = pem
        .lines()
        .filter(|line| !line.starts_with("-----"))
        .collect();
    let der = base64::engine::general_purpose::STANDARD
        .decode(body)
        .expect("der");
    aws_lc_rs::signature::Ed25519KeyPair::from_pkcs8_maybe_unchecked(&der).expect("key")
}

fn init_env(home: &Path) {
    static ENV: Once = Once::new();
    ENV.call_once(|| {
        let vector: Value =
            serde_json::from_str(include_str!("../../../server/protocol/vectors/join.json"))
                .expect("vector");
        let dev = home.join(".config/sikemux/dev");
        std::fs::create_dir_all(&dev).expect("dev folder");
        std::fs::write(
            dev.join("join-signing-key.pem"),
            vector["privateKeyPem"].as_str().expect("pem"),
        )
        .expect("dev key");
        sikemux_process::user_environment::stand_ins_only_from_now();
        std::env::set_var("HOME", home);
        std::env::set_var("SHELL", "/bin/sh");
        std::env::remove_var("SIKEMUX_SHELL");
    });
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = sikemux_process::user_environment::command("git")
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

struct TestCore {
    socket: PathBuf,
    thread: Option<JoinHandle<Result<(), ServerError>>>,
}

impl Drop for TestCore {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            let socket = self.socket.clone();
            let _ = std::thread::spawn(move || {
                let runtime = tokio::runtime::Runtime::new().expect("runtime");
                runtime.block_on(async {
                    if let Ok((client, _events)) = CoreClient::connect(&socket).await {
                        let _ = client.ask(ask::Shutdown { stop_all: true }).await;
                    }
                });
            })
            .join();
            let _ = thread.join();
        }
    }
}

/// A core signed in to the account, remote access on, on loopback only.
fn start_core(dir: &Path) -> TestCore {
    std::fs::create_dir_all(dir).expect("core folder");
    let socket = dir.join("core.sock");
    let mut remote = socket.as_os_str().to_owned();
    remote.push(".remote.json");
    let stored = json!({
        "enabled": true,
        "owner": ACCOUNT,
        "devices": [],
    });
    std::fs::write(remote, stored.to_string()).expect("remote file");
    server::remote::trust_remote_file(&socket, &SecretKey::generate()).expect("host key");
    let config = ServerConfig {
        idle_exit: Duration::from_secs(600),
        cli_endpoint: Some(dir.join("cli.json")),
        // A data folder puts the core's git guard on agents' PATH, which in a
        // test is this test binary.
        data_dir: None,
        remote_direct_only: true,
        ..ServerConfig::new(socket.clone())
    };
    let endpoint = dir.join("cli.json");
    let thread = std::thread::spawn(move || server::run(config));
    let deadline = Instant::now() + WAIT;
    while probe(&socket, Duration::from_secs(1)).is_err() || !endpoint.exists() {
        assert!(Instant::now() < deadline, "the core never answered");
        std::thread::sleep(Duration::from_millis(5));
    }
    TestCore {
        socket,
        thread: Some(thread),
    }
}

async fn publish(app: &CoreClient, project: &Path) {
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
        .expect("the accounts");
    let project = json!({ "id": "widget", "name": "widget", "path": project });
    app.call("addProject", project).await.expect("the project");
    app.call("setAgentDefaults", json!({ "permissionMode": "bypass" }))
        .await
        .expect("the defaults");
}

async fn listening(app: &CoreClient) -> RemoteStatus {
    let deadline = Instant::now() + WAIT;
    loop {
        let status = app.remote_status().await.expect("remote status");
        if !status.addresses.is_empty() {
            return status;
        }
        assert!(Instant::now() < deadline, "remote access never listened");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn ticket(host: &str, joiner: &str) -> JoinTicket {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs() as i64;
    let mut ticket: JoinTicket = serde_json::from_value(json!({
        "v": 1,
        "keyId": "dev-1",
        "account": ACCOUNT,
        "host": host,
        "phone": joiner,
        "issuedAt": now - 5,
        "expiresAt": now + 595,
        "signature": "0".repeat(128),
    }))
    .expect("ticket");
    let message = sikemux_core::join::ticket_message(&ticket);
    ticket.signature = hex::encode(signing_key().sign(message.as_bytes()).as_ref());
    ticket
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_starts_a_worker_on_a_linked_host_and_gets_its_commits_back() {
    let dir = tempfile::tempdir().expect("temp dir");
    init_env(&dir.path().join("home"));

    let lead_repo = dir.path().join("lead/widget");
    std::fs::create_dir_all(&lead_repo).expect("lead repo");
    git(&lead_repo, &["init", "--quiet", "-b", "main"]);
    git(&lead_repo, &["remote", "add", "origin", ORIGIN]);
    std::fs::write(lead_repo.join("a.txt"), "one\n").expect("a.txt");
    git(&lead_repo, &["add", "a.txt"]);
    git(&lead_repo, &["commit", "--quiet", "-m", "one"]);
    let studio_repo = dir.path().join("studio/widget");
    std::fs::create_dir_all(studio_repo.parent().expect("parent")).expect("studio folder");
    git(
        dir.path(),
        &[
            "clone",
            "--quiet",
            &lead_repo.to_string_lossy(),
            &studio_repo.to_string_lossy(),
        ],
    );
    git(&studio_repo, &["remote", "set-url", "origin", ORIGIN]);
    std::fs::write(lead_repo.join("a.txt"), "one\ntwo\n").expect("a.txt");
    git(&lead_repo, &["commit", "--quiet", "-am", "two"]);
    std::fs::write(lead_repo.join("b.txt"), "not committed\n").expect("b.txt");

    let lead_core = start_core(&dir.path().join("lead/core"));
    let studio_core = start_core(&dir.path().join("studio/core"));
    let (lead_app, lead_events) = CoreClient::connect(&lead_core.socket)
        .await
        .expect("lead app");
    let (studio_app, _studio_events) = CoreClient::connect(&studio_core.socket)
        .await
        .expect("studio app");
    publish(&lead_app, &lead_repo).await;
    publish(&studio_app, &studio_repo).await;
    let lead_status = listening(&lead_app).await;
    let studio_status = listening(&studio_app).await;

    let linking = tokio::spawn({
        let ticket = ticket(&studio_status.core_id, &lead_status.core_id);
        let addresses = studio_status.addresses.clone();
        let socket = lead_core.socket.clone();
        async move {
            let (app, _events) = CoreClient::connect(&socket).await.expect("lead app");
            app.call(
                "linkHost",
                json!({ "ticket": ticket, "name": "studio", "platform": "macos", "addresses": addresses }),
            )
            .await
        }
    });
    let linked = linking
        .await
        .expect("linking")
        .expect("the lead's host links");
    assert_eq!(linked["links"][0]["name"], "studio");
    let studio_links = studio_app
        .call("pairing", Value::Null)
        .await
        .expect("pairing");
    assert_eq!(studio_links["links"].as_array().map(Vec::len), Some(1));

    let (lead, _) = lead_app
        .start_chat("omp:fake".into(), "widget".into(), None)
        .await
        .expect("the lead starts");
    let mut said = Chat::new(lead_events, &lead);
    said.wait = WAIT;
    said.attached(&lead_app.acp_attach(lead.clone()).await.expect("attach"));
    let spawn = json!({
        "host": "studio",
        "cli": "omp",
        "uncommitted": true,
        "title": "Write c.txt",
        "prompt": "run cat b.txt && printf done > c.txt && git add c.txt && git -c user.name=W -c user.email=w@example.com commit -qm worker",
    });
    lead_app
        .ask(ask::AcpPrompt {
            agent_id: lead.clone(),
            message_id: None,
            text: format!("tool agent.spawn {spawn}"),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("prompt the lead");
    let answered = said.until_said("tool ").await;
    assert!(answered.contains("on studio"), "{answered}");
    let reported = said.until_said("Its commits came back to the branch").await;
    assert!(
        reported.contains("not committed"),
        "the worker saw the lead's uncommitted file: {reported}"
    );
    let branch = git(
        &lead_repo,
        &[
            "for-each-ref",
            "--format=%(refname:short)",
            "refs/heads/sikemux/studio",
        ],
    );
    assert!(!branch.is_empty(), "no branch came back");
    assert_eq!(
        git(&lead_repo, &["show", &format!("{branch}:c.txt")]),
        "done"
    );
    assert_eq!(
        git(&lead_repo, &["show", &format!("{branch}:b.txt")]),
        "not committed"
    );
    assert_eq!(
        git(&lead_repo, &["log", "-1", "--format=%s", &branch]),
        "worker"
    );

    let listed = json!({});
    lead_app
        .ask(ask::AcpPrompt {
            agent_id: lead.clone(),
            message_id: None,
            text: format!("tool agent.list {listed}"),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("prompt the lead");
    let list = said.until_said("tool answered").await;
    assert!(list.contains("studio"), "{list}");

    let worker_name = branch.rsplit('/').next().expect("worker name").to_owned();
    let read = json!({ "agent": format!("{worker_name} on studio") });
    lead_app
        .ask(ask::AcpPrompt {
            agent_id: lead.clone(),
            message_id: None,
            text: format!("tool agent.read {read}"),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("prompt the lead");
    let read = said.until_said("tool answered").await;
    assert!(read.contains("not committed"), "{read}");

    let send = json!({ "to": format!("{worker_name} on studio"), "text": "run echo second-task" });
    lead_app
        .ask(ask::AcpPrompt {
            agent_id: lead.clone(),
            message_id: None,
            text: format!("tool agent.send {send}"),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("prompt the lead");
    said.until_said("second-task").await;

    let (mate_app, mate_events) = CoreClient::connect(&lead_core.socket)
        .await
        .expect("another app");
    let (mate, _) = mate_app
        .start_chat("omp:fake".into(), "widget".into(), None)
        .await
        .expect("another agent here starts");
    let mut mate_said = Chat::new(mate_events, &mate);
    mate_said.wait = WAIT;
    mate_said.attached(&mate_app.acp_attach(mate.clone()).await.expect("attach"));
    let read = json!({ "agent": format!("{worker_name} on studio") });
    mate_app
        .ask(ask::AcpPrompt {
            agent_id: mate.clone(),
            message_id: None,
            text: format!("tool agent.read {read}"),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("prompt the other agent");
    let read = mate_said.until_said("tool answered").await;
    assert!(
        read.contains("second-task"),
        "an agent outside the worker's team could not read it on the person's own host: {read}"
    );
    let send = json!({ "to": format!("{worker_name} on studio"), "text": "run echo third-task" });
    mate_app
        .ask(ask::AcpPrompt {
            agent_id: mate.clone(),
            message_id: None,
            text: format!("tool agent.send {send}"),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("prompt the other agent");
    let sent = mate_said.until_said("tool answered").await;
    assert!(
        !sent.contains("not one of a team"),
        "the worker's host refused a message from the person's own host: {sent}"
    );
    said.until_said("third-task").await;

    let (loner_app, loner_events) = CoreClient::connect(&studio_core.socket)
        .await
        .expect("an app on studio");
    let (loner, _) = loner_app
        .start_chat("omp:fake".into(), "widget".into(), None)
        .await
        .expect("an agent on studio starts on no team");
    let mut loner_said = Chat::new(loner_events, &loner);
    loner_said.wait = WAIT;
    loner_said.attached(&loner_app.acp_attach(loner.clone()).await.expect("attach"));
    mate_app
        .ask(ask::AcpPrompt {
            agent_id: mate.clone(),
            message_id: None,
            text: "context".into(),
            paths: Vec::new(),
            context: vec![ChatContext {
                uri: format!("sikemux://agent/{loner}"),
                title: "@loner".into(),
                text: String::new(),
            }],
        })
        .await
        .expect("the person mentions the agent on studio");
    let note = mate_said.until_said(&format!("Agent id: {loner}")).await;
    assert!(note.contains("on studio"), "{note}");
    let send = json!({ "to": loner, "text": "run echo fourth-task" });
    mate_app
        .ask(ask::AcpPrompt {
            agent_id: mate.clone(),
            message_id: None,
            text: format!("tool agent.send {send}"),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("prompt the other agent");
    loner_said.until_said("fourth-task").await;
    let reply = json!({ "to": mate, "text": "run echo fifth-task" });
    loner_app
        .ask(ask::AcpPrompt {
            agent_id: loner.clone(),
            message_id: None,
            text: format!("tool agent.send {reply}"),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("prompt the agent on studio");
    mate_said.until_said("fifth-task").await;
    loner_app
        .call("closeAgents", json!({ "agentIds": [loner] }))
        .await
        .expect("the person closes the agent on studio");
    lead_app
        .call("closeAgents", json!({ "agentIds": [mate] }))
        .await
        .expect("the person closes the other agent");

    let inbox = lead_app.call("inbox", Value::Null).await.expect("inbox");
    let worker = inbox["remoteAgents"][0]["agentId"]
        .as_str()
        .expect("the worker's row")
        .to_owned();
    lead_app
        .call("closeAgents", json!({ "agentIds": [lead] }))
        .await
        .expect("the person closes the lead");
    lead_app
        .call("closeAgents", json!({ "agentIds": [worker] }))
        .await
        .expect("the person closes the worker its lead left");
    let inbox = lead_app.call("inbox", Value::Null).await.expect("inbox");
    assert_eq!(inbox["remoteAgents"], json!([]), "the worker's row stayed");
    let studio = studio_app
        .call("workspace", Value::Null)
        .await
        .expect("studio's workspace");
    let open = studio["agents"].as_array().expect("studio's agents");
    assert!(
        open.iter().all(|agent| agent["id"] != worker.as_str()),
        "the worker still runs on studio"
    );
}

async fn publish_accounts_only(app: &CoreClient) {
    let accounts = json!({
        "profiles": [
            {
                "id": "fake",
                "name": "Fake",
                "provider": "omp",
                "accent": "#a277ff",
                "executablePath": FAKE_AGENT,
            },
            {
                "id": "fake-grok",
                "name": "Fake Grok",
                "provider": "grok",
                "accent": "#fcfcfc",
                "executablePath": FAKE_AGENT,
            },
        ],
    });
    app.call("setAgentAccounts", accounts)
        .await
        .expect("the accounts");
    app.call("setAgentDefaults", json!({ "permissionMode": "bypass" }))
        .await
        .expect("the defaults");
}

struct RemoveDirOnDrop(Option<PathBuf>);

impl Drop for RemoveDirOnDrop {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

/// Regression: a remote worker running inside a managed host mirror (not persisted in the
/// remote host's `workspace.json`) can be switched via `agent_send(..., runOn: ...)` both when
/// live/`done` and after its process stopped, preserving its worktree and uncommitted edits,
/// while bad switches and genuinely closed workers are refused without double-wrapping errors.
#[tokio::test(flavor = "multi_thread")]
async fn remote_worker_in_host_mirror_switches_model_and_harness_via_run_on() {
    let dir = tempfile::tempdir().expect("temp dir");
    init_env(&dir.path().join("home"));

    let origin = format!(
        "https://example.com/acme/widget-runon-{}.git",
        uuid::Uuid::new_v4().simple()
    );
    let lead_repo = dir.path().join("lead/widget");
    std::fs::create_dir_all(&lead_repo).expect("lead repo");
    git(&lead_repo, &["init", "--quiet", "-b", "main"]);
    git(&lead_repo, &["remote", "add", "origin", &origin]);
    std::fs::write(lead_repo.join("a.txt"), "one\n").expect("a.txt");
    git(&lead_repo, &["add", "a.txt"]);
    git(&lead_repo, &["commit", "--quiet", "-m", "one"]);

    let lead_core = start_core(&dir.path().join("lead/core"));
    let studio_core = start_core(&dir.path().join("studio/core"));
    let (lead_app, lead_events) = CoreClient::connect(&lead_core.socket)
        .await
        .expect("lead app");
    let (studio_app, _studio_events) = CoreClient::connect(&studio_core.socket)
        .await
        .expect("studio app");
    publish(&lead_app, &lead_repo).await;
    // Do NOT register `widget` on studio so the remote worker runs in a managed host mirror.
    publish_accounts_only(&studio_app).await;
    let lead_status = listening(&lead_app).await;
    let studio_status = listening(&studio_app).await;

    let linking = tokio::spawn({
        let ticket = ticket(&studio_status.core_id, &lead_status.core_id);
        let addresses = studio_status.addresses.clone();
        let socket = lead_core.socket.clone();
        async move {
            let (app, _events) = CoreClient::connect(&socket).await.expect("lead app");
            app.call(
                "linkHost",
                json!({ "ticket": ticket, "name": "studio", "platform": "macos", "addresses": addresses }),
            )
            .await
        }
    });
    linking
        .await
        .expect("linking")
        .expect("the lead's host links");

    let (lead, _) = lead_app
        .start_chat("omp:fake".into(), "widget".into(), None)
        .await
        .expect("the lead starts");
    let mut said = Chat::new(lead_events, &lead);
    said.wait = WAIT;
    said.attached(&lead_app.acp_attach(lead.clone()).await.expect("attach"));

    let spawn = json!({
        "host": "studio",
        "cli": "omp",
        "title": "Mirror runOn",
        "prompt": "run printf keep-me > uncommitted.txt && echo mirror-cwd=$PWD",
    });
    lead_app
        .ask(ask::AcpPrompt {
            agent_id: lead.clone(),
            message_id: None,
            text: format!("tool agent.spawn {spawn}"),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("prompt the lead");
    let spawned = said.until_said("tool ").await;
    assert!(spawned.contains("on studio"), "{spawned}");
    let seeded = said.until_said("mirror-cwd=").await;
    let worktree_cwd = seeded
        .lines()
        .find_map(|line| line.split_once("mirror-cwd=").map(|(_, path)| path.trim()))
        .expect("worker reported cwd");
    assert!(
        worktree_cwd.contains("host-projects"),
        "expected managed host mirror worktree, got {worktree_cwd}"
    );
    let mut cleanup_worktrees = RemoveDirOnDrop(None);
    let mut cleanup_mirror = RemoveDirOnDrop(None);
    if let Some(worktrees_dir) = Path::new(worktree_cwd).parent() {
        cleanup_worktrees.0 = Some(worktrees_dir.to_path_buf());
        if let Some(stem) = worktrees_dir
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(".worktrees"))
        {
            if let Some(parent) = worktrees_dir.parent() {
                cleanup_mirror.0 = Some(parent.join(stem));
            }
        }
    }

    let studio_ws = studio_app
        .call("workspace", Value::Null)
        .await
        .expect("studio workspace");
    assert_eq!(
        studio_ws["agents"],
        json!([]),
        "managed host mirror worker must not be persisted into studio workspace.json"
    );
    assert_eq!(
        studio_ws["projects"],
        json!([]),
        "managed host mirror must not leak into studio projects"
    );

    let inbox = lead_app.call("inbox", Value::Null).await.expect("inbox");
    let worker = inbox["remoteAgents"][0]["agentId"]
        .as_str()
        .expect("the worker's row")
        .to_owned();

    // 1. Live `done` mirror worker: same-harness model switch via `runOn`.
    let send = json!({
        "to": worker,
        "runOn": "slow",
        "text": "run printf 'after-model=%s' \"$(cat uncommitted.txt)\"",
    });
    lead_app
        .ask(ask::AcpPrompt {
            agent_id: lead.clone(),
            message_id: None,
            text: format!("tool agent.send {send}"),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("prompt the lead");
    let switched = said.until_said("tool ").await;
    assert!(
        switched.contains("omp, slow"),
        "live mirror worker should switch model in place: {switched}"
    );
    assert!(
        !switched.contains("no longer on this host"),
        "live mirror worker must not fail as missing: {switched}"
    );
    said.until_said("after-model=keep-me").await;

    // 2. Invalid model switch fails cleanly without double-wrapping the error string.
    let bad = json!({
        "to": worker,
        "runOn": "no-such-model",
        "text": "echo should-not-run",
    });
    lead_app
        .ask(ask::AcpPrompt {
            agent_id: lead.clone(),
            message_id: None,
            text: format!("tool agent.send {bad}"),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("prompt the lead");
    let refused = said.until_said("tool ").await;
    assert!(
        refused.contains("no-such-model"),
        "expected model refusal, got: {refused}"
    );
    assert_eq!(
        refused.matches("was not switched or sent this:").count(),
        1,
        "error must not double-wrap switch prefix: {refused}"
    );

    // 3. Stopped mirror worker (moved to resting): `runOn` revives it in place.
    studio_app
        .ask(ask::AcpStop {
            agent_id: worker.clone(),
        })
        .await
        .expect("stop mirror worker on studio");
    let chats = studio_app.ask(ask::AcpList).await.expect("studio chats");
    assert!(
        chats.iter().all(|chat| chat.agent_id != worker),
        "mirror worker should no longer be live after AcpStop"
    );

    let revive = json!({
        "to": worker,
        "runOn": "fast",
        "text": "run printf 'after-revive=%s' \"$(cat uncommitted.txt)\"",
    });
    lead_app
        .ask(ask::AcpPrompt {
            agent_id: lead.clone(),
            message_id: None,
            text: format!("tool agent.send {revive}"),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("prompt the lead");
    let revived = said.until_said("tool ").await;
    assert!(
        revived.contains("omp, fast"),
        "stopped mirror worker should revive and switch model in place: {revived}"
    );
    said.until_said("after-revive=keep-me").await;

    // 4. Cross-harness switch on mirror worker preserves worktree & uncommitted edits.
    let cross = json!({
        "to": worker,
        "runOn": "grok/slow",
        "text": "run printf 'after-handoff=%s' \"$(cat uncommitted.txt)\"",
    });
    lead_app
        .ask(ask::AcpPrompt {
            agent_id: lead.clone(),
            message_id: None,
            text: format!("tool agent.send {cross}"),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("prompt the lead");
    let handed = said.until_said("tool ").await;
    assert!(
        handed.contains("grok, slow"),
        "mirror worker should hand off across harnesses in place: {handed}"
    );
    said.until_said("after-handoff=keep-me").await;

    let studio_ws = studio_app
        .call("workspace", Value::Null)
        .await
        .expect("studio workspace");
    assert_eq!(
        studio_ws["agents"],
        json!([]),
        "switching mirror worker must not leak it into studio workspace.json"
    );

    // 5. Switch errors from the linked host are wrapped once, not doubled.
    let bad_run_on = json!({
        "to": worker,
        "runOn": "no-such-model-xyz",
        "text": "echo should-not-run",
    });
    lead_app
        .ask(ask::AcpPrompt {
            agent_id: lead.clone(),
            message_id: None,
            text: format!("tool agent.send {bad_run_on}"),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("prompt the lead");
    let bad_reply = said.until_said("tool ").await;
    assert_eq!(
        bad_reply.matches("was not switched or sent this:").count(),
        1,
        "remote runOn error must be wrapped once, not doubled: {bad_reply}"
    );

    // 6. Genuinely closed worker is refused cleanly.
    let close_call = json!({ "agents": [worker] });
    lead_app
        .ask(ask::AcpPrompt {
            agent_id: lead.clone(),
            message_id: None,
            text: format!("tool agent.close {close_call}"),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("prompt the lead");
    let _closed = said.until_said("tool ").await;
    let chats = studio_app.ask(ask::AcpList).await.expect("studio chats");
    assert!(
        chats.iter().all(|chat| chat.agent_id != worker),
        "closed mirror worker should no longer run on studio"
    );

    let after_close = json!({
        "to": worker,
        "runOn": "fast",
        "text": "echo after-close",
    });
    lead_app
        .ask(ask::AcpPrompt {
            agent_id: lead.clone(),
            message_id: None,
            text: format!("tool agent.send {after_close}"),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("prompt the lead");
    let closed_reply = said.until_said("tool ").await;
    assert!(
        closed_reply.contains("tool failed:")
            || closed_reply.contains("not on this host")
            || closed_reply.contains("not found")
            || closed_reply.contains("no longer")
            || closed_reply.contains("closed"),
        "closed worker must be refused: {closed_reply}"
    );
    assert!(
        closed_reply
            .matches("was not switched or sent this:")
            .count()
            <= 1,
        "closed refusal must not double-wrap switch prefix: {closed_reply}"
    );

    lead_app
        .call("closeAgents", json!({ "agentIds": [lead] }))
        .await
        .expect("close lead");
}
