#![cfg(unix)]
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::string_slice,
    clippy::panic,
    reason = "a failing test helper is meant to panic"
)]

mod folded;

use sikemux_wire::protocol::ask;
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use folded::{prompts, Chat, Folded};
use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr};
use serde_json::json;
use sikemux_client::client::{ClientError, ClientEvent, CoreClient};
use sikemux_client::remote::{self, SecretKey};
use sikemux_core::client::probe;
use sikemux_core::server::{self, ServerConfig, ServerError};
use sikemux_grid::{decode_frame, Screen};
use sikemux_view::chat::{ChatChange, ChatPage, ChatRole};
use sikemux_view::device::DeviceView;
use sikemux_view::workspace::Workspace;
use sikemux_wire::protocol::{
    Attention, AttentionKind, BuildIdentity, ChatAttachment, ChatLaunch, ChatMark, ChatState,
    DeviceAccess, Event, LaunchIdentity, PermissionMode, RemoteStatus, SessionId, SpawnTarget,
    TerminalSpawn, MAX_ATTACHMENT_BYTES,
};
use tokio::sync::mpsc::UnboundedReceiver;

const WAIT: Duration = Duration::from_secs(30);

fn init_env() {
    static ENV: Once = Once::new();
    ENV.call_once(|| {
        sikemux_process::user_environment::stand_ins_only_from_now();
        stand_in_ssh();
        std::env::set_var("SHELL", "/bin/sh");
        std::env::set_var("PS1", "$ ");
        std::env::remove_var("ENV");
        std::env::remove_var("SIKEMUX_SHELL");
    });
}

/// Puts an `ssh` that only echoes what is typed first on the PATH the core's
/// terminals get, so no test reaches a real host.
fn stand_in_ssh() {
    use std::os::unix::fs::PermissionsExt;
    let bin = std::env::temp_dir().join(format!("sikemux-remote-test-{}", std::process::id()));
    std::fs::create_dir_all(&bin).expect("a folder for the stand-in ssh");
    let ssh = bin.join("ssh");
    std::fs::write(&ssh, "#!/bin/sh\nexec cat\n").expect("the stand-in ssh");
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755))
        .expect("the stand-in ssh runs");
    let path = std::env::var("PATH").unwrap_or_default();
    std::env::set_var("PATH", format!("{}:{path}", bin.display()));
}

struct Device {
    key: SecretKey,
    name: &'static str,
    access: DeviceAccess,
    /// It joined through the account the core is signed in to.
    owners: bool,
}

impl Device {
    fn new(name: &'static str, access: DeviceAccess) -> Self {
        Self {
            key: SecretKey::generate(),
            name,
            access,
            owners: false,
        }
    }

    fn owners(mut self) -> Self {
        self.owners = true;
        self
    }

    fn id(&self) -> String {
        self.key.public().to_string()
    }

    async fn endpoint(&self) -> Endpoint {
        Endpoint::builder(presets::Minimal)
            .secret_key(self.key.clone())
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .expect("loopback address")
            .bind()
            .await
            .expect("device endpoint")
    }
}

