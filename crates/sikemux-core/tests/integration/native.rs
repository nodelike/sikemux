//! Chat agents the core drives in their own protocol, through stand-ins for
//! their binaries.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::Write;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::folded::{prompts, said, Chat, Folded};
use serde_json::Value;
use sikemux_client::client::CoreClient;
use sikemux_core::client::probe;
use sikemux_core::server::{self, ServerConfig, ServerError};
use sikemux_view::chat::{
    ChatPage, ChatPart, ChatRole, ChatView, FailureKind, PermissionAsk, PermissionKind, PlanStatus,
    StopReason, SubagentState, ToolStatus,
};
use sikemux_wire::protocol::{
    ask, encode_control, read_frame_sync, BuildIdentity, ChatAccount, ChatAttachment, ChatLaunch,
    ClientMessage, PermissionMode, Request, PROTOCOL, PROTOCOL_VERSION,
};

const FAKE_CLAUDE: &str = env!("CARGO_BIN_EXE_sikemux-fake-claude");
const FAKE_CODEX: &str = env!("CARGO_BIN_EXE_sikemux-fake-codex");
const WAIT: Duration = Duration::from_secs(30);

fn persons_account() -> &'static Vec<(String, OsString)> {
    crate::test_env::persons_account()
}

struct TestCore {
    _dir: tempfile::TempDir,
    socket: PathBuf,
    thread: Option<JoinHandle<Result<(), ServerError>>>,
}

impl TestCore {
    fn start() -> Self {
        persons_account();
        sikemux_process::user_environment::stand_ins_only_from_now();
        let dir = tempfile::tempdir().expect("temp dir");
        let socket = dir.path().join("core.sock");
        let config = ServerConfig {
            idle_exit: Duration::from_secs(600),
            build: BuildIdentity {
                version: "0.0.0-test".into(),
                commit: "chat".into(),
                built_at: 0,
                source: "chat".into(),
            },
            data_dir: Some(dir.path().join("data")),
            ..ServerConfig::new(socket.clone())
        };
        let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
        let thread = std::thread::spawn(move || server::run(config));
        let deadline = Instant::now() + WAIT;
        while probe(&socket, Duration::from_secs(1)).is_err() {
            assert!(Instant::now() < deadline, "the core never answered");
            std::thread::sleep(Duration::from_millis(5));
        }
        Self {
            _dir: dir,
            socket,
            thread: Some(thread),
        }
    }

    async fn connect(&self, agent_id: &str) -> (CoreClient, Chat) {
        let (client, events) = CoreClient::connect(&self.socket).await.expect("connect");
        (client, Chat::new(events, agent_id))
    }
}

impl Drop for TestCore {
    fn drop(&mut self) {
        let Some(thread) = self.thread.take() else {
            return;
        };
        if let Ok(mut stream) = StdUnixStream::connect(&self.socket) {
            let _ = stream.set_read_timeout(Some(WAIT));
            for message in [
                ClientMessage::Hello {
                    protocol: PROTOCOL.into(),
                    version: PROTOCOL_VERSION,
                    newest: None,
                    compress: Vec::new(),
                },
                ClientMessage::Request {
                    request_id: 1,
                    request: Request::Shutdown(ask::Shutdown { stop_all: true }),
                },
            ] {
                let _ = stream.write_all(&encode_control(&message).expect("encode"));
            }
            while let Ok(Some(_)) = read_frame_sync(&mut stream) {}
        }
        let _ = thread.join();
    }
}

/// The allow-once answer to the question the chat asks, and its request.
fn allow_once(asked: &PermissionAsk) -> (String, String) {
    let allow = asked
        .options
        .iter()
        .find(|option| option.kind == PermissionKind::AllowOnce)
        .expect("an allow option");
    (asked.request_id.clone(), allow.option_id.clone())
}

async fn until_asked(chat: &mut Chat) -> PermissionAsk {
    chat.until(|chat| !chat.head().permissions.is_empty())
        .await
        .head()
        .permissions[0]
        .clone()
}

async fn until_failed(chat: &mut Chat) -> Folded {
    chat.until(|chat| chat.head().failure.is_some())
        .await
        .clone()
}

fn claude_launch(agent_id: &str, config: &Path) -> ChatLaunch {
    ChatLaunch {
        agent_id: agent_id.into(),
        provider: "claude".into(),
        cwd: std::env::temp_dir(),
        program: PathBuf::from(FAKE_CLAUDE),
        args: Vec::new(),
        env: BTreeMap::from([(
            "CLAUDE_CONFIG_DIR".to_owned(),
            config.to_string_lossy().into_owned(),
        )]),
        mcp_servers: Vec::new(),
        resume_id: None,
        permission_mode: PermissionMode::Bypass,
        model: None,
        model_provider: None,
        effort: Some("high".into()),
        account: None,
        fallbacks: Vec::new(),
    }
}