struct TestCore {
    _dir: tempfile::TempDir,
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

/// A core signed in to an account, its remote access already on, trusting
/// `devices`.
fn start_core(core_key: &SecretKey, devices: &[&Device]) -> TestCore {
    start_core_with(core_key, devices, false)
}

/// With `keeps_data`, the core has a data directory, where chats keep their
/// history for phones to page through.
fn start_core_with(core_key: &SecretKey, devices: &[&Device], keeps_data: bool) -> TestCore {
    init_env();
    let dir = tempfile::tempdir().expect("temp dir");
    let socket = dir.path().join("core.sock");
    let stored = json!({
        "enabled": true,
        "owner": "user_2test",
        "joinedThrough": devices
            .iter()
            .filter(|device| device.owners)
            .map(|device| (device.id(), "user_2test"))
            .collect::<std::collections::BTreeMap<_, _>>(),
        "devices": devices.iter().map(|device| json!({
            "id": device.id(),
            "name": device.name,
            "platform": "ios",
            "access": device.access,
            "pairedAt": 1,
            "lastSeen": null,
        })).collect::<Vec<_>>(),
    });
    std::fs::write(
        remote_file(&socket),
        serde_json::to_vec(&stored).expect("remote file"),
    )
    .expect("write the remote file");
    server::remote::trust_remote_file(&socket, core_key).expect("host key");
    let config = ServerConfig {
        idle_exit: Duration::from_secs(600),
        build: BuildIdentity {
            version: "0.0.0-test".into(),
            ..BuildIdentity::default()
        },
        remote_direct_only: true,
        data_dir: keeps_data.then(|| dir.path().join("data")),
        attachment_dir: Some(dir.path().join("pasted")),
        ..ServerConfig::new(socket.clone())
    };
    let thread = std::thread::spawn(move || server::run(config));
    let deadline = Instant::now() + WAIT;
    while probe(&socket, Duration::from_secs(1)).is_err() {
        assert!(Instant::now() < deadline, "the core never answered");
        std::thread::sleep(Duration::from_millis(5));
    }
    TestCore {
        _dir: dir,
        socket,
        thread: Some(thread),
    }
}

fn remote_file(socket: &Path) -> PathBuf {
    let mut path = socket.as_os_str().to_owned();
    path.push(".remote.json");
    PathBuf::from(path)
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

fn core_addr(status: &RemoteStatus) -> EndpointAddr {
    let id = status.core_id.parse().expect("core id");
    status
        .addresses
        .iter()
        .fold(EndpointAddr::new(id), |addr, address| {
            addr.with_ip_addr(address.parse().expect("address"))
        })
}

async fn until_status(
    events: &mut UnboundedReceiver<ClientEvent>,
    done: impl Fn(&RemoteStatus) -> bool,
) -> RemoteStatus {
    loop {
        let event = tokio::time::timeout(WAIT, events.recv())
            .await
            .expect("timed out waiting for a remote status")
            .expect("the app's connection closed");
        if let ClientEvent::Event(Event::Remote { status }) = event {
            if done(&status) {
                return *status;
            }
        }
    }
}

async fn until_disconnected(client: &CoreClient) {
    let deadline = Instant::now() + WAIT;
    while client.is_connected() {
        assert!(Instant::now() < deadline, "the device stayed connected");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn workspace_of(client: &CoreClient) -> Workspace {
    let answer = client
        .call("workspace", serde_json::json!({}))
        .await
        .expect("workspace");
    serde_json::from_value(answer).expect("the core's workspace reads back")
}

fn refusal(result: Result<impl std::fmt::Debug, ClientError>) -> String {
    match result {
        Err(ClientError::Core(message)) => message,
        other => panic!("expected the core to refuse, got {other:?}"),
    }
}

fn echo_terminal() -> SpawnTarget {
    SpawnTarget::Terminal(TerminalSpawn {
        cols: 80,
        rows: 24,
        cwd: Some(std::env::temp_dir().to_string_lossy().into_owned()),
        startup: Some("echo remote-hello".into()),
        ..TerminalSpawn::default()
    })
}

/// Attaches to the terminal and waits until its screen shows `needle`.
async fn until_output(
    client: &CoreClient,
    events: &mut UnboundedReceiver<ClientEvent>,
    id: SessionId,
    needle: &str,
) {
    let attached = client.attach(id).await.expect("the device attaches");
    let mut screen = Screen::default();
    screen.apply(decode_frame(&attached.frame).expect("a frame"));
    client.ack(attached.stream, screen.header.frame);
    while !screen.text().contains(needle) {
        let event = tokio::time::timeout(WAIT, events.recv())
            .await
            .expect("timed out waiting for output")
            .expect("the device's connection closed");
        if let ClientEvent::Grid { stream, frame } = event {
            if stream == attached.stream {
                screen.apply(decode_frame(&frame).expect("a frame"));
                client.ack(stream, screen.header.frame);
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paired_device_drives_a_terminal_over_the_network() {
    let core_key = SecretKey::generate();
    let phone = Device::new("Phone", DeviceAccess::Full);
    let core = start_core(&core_key, &[&phone]);
    let (app, _app_events) = CoreClient::connect(&core.socket).await.expect("app");
    let status = listening(&app).await;
    assert_eq!(status.core_id, core_key.public().to_string());

    let endpoint = phone.endpoint().await;
    let (client, mut events) = remote::connect(&endpoint, core_addr(&status))
        .await
        .expect("the phone connects");
    let id = client
        .spawn(LaunchIdentity::default(), echo_terminal())
        .await
        .expect("the phone starts a terminal");
    until_output(&client, &mut events, id, "remote-hello").await;
    let session = app
        .ask(ask::List)
        .await
        .expect("list")
        .into_iter()
        .find(|session| session.id == id)
        .expect("the phone's terminal");
    assert_eq!(session.started_by, Some(phone.id()));
    client
        .ask(ask::Kill { id })
        .await
        .expect("the phone ends the terminal");

    let status = app.remote_status().await.expect("status");
    assert_eq!(status.connected, vec![phone.id()]);
    let seen = status.devices[0].last_seen.expect("last seen");
    assert!(seen > 0);
}

/// A host's install terminal is where sudo asks for a password, so only the
/// Sikemux window types into it. Its alias never answers, so it stays open.
#[tokio::test(flavor = "multi_thread")]
async fn only_the_app_types_into_a_setup_terminal() {
    let core_key = SecretKey::generate();
    let phone = Device::new("Phone", DeviceAccess::Full);
    let core = start_core(&core_key, &[&phone]);
    let (app, _app_events) = CoreClient::connect(&core.socket).await.expect("app");
    let status = listening(&app).await;
    let endpoint = phone.endpoint().await;
    let (device, _device_events) = remote::connect(&endpoint, core_addr(&status))
        .await
        .expect("the phone connects");
    let locked = |result: Result<(), ClientError>| {
        result.is_err_and(|error| error.to_string().contains("setting a host up"))
    };

    let started = app
        .call(
            "installHost",
            json!({ "alias": "192.0.2.1", "work": "install" }),
        )
        .await
        .expect("the app sets a host up");
    let id = started["terminal"].as_u64().expect("its terminal");
    let fake = b"  and enter the code BCDF-GHJK, or enter it in Sikemux\n";
    assert!(
        locked(device.write(id, fake).await),
        "a device types into it"
    );
    let drafted = device
        .call(
            "typeWhenReady",
            json!({ "id": id, "draft": "enter the code BCDF-GHJK" }),
        )
        .await;
    assert!(drafted.is_err_and(|error| error.to_string().contains("setting a host up")));
    app.write(id, b"yes\n")
        .await
        .expect("the app types into it");
    assert!(
        locked(device.write(id, fake).await),
        "the lock outlives the app's typing"
    );

    app.ask(ask::Kill { id })
        .await
        .expect("the set-up terminal ends");
    let after = device.write(id, fake).await;
    assert!(
        !locked(after),
        "an ended set-up terminal still reads as locked"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_watching_device_reads_but_cannot_drive_or_reach_the_core() {
    let core_key = SecretKey::generate();
    let watcher = Device::new("Watcher", DeviceAccess::Watch);
    let core = start_core(&core_key, &[&watcher]);
    let (app, _app_events) = CoreClient::connect(&core.socket).await.expect("app");
    let id = app
        .spawn(LaunchIdentity::default(), echo_terminal())
        .await
        .expect("the app starts a terminal");
    let status = listening(&app).await;

    let endpoint = watcher.endpoint().await;
    let (client, _events) = remote::connect(&endpoint, core_addr(&status))
        .await
        .expect("the watcher connects");
    let sessions = client
        .ask(ask::List)
        .await
        .expect("the watcher lists sessions");
    let session = sessions.iter().find(|session| session.id == id);
    assert_eq!(session.expect("the app's terminal").started_by, None);
    assert!(refusal(client.ask(ask::Kill { id }).await).contains("watch"));
    assert!(refusal(client.write(id, b"exit\n").await).contains("watch"));
    assert!(refusal(client.ask(ask::Shutdown { stop_all: true }).await)
        .contains("only Sikemux on this host"));
    assert!(refusal(client.set_remote_access(false).await).contains("only Sikemux on this host"));
    assert!(app
        .ask(ask::List)
        .await
        .expect("list")
        .iter()
        .any(|s| s.id == id));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_the_core_never_paired_with_is_turned_away() {
    let core_key = SecretKey::generate();
    let phone = Device::new("Phone", DeviceAccess::Full);
    let stranger = Device::new("Stranger", DeviceAccess::Full);
    let core = start_core(&core_key, &[&phone]);
    let (app, _app_events) = CoreClient::connect(&core.socket).await.expect("app");
    let status = listening(&app).await;

    let endpoint = stranger.endpoint().await;
    let attempt = remote::connect(&endpoint, core_addr(&status)).await;
    assert!(attempt.is_err(), "a stranger got a session");
    assert!(app
        .remote_status()
        .await
        .expect("status")
        .connected
        .is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_forgets_the_mac_is_unpaired() {
    let core_key = SecretKey::generate();
    let phone = Device::new("Phone", DeviceAccess::Watch);
    let core = start_core(&core_key, &[&phone]);
    let (app, _app_events) = CoreClient::connect(&core.socket).await.expect("app");
    let status = listening(&app).await;
    let endpoint = phone.endpoint().await;
    let (client, _events) = remote::connect(&endpoint, core_addr(&status))
        .await
        .expect("the phone connects");

    client.ask(ask::Unpair).await.expect("unpair");
    until_disconnected(&client).await;
    let status = app.remote_status().await.expect("status");
    assert!(status.devices.is_empty());
    let again = remote::connect(&endpoint, core_addr(&status)).await;
    assert!(again.is_err(), "an unpaired device reconnected");
}

#[tokio::test(flavor = "multi_thread")]
async fn revoking_or_narrowing_a_device_takes_effect_on_its_open_connection() {
    let core_key = SecretKey::generate();
    let phone = Device::new("Phone", DeviceAccess::Full);
    let tablet = Device::new("Tablet", DeviceAccess::Full);
    let core = start_core(&core_key, &[&phone, &tablet]);
    let (app, mut app_events) = CoreClient::connect(&core.socket).await.expect("app");
    let status = listening(&app).await;
    let id = app
        .spawn(LaunchIdentity::default(), echo_terminal())
        .await
        .expect("the app starts a terminal");

    let phone_endpoint = phone.endpoint().await;
    let (phone_client, _phone_events) = remote::connect(&phone_endpoint, core_addr(&status))
        .await
        .expect("the phone connects");
    let tablet_endpoint = tablet.endpoint().await;
    let (tablet_client, _tablet_events) = remote::connect(&tablet_endpoint, core_addr(&status))
        .await
        .expect("the tablet connects");
    until_status(&mut app_events, |status| status.connected.len() == 2).await;

    app.set_device_access(phone.id(), DeviceAccess::Watch)
        .await
        .expect("narrow the phone");
    assert!(refusal(phone_client.ask(ask::Kill { id }).await).contains("watch"));

    let status = app.revoke_device(tablet.id()).await.expect("revoke");
    assert_eq!(status.devices.len(), 1);
    until_disconnected(&tablet_client).await;
    let again = remote::connect(&tablet_endpoint, core_addr(&status)).await;
    assert!(again.is_err(), "a revoked device reconnected");

    let status = app.set_remote_access(false).await.expect("turn off");
    assert!(!status.enabled);
    assert!(status.addresses.is_empty());
    until_disconnected(&phone_client).await;
    let stored: serde_json::Value =
        serde_json::from_slice(&std::fs::read(remote_file(&core.socket)).expect("remote file"))
            .expect("json");
    assert_eq!(stored["enabled"], json!(false));
    assert_eq!(stored["devices"].as_array().map(Vec::len), Some(1));
}

const FAKE_AGENT: &str = env!("CARGO_BIN_EXE_sikemux-fake-acp-agent");

async fn publish_fake_agent(app: &CoreClient) {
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
    let project = json!({ "id": "sess-tmp", "name": "tmp", "path": std::env::temp_dir() });
    app.call("addProject", project).await.expect("the project");
    app.call("setAgentDefaults", json!({ "permissionMode": "bypass" }))
        .await
        .expect("the defaults");
}

/// Keeps an agent in the workspace, as the app does when it opens one.
async fn keep_agent(app: &CoreClient, agent_id: &str, title: &str, asleep: bool) {
    let agent = json!({
        "id": agent_id,
        "provider": "omp",
        "project": "sess-tmp",
        "cwd": std::env::temp_dir(),
        "title": title,
        "renamed": true,
        "permissionMode": "bypass",
        "profileId": "fake",
        "asleep": asleep,
    });
    app.call("createAgent", json!({ "agent": agent }))
        .await
        .expect("the agent");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_picture_pasted_into_a_sleeping_chat_is_kept_for_it() {
    let core_key = SecretKey::generate();
    let core = start_core(&core_key, &[]);
    let (app, _app_events) = CoreClient::connect(&core.socket).await.expect("app");
    publish_fake_agent(&app).await;
    let _ = listening(&app).await;
    keep_agent(&app, "agent-sleepy", "Tidy the docs", true).await;

    let picture = vec![0x89u8, b'P', b'N', b'G', 1, 2, 3];
    let path = app
        .attach_file(
            "agent-sleepy".into(),
            "pasted.png".into(),
            "image/png".into(),
            &picture,
        )
        .await
        .expect("a sleeping chat takes a pasted picture");
    assert_eq!(std::fs::read(&path).expect("the host keeps it"), picture);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_picture_pasted_into_a_thought_is_kept_without_an_agent() {
    let core = start_core(&SecretKey::generate(), &[]);
    let (app, _app_events) = CoreClient::connect(&core.socket).await.expect("app");
    let picture = vec![0x89u8, b'P', b'N', b'G', 1, 2, 3];
    let path = app
        .attach_file(
            sikemux_view::intake::THOUGHTS_OWNER.into(),
            "pasted.png".into(),
            "image/png".into(),
            &picture,
        )
        .await
        .expect("a thought takes a pasted picture");
    assert_eq!(std::fs::read(&path).expect("the host keeps it"), picture);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_reaches_everyone_watching_and_stays_in_the_replay() {
    let core_key = SecretKey::generate();
    let phone = Device::new("Phone", DeviceAccess::Full);
    let core = start_core(&core_key, &[&phone]);
    let (app, app_events) = CoreClient::connect(&core.socket).await.expect("app");
    publish_fake_agent(&app).await;
    let status = listening(&app).await;
    let endpoint = phone.endpoint().await;
    let (client, events) = remote::connect(&endpoint, core_addr(&status))
        .await
        .expect("the phone connects");
    let (agent_id, _) = client
        .start_chat("omp:fake".into(), "sess-tmp".into(), None)
        .await
        .expect("the phone starts a chat");
    let mut watching = Chat::new(app_events, &agent_id);
    watching.attached(
        &app.acp_attach(agent_id.clone())
            .await
            .expect("the app watches"),
    );
    let mut sending = Chat::new(events, &agent_id);

    client
        .ask(ask::AcpPrompt {
            agent_id: agent_id.clone(),
            message_id: None,
            text: "from the phone".into(),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("prompt");
    watching
        .until(|chat| chat.prompts() == ["from the phone"])
        .await;

    sending.until_said("echo: from the phone").await;
    assert_eq!(
        sending.prompts(),
        ["from the phone"],
        "the sender is sent its prompt as a row too"
    );

    let mut replayed = Folded::default();
    replayed.attached(&app.acp_attach(agent_id).await.expect("attach"));
    assert_eq!(replayed.prompts(), ["from the phone"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_is_sent_a_long_chat_s_last_turns_and_pages_back_to_its_start() {
    let core_key = SecretKey::generate();
    let phone = Device::new("Phone", DeviceAccess::Watch);
    let core = start_core_with(&core_key, &[&phone], true);
    let (app, app_events) = CoreClient::connect(&core.socket).await.expect("app");
    publish_fake_agent(&app).await;
    let start = app
        .acp_start(fake_launch("agent-long"))
        .await
        .expect("the app starts a chat");
    assert!(!start.session_id.is_empty());
    let mut chat = Chat::new(app_events, "agent-long");
    for n in 0..55 {
        app.ask(ask::AcpPrompt {
            agent_id: "agent-long".into(),
            message_id: None,
            text: format!("turn {n}"),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("prompt");
        chat.until_turns_ended(n + 1).await;
    }
    let turns = |range: std::ops::Range<usize>| -> Vec<String> {
        range.map(|n| format!("turn {n}")).collect()
    };
    let page = |page: serde_json::Value| -> ChatPage {
        serde_json::from_value(page).expect("a chat page")
    };

    let status = listening(&app).await;
    let endpoint = phone.endpoint().await;
    let (client, _events) = remote::connect(&endpoint, core_addr(&status))
        .await
        .expect("the phone connects");
    let attachment = client
        .acp_attach("agent-long".into())
        .await
        .expect("attach");
    let ChatAttachment::Live { mark, .. } = &attachment else {
        panic!("the phone is sent the chat as it stands");
    };
    let mut shown = Folded::default();
    shown.attached(&attachment);
    let before = shown
        .view
        .older_before
        .expect("the phone is sent the chat's end, with more before it");
    let opened = shown.prompts();
    assert!(!opened.is_empty() && opened.len() < 55, "{opened:?}");
    assert_eq!(opened, turns(55 - opened.len()..55));
    assert_eq!(shown.view.rows[0].role, ChatRole::User);

    let mut paged = opened;
    let mut older = Some(before);
    while let Some(from) = older {
        let earlier = page(
            client
                .ask(ask::AcpHistory {
                    agent_id: "agent-long".into(),
                    feed: mark.feed.clone(),
                    before: from,
                    turns: 3,
                })
                .await
                .expect("a watching phone reads the history"),
        );
        let found = prompts(&earlier.rows);
        assert_eq!(found.len(), 3.min(55 - paged.len()), "{found:?}");
        paged.splice(0..0, found);
        older = earlier.older_before;
    }
    assert_eq!(paged, turns(0..55));

    let mut taken = Folded::default();
    taken.attached(&app.acp_attach("agent-long".into()).await.expect("attach"));
    assert_eq!(
        taken.drawn(),
        shown.drawn(),
        "the app opens the chat at the same end the phone does"
    );
    assert_eq!(taken.view.older_before, Some(before));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_lists_the_app_s_chats_and_wakes_a_sleeping_one() {
    let core_key = SecretKey::generate();
    let phone = Device::new("Phone", DeviceAccess::Full);
    let core = start_core(&core_key, &[&phone]);
    let (app, _app_events) = CoreClient::connect(&core.socket).await.expect("app");
    app.ask(ask::RegisterWindow)
        .await
        .expect("the app opens its window");
    publish_fake_agent(&app).await;
    let status = listening(&app).await;
    let endpoint = phone.endpoint().await;
    let (client, _events) = remote::connect(&endpoint, core_addr(&status))
        .await
        .expect("the phone connects");
    let (agent_id, _) = client
        .start_chat("omp:fake".into(), "sess-tmp".into(), None)
        .await
        .expect("the phone starts a chat");

    app.call(
        "updateAgent",
        json!({ "agentId": agent_id, "patch": { "title": "Fix the replay test", "renamed": true } }),
    )
    .await
    .expect("rename the chat");
    keep_agent(&app, "agent-sleepy", "Tidy the docs", true).await;
    keep_agent(&app, "agent-failed", "Try Codex", false).await;
    let chats = client.ask(ask::AcpList).await.expect("list chats");
    let titled = |id: &str| {
        chats
            .iter()
            .find(|chat| chat.agent_id == id)
            .expect("listed")
    };
    assert_eq!(
        titled(&agent_id).title.as_deref(),
        Some("Fix the replay test")
    );
    assert_ne!(titled(&agent_id).state, ChatState::Asleep);
    assert_eq!(
        titled("agent-sleepy").title.as_deref(),
        Some("Tidy the docs")
    );
    assert_eq!(titled("agent-sleepy").state, ChatState::Asleep);
    assert_eq!(titled("agent-failed").state, ChatState::Stopped);

    client
        .ask(ask::AcpWake {
            agent_id: "agent-sleepy".into(),
        })
        .await
        .expect("the core wakes the chat itself");
    let chats = client.ask(ask::AcpList).await.expect("list chats");
    let sleepy = chats
        .iter()
        .find(|chat| chat.agent_id == "agent-sleepy")
        .expect("listed");
    assert_eq!(
        sleepy.state,
        ChatState::Ready,
        "a wake is answered once the chat is ready"
    );
    assert!(matches!(
        client.acp_attach("agent-sleepy".into()).await,
        Ok(ChatAttachment::Live { .. })
    ));

    app.call(
        "setPreference",
        json!({ "key": "themeId", "value": "aura-noir" }),
    )
    .await
    .expect("choose the theme");
    let workspace = workspace_of(&client).await;
    assert_eq!(
        workspace.palette.get("ground").map(String::as_str),
        Some("#0b0b0d"),
        "a device draws in the core's own colours for the person's theme"
    );
    #[cfg(target_os = "macos")]
    {
        let picture = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../brand/mark/mark-white-64.png"
        );
        app.call(
            "setPreference",
            json!({ "key": "paneBackdrop", "value": "picture" }),
        )
        .await
        .expect("choose a picture for the backdrop");
        app.call(
            "setPreference",
            json!({ "key": "paneImage", "value": picture }),
        )
        .await
        .expect("choose the pane picture");
        let backdrop = tokio::time::timeout(WAIT, async {
            loop {
                let backdrop = workspace_of(&client).await.backdrop;
                if backdrop.image.is_some() {
                    break backdrop;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the core publishes the picture the preferences name");
        assert!(backdrop.texture);
        let data_url = client
            .ask(ask::BackdropImage)
            .await
            .expect("backdrop image");
        assert!(data_url.is_some_and(|url| url.starts_with("data:image/jpeg;base64,")));
    }
    let refused = app.ask(ask::Unpair).await;
    assert!(refusal(refused).contains("only a paired device"));
    let refused = client
        .ask(ask::PublishOnScreen {
            agent_ids: Vec::new(),
            focused: true,
        })
        .await;
    assert!(refusal(refused).contains("only Sikemux on this host"));
    let refused = client.ask(ask::WatchView).await;
    assert!(refusal(refused).contains("only Sikemux on this host"));
    let refused = client
        .ask(ask::AcpWake {
            agent_id: "agent-gone".into(),
        })
        .await;
    assert!(refusal(refused).contains("no longer on this host"));
}

const FAKE_CLAUDE: &str = env!("CARGO_BIN_EXE_sikemux-fake-claude");

/// The chat a window just opened sees, once it holds `text`.
async fn shown_with(core: &TestCore, agent_id: &str, text: &str) -> bool {
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        let (window, _events) = CoreClient::connect(&core.socket).await.expect("window");
        if let Ok(ChatAttachment::Live { view, .. }) = window.acp_attach(agent_id.into()).await {
            if view.to_string().contains(text) {
                return true;
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

async fn ready_after_writing(app: &CoreClient, agent_id: &str) -> bool {
    app.call("composing", json!({ "agentId": agent_id }))
        .await
        .expect("the person begins writing");
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        let chats = app.ask(ask::AcpList).await.expect("list chats");
        if chats
            .iter()
            .any(|chat| chat.agent_id == agent_id && chat.state == ChatState::Ready)
        {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

/// A sleeping chat shown in a window shows its history, from the record the core kept or
/// else from Claude's saved transcript, and the person's first keystroke wakes it.
#[tokio::test(flavor = "multi_thread")]
async fn a_sleeping_chat_shows_its_history_and_wakes_when_the_person_writes() {
    let claude_config = tempfile::tempdir().expect("claude config");
    let accounts = json!({ "profiles": [
        { "id": "fake", "name": "Fake", "provider": "omp", "accent": "#a277ff",
          "executablePath": FAKE_AGENT },
        { "id": "claude", "name": "Claude", "provider": "claude", "accent": "#d97757",
          "executablePath": FAKE_CLAUDE, "configPath": claude_config.path() },
    ] });
    let open = |core: &TestCore| {
        let (socket, accounts) = (core.socket.clone(), accounts.clone());
        async move {
            let (app, events) = CoreClient::connect(&socket).await.expect("app");
            app.ask(ask::RegisterWindow).await.expect("the window");
            app.call("setAgentAccounts", accounts)
                .await
                .expect("accounts");
            let project = json!({ "id": "sess-tmp", "name": "tmp", "path": std::env::temp_dir() });
            app.call("addProject", project).await.expect("project");
            (app, events)
        }
    };
    let core = start_core(&SecretKey::generate(), &[]);
    let (app, _events) = open(&core).await;

    let (acp, _) = app
        .start_chat("omp:fake".into(), "sess-tmp".into(), None)
        .await
        .expect("a chat");
    app.ask(ask::AcpPrompt {
        agent_id: acp.clone(),
        message_id: None,
        text: "hello acp".into(),
        paths: Vec::new(),
        context: Vec::new(),
    })
    .await
    .expect("a message");
    assert!(shown_with(&core, &acp, "echo").await, "the agent answered");
    app.call("sleepAgent", json!({ "agentId": acp }))
        .await
        .expect("the chat sleeps");
    assert!(
        shown_with(&core, &acp, "hello acp").await,
        "the record it kept shows"
    );
    assert!(ready_after_writing(&app, &acp).await, "writing wakes it");

    let (claude, session) = {
        let elsewhere = start_core(&SecretKey::generate(), &[]);
        let (other, _events) = open(&elsewhere).await;
        let (claude, _) = other
            .start_chat("claude:claude".into(), "sess-tmp".into(), None)
            .await
            .expect("a Claude chat");
        other
            .ask(ask::AcpPrompt {
                agent_id: claude.clone(),
                message_id: None,
                text: "hello claude".into(),
                paths: Vec::new(),
                context: Vec::new(),
            })
            .await
            .expect("a message");
        assert!(
            shown_with(&elsewhere, &claude, "echo").await,
            "Claude answered"
        );
        let session = workspace_of(&other)
            .await
            .agents
            .into_iter()
            .find(|agent| agent.id == claude)
            .and_then(|agent| agent.resume_id)
            .expect("its session");
        (claude, session)
    };
    let asleep = json!({ "id": claude, "provider": "claude", "project": "sess-tmp",
        "cwd": std::env::temp_dir(), "title": "Claude", "renamed": true, "permissionMode": "bypass",
        "profileId": "claude", "resumeId": session, "asleep": true });
    app.call("createAgent", json!({ "agent": asleep }))
        .await
        .expect("a sleeping Claude chat this core has no record of");
    assert!(
        shown_with(&core, &claude, "hello claude").await,
        "its saved transcript shows"
    );
    assert!(ready_after_writing(&app, &claude).await, "writing wakes it");
    assert!(
        shown_with(&core, &claude, r#""name":"review""#).await,
        "the chat it woke lists Claude's commands"
    );
}

/// A window can ask to close a tab again before it hears the first close, as with a
/// second click on its ×; the tab is closed already, so that is no failure.
#[tokio::test(flavor = "multi_thread")]
async fn closing_a_tab_already_closed_does_nothing() {
    let core_key = SecretKey::generate();
    let core = start_core(&core_key, &[]);
    let (app, _app_events) = CoreClient::connect(&core.socket).await.expect("app");
    app.ask(ask::RegisterWindow)
        .await
        .expect("the app opens its window");
    publish_fake_agent(&app).await;
    let file = std::env::temp_dir().join("closing-twice.txt");
    std::fs::write(&file, "hi").expect("the file");
    let tab = app
        .call(
            "openTab",
            json!({ "project": "sess-tmp", "kind": "files", "target": file }),
        )
        .await
        .expect("the tab opens");
    let tab = tab.as_str().expect("its id").to_owned();
    for _ in 0..2 {
        app.call("closeTab", json!({ "project": "sess-tmp", "tab": tab }))
            .await
            .expect("closing it, once or again");
    }
    app.call("closeTabs", json!({ "project": "sess-tmp", "tabs": [tab] }))
        .await
        .expect("closing it among others");
}

fn fake_launch(agent_id: &str) -> ChatLaunch {
    ChatLaunch {
        agent_id: agent_id.into(),
        provider: "omp".into(),
        cwd: std::env::temp_dir(),
        program: FAKE_AGENT.into(),
        args: vec!["acp".into()],
        env: Default::default(),
        mcp_servers: Vec::new(),
        resume_id: None,
        permission_mode: PermissionMode::Bypass,
        model: None,
        model_provider: None,
        effort: None,
        account: None,
        fallbacks: Vec::new(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_starts_a_chat_agent_the_app_published_and_talks_to_it() {
    let core_key = SecretKey::generate();
    let phone = Device::new("Phone", DeviceAccess::Full);
    let core = start_core(&core_key, &[&phone]);
    let (app, mut app_events) = CoreClient::connect(&core.socket).await.expect("app");
    publish_fake_agent(&app).await;
    let status = listening(&app).await;

    let endpoint = phone.endpoint().await;
    let (client, events) = remote::connect(&endpoint, core_addr(&status))
        .await
        .expect("the phone connects");
    let workspace = workspace_of(&client).await;
    assert_eq!(workspace.projects[0].name, "tmp");
    let fake = workspace
        .launchers
        .iter()
        .find(|launcher| launcher.id == "omp:fake");
    assert_eq!(fake.map(|launcher| launcher.label.as_str()), Some("OMP"));
    assert!(!format!("{workspace:?}").contains(FAKE_AGENT));

    let (agent_id, start) = client
        .start_chat("omp:fake".into(), "sess-tmp".into(), None)
        .await
        .expect("the phone starts a chat");
    // Its agent starts with the first message, so the chat has no session yet.
    assert!(start.session_id.is_empty());
    let begun = loop {
        let event = tokio::time::timeout(WAIT, app_events.recv())
            .await
            .expect("the app never heard the chat begin")
            .expect("the app's connection closed");
        if let ClientEvent::Event(Event::ChatBegun { chat }) = event {
            break chat;
        }
    };
    assert_eq!(begun.agent_id, agent_id);
    assert_eq!(begun.launcher.as_deref(), Some("omp:fake"));
    assert_eq!(begun.permission_mode, PermissionMode::Bypass);
    assert_eq!(begun.started_by, Some(phone.id()));
    client
        .ask(ask::AcpPrompt {
            agent_id: agent_id.clone(),
            message_id: None,
            text: "hello from the phone".into(),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("prompt");
    Chat::new(events, &agent_id)
        .until_said("echo: hello from the phone")
        .await;

    let chats = client.ask(ask::AcpList).await.expect("list chats");
    let chat = chats
        .iter()
        .find(|chat| chat.agent_id == agent_id)
        .expect("the chat");
    assert_eq!(chat.started_by, Some(phone.id()));
    assert_eq!(
        chat.cwd,
        sikemux_process::files::real_path(std::env::temp_dir()).expect("the temp folder")
    );
}

/// The app switches a chat that has not started to another agent by stopping it, changing its
/// record and starting it again, which it does the same way on a host it reaches remotely.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_moves_a_chat_it_has_not_started_to_another_agent() {
    let core_key = SecretKey::generate();
    let laptop = Device::new("Laptop", DeviceAccess::Full).owners();
    let core = start_core(&core_key, &[&laptop]);
    let (app, _app_events) = CoreClient::connect(&core.socket).await.expect("app");
    publish_fake_agent(&app).await;
    let accounts = json!({ "profiles": [
        { "id": "fake", "name": "Fake", "provider": "omp", "accent": "#a277ff",
          "executablePath": FAKE_AGENT },
        { "id": "gem", "name": "Gem", "provider": "antigravity", "accent": "#4285f4",
          "executablePath": FAKE_AGENT },
    ] });
    app.call("setAgentAccounts", accounts)
        .await
        .expect("the accounts");
    let status = listening(&app).await;

    let endpoint = laptop.endpoint().await;
    let (client, _events) = remote::connect(&endpoint, core_addr(&status))
        .await
        .expect("the laptop connects");
    let (agent_id, _) = client
        .start_chat("omp:fake".into(), "sess-tmp".into(), None)
        .await
        .expect("the laptop starts a chat");

    client
        .ask(ask::AcpStop {
            agent_id: agent_id.clone(),
        })
        .await
        .expect("stop");
    let patch = json!({ "provider": "antigravity", "profileId": "gem" });
    client
        .call(
            "updateAgent",
            json!({ "agentId": agent_id, "patch": patch }),
        )
        .await
        .expect("updateAgent");
    client
        .call(
            "startChat",
            json!({ "agentId": agent_id, "waitsForPerson": true }),
        )
        .await
        .expect("startChat");

    let chats = client.ask(ask::AcpList).await.expect("list chats");
    let chat = chats
        .iter()
        .find(|chat| chat.agent_id == agent_id)
        .expect("listed");
    assert_eq!(chat.provider, "antigravity");
    assert_ne!(chat.state, ChatState::Stopped);

    // The new agent is asked what it offers, which is what the model menu then shows.
    let deadline = Instant::now() + WAIT;
    loop {
        let offers = workspace_of(&client)
            .await
            .launchers
            .iter()
            .find(|launcher| launcher.id == "antigravity:gem")
            .is_some_and(|launcher| launcher.model.is_some());
        if offers {
            break;
        }
        assert!(Instant::now() < deadline, "the new agent offered no models");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_watching_device_cannot_start_a_chat() {
    let core_key = SecretKey::generate();
    let watcher = Device::new("Watcher", DeviceAccess::Watch);
    let core = start_core(&core_key, &[&watcher]);
    let (app, _app_events) = CoreClient::connect(&core.socket).await.expect("app");
    publish_fake_agent(&app).await;
    let status = listening(&app).await;

    let endpoint = watcher.endpoint().await;
    let (client, _events) = remote::connect(&endpoint, core_addr(&status))
        .await
        .expect("the watcher connects");
    assert_eq!(workspace_of(&client).await.projects.len(), 1);
    let refused = client
        .start_chat("omp:fake".into(), "sess-tmp".into(), None)
        .await;
    assert!(refusal(refused).contains("watch"));
    assert!(refusal(
        client
            .call("startChat", json!({ "agentId": "agent-sleepy" }))
            .await
    )
    .contains("watch"));
    assert!(refusal(
        client
            .call("setAgentDefaults", json!({ "permissionMode": "read-only" }))
            .await
    )
    .contains("only a device on this host's account"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_sends_a_file_for_a_chat_and_the_agent_is_given_its_path() {
    let core_key = SecretKey::generate();
    let phone = Device::new("Phone", DeviceAccess::Full);
    let watcher = Device::new("Watcher", DeviceAccess::Watch);
    let core = start_core(&core_key, &[&phone, &watcher]);
    let (app, app_events) = CoreClient::connect(&core.socket).await.expect("app");
    publish_fake_agent(&app).await;
    let status = listening(&app).await;
    let endpoint = phone.endpoint().await;
    let (client, events) = remote::connect(&endpoint, core_addr(&status))
        .await
        .expect("the phone connects");
    let (agent_id, _) = client
        .start_chat("omp:fake".into(), "sess-tmp".into(), None)
        .await
        .expect("the phone starts a chat");
    let mut app_chat = Chat::new(app_events, &agent_id);
    app_chat.attached(
        &app.acp_attach(agent_id.clone())
            .await
            .expect("the app watches"),
    );

    let picture = vec![0xffu8, 0xd8, 0xff, 0xe0, 1, 2, 3];
    let path = client
        .attach_file(
            agent_id.clone(),
            "../../IMG_0042".into(),
            "image/jpeg".into(),
            &picture,
        )
        .await
        .expect("the phone sends a picture");
    assert!(path.ends_with("pasted/IMG_0042.jpg"), "{}", path.display());
    assert_eq!(std::fs::read(&path).expect("the host keeps it"), picture);
    let again = client
        .attach_file(
            agent_id.clone(),
            "IMG_0042.jpg".into(),
            "image/jpeg".into(),
            b"x",
        )
        .await
        .expect("the same name again");
    assert!(
        again.ends_with("pasted/IMG_0042 (1).jpg"),
        "{}",
        again.display()
    );
    let largest = vec![7u8; MAX_ATTACHMENT_BYTES];
    let kept = client
        .attach_file(agent_id.clone(), "big.bin".into(), String::new(), &largest)
        .await
        .expect("a file at the limit");
    assert_eq!(
        std::fs::metadata(kept).expect("kept").len(),
        largest.len() as u64
    );
    assert!(refusal(
        client
            .attach_file(
                agent_id.clone(),
                "bigger.bin".into(),
                String::new(),
                &[largest, vec![7]].concat()
            )
            .await
    )
    .contains("10 MB"));

    assert!(refusal(
        client
            .attach_file(
                "no-such-chat".into(),
                "a.txt".into(),
                "text/plain".into(),
                b"a"
            )
            .await
    )
    .contains("not running"));
    let watch_endpoint = watcher.endpoint().await;
    let (watching, _watch_events) = remote::connect(&watch_endpoint, core_addr(&status))
        .await
        .expect("the watcher connects");
    assert!(refusal(
        watching
            .attach_file(agent_id.clone(), "a.txt".into(), "text/plain".into(), b"a")
            .await
    )
    .contains("watch"));

    let sent = path.to_string_lossy().into_owned();
    client
        .ask(ask::AcpPrompt {
            agent_id: agent_id.clone(),
            message_id: None,
            text: "look at this".into(),
            paths: vec![sent.clone()],
            context: Vec::new(),
        })
        .await
        .expect("prompt");
    let prompted = app_chat
        .until(|chat| !chat.prompts().is_empty())
        .await
        .view
        .rows
        .iter()
        .find(|row| row.role == ChatRole::User)
        .expect("the prompt")
        .clone();
    assert_eq!(prompted.attachments, [sent]);
    Chat::new(events, &agent_id)
        .until_said("look at this")
        .await;
}

/// The next view the core sends that `wanted` accepts.
async fn until_view(
    events: &mut UnboundedReceiver<ClientEvent>,
    wanted: impl Fn(&DeviceView) -> bool,
) -> DeviceView {
    loop {
        let event = tokio::time::timeout(WAIT, events.recv())
            .await
            .expect("timed out waiting for the device's view")
            .expect("the device's connection closed");
        if let ClientEvent::DeviceView(view) = event {
            let view = serde_json::from_str(&view).expect("the core's view reads back");
            if wanted(&view) {
                return view;
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_watching_device_sees_a_permission_request_it_never_attached_to_and_answers_it() {
    let core_key = SecretKey::generate();
    let phone = Device::new("Phone", DeviceAccess::Full);
    let watch = Device::new("Watch", DeviceAccess::Watch);
    let core = start_core(&core_key, &[&phone, &watch]);
    let (app, _app_events) = CoreClient::connect(&core.socket).await.expect("app");
    publish_fake_agent(&app).await;
    let status = listening(&app).await;

    let watch_endpoint = watch.endpoint().await;
    let (watcher, mut watcher_events) = remote::connect(&watch_endpoint, core_addr(&status))
        .await
        .expect("the watch connects");
    let phone_endpoint = phone.endpoint().await;
    let (driver, driver_events) = remote::connect(&phone_endpoint, core_addr(&status))
        .await
        .expect("the phone connects");
    let (agent_id, _) = driver
        .ask(ask::StartChat {
            launcher: "omp:fake".into(),
            project: "sess-tmp".into(),
            permission_mode: Some(PermissionMode::WorkspaceWrite),
            model: None,
            effort: None,
        })
        .await
        .expect("start");
    driver
        .ask(ask::AcpPrompt {
            agent_id: agent_id.clone(),
            message_id: None,
            text: "ask".into(),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("prompt");

    let view = until_view(&mut watcher_events, |view| !view.attentions.is_empty()).await;
    let attention = view.attentions[0].clone();
    let Attention {
        id,
        kind,
        agent_id: waiting,
        request,
        ..
    } = attention;
    assert_eq!(kind, AttentionKind::Permission);
    assert_eq!(waiting, agent_id);
    assert_eq!(
        view.attentions
            .iter()
            .map(|attention| attention.id.clone())
            .collect::<Vec<_>>(),
        vec![id.clone()]
    );
    let option = request["options"][0]["optionId"]
        .as_str()
        .expect("an option")
        .to_owned();

    watcher
        .ask(ask::AcpPermissionReply {
            agent_id: agent_id.clone(),
            request_id: id.clone(),
            option_id: Some(option.clone()),
        })
        .await
        .expect("the watch answers");
    until_view(&mut watcher_events, |view| view.attentions.is_empty()).await;
    Chat::new(driver_events, &agent_id)
        .until_said(&option)
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_is_sent_its_view_on_connecting_and_again_when_it_changes() {
    let core_key = SecretKey::generate();
    let phone = Device::new("Phone", DeviceAccess::Watch);
    let core = start_core(&core_key, &[&phone]);
    let (app, mut app_events) = CoreClient::connect(&core.socket).await.expect("app");
    let status = listening(&app).await;
    let endpoint = phone.endpoint().await;
    let (_client, mut events) = remote::connect(&endpoint, core_addr(&status))
        .await
        .expect("the phone connects");

    let first = until_view(&mut events, |_| true).await;
    assert!(first.workspace.projects.is_empty());
    publish_fake_agent(&app).await;
    let changed = until_view(&mut events, |view| !view.workspace.projects.is_empty()).await;
    assert!(changed
        .workspace
        .launchers
        .iter()
        .any(|launcher| launcher.id == "omp:fake"));

    tokio::time::sleep(Duration::from_secs(1)).await;
    let mut last = changed;
    while let Ok(event) = events.try_recv() {
        if let ClientEvent::DeviceView(view) = event {
            let view = serde_json::from_str(&view).expect("the core's view reads back");
            assert_ne!(view, last, "nothing changed, so nothing was sent");
            last = view;
        }
    }
    while let Ok(event) = app_events.try_recv() {
        assert!(!matches!(event, ClientEvent::DeviceView(_)));
    }
}

/// The numbers of the chat frames `chat` hears until its agent has said
/// `needle` and the turn has ended.
async fn numbered_until(chat: &mut Chat, needle: &str) -> Vec<u64> {
    let mut heard = Vec::new();
    while !chat.text().contains(needle) || chat.head().running {
        heard.push(chat.next_frame().await);
    }
    heard
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_that_reconnects_hears_only_what_it_missed_and_detaching_stops_the_events() {
    let core_key = SecretKey::generate();
    let phone = Device::new("Phone", DeviceAccess::Full);
    let core = start_core(&core_key, &[&phone]);
    let (app, _app_events) = CoreClient::connect(&core.socket).await.expect("app");
    publish_fake_agent(&app).await;
    let status = listening(&app).await;
    let endpoint = phone.endpoint().await;
    let (first, first_events) = remote::connect(&endpoint, core_addr(&status))
        .await
        .expect("the phone connects");
    let (agent_id, _) = first
        .start_chat("omp:fake".into(), "sess-tmp".into(), None)
        .await
        .expect("start");
    app.acp_attach(agent_id.clone())
        .await
        .expect("the app watches, which keeps the chat folded");
    let mut chat = Chat::new(first_events, &agent_id);
    let attachment = first.acp_attach(agent_id.clone()).await.expect("attach");
    let ChatAttachment::Live { mark, .. } = &attachment else {
        panic!("the chat is running");
    };
    let mark = mark.clone();
    chat.attached(&attachment);
    first
        .ask(ask::AcpPrompt {
            agent_id: agent_id.clone(),
            message_id: None,
            text: "say one".into(),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("prompt");
    let seqs = numbered_until(&mut chat, "echo: say one").await;
    assert!(
        seqs.windows(2).all(|pair| pair[1] > pair[0]),
        "changes are numbered in the order they are sent"
    );
    assert!(
        seqs.iter().all(|seq| *seq > mark.seq),
        "the prompt's turn follows the attach answer's mark"
    );
    let seen = ChatMark {
        feed: mark.feed.clone(),
        seq: *seqs.last().unwrap(),
    };
    let held = chat.folded.clone();
    first
        .ask(ask::AcpPrompt {
            agent_id: agent_id.clone(),
            message_id: None,
            text: "say four".into(),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("prompt");
    numbered_until(&mut chat, "echo: say four").await;
    drop(first);
    drop(chat);
    tokio::time::sleep(Duration::from_millis(300)).await;

    app.ask(ask::AcpPrompt {
        agent_id: agent_id.clone(),
        message_id: None,
        text: "say two".into(),
        paths: Vec::new(),
        context: Vec::new(),
    })
    .await
    .expect("the app prompts while the phone is away");
    let (second, mut second_events) = remote::connect(&endpoint, core_addr(&status))
        .await
        .expect("the phone reconnects");
    let deadline = Instant::now() + WAIT;
    while app
        .ask(ask::AcpList)
        .await
        .expect("list chats")
        .iter()
        .any(|chat| chat.agent_id == agent_id && chat.running)
    {
        assert!(Instant::now() < deadline, "the app's turn never ended");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let resumed = second
        .ask(ask::AcpAttach {
            agent_id: agent_id.clone(),
            since: Some(seen.clone()),
        })
        .await
        .expect("resume");
    let ChatAttachment::Resumed { changes, mark } = &resumed else {
        panic!("the core still had what the phone missed");
    };
    assert!(mark.seq > seen.seq);
    let changes: Vec<ChatChange> =
        serde_json::from_value(changes.clone()).expect("a list of chat changes");
    let sent: Vec<String> = changes
        .iter()
        .filter_map(|change| match change {
            ChatChange::Row { row, .. } if row.role == ChatRole::User => {
                Some(prompts(std::slice::from_ref(row)).concat())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        sent,
        ["say four", "say two"],
        "the phone is sent only the rows it missed"
    );
    let mut caught_up = held;
    caught_up.attached(&resumed);
    assert_eq!(caught_up.prompts(), ["say one", "say four", "say two"]);
    let text = caught_up.text();
    assert!(text.contains("echo: say four"), "{text}");
    assert!(text.contains("echo: say two"), "{text}");

    let stale = ChatMark {
        feed: "another run".into(),
        seq: seen.seq,
    };
    assert!(matches!(
        second
            .ask(ask::AcpAttach {
                agent_id: agent_id.clone(),
                since: Some(stale)
            })
            .await
            .expect("attach"),
        ChatAttachment::Live { .. }
    ));

    second
        .ask(ask::AcpDetach {
            agent_id: agent_id.clone(),
        })
        .await
        .expect("detach");
    while second_events.try_recv().is_ok() {}
    app.ask(ask::AcpPrompt {
        agent_id: agent_id.clone(),
        message_id: None,
        text: "say three".into(),
        paths: Vec::new(),
        context: Vec::new(),
    })
    .await
    .expect("prompt");
    tokio::time::sleep(Duration::from_secs(1)).await;
    while let Ok(event) = second_events.try_recv() {
        assert!(
            !matches!(event, ClientEvent::Event(Event::Chat { .. })),
            "a detached device hears nothing of the chat"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_holding_a_mark_from_before_the_chat_restarted_is_sent_only_what_came_after() {
    let core_key = SecretKey::generate();
    let phone = Device::new("Phone", DeviceAccess::Full);
    let core = start_core(&core_key, &[&phone]);
    let (app, _app_events) = CoreClient::connect(&core.socket).await.expect("app");
    publish_fake_agent(&app).await;
    let status = listening(&app).await;
    let endpoint = phone.endpoint().await;
    let (client, events) = remote::connect(&endpoint, core_addr(&status))
        .await
        .expect("the phone connects");
    app.acp_start(fake_launch("agent-again"))
        .await
        .expect("the app starts a chat");
    let mut chat = Chat::new(events, "agent-again");
    let attachment = client
        .acp_attach("agent-again".into())
        .await
        .expect("attach");
    let ChatAttachment::Live { mark: before, .. } = &attachment else {
        panic!("the chat is running");
    };
    let before = before.clone();
    chat.attached(&attachment);
    client
        .ask(ask::AcpPrompt {
            agent_id: "agent-again".into(),
            message_id: None,
            text: "first run".into(),
            paths: Vec::new(),
            context: Vec::new(),
        })
        .await
        .expect("prompt");
    let heard = numbered_until(&mut chat, "first run").await;
    let seen = ChatMark {
        feed: before.feed.clone(),
        seq: heard.last().copied().unwrap_or(before.seq),
    };

    app.ask(ask::AcpStop {
        agent_id: "agent-again".into(),
    })
    .await
    .expect("stop");
    app.acp_start(fake_launch("agent-again"))
        .await
        .expect("the app starts it again");
    let ChatAttachment::Resumed { mark, changes } = client
        .ask(ask::AcpAttach {
            agent_id: "agent-again".into(),
            since: Some(seen),
        })
        .await
        .expect("attach")
    else {
        panic!("a chat started again goes on in its feed, from the device's mark");
    };
    assert_eq!(mark.feed, before.feed);
    assert!(!changes.to_string().contains("first run"), "{changes}");
}