async fn prompt(client: &CoreClient, agent_id: &str, message_id: &str, text: &str) {
    client
        .ask(ask::AcpPrompt {
            agent_id: agent_id.into(),
            message_id: Some(message_id.into()),
            text: text.into(),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("prompt");
}

fn message_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_claude_chat_streams_a_turn_with_its_options_and_commands() {
    let config = tempfile::tempdir().expect("config");
    let core = TestCore::start();
    let (client, mut chat) = core.connect("claude-a").await;
    let start = client
        .acp_start(claude_launch("claude-a", config.path()))
        .await
        .expect("start");
    assert_eq!(start.capabilities["editing"], true);
    assert_eq!(start.setup["configOptions"][0]["id"], "model");
    assert_eq!(start.setup["configOptions"][1]["category"], "thought_level");
    assert_eq!(start.setup["configOptions"][1]["currentValue"], "high");
    chat.until_ready().await;

    prompt(&client, "claude-a", &message_id(), "stream 5").await;
    chat.turn_started().await;
    assert_eq!(chat.turn_ended().await, Some(StopReason::EndTurn));
    assert_eq!(chat.text(), "w0 w1 w2 w3 w4 ");
    assert_eq!(
        chat.head()
            .commands
            .first()
            .map(|command| command.name.as_str()),
        Some("review")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_claude_chat_says_when_claude_retries_its_request() {
    let config = tempfile::tempdir().expect("config");
    let core = TestCore::start();
    let (client, mut chat) = core.connect("claude-retry").await;
    client
        .acp_start(claude_launch("claude-retry", config.path()))
        .await
        .expect("start");
    chat.until_ready().await;
    prompt(&client, "claude-retry", &message_id(), "retry 2").await;
    chat.turn_ended().await;

    let attempts: Vec<Value> = chat
        .heads
        .iter()
        .filter_map(|set| set.get("retrying").filter(|retrying| !retrying.is_null()))
        .map(|retrying| retrying["attempt"].clone())
        .collect();
    assert_eq!(
        attempts.last(),
        Some(&Value::from(2)),
        "the retries were never shown: {:?}",
        chat.heads
    );
    assert_eq!(chat.head().retrying, None);
    assert_eq!(chat.text(), "back");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_the_network_cut_short_retries_automatically_and_recovers() {
    let config = tempfile::tempdir().expect("config");
    let core = TestCore::start();
    let (client, mut chat) = core.connect("claude-offline").await;
    client
        .acp_start(claude_launch("claude-offline", config.path()))
        .await
        .expect("start");
    chat.until_ready().await;
    prompt(&client, "claude-offline", &message_id(), "offline").await;

    chat.turn_ended().await;

    let saw_auto_retry = chat.heads.iter().any(|set| {
        set.get("retrying").is_some_and(|retrying| {
            retrying["connection"].as_bool() == Some(true)
                && retrying["attempt"].as_u64() == Some(1)
                && retrying["reason"]
                    .as_str()
                    .is_some_and(|reason| reason.contains("retrying in"))
        })
    });
    assert!(
        saw_auto_retry,
        "expected automatic network retry notice before recovery: {:?}",
        chat.heads
    );
    assert_eq!(chat.head().failure, None);
    assert_eq!(chat.head().retrying, None);
    assert!(chat.text().contains("back online"), "{}", chat.text());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_claude_tool_waits_for_the_persons_answer() {
    let config = tempfile::tempdir().expect("config");
    let core = TestCore::start();
    let (client, mut chat) = core.connect("claude-b").await;
    let mut launch = claude_launch("claude-b", config.path());
    launch.permission_mode = PermissionMode::WorkspaceWrite;
    client.acp_start(launch).await.expect("start");

    prompt(&client, "claude-b", &message_id(), "ask").await;
    let asked = until_asked(&mut chat).await;
    assert_eq!(asked.tool_call.title, "echo hi");
    let (request, allow) = allow_once(&asked);
    client
        .ask(ask::AcpPermissionReply {
            agent_id: "claude-b".into(),
            request_id: request,
            option_id: Some(allow),
        })
        .await
        .expect("reply");
    chat.turn_ended().await;
    assert!(chat.text().ends_with("allowed"), "{}", chat.text());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_claude_turn_ends_cancelled() {
    let config = tempfile::tempdir().expect("config");
    let core = TestCore::start();
    let (client, mut chat) = core.connect("claude-c").await;
    client
        .acp_start(claude_launch("claude-c", config.path()))
        .await
        .expect("start");
    prompt(&client, "claude-c", &message_id(), "hold 10000").await;
    chat.until(|chat| chat.text().contains("holding")).await;
    client
        .ask(ask::AcpCancel {
            agent_id: "claude-c".into(),
        })
        .await
        .expect("cancel");
    assert_eq!(chat.turn_ended().await, Some(StopReason::Cancelled));
    assert!(!chat.text().contains("held"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edited_claude_message_takes_the_chat_back_to_before_it() {
    let config = tempfile::tempdir().expect("config");
    let core = TestCore::start();
    let (client, mut chat) = core.connect("claude-d").await;
    let (watcher, mut watching) = core.connect("claude-d").await;
    client
        .acp_start(claude_launch("claude-d", config.path()))
        .await
        .expect("start");
    let first = message_id();
    let second = message_id();
    prompt(&client, "claude-d", &first, "first").await;
    chat.turn_ended().await;
    let attached = watcher.acp_attach("claude-d".into()).await.expect("attach");
    assert!(matches!(attached, ChatAttachment::Live { .. }));
    watching.attached(&attached);
    prompt(&client, "claude-d", &second, "second").await;
    chat.turn_ended().await;
    watching
        .until(|chat| chat.text().contains("echo: second"))
        .await;

    client
        .ask(ask::AcpEdit {
            agent_id: "claude-d".into(),
            message_id: second.clone(),
            text: "count".into(),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("edit");
    chat.until(|chat| !chat.head().running && chat.text().contains("earlier"))
        .await;
    assert!(chat.text().ends_with("1 earlier"), "{}", chat.text());

    let watched = watching
        .until(|chat| !chat.head().running && chat.text().contains("earlier"))
        .await;
    assert_eq!(watched.prompts(), ["first", "count"]);
    assert!(
        !watched.text().contains("echo: second"),
        "{}",
        watched.text()
    );
    let (late, _) = core.connect("claude-d").await;
    let ChatAttachment::Live { view, .. } = late
        .acp_attach("claude-d".into())
        .await
        .expect("attach late")
    else {
        panic!("the chat is gone");
    };
    let replayed = Folded::of_view(&view).text();
    assert!(replayed.contains("echo: first"), "{replayed}");
    assert!(!replayed.contains("echo: second"), "{replayed}");
    assert!(replayed.ends_with("1 earlier"), "{replayed}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_claude_chat_replays_what_was_said() {
    let config = tempfile::tempdir().expect("config");
    let core = TestCore::start();
    let (client, mut chat) = core.connect("claude-e").await;
    let start = client
        .acp_start(claude_launch("claude-e", config.path()))
        .await
        .expect("start");
    prompt(&client, "claude-e", &message_id(), "hello there").await;
    chat.turn_ended().await;
    client
        .ask(ask::AcpStop {
            agent_id: "claude-e".into(),
        })
        .await
        .expect("stop");

    let (again, mut resumed) = core.connect("claude-f").await;
    let mut launch = claude_launch("claude-f", config.path());
    launch.resume_id = Some(start.session_id.clone());
    let restarted = again.acp_start(launch).await.expect("resume");
    assert_eq!(restarted.session_id, start.session_id);
    resumed
        .until(|chat| chat.ready() && !chat.view.rows.is_empty())
        .await;
    assert_eq!(resumed.prompts(), ["hello there"]);
    assert_eq!(resumed.text(), "echo: hello there");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_claude_account_out_of_usage_fails_the_turn_as_a_limit() {
    let config = tempfile::tempdir().expect("config");
    let core = TestCore::start();
    let (client, mut chat) = core.connect("claude-g").await;
    client
        .acp_start(claude_launch("claude-g", config.path()))
        .await
        .expect("start");
    prompt(&client, "claude-g", &message_id(), "limit").await;
    let head = until_failed(&mut chat).await.view.head;
    assert_eq!(
        head.failure.as_ref().map(|failure| failure.kind),
        Some(FailureKind::Limit)
    );
    assert!(
        head.error
            .as_deref()
            .is_some_and(|error| error.starts_with("You've hit your limit · resets 3pm")),
        "{head:?}"
    );
    assert!(!chat.text().contains("hit your limit"));
    let in_an_hour = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_millis() as u64
        + 3_600_000;
    let resumes_at = |chat: &Folded| {
        chat.head()
            .failure
            .as_ref()
            .and_then(|failure| failure.resumes_at)
    };
    let resumes_at = resumes_at(chat.until(|chat| resumes_at(chat).is_some()).await).expect("time");
    assert!(resumes_at.abs_diff(in_an_hour) < 30_000);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_claude_prompt_stopped_by_a_limit_is_answered_on_the_account_it_moves_to() {
    let config = tempfile::tempdir().expect("config");
    let core = TestCore::start();
    let (client, mut chat) = core.connect("claude-l").await;
    let mut launch = claude_launch("claude-l", config.path());
    launch
        .env
        .insert("FAKE_CLAUDE_OUT_OF_USAGE".into(), "1".into());
    client.acp_start(launch).await.expect("start");
    prompt(&client, "claude-l", &message_id(), "hello there").await;
    let failure = until_failed(&mut chat).await.view.head.failure;
    assert_eq!(
        failure.map(|failure| failure.kind),
        Some(FailureKind::Limit)
    );

    let spare = ChatAccount {
        id: "spare".into(),
        label: "Spare".into(),
        env: BTreeMap::from([
            (
                "CLAUDE_CONFIG_DIR".to_owned(),
                config.path().to_string_lossy().into_owned(),
            ),
            ("FAKE_CLAUDE_OUT_OF_USAGE".to_owned(), "0".to_owned()),
        ]),
    };
    client
        .ask(ask::AcpSwitchAccount {
            agent_id: "claude-l".into(),
            account: spare,
        })
        .await
        .expect("switch");
    chat.until(|chat| !chat.head().running && chat.text() == "echo: hello there")
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_codex_chat_loads_the_sikemux_skills_library() {
    let home = tempfile::tempdir().expect("home");
    let library = tempfile::tempdir().expect("library");
    std::fs::create_dir_all(library.path().join("deploy")).expect("skill folder");
    std::fs::write(
        library.path().join("deploy/SKILL.md"),
        "---\nname: deploy\ndescription: Deploys\n---\n",
    )
    .expect("skill");
    let mut launch = codex_launch("codex-skills", home.path());
    launch.env.insert(
        sikemux_core::skills::LIBRARY_ENV.to_owned(),
        library.path().to_string_lossy().into_owned(),
    );
    let core = TestCore::start();
    let (client, mut chat) = core.connect("codex-skills").await;
    client.acp_start(launch).await.expect("start");
    chat.until_ready().await;
    prompt(&client, "codex-skills", &message_id(), "hello").await;
    chat.turn_ended().await;

    let offered = &chat.head().commands;
    assert!(
        offered.iter().any(|command| command.name == "$deploy"),
        "{offered:?}"
    );
}

fn codex_launch(agent_id: &str, home: &Path) -> ChatLaunch {
    ChatLaunch {
        provider: "codex".into(),
        program: PathBuf::from(FAKE_CODEX),
        env: BTreeMap::from([("CODEX_HOME".to_owned(), home.to_string_lossy().into_owned())]),
        ..claude_launch(agent_id, home)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_codex_chat_streams_a_turn_with_its_options() {
    let home = tempfile::tempdir().expect("home");
    let core = TestCore::start();
    let (client, mut chat) = core.connect("codex-a").await;
    let start = client
        .acp_start(codex_launch("codex-a", home.path()))
        .await
        .expect("start");
    assert_eq!(start.capabilities["editing"], true);
    let options = start.setup["configOptions"].as_array().expect("options");
    assert!(options.iter().any(|option| option["id"] == "model"));
    assert!(options
        .iter()
        .any(|option| option["category"] == "thought_level" && option["currentValue"] == "high"));

    prompt(&client, "codex-a", &message_id(), "stream 5").await;
    assert_eq!(chat.turn_ended().await, Some(StopReason::EndTurn));
    assert_eq!(chat.text(), "w0 w1 w2 w3 w4 ");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_codex_command_waits_for_the_persons_answer() {
    let home = tempfile::tempdir().expect("home");
    let core = TestCore::start();
    let (client, mut chat) = core.connect("codex-b").await;
    let mut launch = codex_launch("codex-b", home.path());
    launch.permission_mode = PermissionMode::WorkspaceWrite;
    client.acp_start(launch).await.expect("start");

    prompt(&client, "codex-b", &message_id(), "ask").await;
    let (request, allow) = allow_once(&until_asked(&mut chat).await);
    client
        .ask(ask::AcpPermissionReply {
            agent_id: "codex-b".into(),
            request_id: request,
            option_id: Some(allow),
        })
        .await
        .expect("reply");
    chat.turn_ended().await;
    assert!(chat.text().ends_with("allowed"), "{}", chat.text());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_codex_turn_ends_cancelled() {
    let home = tempfile::tempdir().expect("home");
    let core = TestCore::start();
    let (client, mut chat) = core.connect("codex-c").await;
    client
        .acp_start(codex_launch("codex-c", home.path()))
        .await
        .expect("start");
    prompt(&client, "codex-c", &message_id(), "hold 10000").await;
    chat.until(|chat| chat.text().contains("holding")).await;
    client
        .ask(ask::AcpCancel {
            agent_id: "codex-c".into(),
        })
        .await
        .expect("cancel");
    assert_eq!(chat.turn_ended().await, Some(StopReason::Cancelled));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edited_codex_message_takes_the_thread_back_to_before_it() {
    let home = tempfile::tempdir().expect("home");
    let core = TestCore::start();
    let (client, mut chat) = core.connect("codex-d").await;
    client
        .acp_start(codex_launch("codex-d", home.path()))
        .await
        .expect("start");
    let second = message_id();
    prompt(&client, "codex-d", &message_id(), "first").await;
    chat.turn_ended().await;
    prompt(&client, "codex-d", &second, "second").await;
    chat.turn_ended().await;

    client
        .ask(ask::AcpEdit {
            agent_id: "codex-d".into(),
            message_id: second,
            text: "count".into(),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("edit");
    chat.until(|chat| !chat.head().running && chat.text().contains("earlier"))
        .await;
    assert!(chat.text().ends_with("1 earlier"), "{}", chat.text());
    assert_eq!(chat.prompts(), ["first", "count"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_codex_thread_replays_what_was_said() {
    let home = tempfile::tempdir().expect("home");
    let core = TestCore::start();
    let (client, mut chat) = core.connect("codex-e").await;
    let start = client
        .acp_start(codex_launch("codex-e", home.path()))
        .await
        .expect("start");
    prompt(&client, "codex-e", &message_id(), "hello there").await;
    chat.turn_ended().await;
    client
        .ask(ask::AcpStop {
            agent_id: "codex-e".into(),
        })
        .await
        .expect("stop");

    let (again, mut resumed) = core.connect("codex-f").await;
    let mut launch = codex_launch("codex-f", home.path());
    launch.resume_id = Some(start.session_id.clone());
    let restarted = again.acp_start(launch).await.expect("resume");
    assert_eq!(restarted.session_id, start.session_id);
    resumed
        .until(|chat| chat.ready() && !chat.view.rows.is_empty())
        .await;
    assert_eq!(resumed.prompts(), ["hello there"]);
    assert_eq!(resumed.text(), "echo: hello there");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_codex_account_out_of_usage_fails_the_turn_as_a_limit() {
    let home = tempfile::tempdir().expect("home");
    let core = TestCore::start();
    let (client, mut chat) = core.connect("codex-g").await;
    client
        .acp_start(codex_launch("codex-g", home.path()))
        .await
        .expect("start");
    prompt(&client, "codex-g", &message_id(), "limit").await;
    let failure = until_failed(&mut chat).await.view.head.failure;
    assert_eq!(
        failure.map(|failure| failure.kind),
        Some(FailureKind::Limit)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_the_claude_model_starts_no_turn() {
    let config = tempfile::tempdir().expect("config");
    let core = TestCore::start();
    let (client, mut chat) = core.connect("claude-model").await;
    client
        .acp_start(claude_launch("claude-model", config.path()))
        .await
        .expect("start");
    chat.until_ready().await;
    let options = client
        .ask(ask::AcpSetConfig {
            agent_id: "claude-model".into(),
            config_id: "model".into(),
            value: "small".into(),
        })
        .await
        .expect("set model");
    assert_eq!(options["configOptions"][0]["currentValue"], "small");
    prompt(&client, "claude-model", &message_id(), "after").await;
    chat.turn_ended().await;
    assert_eq!(chat.turns_started, 1, "only the prompt started a turn");
    assert!(!chat.text().contains("Set model"), "{}", chat.text());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_claude_chat_shows_the_model_its_settings_choose() {
    let config = tempfile::tempdir().expect("config");
    let core = TestCore::start();
    let (client, _chat) = core.connect("claude-settings").await;
    let mut launch = claude_launch("claude-settings", config.path());
    launch.effort = None;
    launch
        .env
        .insert("FAKE_CLAUDE_SETTINGS_MODEL".into(), "small".into());
    let start = client.acp_start(launch).await.expect("start");
    assert_eq!(start.setup["configOptions"][0]["currentValue"], "small");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_claude_chat_started_on_a_full_model_id_shows_that_model() {
    let config = tempfile::tempdir().expect("config");
    let core = TestCore::start();
    let (client, _chat) = core.connect("claude-worker").await;
    let mut launch = claude_launch("claude-worker", config.path());
    launch.model = Some("fake-small".into());
    let start = client.acp_start(launch).await.expect("start");
    assert_eq!(start.setup["configOptions"][0]["currentValue"], "small");
}

/// The person's window for a model is saved under its full id, and a chat started on `default` or
/// `opus` looked for it under that name: each start went back to Sikemux's own window.
#[tokio::test(flavor = "multi_thread")]
async fn a_window_saved_for_a_model_holds_in_a_new_chat_on_its_short_name() {
    use std::os::unix::fs::PermissionsExt;
    let config = tempfile::tempdir().expect("config");
    std::fs::write(
        config.path().join("settings.json"),
        r#"{"modelSettings":{"claude-full-1":{"autoCompactWindow":1000000}}}"#,
    )
    .expect("settings");
    let asked = config.path().join("asked");
    let claude = config.path().join("claude");
    let script = format!(
        "#!/bin/sh\necho \"$*\" >> '{}'\nFAKE_CLAUDE_MODEL=claude-full-1 exec '{FAKE_CLAUDE}' \"$@\"\n",
        asked.display()
    );
    std::fs::write(&claude, script).expect("claude");
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).expect("runs");

    let core = TestCore::start();
    for (agent, model) in [
        ("default-1", None),
        ("default-2", None),
        ("small-1", Some("small")),
        ("small-2", Some("small")),
    ] {
        let (client, mut chat) = core.connect(agent).await;
        let mut launch = claude_launch(agent, config.path());
        launch.program.clone_from(&claude);
        launch.model = model.map(Into::into);
        client.acp_start(launch).await.expect("start");
        chat.until_ready().await;
        prompt(&client, agent, &message_id(), "tools 1").await;
        chat.turn_ended().await;
    }
    let asked = std::fs::read_to_string(asked).expect("what Claude was started with");
    let own_window: Vec<bool> = (asked.lines())
        .filter(|args| args.contains("--session-id"))
        .map(|args| args.contains("--autocompact"))
        .collect();
    assert_eq!(own_window, [true, false, true, false], "{asked}");
}

/// A `claude` at `path` that lists `models` when asked what it offers, as a release of it does.
fn claude_release(path: &Path, models: Value) {
    use std::os::unix::fs::PermissionsExt;
    let script = format!("#!/bin/sh\nFAKE_CLAUDE_MODELS='{models}' exec '{FAKE_CLAUDE}' \"$@\"\n");
    let written = path.with_extension("new");
    std::fs::write(&written, script).expect("claude");
    std::fs::set_permissions(&written, std::fs::Permissions::from_mode(0o755)).expect("runs");
    std::fs::rename(&written, path).expect("claude in place");
}

async fn new_chat_models(client: &CoreClient, socket: &Path) -> Vec<String> {
    let (id, _) = client
        .start_chat("claude:builtin-claude".into(), "widget".into(), None)
        .await
        .expect("chat");
    let (watcher, events) = CoreClient::connect(socket).await.expect("connect");
    let mut chat = Chat::new(events, &id);
    chat.attached(&watcher.acp_attach(id.clone()).await.expect("attach"));
    let labels = |chat: &Folded| -> Vec<String> {
        (chat.head().model.iter())
            .flat_map(|model| model.choices.iter().map(|choice| choice.label.clone()))
            .collect()
    };
    let newest = chat
        .until(|chat| labels(chat).iter().any(|label| label == "Opus 5.5"))
        .await;
    labels(newest)
}

/// Sanctum, 2026-11-15: a fresh install asked the Claude it found once, an old release, and kept
/// that release's "Default (recommended)" and 4.5 models after Claude was updated, until the
/// core restarted.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_claude_chat_offers_the_models_of_the_claude_it_runs_now() {
    let core = TestCore::start();
    let root = tempfile::tempdir().expect("root");
    let (config, project) = (root.path().join("claude"), root.path().join("widget"));
    for dir in [&config, &project] {
        std::fs::create_dir_all(dir).expect("dir");
    }
    std::fs::write(
        config.join("fake-account.json"),
        serde_json::json!({ "loggedIn": true, "authMethod": "claude.ai", "email": "qa@example.com", "subscriptionType": "max" }).to_string(),
    )
    .expect("account");
    let claude = root.path().join("claude-cli");
    claude_release(
        &claude,
        serde_json::json!([
            { "value": "default", "displayName": "Default (recommended)", "description": "Opus 4.5 · Most capable for complex work" },
            { "value": "sonnet", "displayName": "Sonnet", "description": "Sonnet 4.5 · Best for everyday tasks" },
        ]),
    );
    let (client, _events) = core.connect("app").await;
    client
        .call(
            "setAgentAccounts",
            serde_json::json!({ "profiles": [{
                "id": "builtin-claude", "name": "Claude", "provider": "claude", "accent": "#d97757",
                "executablePath": claude, "configPath": config,
            }] }),
        )
        .await
        .expect("accounts");
    client
        .call(
            "addProject",
            serde_json::json!({ "id": "widget", "name": "widget", "path": project }),
        )
        .await
        .expect("project");
    let (first, _) = client
        .start_chat("claude:builtin-claude".into(), "widget".into(), None)
        .await
        .expect("chat");
    let (watcher, events) = CoreClient::connect(&core.socket).await.expect("connect");
    let mut chat = Chat::new(events, &first);
    chat.attached(&watcher.acp_attach(first.clone()).await.expect("attach"));
    chat.until(|chat| {
        (chat.head().model.iter())
            .flat_map(|model| &model.choices)
            .any(|choice| choice.label == "Default (recommended)")
    })
    .await;

    claude_release(
        &claude,
        serde_json::json!([
            { "value": "default", "resolvedModel": "claude-opus-5-5", "displayName": "Default (recommended)", "description": "Use the default model (currently Opus 5.5)" },
            { "value": "opus", "resolvedModel": "claude-opus-5-5", "displayName": "Opus 5.5", "description": "Opus 5.5 · Best for everyday, complex tasks" },
            { "value": "sonnet", "resolvedModel": "claude-sonnet-5-5", "displayName": "Sonnet 5.5", "description": "Sonnet 5.5 · Efficient for routine tasks" },
        ]),
    );
    let models = new_chat_models(&client, &core.socket).await;
    assert!(
        !models
            .iter()
            .any(|label| label.contains("Default") || label.contains("4.5")),
        "{models:?}"
    );
}

/// Runs the real `claude` named by `SIKEMUX_LIVE_CLAUDE` on a few short Haiku
/// turns: `cargo test -p sikemux-core --test native live_claude -- --ignored`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "talks to Claude with the person's own account"]
async fn live_claude_streams_edits_and_resumes() {
    let Some(program) = std::env::var_os("SIKEMUX_LIVE_CLAUDE") else {
        return;
    };
    let folder = tempfile::tempdir().expect("folder");
    let core = TestCore::start();
    let (client, mut chat) = core.connect("live").await;
    let launch = ChatLaunch {
        agent_id: "live".into(),
        provider: "claude".into(),
        cwd: sikemux_process::files::real_path(folder.path()).expect("folder"),
        program: PathBuf::from(program),
        args: Vec::new(),
        env: persons_account()
            .iter()
            .map(|(name, value)| (name.clone(), value.to_string_lossy().into_owned()))
            .collect(),
        mcp_servers: Vec::new(),
        resume_id: None,
        permission_mode: PermissionMode::Bypass,
        model: Some("haiku".into()),
        model_provider: None,
        effort: None,
        account: None,
        fallbacks: Vec::new(),
    };
    let start = client.acp_start(launch.clone()).await.expect("start");
    assert_eq!(start.setup["configOptions"][0]["currentValue"], "haiku");

    prompt(
        &client,
        "live",
        &message_id(),
        "Reply with exactly the word: alpha",
    )
    .await;
    chat.turn_ended().await;
    assert!(
        chat.text().to_lowercase().contains("alpha"),
        "{}",
        chat.text()
    );

    let second = message_id();
    prompt(
        &client,
        "live",
        &second,
        "Reply with exactly the word: beta",
    )
    .await;
    chat.turn_ended().await;

    client
        .ask(ask::AcpEdit {
            agent_id: "live".into(),
            message_id: second,
            text: "How many messages did I send you before this one? Answer with just the digit."
                .into(),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("edit");
    assert_eq!(chat.turn_ended().await, Some(StopReason::EndTurn));
    let answer = chat.text();
    assert!(answer.trim_end().ends_with('1'), "{answer}");

    client
        .ask(ask::AcpStop {
            agent_id: "live".into(),
        })
        .await
        .expect("stop");
    let (again, mut resumed) = core.connect("live-again").await;
    let mut resume = launch;
    resume.agent_id = "live-again".into();
    resume.resume_id = Some(start.session_id.clone());
    again.acp_start(resume).await.expect("resume");
    let users = resumed
        .until(|chat| chat.ready() && !chat.view.rows.is_empty())
        .await
        .prompts();
    assert!(users.iter().any(|text| text.contains("alpha")), "{users:?}");
    assert!(!users.iter().any(|text| text.contains("beta")), "{users:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_claude_chat_comes_back_as_its_last_turns_and_pages_back_whole() {
    const ANSWER: usize = 1_000;
    let config = tempfile::tempdir().expect("config");
    let session = uuid::Uuid::new_v4().to_string();
    let project = config.path().join("projects").join("fake");
    std::fs::create_dir_all(&project).expect("project");
    let mut transcript = String::new();
    let mut parent = Value::Null;
    for turn in 0..200 {
        let (asked, answered) = (format!("q{turn}"), format!("a{turn}"));
        for (uuid, record) in [
            (
                asked.clone(),
                serde_json::json!({ "type": "user", "message": { "role": "user", "content": [{ "type": "text", "text": format!("question {turn}") }] } }),
            ),
            (
                answered.clone(),
                serde_json::json!({ "type": "assistant", "message": { "id": format!("msg{turn}"), "role": "assistant", "model": "fake", "content": [{ "type": "text", "text": "x".repeat(ANSWER) }] } }),
            ),
        ] {
            let mut record = record;
            record["uuid"] = Value::String(uuid.clone());
            record["parentUuid"] = parent.clone();
            record["sessionId"] = Value::String(session.clone());
            transcript.push_str(&record.to_string());
            transcript.push('\n');
            parent = Value::String(uuid);
        }
    }
    std::fs::write(project.join(format!("{session}.jsonl")), transcript).expect("transcript");

    let core = TestCore::start();
    let (client, mut chat) = core.connect("claude-long").await;
    let mut launch = claude_launch("claude-long", config.path());
    launch.resume_id = Some(session);
    client.acp_start(launch).await.expect("resume");
    chat.until(|chat| chat.ready() && !chat.view.rows.is_empty())
        .await;
    let answers = |rows: &[sikemux_view::chat::ChatMessage]| {
        rows.iter()
            .filter(|row| row.role == ChatRole::Assistant)
            .count()
    };
    let ChatAttachment::Live { mark, view } = client
        .acp_attach("claude-long".into())
        .await
        .expect("attach")
    else {
        panic!("the chat is gone");
    };
    let opened: ChatView = serde_json::from_value(view).expect("a chat view");
    let shown = answers(&opened.rows);
    assert!(shown <= 50, "{shown} answers were sent at once");
    assert_eq!(said(&opened.rows).len(), shown * ANSWER);
    let mut before = opened.older_before;
    assert!(
        before.is_some(),
        "the earlier turns were not said to be there"
    );
    let mut paged = 0;
    let mut asked = Vec::new();
    while let Some(from) = before {
        let page: ChatPage = serde_json::from_value(
            client
                .ask(ask::AcpHistory {
                    agent_id: "claude-long".into(),
                    feed: mark.feed.clone(),
                    before: from,
                    turns: 20,
                })
                .await
                .expect("a page"),
        )
        .expect("a chat page");
        paged += answers(&page.rows);
        asked.splice(0..0, prompts(&page.rows));
        before = page.older_before;
    }
    assert_eq!(shown + paged, 200);
    asked.extend(prompts(&opened.rows));
    let questions: Vec<String> = (0..200).map(|turn| format!("question {turn}")).collect();
    assert_eq!(asked, questions);
}

const FAKE_OPENCODE: &str = env!("CARGO_BIN_EXE_sikemux-fake-opencode");

fn opencode_launch(agent_id: &str, home: &Path) -> ChatLaunch {
    ChatLaunch {
        provider: "opencode".into(),
        program: PathBuf::from(FAKE_OPENCODE),
        env: BTreeMap::new(),
        model: Some("fake/fake-model".into()),
        ..claude_launch(agent_id, home)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_opencode_chat_streams_a_turn_on_the_effort_its_model_offers() {
    let home = tempfile::tempdir().expect("home");
    let core = TestCore::start();
    let (client, mut chat) = core.connect("opencode-a").await;
    let start = client
        .acp_start(opencode_launch("opencode-a", home.path()))
        .await
        .expect("start");
    let options = start.setup["configOptions"].as_array().expect("options");
    assert_eq!(options[0]["currentValue"], "fake/fake-model");
    assert!(options
        .iter()
        .any(|option| option["category"] == "thought_level" && option["currentValue"] == "high"));

    prompt(&client, "opencode-a", &message_id(), "stream 5").await;
    assert_eq!(chat.turn_ended().await, Some(StopReason::EndTurn));
    assert_eq!(chat.text(), "w0 w1 w2 w3 w4 ");

    let options = client
        .ask(ask::AcpSetConfig {
            agent_id: "opencode-a".into(),
            config_id: "model".into(),
            value: "fake/plain".into(),
        })
        .await
        .expect("set model");
    let rows = options["configOptions"].as_array().expect("rows");
    assert_eq!(rows[0]["currentValue"], "fake/plain");
    assert!(
        !rows.iter().any(|row| row["category"] == "thought_level"),
        "a model with no efforts offers none: {rows:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_opencode_command_waits_for_the_persons_answer() {
    let home = tempfile::tempdir().expect("home");
    let core = TestCore::start();
    let (client, mut chat) = core.connect("opencode-b").await;
    client
        .acp_start(ChatLaunch {
            permission_mode: PermissionMode::WorkspaceWrite,
            ..opencode_launch("opencode-b", home.path())
        })
        .await
        .expect("start");

    prompt(&client, "opencode-b", &message_id(), "ask").await;
    let (request, allow) = allow_once(&until_asked(&mut chat).await);
    client
        .ask(ask::AcpPermissionReply {
            agent_id: "opencode-b".into(),
            request_id: request,
            option_id: Some(allow),
        })
        .await
        .expect("reply");
    chat.turn_ended().await;
    assert!(chat.text().ends_with("allowed"), "{}", chat.text());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_opencode_starts_through_sikemux_waits_for_the_persons_answer() {
    let home = tempfile::tempdir().expect("home");
    let core = TestCore::start();
    let (client, mut chat) = core.connect("opencode-k").await;
    client
        .acp_start(ChatLaunch {
            permission_mode: PermissionMode::WorkspaceWrite,
            ..opencode_launch("opencode-k", home.path())
        })
        .await
        .expect("start");

    prompt(&client, "opencode-k", &message_id(), "start").await;
    let (request, allow) = allow_once(&until_asked(&mut chat).await);
    client
        .ask(ask::AcpPermissionReply {
            agent_id: "opencode-k".into(),
            request_id: request,
            option_id: Some(allow),
        })
        .await
        .expect("reply");
    chat.turn_ended().await;
    assert!(chat.text().ends_with("allowed"), "{}", chat.text());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_opencode_turn_ends_cancelled() {
    let home = tempfile::tempdir().expect("home");
    let core = TestCore::start();
    let (client, mut chat) = core.connect("opencode-c").await;
    client
        .acp_start(opencode_launch("opencode-c", home.path()))
        .await
        .expect("start");
    prompt(&client, "opencode-c", &message_id(), "hold 10000").await;
    chat.until(|chat| chat.text().contains("holding")).await;
    client
        .ask(ask::AcpCancel {
            agent_id: "opencode-c".into(),
        })
        .await
        .expect("cancel");
    assert_eq!(chat.turn_ended().await, Some(StopReason::Cancelled));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_opencode_turn_that_cannot_sign_in_says_so() {
    let home = tempfile::tempdir().expect("home");
    let core = TestCore::start();
    let (client, mut chat) = core.connect("opencode-d").await;
    client
        .acp_start(opencode_launch("opencode-d", home.path()))
        .await
        .expect("start");
    prompt(&client, "opencode-d", &message_id(), "fail").await;
    let failed = until_failed(&mut chat).await;
    assert_eq!(
        failed.head().failure.as_ref().map(|failure| failure.kind),
        Some(FailureKind::SignIn)
    );
}

async fn opencode_chat(core: &TestCore, agent: &str, home: &Path) -> (CoreClient, Chat) {
    let (client, chat) = core.connect(agent).await;
    client
        .acp_start(opencode_launch(agent, home))
        .await
        .expect("start");
    (client, chat)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_opencode_todo_list_becomes_the_chats_plan() {
    let home = tempfile::tempdir().expect("home");
    let core = TestCore::start();
    let (client, mut chat) = opencode_chat(&core, "opencode-e", home.path()).await;
    prompt(&client, "opencode-e", &message_id(), "todo").await;
    chat.turn_ended().await;
    let plan = chat
        .until(|chat| chat.head().plan.is_some())
        .await
        .head()
        .plan
        .clone();
    let plan: Vec<_> = plan
        .unwrap_or_default()
        .into_iter()
        .map(|entry| (entry.content, entry.status))
        .collect();
    assert_eq!(
        plan,
        [
            ("look".to_owned(), PlanStatus::Completed),
            ("fix".to_owned(), PlanStatus::InProgress)
        ]
    );
    assert!(
        !chat
            .parts()
            .any(|part| matches!(part, ChatPart::Tool { .. })),
        "the todo list is no tool row"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_opencode_subagent_has_a_card_that_ends_after_the_turn_that_started_it() {
    let home = tempfile::tempdir().expect("home");
    let core = TestCore::start();
    let (client, mut chat) = opencode_chat(&core, "opencode-f", home.path()).await;
    prompt(&client, "opencode-f", &message_id(), "subagent").await;
    chat.turn_ended().await;
    let card = |chat: &Folded| {
        chat.parts().find_map(|part| match part {
            ChatPart::Subagent { subagent, .. } => Some(subagent.clone()),
            _ => None,
        })
    };
    let ended = chat
        .until(|chat| card(chat).is_some_and(|card| card.state == SubagentState::Completed))
        .await;
    let card = card(ended).expect("card");
    assert_eq!(
        (card.name.as_str(), card.task.as_str()),
        ("explore", "Look around")
    );
    assert_eq!(card.tokens, Some(320));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_opencode_question_goes_to_the_person_and_opencode_hears_what_sikemux_said() {
    let home = tempfile::tempdir().expect("home");
    let core = TestCore::start();
    let (client, mut chat) = opencode_chat(&core, "opencode-g", home.path()).await;
    prompt(&client, "opencode-g", &message_id(), "question").await;
    chat.turn_ended().await;
    let told = chat.text();
    let told = told.strip_prefix("told: ").expect("told");
    assert!(!told.trim().is_empty(), "OpenCode heard nothing");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_opencode_compaction_shows_as_a_row() {
    let home = tempfile::tempdir().expect("home");
    let core = TestCore::start();
    let (client, mut chat) = opencode_chat(&core, "opencode-h", home.path()).await;
    prompt(&client, "opencode-h", &message_id(), "/compact").await;
    chat.turn_ended().await;
    let row = chat.parts().find_map(|part| match part {
        ChatPart::Tool { tool, .. } if tool.title == "Compact conversation" => tool.status,
        _ => None,
    });
    assert_eq!(row, Some(ToolStatus::Completed));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_opencode_chat_moved_from_yolo_to_normal_asks_before_a_command() {
    let home = tempfile::tempdir().expect("home");
    let core = TestCore::start();
    let (client, mut chat) = opencode_chat(&core, "opencode-i", home.path()).await;
    client
        .ask(ask::AcpSetPermissionMode {
            agent_id: "opencode-i".into(),
            mode: PermissionMode::WorkspaceWrite,
        })
        .await
        .expect("permission mode");
    prompt(&client, "opencode-i", &message_id(), "ask").await;
    let (request, allow) = allow_once(&until_asked(&mut chat).await);
    client
        .ask(ask::AcpPermissionReply {
            agent_id: "opencode-i".into(),
            request_id: request,
            option_id: Some(allow),
        })
        .await
        .expect("reply");
    chat.turn_ended().await;
    assert!(chat.text().ends_with("allowed"), "{}", chat.text());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edited_opencode_message_reverts_the_session_to_before_it() {
    let home = tempfile::tempdir().expect("home");
    let core = TestCore::start();
    let (client, mut chat) = opencode_chat(&core, "opencode-j", home.path()).await;
    let second = message_id();
    prompt(&client, "opencode-j", &message_id(), "first").await;
    chat.turn_ended().await;
    prompt(&client, "opencode-j", &second, "second").await;
    chat.turn_ended().await;

    client
        .ask(ask::AcpEdit {
            agent_id: "opencode-j".into(),
            message_id: second,
            text: "count".into(),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("edit");
    chat.until(|chat| !chat.head().running && chat.text().contains("earlier"))
        .await;
    assert!(chat.text().ends_with("1 earlier"), "{}", chat.text());
    assert_eq!(chat.prompts(), ["first", "count"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_yolo_opencode_chat_keeps_the_persons_own_denies() {
    let home = tempfile::tempdir().expect("home");
    let core = TestCore::start();
    let (client, mut chat) = opencode_chat(&core, "opencode-k", home.path()).await;
    prompt(&client, "opencode-k", &message_id(), "push").await;
    chat.turn_ended().await;
    assert!(chat.text().ends_with("denied"), "{}", chat.text());
}

async fn wait_for_question(client: &CoreClient, agent_id: &str, needle: &str) -> String {
    let deadline = Instant::now() + WAIT;
    loop {
        let questions = client
            .call("questions", serde_json::json!({}))
            .await
            .expect("list questions");
        if let Some(id) = questions.as_array().and_then(|list| {
            list.iter().find_map(|item| {
                let same_agent = item["agentId"].as_str() == Some(agent_id);
                let is_open = item["state"].as_str() == Some("open");
                let has_text = item["text"]
                    .as_str()
                    .is_some_and(|text| text.contains(needle));
                (same_agent && is_open && has_text)
                    .then(|| item["id"].as_str().map(str::to_owned))
                    .flatten()
            })
        }) {
            return id;
        }
        assert!(
            Instant::now() < deadline,
            "never saw open question containing {needle:?} for {agent_id}: {questions}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn answering_an_opencode_question_while_running_emits_one_qna_card_live_and_after_reload() {
    let home = tempfile::tempdir().expect("home");
    let core = TestCore::start();
    let agent = "opencode-qna-once";
    let (client, mut chat) = opencode_chat(&core, agent, home.path()).await;

    prompt(&client, agent, &message_id(), "question_hold").await;
    let question_id = wait_for_question(&client, agent, "Which colour?").await;
    client
        .call(
            "answerQuestion",
            serde_json::json!({
                "id": question_id,
                "choice": 0,
                "answer": "Red",
            }),
        )
        .await
        .expect("answer question");

    chat.turn_ended().await;
    assert!(
        chat.text().contains("steered:") && chat.text().contains("Red"),
        "expected running OpenCode turn to receive steered answer, got: {}",
        chat.text()
    );

    let count_qna = |rows: &[sikemux_view::chat::ChatMessage]| {
        prompts(rows)
            .into_iter()
            .filter(|text| text.contains("<question-answer"))
            .count()
    };

    assert_eq!(
        count_qna(&chat.view.rows),
        1,
        "live chat rows must have exactly 1 Q&A card, got: {:?}",
        prompts(&chat.view.rows)
    );
    let ChatAttachment::Live { mark, view } =
        client.acp_attach(agent.into()).await.expect("live attach")
    else {
        panic!("expected live attachment");
    };
    let live_view: ChatView = serde_json::from_value(view).expect("live view");
    assert_eq!(
        count_qna(&live_view.rows),
        1,
        "fresh live attach must have exactly 1 Q&A card, got: {:?}",
        prompts(&live_view.rows)
    );

    // Read the persisted chat history from disk and re-fold it from scratch to verify reload/re-fold
    // produces exactly 1 Q&A card.
    let history_path = core
        ._dir
        .path()
        .join("data")
        .join("chat-history")
        .join(format!("{}.jsonl", mark.feed));
    let deadline = Instant::now() + WAIT;
    let history = loop {
        if let Ok(content) = std::fs::read_to_string(&history_path) {
            if content.contains("<question-answer") {
                break content;
            }
        }
        assert!(
            Instant::now() < deadline,
            "persisted chat history never flushed to {}",
            history_path.display()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let events: Vec<Value> = history
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str::<Value>(line).expect("history json"))
        .collect();
    let stored_qna = events
        .iter()
        .filter(|record| {
            record["event"]["kind"] == "prompt"
                && record["event"]["payload"]["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("<question-answer"))
        })
        .count();
    assert_eq!(
        stored_qna, 1,
        "persisted chat history must store exactly 1 Q&A prompt event, got {stored_qna}:\n{history}"
    );

    let mut refold = sikemux_fold::Fold::new(PermissionMode::Bypass);
    for (idx, record) in events.iter().enumerate() {
        let Some(event) = record.get("event") else {
            continue;
        };
        let kind: sikemux_core::server::chat::ChatEventKind =
            serde_json::from_value(event["kind"].clone()).expect("event kind");
        let index = record["index"].as_u64().unwrap_or(idx as u64);
        let at = event["payload"]["at"].as_u64().unwrap_or(0);
        refold.apply(index, kind, &event["payload"], at);
    }
    let refolded = refold.view(false);
    assert_eq!(
        count_qna(&refolded.rows),
        1,
        "re-folded chat history must have exactly 1 Q&A card, got: {:?}",
        prompts(&refolded.rows)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_opencode_websearch_provider_form_replies_once_and_does_not_reask_or_duplicate_cards() {
    let home = tempfile::tempdir().expect("home");
    let core = TestCore::start();
    let agent = "opencode-websearch-form";
    let (client, mut chat) = opencode_chat(&core, agent, home.path()).await;

    prompt(&client, agent, &message_id(), "websearch").await;
    let dialog_id = wait_for_question(
        &client,
        agent,
        "Allow OpenCode to search the web for up-to-date information?",
    )
    .await;
    client
        .call(
            "answerQuestion",
            serde_json::json!({
                "id": dialog_id,
                "choice": 0,
                "answer": "Allow search via Exa, Firecrawl",
            }),
        )
        .await
        .expect("answer websearch dialog");

    chat.turn_ended().await;
    assert!(
        chat.text().contains("searched via random (asked 1x)"),
        "expected websearch to succeed after form reply, got: {}",
        chat.text()
    );
    assert_eq!(
        prompts(&chat.view.rows)
            .into_iter()
            .filter(|text| text.contains("<question-answer"))
            .count(),
        0,
        "runtime dialog replies must not inject Q&A cards into the transcript: {:?}",
        prompts(&chat.view.rows)
    );

    // Second websearch turn must reuse the persisted provider without re-asking.
    prompt(&client, agent, &message_id(), "websearch").await;
    chat.turn_ended().await;
    assert!(
        chat.text().ends_with("searched via random (asked 1x)"),
        "expected second websearch turn to skip re-asking, got: {}",
        chat.text()
    );
    let remaining = client
        .call("questions", serde_json::json!({}))
        .await
        .expect("questions after second turn");
    let open_for_agent = remaining
        .as_array()
        .into_iter()
        .flatten()
        .filter(|q| q["agentId"].as_str() == Some(agent) && q["state"].as_str() == Some("open"))
        .count();
    assert_eq!(open_for_agent, 0, "unexpected open questions: {remaining}");
}
