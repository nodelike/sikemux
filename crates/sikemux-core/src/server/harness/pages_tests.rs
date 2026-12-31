use super::*;
use crate::server::remote;
use crate::server::remote_state::RemoteParts;
use crate::server::ServerCore;
use iroh::SecretKey;
use sikemux_remote::server::workspace::AddProjectParamsExt;
use std::collections::HashMap;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

#[derive(Default)]
struct ServerState {
    stored: HashMap<String, String>,
    ended: HashMap<String, bool>,
    last_headers: HashMap<String, String>,
    puts: usize,
    failing: Option<u16>,
    hold_next_put: Option<Arc<tokio::sync::Notify>>,
    put_arrived: Option<Arc<tokio::sync::Notify>>,
}

async fn stand_in_server(state: Arc<Mutex<ServerState>>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let state = state.clone();
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                let mut first = String::new();
                if stream.read_line(&mut first).await.unwrap_or(0) == 0 {
                    return;
                }
                let mut length = 0usize;
                let mut req_headers = HashMap::new();
                loop {
                    let mut line = String::new();
                    if stream.read_line(&mut line).await.unwrap_or(0) == 0 {
                        break;
                    }
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        break;
                    }
                    if let Some((name, value)) = trimmed.split_once(':') {
                        let lower = name.trim().to_ascii_lowercase();
                        let value = value.trim().to_owned();
                        if lower == "content-length" {
                            length = value.parse().unwrap_or(0);
                        }
                        req_headers.insert(lower, value);
                    }
                }
                let mut body = vec![0; length];
                if length > 0 {
                    let _ = stream.read_exact(&mut body).await;
                }
                let mut parts = first.split_whitespace();
                let method = parts.next().unwrap_or("");
                let path = parts.next().unwrap_or("");
                let link_id = path.strip_prefix("/v1/pages/").unwrap_or("").to_owned();
                if method == "PUT" {
                    let hold = {
                        let mut s = state.locked();
                        if let Some(arrived) = s.put_arrived.take() {
                            arrived.notify_one();
                        }
                        s.hold_next_put.take()
                    };
                    if let Some(hold) = hold {
                        hold.notified().await;
                    }
                }
                let (status, answer) = {
                    let mut s = state.locked();
                    match method {
                        "PUT" => {
                            s.puts += 1;
                            s.last_headers = req_headers;
                            if let Some(code) = s.failing {
                                (
                                    code,
                                    json!({ "error": { "code": "refused", "message": format!("status {code}") } }).to_string(),
                                )
                            } else if s.ended.get(&link_id).copied().unwrap_or(false) {
                                (
                                    404,
                                    json!({ "error": { "code": "not_found", "message": "That share has ended." } }).to_string(),
                                )
                            } else {
                                s.stored
                                    .insert(link_id.clone(), String::from_utf8(body).unwrap());
                                (
                                    200,
                                    json!({ "id": link_id, "expiresAt": 0, "views": 0 })
                                        .to_string(),
                                )
                            }
                        }
                        "DELETE" => {
                            s.ended.insert(link_id.clone(), true);
                            s.stored.remove(&link_id);
                            (
                                200,
                                json!({ "id": link_id, "expiresAt": 0, "views": 0, "ended": true })
                                    .to_string(),
                            )
                        }
                        "POST" => (
                            503,
                            json!({ "error": { "code": "unavailable", "message": "direct uploads disabled in test" } })
                                .to_string(),
                        ),
                        _ => (404, "{}".to_owned()),
                    }
                };
                let reply = format!(
                    "HTTP/1.1 {status} Answer\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                    answer.len()
                );
                let _ = stream.write_all(reply.as_bytes()).await;
            });
        }
    });
    base
}

async fn wait_until(mut check: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while !check() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("condition was not met in time");
}

fn show_request(project: &str, agent: &str, path: &Path, title: &str) -> HarnessRequest {
    HarnessRequest {
        id: "show".into(),
        project: project.into(),
        agent_id: Some(agent.into()),
        method: "page.show".into(),
        params: json!({
            "path": path.to_string_lossy(),
            "title": title,
        }),
    }
}

fn signed_in_core(dir: &Path, base: &str) -> Arc<Core> {
    let core = Core::new(Default::default(), Some(dir)).unwrap();
    core.servers()
        .primary()
        .remote
        .stand_in(SecretKey::generate(), Some("user_2abc"), Vec::new());
    core.servers().primary().remote.set_accounts_api(base);
    core
}

#[tokio::test]
async fn a_shared_page_retries_failed_uploads_without_reviving_or_reordering() {
    let dir = tempfile::tempdir().unwrap();
    let state = Arc::new(Mutex::new(ServerState::default()));
    let base = stand_in_server(state.clone()).await;
    const LONG_BACKOFF: Backoff = Backoff {
        first: Duration::from_secs(60),
        cap: Duration::from_secs(60),
    };

    let core = signed_in_core(dir.path(), &base);
    let uploader = tokio::spawn(serve_uploads_with(
        core.clone(),
        dir.path().to_owned(),
        LONG_BACKOFF,
    ));

    let src = dir.path().join("report.html");
    std::fs::write(&src, "<p>v1</p>").unwrap();
    let shown = show_page(&core, show_request("/proj", "agent-1", &src, "Report"))
        .await
        .unwrap();
    let v1_id = shown["page"]["id"].as_str().unwrap().to_owned();

    let shared = share_page(
        &core,
        SharePageParams {
            id: v1_id,
            lifetime_ms: 0,
            anyone: true,
            told: false,
            theme: String::new(),
            share_id: None,
            access_level: None,
            org_id: None,
            project_id: None,
        },
    )
    .await
    .unwrap();
    let link_id = shared
        .url
        .rsplit('/')
        .next()
        .unwrap()
        .split('#')
        .next()
        .unwrap()
        .to_owned();
    let v1_len = state.locked().stored[&link_id].len();

    // 1. Failing upload retries immediately when network/wake returns.
    state.locked().failing = Some(503);
    let v2_html = format!("<p>v2 {}</p>", "a".repeat(400));
    std::fs::write(&src, &v2_html).unwrap();
    show_page(&core, show_request("/proj", "agent-1", &src, "Report"))
        .await
        .unwrap();
    wait_until(|| state.locked().puts >= 2).await;
    assert_eq!(state.locked().stored[&link_id].len(), v1_len);

    state.locked().failing = None;
    remote::network_back(&core).await;
    wait_until(|| state.locked().stored[&link_id].len() > v1_len + 400).await;
    let v2_len = state.locked().stored[&link_id].len();

    // 2. Two versions close together end with the newest stored, never the older one over it.
    let arrived = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    {
        let mut s = state.locked();
        s.put_arrived = Some(arrived.clone());
        s.hold_next_put = Some(release.clone());
    }
    std::fs::write(&src, format!("<p>v3 {}</p>", "b".repeat(800))).unwrap();
    show_page(&core, show_request("/proj", "agent-1", &src, "Report"))
        .await
        .unwrap();
    arrived.notified().await;
    std::fs::write(&src, format!("<p>v4 {}</p>", "c".repeat(1600))).unwrap();
    show_page(&core, show_request("/proj", "agent-1", &src, "Report"))
        .await
        .unwrap();
    release.notify_one();
    wait_until(|| state.locked().stored[&link_id].len() > v2_len + 1200).await;
    let v4_len = state.locked().stored[&link_id].len();

    // 3. Permanent refusal (413) stops retrying and shows in library(); signed-out (401)
    // stops retrying until sign-in comes back.
    state.locked().failing = Some(413);
    std::fs::write(&src, format!("<p>v5 {}</p>", "d".repeat(2000))).unwrap();
    show_page(&core, show_request("/proj", "agent-1", &src, "Report"))
        .await
        .unwrap();
    wait_until(|| {
        core.harness()
            .page_index
            .list(&[], Some("/proj"), &HashSet::new(), 10)
            .ok()
            .and_then(|pages| pages.into_iter().next()?.shared?.problem)
            .is_some()
    })
    .await;
    let listed = library(
        &core,
        PagesParams {
            project: "/proj".into(),
            words: String::new(),
            agent: None,
        },
    )
    .await
    .unwrap();
    let problem = listed[0].shared.as_ref().unwrap().problem.as_deref();
    assert!(problem.is_some_and(|p| p.contains("25 MiB")), "{problem:?}");
    let puts = state.locked().puts;
    remote::network_back(&core).await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(state.locked().puts, puts, "permanent 413 must not retry");
    assert_eq!(state.locked().stored[&link_id].len(), v4_len);

    state.locked().failing = Some(401);
    std::fs::write(&src, format!("<p>v6 {}</p>", "e".repeat(2400))).unwrap();
    show_page(&core, show_request("/proj", "agent-1", &src, "Report"))
        .await
        .unwrap();
    wait_until(|| {
        core.harness()
            .page_index
            .list(&[], Some("/proj"), &HashSet::new(), 10)
            .ok()
            .and_then(|pages| pages.into_iter().next()?.shared?.problem)
            .as_deref()
            == Some(SIGNED_OUT_PROBLEM)
    })
    .await;
    let puts = state.locked().puts;
    remote::network_back(&core).await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(
        state.locked().puts,
        puts,
        "signed-out refusal waits for sign-in"
    );
    state.locked().failing = None;
    signed_in(&core);
    wait_until(|| state.locked().stored[&link_id].len() > v4_len + 800).await;
    let v6_len = state.locked().stored[&link_id].len();

    // 4. Surviving a core restart: a behind version left on disk uploads when a new core starts.
    uploader.abort();
    std::fs::write(&src, format!("<p>v7 {}</p>", "f".repeat(3000))).unwrap();
    let shown_v7 = show_page(&core, show_request("/proj", "agent-1", &src, "Report"))
        .await
        .unwrap();
    let v7_id = shown_v7["page"]["id"].as_str().unwrap().to_owned();
    drop(core);

    let restarted = signed_in_core(dir.path(), &base);
    let uploader = tokio::spawn(serve_uploads_with(
        restarted.clone(),
        dir.path().to_owned(),
        LONG_BACKOFF,
    ));
    wait_until(|| state.locked().stored[&link_id].len() > v6_len + 600).await;

    // 5. Stopping a share while an upload waits drops it and never revives it.
    let puts = state.locked().puts;
    state.locked().failing = Some(503);
    std::fs::write(&src, format!("<p>v8 {}</p>", "g".repeat(3400))).unwrap();
    show_page(&restarted, show_request("/proj", "agent-1", &src, "Report"))
        .await
        .unwrap();
    wait_until(|| state.locked().puts > puts).await;
    stop_page_share(&restarted, PageParams::new(&v7_id))
        .await
        .unwrap();
    // An upload the stop cut off may still reach the server.
    tokio::time::sleep(Duration::from_millis(60)).await;
    let puts = state.locked().puts;
    state.locked().failing = None;
    remote::network_back(&restarted).await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(
        state.locked().puts,
        puts,
        "stopped share must never upload again"
    );
    assert!(!state.locked().stored.contains_key(&link_id));
    uploader.abort();
}

#[tokio::test]
async fn library_returns_kept_worker_pages_through_canonicalized_project_path() {
    let dir = tempfile::tempdir().unwrap();
    let real_project = dir.path().join("real-proj");
    std::fs::create_dir_all(&real_project).unwrap();
    #[cfg(unix)]
    let query_project = {
        let link = dir.path().join("link-proj");
        std::os::unix::fs::symlink(&real_project, &link).unwrap();
        link
    };
    #[cfg(not(unix))]
    let query_project = real_project.clone();

    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    let src = dir.path().join("dreaming.html");
    std::fs::write(&src, "<p>Dreaming in the Playbook</p>").unwrap();

    let req = show_request(
        &real_project.to_string_lossy(),
        "agent-hayasaka",
        &src,
        "Dreaming in the Playbook: three directions",
    );
    let shown = show_page(&core, req).await.unwrap();
    let page_id = shown["page"]["id"].as_str().unwrap().to_owned();

    let listed = library(
        &core,
        PagesParams {
            project: query_project.to_string_lossy().into_owned(),
            words: String::new(),
            agent: None,
        },
    )
    .await
    .unwrap();

    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, page_id);
    assert_eq!(listed[0].life, sikemux_calls::harness::PageLife::Kept);
}

#[tokio::test]
async fn lazy_page_streams_media_chunks_beyond_standalone_cap_and_rejects_traversal() {
    use base64::Engine as _;

    let dir = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    let project = dir.path().join("proj");
    std::fs::create_dir_all(&project).unwrap();

    let video_len = 11 * 1024 * 1024;
    let mut video = vec![0u8; video_len];
    for (i, byte) in video.iter_mut().enumerate() {
        *byte = (i % 251) as u8;
    }
    std::fs::write(project.join("reel.mp4"), &video).unwrap();
    let src = project.join("showcase.html");
    std::fs::write(&src, "<video src=\"reel.mp4\" controls></video>").unwrap();

    let shown = show_page(
        &core,
        show_request(&project.to_string_lossy(), "agent-1", &src, "Showcase"),
    )
    .await
    .unwrap();
    let page_id = shown["page"]["id"].as_str().unwrap().to_owned();

    // Standalone (0.2.0 store clients) still rejects >10 MiB media.
    let standalone_err = read_page(
        &core,
        PageParams::new(&page_id).standalone().without_picture(),
    )
    .await
    .err()
    .expect("standalone must enforce 10 MiB cap");
    assert!(standalone_err.to_string().contains("10 MiB"));

    // Lazy mode returns immediately with relative media reference intact.
    let lazy = read_page(
        &core,
        PageParams::new(&page_id).lazy_assets().without_picture(),
    )
    .await
    .unwrap();
    assert!(lazy.lazy_assets);
    assert!(lazy.html.contains(&format!("{page_id}/0-reel.mp4")));
    assert!(!lazy.html.contains(";base64,"));

    // Stream chunks across offset boundaries and verify clamping + EOF.
    let chunk0 = read_page_asset(
        &core,
        PageAssetParams {
            id: page_id.clone(),
            asset: "0-reel.mp4".into(),
            offset: 0,
            length: Some(4 * 1024 * 1024),
        },
    )
    .await
    .unwrap();
    let decoded0 = base64::engine::general_purpose::STANDARD
        .decode(&chunk0.bytes_b64)
        .unwrap();
    assert_eq!(decoded0.len(), 1024 * 1024);
    assert_eq!(decoded0, video[..1024 * 1024]);
    assert_eq!(chunk0.total_size, video_len as u64);
    assert_eq!(chunk0.content_type, "video/mp4");

    let tail_offset = (video_len - 128) as u64;
    let tail = read_page_asset(
        &core,
        PageAssetParams {
            id: page_id.clone(),
            asset: "0-reel.mp4".into(),
            offset: tail_offset,
            length: Some(1024),
        },
    )
    .await
    .unwrap();
    let decoded_tail = base64::engine::general_purpose::STANDARD
        .decode(&tail.bytes_b64)
        .unwrap();
    assert_eq!(decoded_tail, video[tail_offset as usize..]);
    assert_eq!(tail.etag, chunk0.etag);

    let eof = read_page_asset(
        &core,
        PageAssetParams {
            id: page_id.clone(),
            asset: "0-reel.mp4".into(),
            offset: video_len as u64,
            length: Some(64),
        },
    )
    .await
    .unwrap();
    assert!(eof.bytes_b64.is_empty());

    // Path traversal is rejected.
    assert!(read_page_asset(
        &core,
        PageAssetParams {
            id: page_id.clone(),
            asset: "../etc/passwd".into(),
            offset: 0,
            length: Some(64),
        },
    )
    .await
    .is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn page_show_quiet_allows_chief_and_person_chats_on_worker_turns_but_keeps_workers_and_headless_quiet(
) {
    use crate::server::access::Peer;
    use crate::server::connection::ClientConn;
    use crate::server::names::{Starting, Worker};
    use crate::server::workspace::{AddProjectParams, AddProjectParamsExt};
    use crate::server::workspace_state::WorkspaceParts;
    use sikemux_chat::server::chat::{Origin as ChatOrigin, Whose};
    use sikemux_wire::protocol::{
        ChatLaunch, ChatStart, FrameKind, PermissionMode, ServerMessage, WindowAnswer, WindowCall,
    };
    use std::collections::HashSet;

    let dir = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    let project_dir = dir.path().join("proj");
    std::fs::create_dir_all(&project_dir).unwrap();
    let project =
        crate::server::workspace::add_project(&core, AddProjectParams::at(project_dir.clone()))
            .await
            .unwrap();
    let project_path = project.path.to_string_lossy().into_owned();
    let src = project_dir.join("review.md");
    std::fs::write(&src, "# Review\n\nFindings.\n").unwrap();

    let (window, mut frames) = ClientConn::inside(&core, Peer::App);
    let window_id = window.id;
    core.window().register(window);

    let spawn_chat = |agent_id: &str| {
        let launch = ChatLaunch {
            agent_id: agent_id.into(),
            provider: "claude".into(),
            cwd: project_dir.clone(),
            program: "/bin/false".into(),
            args: Vec::new(),
            env: Default::default(),
            mcp_servers: Vec::new(),
            resume_id: None,
            permission_mode: PermissionMode::Auto,
            model: None,
            model_provider: None,
            effort: None,
            account: None,
            fallbacks: Vec::new(),
        };
        let running = core
            .chats()
            .insert(&core, launch, ChatOrigin::default(), None)
            .unwrap();
        running.chat.mark_ready(ChatStart {
            session_id: format!("ses-{agent_id}"),
            capabilities: json!({}),
            setup: json!({}),
        });
        running
    };

    let chief = spawn_chat("agent-chief");
    core.workspaces()
        .set_chief(&project.id, "agent-chief", 1)
        .unwrap();
    core.names().name_chief("agent-chief", &project_path);
    chief
        .chat
        .record_prompt(None, "Review the strategy", &[], &[], Whose::PERSON);
    chief.chat.start_prompted();
    chief
        .chat
        .emit(sikemux_fold::ChatEventKind::TurnStarted, json!({}));
    chief
        .chat
        .emit(sikemux_fold::ChatEventKind::TurnCompleted, json!({}));
    chief.chat.record_prompt(
        None,
        "How turns of agents you started ended: @Yagami finished.",
        &[],
        &[],
        Whose::NOT_PERSON,
    );
    chief.chat.start_prompted();
    chief
        .chat
        .emit(sikemux_fold::ChatEventKind::TurnStarted, json!({}));
    assert!(chief.chat.feed.person_said().is_empty());

    let top_level = spawn_chat("agent-top");
    core.names().give(
        Starting {
            agent_id: "agent-top",
            project: project_path.clone(),
            provider: Some("claude"),
            resume_id: None,
        },
        HashSet::new(),
    );
    top_level
        .chat
        .record_prompt(None, "Analyze competitors", &[], &[], Whose::PERSON);
    top_level.chat.start_prompted();
    top_level
        .chat
        .emit(sikemux_fold::ChatEventKind::TurnStarted, json!({}));
    top_level
        .chat
        .emit(sikemux_fold::ChatEventKind::TurnCompleted, json!({}));
    top_level.chat.record_prompt(
        None,
        "How turns of agents you started ended: @Worker finished.",
        &[],
        &[],
        Whose::NOT_PERSON,
    );
    top_level.chat.start_prompted();
    top_level
        .chat
        .emit(sikemux_fold::ChatEventKind::TurnStarted, json!({}));
    assert!(top_level.chat.feed.person_said().is_empty());

    let worker = spawn_chat("agent-worker");
    core.names()
        .hire(
            Worker {
                agent_id: "agent-worker",
                lead: "agent-chief",
                project: Some(project_path.clone()),
                provider: "claude",
                session: None,
                reports: true,
                task: None,
            },
            HashSet::new(),
        )
        .unwrap();
    worker.chat.record_prompt(
        None,
        "<agent-message from=\"@Chief\">Draft review</agent-message>",
        &[],
        &[],
        Whose::NOT_PERSON,
    );
    worker.chat.start_prompted();
    worker
        .chat
        .emit(sikemux_fold::ChatEventKind::TurnStarted, json!({}));

    let headless = spawn_chat("agent-trigger");
    core.names().give(
        Starting {
            agent_id: "agent-trigger",
            project: project_path.clone(),
            provider: Some("claude"),
            resume_id: None,
        },
        HashSet::new(),
    );
    headless
        .chat
        .record_prompt(None, "Scheduled nightly check", &[], &[], Whose::NOT_PERSON);
    headless.chat.start_prompted();
    headless
        .chat
        .emit(sikemux_fold::ChatEventKind::TurnStarted, json!({}));

    let responder = {
        let core = core.clone();
        tokio::spawn(async move {
            let mut seen = Vec::new();
            while let Some(frame) = frames.recv().await {
                if frame.get(4) != Some(&(FrameKind::Control as u8)) {
                    continue;
                }
                let Ok(ServerMessage::WindowCall { call_id, call }) =
                    serde_json::from_slice(&frame[5..])
                else {
                    continue;
                };
                if let WindowCall::Harness { request } = call {
                    let agent = request["agentId"].as_str().unwrap_or_default().to_owned();
                    let quiet = request["params"]["quiet"].as_bool().unwrap();
                    let person_turn = request["params"]["personTurn"].as_bool().unwrap();
                    seen.push((agent, quiet, person_turn));
                    core.window().answer(
                        window_id,
                        call_id,
                        WindowAnswer::Value {
                            value: json!({ "shut": quiet }),
                        },
                    );
                    if seen.len() == 4 {
                        break;
                    }
                }
            }
            seen
        })
    };

    let chief_res = show_page(
        &core,
        show_request(&project_path, "agent-chief", &src, "Chief Review"),
    )
    .await
    .unwrap();
    let top_res = show_page(
        &core,
        show_request(&project_path, "agent-top", &src, "Top Review"),
    )
    .await
    .unwrap();
    let worker_res = show_page(
        &core,
        show_request(&project_path, "agent-worker", &src, "Worker Draft"),
    )
    .await
    .unwrap();
    let trigger_res = show_page(
        &core,
        show_request(&project_path, "agent-trigger", &src, "Nightly Check"),
    )
    .await
    .unwrap();

    let forwarded = responder.await.unwrap();
    assert_eq!(
        forwarded,
        vec![
            ("agent-chief".to_owned(), false, false),
            ("agent-top".to_owned(), false, false),
            ("agent-worker".to_owned(), true, false),
            ("agent-trigger".to_owned(), true, false),
        ]
    );
    assert!(chief_res["note"].as_str().unwrap().contains(PAGE_IN_TAB));
    assert!(top_res["note"].as_str().unwrap().contains(PAGE_IN_TAB));
    assert!(worker_res["note"]
        .as_str()
        .unwrap()
        .contains(PAGE_ON_SHUT_DESK));
    assert!(trigger_res["note"]
        .as_str()
        .unwrap()
        .contains(PAGE_ON_SHUT_DESK));
}

#[tokio::test(flavor = "multi_thread")]
async fn superseded_snapshot_is_immutable_and_supports_versions_readback_and_chat_context() {
    use sikemux_chat::server::chat::mentions;
    use sikemux_view::chat::ARTIFACT_URI;
    use sikemux_wire::protocol::ChatContext;

    let dir = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    let src = dir.path().join("spec.html");

    std::fs::write(
        &src,
        "<style>body{color:red}</style><h1>Spec</h1><p>first draft alpha &amp; baseline</p>",
    )
    .unwrap();
    let v1_id = show_page(&core, show_request("/proj", "agent-1", &src, "Spec"))
        .await
        .unwrap()["page"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    std::fs::write(&src, "<h1>Spec</h1><p>second draft beta</p>").unwrap();
    let v2_id = show_page(&core, show_request("/proj", "agent-1", &src, "Spec"))
        .await
        .unwrap()["page"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    std::fs::write(&src, "<h1>Spec</h1><p>third draft gamma</p>").unwrap();
    let v3_id = show_page(&core, show_request("/proj", "agent-1", &src, "Spec"))
        .await
        .unwrap()["page"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Mutate the source file on disk and reopen superseded v1 by id: v1 must stay immutable.
    std::fs::write(&src, "<h1>Spec</h1><p>mutated after v3</p>").unwrap();
    let reopen_v1 = HarnessRequest {
        id: "reopen".into(),
        project: "/proj".into(),
        agent_id: Some("agent-1".into()),
        method: "page.show".into(),
        params: json!({ "id": v1_id }),
    };
    let reopened = show_page(&core, reopen_v1).await.unwrap();
    assert_eq!(reopened["page"]["id"].as_str(), Some(v1_id.as_str()));

    let read_v1 = read_page(&core, PageParams::new(&v1_id)).await.unwrap();
    assert!(read_v1.html.contains("first draft alpha"));
    assert!(!read_v1.html.contains("mutated after v3"));
    let v1_meta = read_v1.page.expect("indexed v1 metadata");
    assert_eq!(v1_meta.version, 1);
    assert_eq!(v1_meta.versions, 3);
    assert_eq!(v1_meta.latest_id, v3_id);

    // pageVersions Call returns full group newest-first.
    let versions = page_versions(&core, PageVersionsParams { id: v1_id.clone() })
        .await
        .unwrap();
    assert_eq!(versions.latest_id, v3_id);
    let ids: Vec<(&str, u64, bool)> = versions
        .versions
        .iter()
        .map(|entry| (entry.id.as_str(), entry.version, entry.is_latest))
        .collect();
    assert_eq!(
        ids,
        vec![
            (v3_id.as_str(), 3, true),
            (v2_id.as_str(), 2, false),
            (v1_id.as_str(), 1, false),
        ]
    );

    // page_list(id) lets an agent read back a specific older snapshot's metadata + excerpt.
    let inspect_req = HarnessRequest {
        id: "inspect".into(),
        project: "/proj".into(),
        agent_id: Some("agent-1".into()),
        method: "page.list".into(),
        params: json!({ "id": v1_id }),
    };
    let inspected = list_pages(&core, &inspect_req).await.unwrap();
    let page_obj = &inspected["page"];
    assert_eq!(page_obj["id"].as_str(), Some(v1_id.as_str()));
    assert_eq!(page_obj["version"].as_u64(), Some(1));
    assert_eq!(page_obj["versions"].as_u64(), Some(3));
    assert_eq!(page_obj["latestId"].as_str(), Some(v3_id.as_str()));
    assert_eq!(page_obj["superseded"].as_bool(), Some(true));
    assert_eq!(page_obj["truncated"].as_bool(), Some(false));
    let excerpt = page_obj["excerpt"].as_str().unwrap();
    assert!(
        excerpt.contains("first draft alpha & baseline"),
        "{excerpt}"
    );
    assert!(!excerpt.contains("color:red"), "{excerpt}");
    assert_eq!(
        page_obj["sourcePath"].as_str(),
        Some(src.to_string_lossy().as_ref())
    );

    // promptChat artifact context carries version + superseded warning (idempotently).
    let mut old_ctx = vec![ChatContext {
        uri: format!("{ARTIFACT_URI}{v1_id}"),
        title: "Spec".into(),
        text: format!("Written over the artifact \"Spec\" (page id {v1_id})."),
    }];
    mentions::fill(&core, "agent-1", &mut old_ctx);
    let enriched = old_ctx[0].text.clone();
    assert!(enriched.contains("v1 of 3"), "{enriched}");
    assert!(enriched.contains("superseded"), "{enriched}");
    assert!(enriched.contains(&v3_id), "{enriched}");
    assert!(enriched.contains("page_list"), "{enriched}");
    mentions::fill(&core, "agent-1", &mut old_ctx);
    assert_eq!(old_ctx[0].text, enriched, "enrichment must be idempotent");

    let mut latest_ctx = vec![ChatContext {
        uri: format!("{ARTIFACT_URI}{v3_id}"),
        title: "Spec".into(),
        text: format!("Written over the artifact \"Spec\" (page id {v3_id})."),
    }];
    mentions::fill(&core, "agent-1", &mut latest_ctx);
    assert!(latest_ctx[0].text.contains("v3 of 3 (latest)"));
    assert!(!latest_ctx[0].text.contains("superseded"));
}

#[tokio::test(flavor = "multi_thread")]
async fn page_show_with_id_and_path_overwrites_latest_and_refuses_superseded_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    let src_v1 = dir.path().join("draft-v1.html");
    let src_v2 = dir.path().join("draft-v2.html");
    let src_fix = dir.path().join("draft-fix.html");
    let non_artifact = dir.path().join("report.pdf");

    std::fs::write(&src_v1, "<h1>Draft</h1><p>v1 original</p>").unwrap();
    std::fs::write(&src_v2, "<h1>Draft</h1><p>v2 original</p>").unwrap();
    std::fs::write(&src_fix, "<h1>Draft</h1><p>v2 overwritten</p>").unwrap();
    std::fs::write(&non_artifact, b"%PDF-1.4").unwrap();

    let v1_id = show_page(&core, show_request("/proj", "agent-1", &src_v1, "Draft"))
        .await
        .unwrap()["page"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let v2_id = show_page(&core, show_request("/proj", "agent-1", &src_v2, "Draft"))
        .await
        .unwrap()["page"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Overwriting superseded v1 must be refused and leave v1 intact.
    let err = show_page(
        &core,
        HarnessRequest {
            id: "ov-superseded".into(),
            project: "/proj".into(),
            agent_id: Some("agent-1".into()),
            method: "page.show".into(),
            params: json!({
                "id": v1_id,
                "path": src_fix.to_string_lossy(),
            }),
        },
    )
    .await
    .expect_err("superseded snapshot must reject overwrite");
    assert!(err.contains("older snapshot"), "{err}");
    let read_v1 = read_page(&core, PageParams::new(&v1_id)).await.unwrap();
    assert!(read_v1.html.contains("v1 original"));
    assert!(!read_v1.html.contains("v2 overwritten"));

    // Non-artifact file with id must be rejected.
    let bad_ext = show_page(
        &core,
        HarnessRequest {
            id: "ov-pdf".into(),
            project: "/proj".into(),
            agent_id: Some("agent-1".into()),
            method: "page.show".into(),
            params: json!({
                "id": v2_id,
                "path": non_artifact.to_string_lossy(),
            }),
        },
    )
    .await
    .expect_err("non-artifact path with id must fail");
    assert!(bad_ext.contains(".md or .html"), "{bad_ext}");

    // Overwriting latest v2 replaces HTML, updates .source, and drops stale .jpg.
    let pages_folder = dir.path().join(crate::pages::FOLDER);
    let stale_jpg = pages_folder.join(format!("{v2_id}.jpg"));
    std::fs::write(&stale_jpg, b"old-thumb").unwrap();

    let overwritten = show_page(
        &core,
        HarnessRequest {
            id: "ov-latest".into(),
            project: "/proj".into(),
            agent_id: Some("agent-1".into()),
            method: "page.show".into(),
            params: json!({
                "id": v2_id,
                "path": src_fix.to_string_lossy(),
            }),
        },
    )
    .await
    .unwrap();
    assert_eq!(overwritten["page"]["id"].as_str(), Some(v2_id.as_str()));
    assert!(!stale_jpg.exists());

    let read_v2 = read_page(&core, PageParams::new(&v2_id)).await.unwrap();
    assert!(read_v2.html.contains("v2 overwritten"));
    assert!(!read_v2.html.contains("v2 original"));
}

#[tokio::test(flavor = "multi_thread")]
async fn page_show_hooks_into_index_generated_asset_with_revisions_and_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();

    let md_v1 = dir.path().join("plan-v1.md");
    let md_v2 = dir.path().join("plan-v2.md");
    let png = dir.path().join("mockup.png");
    std::fs::write(&md_v1, "# Plan\n\nVersion 1 body.\n").unwrap();
    std::fs::write(&md_v2, "# Plan\n\nVersion 2 body with updates.\n").unwrap();
    std::fs::write(&png, b"\x89PNG\r\n\x1a\n").unwrap();

    let shown_v1 = show_page(
        &core,
        HarnessRequest {
            id: "asset-v1".into(),
            project: "/proj".into(),
            agent_id: Some("agent-1".into()),
            method: "page.show".into(),
            params: json!({
                "path": md_v1.to_string_lossy(),
                "title": "Slice 1 Plan",
                "workId": 55,
            }),
        },
    )
    .await
    .unwrap();
    let v1_id = shown_v1["page"]["id"].as_str().unwrap().to_owned();

    let asset_v1 = core
        .harness()
        .page_index
        .get_asset_ref(&v1_id)
        .unwrap()
        .unwrap();
    assert_eq!(asset_v1.asset_kind, AssetKind::Markdown);
    assert_eq!(asset_v1.version, 1);
    assert_eq!(asset_v1.versions, 1);
    assert_eq!(asset_v1.work_id, Some(55));
    assert_eq!(
        asset_v1.source_path.as_deref(),
        Some(md_v1.to_string_lossy().as_ref())
    );
    assert!(asset_v1
        .media_meta_json
        .as_deref()
        .is_some_and(|meta| meta.contains("\"bytes\"")));

    let shown_v2 = show_page(
        &core,
        show_request("/proj", "agent-1", &md_v2, "Slice 1 Plan"),
    )
    .await
    .unwrap();
    let v2_id = shown_v2["page"]["id"].as_str().unwrap().to_owned();
    let asset_v2 = core
        .harness()
        .page_index
        .get_asset_ref(&v2_id)
        .unwrap()
        .unwrap();
    assert_eq!(asset_v2.version, 2);
    assert_eq!(asset_v2.versions, 2);
    assert_eq!(asset_v2.version_group, asset_v1.version_group);
    assert_eq!(asset_v2.work_id, Some(55));

    // Non-artifact deliverable via page_show is also indexed via index_generated_asset.
    let shown_img = show_page(
        &core,
        HarnessRequest {
            id: "asset-img".into(),
            project: "/proj".into(),
            agent_id: Some("agent-1".into()),
            method: "page.show".into(),
            params: json!({
                "path": png.to_string_lossy(),
                "title": "Hero Mockup",
                "workId": 55,
            }),
        },
    )
    .await
    .unwrap();
    assert!(shown_img["deliverables"]["items"].as_array().is_some());

    let indexed_images = core
        .harness()
        .page_index
        .list_asset_refs(&page_index::AssetQuery {
            work_id: Some(55),
            asset_kinds: vec![AssetKind::Image],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(indexed_images.len(), 1);
    assert_eq!(indexed_images[0].title, "Hero Mockup");
    let expected_png = sikemux_process::files::real_path(&png).unwrap();
    assert_eq!(
        indexed_images[0].source_path.as_deref(),
        Some(expected_png.to_string_lossy().as_ref())
    );
}

fn parse_share_url(url: &str) -> (String, String) {
    let rest = url.rsplit("/p/").next().expect("share url /p/");
    let (id, key) = rest.split_once('#').expect("share url #key");
    (id.to_owned(), key.to_owned())
}

fn open_stored_json(state: &Arc<Mutex<ServerState>>, link_id: &str, key: &str) -> Value {
    let sealed = state
        .locked()
        .stored
        .get(link_id)
        .cloned()
        .expect("stored sealed payload");
    let plain = crate::server::share::page::open_sealed(link_id, key, &sealed)
        .expect("decrypt with original link key");
    serde_json::from_slice(&plain).expect("valid json payload")
}

#[tokio::test]
async fn page_show_by_id_updates_shared_artifact_in_place_without_splitting() {
    let dir = tempfile::tempdir().unwrap();
    let state = Arc::new(Mutex::new(ServerState::default()));
    let base = stand_in_server(state.clone()).await;
    const SHORT_BACKOFF: Backoff = Backoff {
        first: Duration::from_millis(20),
        cap: Duration::from_millis(50),
    };

    let core = signed_in_core(dir.path(), &base);
    let uploader = tokio::spawn(serve_uploads_with(
        core.clone(),
        dir.path().to_owned(),
        SHORT_BACKOFF,
    ));

    let src_v1 = dir.path().join("screenshots-v1.html");
    std::fs::write(&src_v1, "<!doctype html><body><p>v1 snapshot</p></body>").unwrap();
    let shown = show_page(
        &core,
        show_request("/proj", "agent-1", &src_v1, "Store Screenshots"),
    )
    .await
    .unwrap();
    let page_id = shown["page"]["id"].as_str().unwrap().to_owned();

    let shared = share_page(
        &core,
        SharePageParams {
            id: page_id.clone(),
            lifetime_ms: 0,
            anyone: true,
            told: true,
            theme: String::new(),
            share_id: None,
            access_level: None,
            org_id: None,
            project_id: None,
        },
    )
    .await
    .unwrap();
    let (link_id, key) = parse_share_url(&shared.url);
    let v1_payload = open_stored_json(&state, &link_id, &key);
    assert!(v1_payload["html"].as_str().unwrap().contains("v1 snapshot"));

    // Update in place via page(action: "show", id:, path:, title:) pointing at a new file.
    let src_v2 = dir.path().join("screenshots-v2.html");
    std::fs::write(
        &src_v2,
        "<!doctype html><body><p>v2 updated snapshot</p></body>",
    )
    .unwrap();
    let updated = show_page(
        &core,
        HarnessRequest {
            id: "show-v2".into(),
            project: "/proj".into(),
            agent_id: Some("agent-1".into()),
            method: "page.show".into(),
            params: json!({
                "id": page_id,
                "path": src_v2.to_string_lossy(),
                "title": "Store Screenshots v2",
            }),
        },
    )
    .await
    .unwrap();
    assert_eq!(updated["page"]["id"].as_str(), Some(page_id.as_str()));
    assert_eq!(
        updated["shared"]["url"].as_str(),
        Some(shared.url.as_str()),
        "updating by id must keep the same share URL"
    );

    wait_until(|| state.locked().puts >= 2).await;
    assert_eq!(
        state.locked().stored.len(),
        1,
        "updating a shared artifact must not create a second shareId"
    );
    let v2_payload = open_stored_json(&state, &link_id, &key);
    assert!(
        v2_payload["html"]
            .as_str()
            .unwrap()
            .contains("v2 updated snapshot"),
        "existing link must decrypt to v2 HTML: {v2_payload}"
    );
    assert_eq!(v2_payload["title"].as_str(), Some("Store Screenshots v2"));

    // page(action: "list", id:) reports the exact same share URL.
    let listed = list_pages(
        &core,
        &HarnessRequest {
            id: "list-1".into(),
            project: "/proj".into(),
            agent_id: Some("agent-1".into()),
            method: "page.list".into(),
            params: json!({ "id": page_id }),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        listed["page"]["shared"]["url"].as_str(),
        Some(shared.url.as_str())
    );

    uploader.abort();
}

#[tokio::test]
async fn ui_share_and_mcp_page_share_use_one_canonical_share_record() {
    let dir = tempfile::tempdir().unwrap();
    let state = Arc::new(Mutex::new(ServerState::default()));
    let base = stand_in_server(state.clone()).await;
    let core = signed_in_core(dir.path(), &base);

    // Case 1: UI shares via SharePage; MCP shares via page_share(id:) and page_share(path:).
    let src_a = dir.path().join("report-a.html");
    std::fs::write(&src_a, "<!doctype html><body><p>alpha v1</p></body>").unwrap();
    let shown_a = show_page(&core, show_request("/proj", "agent-1", &src_a, "Report A"))
        .await
        .unwrap();
    let id_a = shown_a["page"]["id"].as_str().unwrap().to_owned();

    let ui_shared = share_page(
        &core,
        SharePageParams {
            id: id_a.clone(),
            lifetime_ms: 0,
            anyone: true,
            told: true,
            theme: String::new(),
            share_id: None,
            access_level: None,
            org_id: None,
            project_id: None,
        },
    )
    .await
    .unwrap();

    let mcp_by_id = share_page_tool(
        &core,
        &HarnessRequest {
            id: "share-id".into(),
            project: "/proj".into(),
            agent_id: Some("agent-1".into()),
            method: "page.share".into(),
            params: json!({ "id": id_a }),
        },
    )
    .await
    .unwrap();
    assert_eq!(mcp_by_id["url"].as_str(), Some(ui_shared.url.as_str()));

    std::fs::write(&src_a, "<!doctype html><body><p>alpha v2</p></body>").unwrap();
    let mcp_by_path = share_page_tool(
        &core,
        &HarnessRequest {
            id: "share-path".into(),
            project: "/proj".into(),
            agent_id: Some("agent-1".into()),
            method: "page.share".into(),
            params: json!({ "path": src_a.to_string_lossy() }),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        mcp_by_path["url"].as_str(),
        Some(ui_shared.url.as_str()),
        "sharing the artifact's source path must reuse the UI share link"
    );
    let (link_a, key_a) = parse_share_url(&ui_shared.url);
    let decrypted_a = open_stored_json(&state, &link_a, &key_a);
    assert!(decrypted_a["html"].as_str().unwrap().contains("alpha v2"));
    assert_eq!(state.locked().stored.len(), 1);

    // Case 2: Source file shared first via deliverable_shares (page_share(path:)), then shown and
    // shared via UI SharePage — must adopt the existing shareId instead of creating a split share.
    let src_b = dir.path().join("report-b.html");
    std::fs::write(&src_b, "<!doctype html><body><p>beta v1</p></body>").unwrap();
    let path_first = share_page_tool(
        &core,
        &HarnessRequest {
            id: "share-b-path".into(),
            project: "/proj".into(),
            agent_id: Some("agent-1".into()),
            method: "page.share".into(),
            params: json!({ "path": src_b.to_string_lossy() }),
        },
    )
    .await
    .unwrap();
    let path_first_url = path_first["url"].as_str().unwrap().to_owned();

    let shown_b = show_page(&core, show_request("/proj", "agent-1", &src_b, "Report B"))
        .await
        .unwrap();
    let id_b = shown_b["page"]["id"].as_str().unwrap().to_owned();
    assert_eq!(
        shown_b["shared"]["url"].as_str(),
        Some(path_first_url.as_str()),
        "page_show should unify an existing deliverable share for its source file"
    );

    let ui_shared_b = share_page(
        &core,
        SharePageParams {
            id: id_b.clone(),
            lifetime_ms: 0,
            anyone: true,
            told: true,
            theme: String::new(),
            share_id: None,
            access_level: None,
            org_id: None,
            project_id: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(ui_shared_b.url, path_first_url);
    assert_eq!(state.locked().stored.len(), 2);
}

#[tokio::test]
async fn explicit_page_share_with_share_id_updates_target_in_place_and_rejects_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let state = Arc::new(Mutex::new(ServerState::default()));
    let base = stand_in_server(state.clone()).await;
    let core = signed_in_core(dir.path(), &base);

    // Create two artifacts so we have a known shareId S1 recorded in page_shares and a separate
    // shareId S2 recorded on the target artifact (reproducing a split-share state).
    let src_s1 = dir.path().join("orig.html");
    std::fs::write(&src_s1, "<!doctype html><body><p>orig v1</p></body>").unwrap();
    let shown_s1 = show_page(&core, show_request("/proj", "agent-orig", &src_s1, "Orig"))
        .await
        .unwrap();
    let orig_page_id = shown_s1["page"]["id"].as_str().unwrap().to_owned();
    let s1 = share_page(
        &core,
        SharePageParams {
            id: orig_page_id,
            lifetime_ms: 0,
            anyone: true,
            told: true,
            theme: String::new(),
            share_id: None,
            access_level: None,
            org_id: None,
            project_id: None,
        },
    )
    .await
    .unwrap();
    let (s1_id, s1_key) = parse_share_url(&s1.url);

    let src_target = dir.path().join("target.html");
    std::fs::write(&src_target, "<!doctype html><body><p>target v2</p></body>").unwrap();
    let shown_target = show_page(
        &core,
        show_request("/proj", "agent-1", &src_target, "Target"),
    )
    .await
    .unwrap();
    let target_page_id = shown_target["page"]["id"].as_str().unwrap().to_owned();
    let s2 = share_page(
        &core,
        SharePageParams {
            id: target_page_id.clone(),
            lifetime_ms: 0,
            anyone: true,
            told: true,
            theme: String::new(),
            share_id: None,
            access_level: None,
            org_id: None,
            project_id: None,
        },
    )
    .await
    .unwrap();
    let (s2_id, _) = parse_share_url(&s2.url);
    assert_ne!(s1_id, s2_id);

    // Explicit page(action: "share", id:, shareId: s1_id) must honor s1_id and overwrite s1_id
    // in place with target_page_id's HTML encrypted under s1_key.
    let updated = share_page_tool(
        &core,
        &HarnessRequest {
            id: "explicit-share".into(),
            project: "/proj".into(),
            agent_id: Some("agent-1".into()),
            method: "page.share".into(),
            params: json!({
                "id": target_page_id,
                "shareId": s1_id,
            }),
        },
    )
    .await
    .unwrap();
    assert_eq!(updated["shareId"].as_str(), Some(s1_id.as_str()));
    assert_eq!(updated["url"].as_str(), Some(s1.url.as_str()));
    let decrypted = open_stored_json(&state, &s1_id, &s1_key);
    assert!(
        decrypted["html"].as_str().unwrap().contains("target v2"),
        "explicit shareId must update target snapshot in place: {decrypted}"
    );

    // page_list(id:) now reflects s1 as the canonical share for target_page_id.
    let listed = list_pages(
        &core,
        &HarnessRequest {
            id: "list-target".into(),
            project: "/proj".into(),
            agent_id: Some("agent-1".into()),
            method: "page.list".into(),
            params: json!({ "id": target_page_id }),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        listed["page"]["shared"]["url"].as_str(),
        Some(s1.url.as_str())
    );

    // Passing an unknown shareId must fail clearly instead of silently creating a new link.
    let puts_before = state.locked().puts;
    let err = share_page_tool(
        &core,
        &HarnessRequest {
            id: "unknown-share".into(),
            project: "/proj".into(),
            agent_id: Some("agent-1".into()),
            method: "page.share".into(),
            params: json!({
                "id": target_page_id,
                "shareId": "AAAAAAAAAAAAAAAAAAAAAA",
            }),
        },
    )
    .await
    .unwrap_err();
    assert!(
        err.contains("AAAAAAAAAAAAAAAAAAAAAA"),
        "unexpected error: {err}"
    );
    assert_eq!(
        state.locked().puts,
        puts_before,
        "unknown shareId must not upload or mint a new share"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn page_show_with_same_id_creates_distinct_readable_versions_and_deduplicates_identical_content(
) {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(dir.path())).unwrap();
    let src_v1 = dir.path().join("spec-v1.md");
    let src_v2 = dir.path().join("spec-v2.md");
    let src_v3 = dir.path().join("spec-v3.md");

    std::fs::write(&src_v1, "# Architecture\n\nVersion one payload.\n").unwrap();
    std::fs::write(&src_v2, "# Architecture\n\nVersion two payload.\n").unwrap();
    std::fs::write(&src_v3, "# Architecture\n\nVersion three payload.\n").unwrap();

    // 1. Create v1.
    let v1_resp = show_page(
        &core,
        show_request("/proj", "agent-1", &src_v1, "Architecture"),
    )
    .await
    .unwrap();
    let page_id = v1_resp["page"]["id"].as_str().unwrap().to_owned();
    let initial_versions = page_versions(
        &core,
        PageVersionsParams {
            id: page_id.clone(),
        },
    )
    .await
    .unwrap();
    assert_eq!(initial_versions.versions.len(), 1);
    assert_eq!(initial_versions.latest_id, page_id);
    assert!(artifact_context(&core, &page_id, "Architecture", "")
        .unwrap()
        .contains("Viewing v1 of 1."));

    // 2. First update using the same id -> creates v2 while preserving v1.
    let v2_resp = show_page(
        &core,
        HarnessRequest {
            id: "update-v2".into(),
            project: "/proj".into(),
            agent_id: Some("agent-1".into()),
            method: "page.show".into(),
            params: json!({
                "id": page_id,
                "path": src_v2.to_string_lossy(),
            }),
        },
    )
    .await
    .unwrap();
    assert_eq!(v2_resp["page"]["id"].as_str(), Some(page_id.as_str()));

    let after_v2 = page_versions(
        &core,
        PageVersionsParams {
            id: page_id.clone(),
        },
    )
    .await
    .unwrap();
    assert_eq!(after_v2.latest_id, page_id);
    assert_eq!(after_v2.versions.len(), 2);
    assert_eq!(after_v2.versions[0].version, 2);
    assert_eq!(after_v2.versions[0].id, page_id);
    assert!(after_v2.versions[0].is_latest);
    assert_eq!(after_v2.versions[1].version, 1);
    assert_ne!(after_v2.versions[1].id, page_id);
    assert!(!after_v2.versions[1].is_latest);
    assert!(artifact_context(&core, &page_id, "Architecture", "")
        .unwrap()
        .contains("Viewing v2 of 2 (latest)."));

    // 3. Re-showing the same id with identical content must not create a duplicate version.
    show_page(
        &core,
        HarnessRequest {
            id: "update-v2-dup".into(),
            project: "/proj".into(),
            agent_id: Some("agent-1".into()),
            method: "page.show".into(),
            params: json!({
                "id": page_id,
                "path": src_v2.to_string_lossy(),
            }),
        },
    )
    .await
    .unwrap();
    let after_dup = page_versions(
        &core,
        PageVersionsParams {
            id: page_id.clone(),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        after_dup.versions.len(),
        2,
        "identical content update must not append a duplicate version"
    );

    // 4. Second update using the exact same id -> creates v3 while preserving v1 and v2.
    let v3_resp = show_page(
        &core,
        HarnessRequest {
            id: "update-v3".into(),
            project: "/proj".into(),
            agent_id: Some("agent-1".into()),
            method: "page.show".into(),
            params: json!({
                "id": page_id,
                "path": src_v3.to_string_lossy(),
            }),
        },
    )
    .await
    .unwrap();
    assert_eq!(v3_resp["page"]["id"].as_str(), Some(page_id.as_str()));

    let after_v3 = page_versions(
        &core,
        PageVersionsParams {
            id: page_id.clone(),
        },
    )
    .await
    .unwrap();
    assert_eq!(after_v3.latest_id, page_id);
    assert_eq!(after_v3.versions.len(), 3);
    assert_eq!(
        after_v3
            .versions
            .iter()
            .map(|v| (v.version, v.is_latest))
            .collect::<Vec<_>>(),
        vec![(3, true), (2, false), (1, false)]
    );

    let id_v3 = &after_v3.versions[0].id;
    let id_v2 = &after_v3.versions[1].id;
    let id_v1 = &after_v3.versions[2].id;
    assert_eq!(id_v3, &page_id);
    assert_ne!(id_v1, id_v2);
    assert_ne!(id_v2, id_v3);
    assert_ne!(id_v1, id_v3);

    // Verify all 3 versions have distinct, readable content and accurate metadata.
    let html_v1 = read_page(&core, PageParams::new(id_v1)).await.unwrap();
    let html_v2 = read_page(&core, PageParams::new(id_v2)).await.unwrap();
    let html_v3 = read_page(&core, PageParams::new(id_v3)).await.unwrap();
    assert!(html_v1.html.contains("Version one payload."));
    assert!(!html_v1.html.contains("Version two payload."));
    assert!(html_v2.html.contains("Version two payload."));
    assert!(!html_v2.html.contains("Version three payload."));
    assert!(html_v3.html.contains("Version three payload."));
    assert!(!html_v3.html.contains("Version one payload."));

    let meta_v1 = html_v1.page.expect("v1 meta");
    let meta_v2 = html_v2.page.expect("v2 meta");
    let meta_v3 = html_v3.page.expect("v3 meta");
    assert_eq!((meta_v1.version, meta_v1.versions), (1, 3));
    assert_eq!((meta_v2.version, meta_v2.versions), (2, 3));
    assert_eq!((meta_v3.version, meta_v3.versions), (3, 3));
    assert_eq!(meta_v1.latest_id, page_id);
    assert_eq!(meta_v2.latest_id, page_id);
    assert_eq!(meta_v3.latest_id, page_id);

    assert!(artifact_context(&core, &page_id, "Architecture", "")
        .unwrap()
        .contains("Viewing v3 of 3 (latest)."));
    let old_ctx = artifact_context(&core, id_v1, "Architecture", "").unwrap();
    assert!(
        old_ctx.contains("Viewing v1 of 3 (superseded;"),
        "{old_ctx}"
    );

    let asset = core
        .harness()
        .page_index
        .get_asset_ref(&page_id)
        .unwrap()
        .unwrap();
    assert_eq!((asset.version, asset.versions), (3, 3));

    // Trying to overwrite an archived superseded snapshot must still be refused.
    let err = show_page(
        &core,
        HarnessRequest {
            id: "overwrite-archived-v1".into(),
            project: "/proj".into(),
            agent_id: Some("agent-1".into()),
            method: "page.show".into(),
            params: json!({
                "id": id_v1,
                "path": src_v3.to_string_lossy(),
            }),
        },
    )
    .await
    .expect_err("archived v1 snapshot must stay immutable");
    assert!(err.contains("older snapshot"), "{err}");
}

#[tokio::test]
async fn worker_page_show_attaches_verified_artifacts_to_reports_and_agent_read() {
    use crate::server::names::Worker;
    use crate::server::roster::{Listed, Reach};
    use sikemux_wire::protocol::AgentStatus;

    let data = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(data.path())).unwrap();
    let project = data.path().join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let project_path = project.to_string_lossy().into_owned();
    core.names().name_chief("agent-chief", &project_path);
    core.names()
        .hire(
            Worker {
                agent_id: "agent-suetsugu",
                lead: "agent-chief",
                project: Some(project_path.clone()),
                provider: "antigravity",
                session: Some("ses-suetsugu"),
                reports: true,
                task: None,
            },
            HashSet::new(),
        )
        .unwrap();

    turn_started("agent-suetsugu");
    let md = project.join("ux-spec.md");
    std::fs::write(&md, "# Universal Work Detail UX\n\nSpec body.\n").unwrap();
    let shown = show_page(
        &core,
        HarnessRequest {
            id: "show-worker-spec".into(),
            project: project_path.clone(),
            agent_id: Some("agent-suetsugu".into()),
            method: "page.show".into(),
            params: json!({
                "path": md.to_string_lossy(),
                "title": "Universal Work Detail UX: Simple, Org-Wide & Agentic Scale",
            }),
        },
    )
    .await
    .unwrap();
    let id = shown["page"]["id"].as_str().unwrap().to_owned();
    let note = shown["note"].as_str().unwrap();
    assert!(
        note.contains("attaches a verified link automatically to your lead report"),
        "{note}"
    );

    let artifacts = turn_artifacts(&core, "agent-suetsugu");
    assert_eq!(artifacts.len(), 1);
    assert_eq!(artifacts[0].id, id);

    let handoff = format_handoff_block(&artifacts).unwrap();
    let expected_link = format!(
        "[Universal Work Detail UX: Simple, Org-Wide & Agentic Scale](sikemux://artifact/{id})"
    );
    assert!(handoff.contains(ARTIFACTS_HANDOFF_HEADING), "{handoff}");
    assert!(handoff.contains(&expected_link), "{handoff}");

    let calm = format_calm_handoff(&artifacts).unwrap();
    assert!(calm.contains(&expected_link), "{calm}");

    // `agent_read` (via `follow::read_target`) includes structured verified artifacts.
    let target = Listed {
        agent_id: "agent-suetsugu".into(),
        name: Some("Suetsugu".into()),
        project: project_path,
        cli: "antigravity".into(),
        title: Some("UX spec".into()),
        status: AgentStatus::Idle,
        parent: Some("agent-chief".into()),
        active_at: None,
        rank: 0,
        reach: Reach::Chat,
    };
    let read = crate::server::follow::read_target(&core, &target, None).unwrap();
    let list = read["artifacts"].as_array().expect("artifacts array");
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["id"], json!(id));
    assert_eq!(
        list[0]["title"],
        json!("Universal Work Detail UX: Simple, Org-Wide & Agentic Scale")
    );
    assert_eq!(list[0]["link"], json!(expected_link));
}

#[tokio::test]
async fn turn_end_verification_downgrades_mangled_and_missing_artifact_links_only() {
    use sikemux_chat::server::chat::{Origin as ChatOrigin, Whose};
    use sikemux_wire::protocol::{ChatLaunch, ChatStart, PermissionMode};

    let data = tempfile::tempdir().unwrap();
    let project = data.path().join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let project_path = project.to_string_lossy().into_owned();
    let core = Core::new(Default::default(), Some(data.path())).unwrap();

    // Publish one real artifact.
    let md = project.join("real.md");
    std::fs::write(&md, "# Real Spec\n\nBody.\n").unwrap();
    let shown = show_page(
        &core,
        HarnessRequest {
            id: "show-real".into(),
            project: project_path.clone(),
            agent_id: Some("agent-chief".into()),
            method: "page.show".into(),
            params: json!({
                "path": md.to_string_lossy(),
                "title": "Real Spec",
            }),
        },
    )
    .await
    .unwrap();
    let real_id = shown["page"]["id"].as_str().unwrap().to_owned();
    let mangled_id = "3c1411e9eecb4b9899246cd917563a89c"; // 33-char hex typo from Kishore's report
    let missing_id = "0123456789abcdef0123456789abcdef"; // valid 32-hex shape, does not exist

    let launch = ChatLaunch {
        agent_id: "agent-chief".into(),
        provider: "antigravity".into(),
        cwd: project,
        program: "/bin/false".into(),
        args: Vec::new(),
        env: Default::default(),
        mcp_servers: Vec::new(),
        resume_id: None,
        permission_mode: PermissionMode::Auto,
        model: None,
        model_provider: None,
        effort: None,
        account: None,
        fallbacks: Vec::new(),
    };
    let running = core
        .chats()
        .insert(&core, launch, ChatOrigin::default(), None)
        .unwrap();
    running.chat.mark_ready(ChatStart {
        session_id: "ses-chief".into(),
        capabilities: json!({}),
        setup: json!({}),
    });
    running
        .chat
        .record_prompt(None, "Share the spec", &[], &[], Whose::PERSON);
    running.chat.start_prompted();
    running
        .chat
        .emit(sikemux_fold::ChatEventKind::TurnStarted, json!({}));
    running.chat.emit(
        sikemux_fold::ChatEventKind::SessionUpdate,
        json!({
            "sessionId": "ses-chief",
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": {
                    "type": "text",
                    "text": format!(
                        "Read [Real Spec](sikemux://artifact/{real_id}), [Mangled Spec](sikemux://artifact/{mangled_id}), and [Missing Spec](sikemux://artifact/{missing_id})."
                    )
                }
            }
        }),
    );
    running.chat.emit(
        sikemux_fold::ChatEventKind::TurnCompleted,
        json!({ "stopReason": "end_turn" }),
    );

    verify_turn_artifact_links(&core, "agent-chief").await;

    let page = running
        .chat
        .feed
        .page(
            running.chat.feed.id(),
            sikemux_chat::server::chat::feed::Anchor::Before(u64::MAX),
            40,
            None,
        )
        .unwrap();
    let reply = page
        .rows
        .iter()
        .rev()
        .find(|row| row.role == sikemux_view::chat::ChatRole::Assistant)
        .expect("assistant reply row");
    let text = match reply.parts.first() {
        Some(sikemux_view::chat::ChatPart::Text { text, .. }) => text.as_str(),
        other => panic!("expected text part, got {other:?}"),
    };
    assert_eq!(
        text,
        format!("Read [Real Spec](sikemux://artifact/{real_id}), Mangled Spec, and Missing Spec.")
    );

    // Report prose sanitizer also scrubs mangled/missing links before handing off to a lead.
    let raw_report = format!(
        "Done: [Real Spec](sikemux://artifact/{real_id}) and [Mangled Spec](sikemux://artifact/{mangled_id}) and [Missing](sikemux://artifact/{missing_id})."
    );
    assert_eq!(
        sanitize_report_artifact_links(&core, &raw_report),
        format!("Done: [Real Spec](sikemux://artifact/{real_id}) and Mangled Spec and Missing.")
    );
}

#[tokio::test]
async fn read_page_uses_clean_artifact_error_copy_without_fuzzy_matching() {
    let data = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(data.path())).unwrap();

    let invalid = match read_page(&core, PageParams::new("3c1411e9eecb4b9899246cd917563a89c")).await
    {
        Ok(_) => panic!("33-char typo must be rejected strictly"),
        Err(error) => error,
    };
    assert_eq!(invalid.message, "invalid artifact id");

    let missing = match read_page(&core, PageParams::new("3c1411e9eecb4b9899246cd917565466")).await
    {
        Ok(_) => panic!("nonexistent 32-hex id must fail cleanly"),
        Err(error) => error,
    };
    assert_eq!(missing.message, "that artifact could not be found");
}

#[tokio::test(flavor = "multi_thread")]
async fn markdown_page_show_emits_non_blocking_readability_warnings_and_stays_silent_when_clean() {
    let data = tempfile::tempdir().unwrap();
    let core = Core::new(Default::default(), Some(data.path())).unwrap();
    let project_dir = data.path().join("proj");
    std::fs::create_dir_all(&project_dir).unwrap();
    let project_path = project_dir.to_string_lossy().into_owned();

    let mut dense = String::from(
        "# UI Cleanup Plan\n\n\
         Chief audited the sidebar — several controls overflow.\n\n\
         | Screen | File | Line | Owner | Severity | Effort |\n\
         | --- | --- | --- | --- | --- | --- |\n\
         | Chat | `app/src/chat/sync.rs:42` | 42 | @Askin | High | M |\n\n\
         Refs: `app/src/agents/terminal_pages.rs:118`, \
         `crates/sikemux-core/src/server/harness/pages.rs:943`, \
         `server/src/routes/auth.ts:45`.\n\n",
    );
    dense.push_str(&"verbose technical prose describing every internal state flag ".repeat(360));
    let dense_path = project_dir.join("v1-plan.md");
    std::fs::write(&dense_path, dense).unwrap();

    let dense_res = show_page(
        &core,
        show_request(&project_path, "agent-1", &dense_path, "UI Cleanup Plan v1"),
    )
    .await
    .expect("readability warnings must not block page_show");
    assert!(dense_res["page"]["id"].as_str().is_some());
    let warnings = dense_res["warnings"]
        .as_array()
        .expect("dense v1 markdown should return readability warnings");
    for expected in [
        "wallOfText",
        "wideTable",
        "codePathJargon",
        "emDash",
        "unprefixedAgentName",
    ] {
        assert!(
            warnings.iter().any(|w| w["kind"] == expected),
            "missing expected warning {expected}: {warnings:?}"
        );
    }

    let clean = "# UI Cleanup Plan\n\n\
         @Chief trimmed the top bar so the active screen stays scannable on Mac and phone.\n\n\
         | Screen | Problem | Fix | Effort |\n\
         | --- | --- | --- | --- |\n\
         | Top bar | Crowded tabs | Single title row | Small |\n\n\
         <details>\n\
         <summary>Appendix: file paths</summary>\n\n\
         - `app/src/chat/sync.rs:42`\n\
         - `app/src/agents/terminal_pages.rs:118`\n\
         - `crates/sikemux-core/src/server/harness/pages.rs:943`\n\
         - `server/src/routes/auth.ts:45`\n\n\
         </details>\n";
    let clean_path = project_dir.join("v2-plan.md");
    std::fs::write(&clean_path, clean).unwrap();

    let clean_res = show_page(
        &core,
        show_request(&project_path, "agent-1", &clean_path, "UI Cleanup Plan v2"),
    )
    .await
    .expect("clean v2 markdown should publish");
    assert!(
        clean_res.get("warnings").is_none(),
        "clean v2 markdown should omit warnings: {clean_res:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn self_hosted_deliverables_and_pages_use_owning_server_app_origin() {
    use crate::server::harness::deliverables::{
        deliverable_info, deliverable_shares, share_deliverable, stop_deliverable_share,
    };
    use crate::server::registry::ServerEntry;
    use crate::server::workspace;
    use sikemux_calls::harness::{
        DeliverableInfoParams, DeliverableSharesParams, PagesParams, ShareDeliverableParams,
        ShareSource, StopDeliverableShareParams,
    };
    use sikemux_calls::workspace::{AddProjectParams, SpacesParams, UpdateProjectParams};
    use sikemux_view::workspace::SpaceInfo;

    const EE_APP_ORIGIN: &str = "https://app.sikemux.swishx.com";

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let ee_proj = dir.path().join("swishx-repo");
    let personal_proj = dir.path().join("personal-repo");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&ee_proj).unwrap();
    std::fs::create_dir_all(&personal_proj).unwrap();

    let cloud_state = Arc::new(Mutex::new(ServerState::default()));
    let cloud_api = stand_in_server(cloud_state.clone()).await;
    let ee_state = Arc::new(Mutex::new(ServerState::default()));
    let ee_api = stand_in_server(ee_state.clone()).await;

    let core = signed_in_core(&data, &cloud_api);
    let cloud_origin = core.servers().primary().app_origin();

    let mut ee_entry = ServerEntry::from_origin(&ee_api, None, None, false).unwrap();
    ee_entry.app_origin = EE_APP_ORIGIN.to_owned();
    let ee_server = core.servers().add_or_update(ee_entry, false).unwrap();
    ee_server
        .remote
        .stand_in(SecretKey::generate(), Some("usr_swishx"), Vec::new());
    let ee_org = ee_server.canonical_org_id("org_swishx");

    workspace::set_spaces(
        &core,
        SpacesParams {
            spaces: vec![SpaceInfo {
                id: "sp-swishx".into(),
                name: "SwishX".into(),
                icon: "building".into(),
                browser_profile: None,
                org_id: Some(ee_org),
                chief: None,
                overlap_spaces: Vec::new(),
            }],
        },
    )
    .unwrap();

    let ee_info = workspace::add_project(&core, AddProjectParams::at(ee_proj.clone()))
        .await
        .unwrap();
    workspace::update_project(
        &core,
        UpdateProjectParams::space(ee_info.id, Some("sp-swishx".into())),
    )
    .unwrap();
    let _personal_info = workspace::add_project(&core, AddProjectParams::at(personal_proj.clone()))
        .await
        .unwrap();

    // 1. Self-hosted EE deliverable file: share, info, list, and stop must all use EE origin.
    let ee_file = ee_proj.join("architecture.csv");
    std::fs::write(&ee_file, "service,owner\napi,swishx\n").unwrap();
    let ee_file_str = ee_file.to_string_lossy().into_owned();

    let ee_shared = share_deliverable(
        &core,
        ShareDeliverableParams {
            items: vec![ShareSource::File {
                path: ee_file_str.clone(),
                title: None,
            }],
            title: Some("SwishX Architecture".into()),
            told: false,
            strip_speaker_notes: true,
            share_id: None,
            access_level: None,
            org_id: None,
            project_id: None,
        },
    )
    .await
    .unwrap();
    assert!(
        ee_shared
            .share
            .url
            .starts_with(&format!("{EE_APP_ORIGIN}/p/")),
        "expected self-hosted EE origin on share_deliverable, got {}",
        ee_shared.share.url
    );
    assert_eq!(ee_state.locked().puts, 1);
    assert_eq!(cloud_state.locked().puts, 0);
    assert_eq!(
        ee_state
            .locked()
            .last_headers
            .get("x-page-access")
            .map(String::as_str),
        Some("org")
    );
    assert_eq!(
        ee_state
            .locked()
            .last_headers
            .get("x-page-org-id")
            .map(String::as_str),
        Some("org_swishx")
    );

    let ee_inspected = deliverable_info(
        &core,
        DeliverableInfoParams {
            paths: vec![ee_file_str.clone()],
            page_ids: Vec::new(),
            title: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        ee_inspected.shared.as_ref().map(|s| s.url.as_str()),
        Some(ee_shared.share.url.as_str()),
        "deliverable_info must preserve self-hosted EE origin"
    );
    assert_eq!(
        ee_inspected.items[0]
            .shared
            .as_ref()
            .map(|s| s.url.as_str()),
        Some(ee_shared.share.url.as_str())
    );

    let listed_ee = deliverable_shares(
        &core,
        DeliverableSharesParams {
            paths: vec![ee_file_str.clone()],
        },
    )
    .await
    .unwrap();
    assert_eq!(listed_ee.len(), 1);
    assert_eq!(
        listed_ee[0].url, ee_shared.share.url,
        "deliverable_shares must preserve self-hosted EE origin"
    );

    // 2. Self-hosted EE kept artifact + bundle: inspect_page_ref, list_pages, and library use EE origin.
    let ee_html = ee_proj.join("spec.html");
    std::fs::write(&ee_html, "<!doctype html><body><h1>SwishX Spec</h1></body>").unwrap();
    let shown = show_page(
        &core,
        show_request(
            &ee_proj.to_string_lossy(),
            "agent-closed",
            &ee_html,
            "SwishX Spec",
        ),
    )
    .await
    .unwrap();
    let ee_page_id = shown["page"]["id"].as_str().unwrap().to_owned();
    let ee_page_share = share_page(
        &core,
        SharePageParams {
            id: ee_page_id.clone(),
            lifetime_ms: 0,
            anyone: true,
            told: false,
            theme: String::new(),
            share_id: None,
            access_level: None,
            org_id: None,
            project_id: None,
        },
    )
    .await
    .unwrap();
    assert!(
        ee_page_share
            .url
            .starts_with(&format!("{EE_APP_ORIGIN}/p/")),
        "expected self-hosted EE origin on share_page, got {}",
        ee_page_share.url
    );

    let page_info = deliverable_info(
        &core,
        DeliverableInfoParams {
            paths: Vec::new(),
            page_ids: vec![ee_page_id.clone()],
            title: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        page_info.shared.as_ref().map(|s| s.url.as_str()),
        Some(ee_page_share.url.as_str()),
        "deliverable_info(page_ids) must use self-hosted EE origin"
    );

    let listed_page = list_pages(
        &core,
        &HarnessRequest {
            id: "list-ee".into(),
            project: ee_proj.to_string_lossy().into_owned(),
            agent_id: None,
            method: "page.list".into(),
            params: json!({ "id": ee_page_id }),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        listed_page["page"]["shared"]["url"].as_str(),
        Some(ee_page_share.url.as_str())
    );

    let lib = library(
        &core,
        PagesParams {
            project: ee_proj.to_string_lossy().into_owned(),
            words: String::new(),
            agent: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        lib[0].shared.as_ref().map(|s| s.url.as_str()),
        Some(ee_page_share.url.as_str())
    );

    // 3. Personal project deliverable falls back to Cloud / primary origin.
    let personal_file = personal_proj.join("notes.csv");
    std::fs::write(&personal_file, "item,done\nship,yes\n").unwrap();
    let personal_file_str = personal_file.to_string_lossy().into_owned();
    let personal_shared = share_deliverable(
        &core,
        ShareDeliverableParams {
            items: vec![ShareSource::File {
                path: personal_file_str.clone(),
                title: None,
            }],
            title: None,
            told: false,
            strip_speaker_notes: true,
            share_id: None,
            access_level: None,
            org_id: None,
            project_id: None,
        },
    )
    .await
    .unwrap();
    assert!(
        personal_shared
            .share
            .url
            .starts_with(&format!("{cloud_origin}/p/")),
        "personal deliverable should use primary/Cloud origin {cloud_origin}, got {}",
        personal_shared.share.url
    );
    assert_eq!(cloud_state.locked().puts, 1);

    let all_shares = deliverable_shares(&core, DeliverableSharesParams { paths: Vec::new() })
        .await
        .unwrap();
    let ee_listed = all_shares
        .iter()
        .find(|s| s.share_id == ee_shared.share.share_id)
        .expect("EE share listed");
    let personal_listed = all_shares
        .iter()
        .find(|s| s.share_id == personal_shared.share.share_id)
        .expect("personal share listed");
    assert_eq!(ee_listed.url, ee_shared.share.url);
    assert_eq!(personal_listed.url, personal_shared.share.url);

    // 4. Stopping the EE share by share_id routes DELETE to the EE server, not Cloud.
    stop_deliverable_share(
        &core,
        StopDeliverableShareParams {
            share_id: Some(ee_shared.share.share_id.clone()),
            path: None,
            items: Vec::new(),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        ee_state
            .locked()
            .ended
            .get(&ee_shared.share.share_id)
            .copied(),
        Some(true),
        "stop_deliverable_share must delete on the owning EE server"
    );
    assert!(cloud_state.locked().ended.is_empty());

    // 5. Switching the primary server to EE preserves already-shared Cloud links (and stops them on
    //    Cloud), while newly shared unlinked deliverables upload to and use the new primary EE origin.
    let mut ee_primary = ServerEntry::from_origin(&ee_api, None, None, true).unwrap();
    ee_primary.app_origin = EE_APP_ORIGIN.to_owned();
    core.servers().add_or_update(ee_primary, true).unwrap();

    let existing_personal_info = deliverable_info(
        &core,
        DeliverableInfoParams {
            paths: vec![personal_file_str.clone()],
            page_ids: Vec::new(),
            title: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        existing_personal_info.shared.as_ref().map(|s| s.url.as_str()),
        Some(personal_shared.share.url.as_str()),
        "already-uploaded Cloud deliverable must keep its Cloud origin after primary server changes"
    );

    stop_deliverable_share(
        &core,
        StopDeliverableShareParams {
            share_id: Some(personal_shared.share.share_id.clone()),
            path: None,
            items: Vec::new(),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        cloud_state
            .locked()
            .ended
            .get(&personal_shared.share.share_id)
            .copied(),
        Some(true),
        "stopping a pre-existing Cloud deliverable after primary switch must delete on Cloud"
    );

    let fresh_unlinked = personal_proj.join("fresh.csv");
    std::fs::write(&fresh_unlinked, "col\nval\n").unwrap();
    let fresh_unlinked_str = fresh_unlinked.to_string_lossy().into_owned();
    let fresh_shared = share_deliverable(
        &core,
        ShareDeliverableParams {
            items: vec![ShareSource::File {
                path: fresh_unlinked_str.clone(),
                title: None,
            }],
            title: None,
            told: false,
            strip_speaker_notes: true,
            share_id: None,
            access_level: None,
            org_id: None,
            project_id: None,
        },
    )
    .await
    .unwrap();
    assert!(
        fresh_shared
            .share
            .url
            .starts_with(&format!("{EE_APP_ORIGIN}/p/")),
        "new unlinked deliverable under primary self-hosted server must use its app_origin, got {}",
        fresh_shared.share.url
    );
    let fresh_info = deliverable_info(
        &core,
        DeliverableInfoParams {
            paths: vec![fresh_unlinked_str],
            page_ids: Vec::new(),
            title: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        fresh_info.shared.as_ref().map(|s| s.url.as_str()),
        Some(fresh_shared.share.url.as_str())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn share_url_and_stop_stay_pinned_to_upload_server_after_project_links_to_ee() {
    use crate::server::harness::deliverables::deliverable_info;
    use crate::server::registry::ServerEntry;
    use crate::server::workspace;
    use sikemux_calls::harness::{DeliverableInfoParams, PagesParams};
    use sikemux_calls::workspace::{AddProjectParams, SpacesParams, UpdateProjectParams};
    use sikemux_view::workspace::SpaceInfo;

    const EE_APP_ORIGIN: &str = "https://app.sikemux.swishx.com";

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let repo = dir.path().join("marketingiq");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&repo).unwrap();

    let cloud_state = Arc::new(Mutex::new(ServerState::default()));
    let cloud_api = stand_in_server(cloud_state.clone()).await;
    let ee_state = Arc::new(Mutex::new(ServerState::default()));
    let ee_api = stand_in_server(ee_state.clone()).await;

    let core = signed_in_core(&data, &cloud_api);
    let cloud_origin = core.servers().primary().app_origin();
    let repo_info = workspace::add_project(&core, AddProjectParams::at(repo.clone()))
        .await
        .unwrap();

    // 1. Share an artifact BEFORE the project is linked to an EE org (uploads to Cloud).
    let old_src = repo.join("academy.html");
    std::fs::write(&old_src, "<!doctype html><body><h1>Academy v1</h1></body>").unwrap();
    let old_shown = show_page(
        &core,
        show_request(
            &repo.to_string_lossy(),
            "agent-old",
            &old_src,
            "SwishX Academy",
        ),
    )
    .await
    .unwrap();
    let old_page_id = old_shown["page"]["id"].as_str().unwrap().to_owned();
    let old_share = share_page(
        &core,
        SharePageParams {
            id: old_page_id.clone(),
            lifetime_ms: 0,
            anyone: true,
            told: true,
            theme: String::new(),
            share_id: None,
            access_level: None,
            org_id: None,
            project_id: None,
        },
    )
    .await
    .unwrap();
    assert!(old_share.url.starts_with(&format!("{cloud_origin}/p/")));
    assert_eq!(cloud_state.locked().puts, 1);
    assert_eq!(ee_state.locked().puts, 0);

    // 2. Connect the self-hosted EE server and move the project into the EE org Space.
    let mut ee_entry = ServerEntry::from_origin(&ee_api, None, None, false).unwrap();
    ee_entry.app_origin = EE_APP_ORIGIN.to_owned();
    let ee_server = core.servers().add_or_update(ee_entry, false).unwrap();
    ee_server
        .remote
        .stand_in(SecretKey::generate(), Some("usr_swishx"), Vec::new());
    let ee_org = ee_server.canonical_org_id("org_swishx");
    workspace::set_spaces(
        &core,
        SpacesParams {
            spaces: vec![SpaceInfo {
                id: "sp-swishx".into(),
                name: "SwishX".into(),
                icon: "building".into(),
                browser_profile: None,
                org_id: Some(ee_org),
                chief: None,
                overlap_spaces: Vec::new(),
            }],
        },
    )
    .unwrap();
    workspace::update_project(
        &core,
        UpdateProjectParams::space(repo_info.id, Some("sp-swishx".into())),
    )
    .unwrap();

    // 3. Share a second artifact AFTER linking to EE (uploads to EE).
    let new_src = repo.join("undrift.html");
    std::fs::write(&new_src, "<!doctype html><body><h1>Undrift</h1></body>").unwrap();
    let new_shown = show_page(
        &core,
        show_request(
            &repo.to_string_lossy(),
            "agent-new",
            &new_src,
            "Undrift Report",
        ),
    )
    .await
    .unwrap();
    let new_page_id = new_shown["page"]["id"].as_str().unwrap().to_owned();
    let new_share = share_page(
        &core,
        SharePageParams {
            id: new_page_id.clone(),
            lifetime_ms: 0,
            anyone: true,
            told: false,
            theme: String::new(),
            share_id: None,
            access_level: None,
            org_id: None,
            project_id: None,
        },
    )
    .await
    .unwrap();
    assert!(new_share.url.starts_with(&format!("{EE_APP_ORIGIN}/p/")));
    assert_eq!(ee_state.locked().puts, 1);

    // 4. Every read surface keeps the old share on Cloud and the new share on EE (zero false 404s).
    let lib = library(
        &core,
        PagesParams {
            project: repo.to_string_lossy().into_owned(),
            words: String::new(),
            agent: None,
        },
    )
    .await
    .unwrap();
    let old_row = lib.iter().find(|p| p.id == old_page_id).unwrap();
    let new_row = lib.iter().find(|p| p.id == new_page_id).unwrap();
    assert_eq!(
        old_row.shared.as_ref().map(|s| s.url.as_str()),
        Some(old_share.url.as_str()),
        "pre-EE Cloud share must keep its Cloud URL in library()"
    );
    assert_eq!(
        new_row.shared.as_ref().map(|s| s.url.as_str()),
        Some(new_share.url.as_str()),
        "EE share must keep its EE URL in library()"
    );

    let read_old = read_page(&core, PageParams::new(&old_page_id))
        .await
        .unwrap();
    assert_eq!(
        read_old
            .page
            .as_ref()
            .and_then(|p| p.shared.as_ref())
            .map(|s| s.url.as_str()),
        Some(old_share.url.as_str())
    );
    let info_old = deliverable_info(
        &core,
        DeliverableInfoParams {
            paths: Vec::new(),
            page_ids: vec![old_page_id.clone()],
            title: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        info_old.shared.as_ref().map(|s| s.url.as_str()),
        Some(old_share.url.as_str())
    );

    // 5. Updating the Cloud-shared page inside an EE org project must fail closed (zero EE->Cloud leak).
    std::fs::write(
        &old_src,
        "<!doctype html><body><h1>Academy v2 org</h1></body>",
    )
    .unwrap();
    show_page(
        &core,
        show_request(
            &repo.to_string_lossy(),
            "agent-old",
            &old_src,
            "SwishX Academy",
        ),
    )
    .await
    .unwrap();
    let _ = sync_pending(&core, &data, 0).await;
    assert_eq!(
        cloud_state.locked().puts,
        1,
        "background sync must not upload post-EE-link edits to the old Cloud server"
    );
    let (_, problem) = core
        .harness()
        .page_index
        .share_status(&old_page_id)
        .unwrap()
        .unwrap();
    assert!(
        problem
            .as_deref()
            .is_some_and(|msg| msg.contains("another server")),
        "expected cross-server refusal problem, got {problem:?}"
    );

    let reshare_err = share_page(
        &core,
        SharePageParams {
            id: old_page_id.clone(),
            lifetime_ms: 0,
            anyone: true,
            told: false,
            theme: String::new(),
            share_id: None,
            access_level: None,
            org_id: None,
            project_id: None,
        },
    )
    .await
    .unwrap_err();
    assert!(
        reshare_err.message.contains("another server"),
        "expected cross-server refusal on share_page, got {}",
        reshare_err.message
    );

    // 6. Stopping each share routes DELETE to the exact server holding it (zero orphaned links).
    let old_share_id = old_share
        .url
        .rsplit("/p/")
        .next()
        .unwrap()
        .split('#')
        .next()
        .unwrap()
        .to_owned();
    let new_share_id = new_share
        .url
        .rsplit("/p/")
        .next()
        .unwrap()
        .split('#')
        .next()
        .unwrap()
        .to_owned();

    stop_page_share(&core, PageParams::new(&old_page_id))
        .await
        .unwrap();
    assert_eq!(
        cloud_state.locked().ended.get(&old_share_id).copied(),
        Some(true),
        "stopping old Cloud share must DELETE on Cloud"
    );
    assert!(ee_state.locked().ended.is_empty());

    stop_page_share(&core, PageParams::new(&new_page_id))
        .await
        .unwrap();
    assert_eq!(
        ee_state.locked().ended.get(&new_share_id).copied(),
        Some(true),
        "stopping EE share must DELETE on EE"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn server_for_agent_and_page_context_resolve_org_for_open_and_closed_agents_by_project_uuid()
{
    use crate::server::registry::ServerEntry;
    use crate::server::workspace;
    use sikemux_calls::workspace::{AddProjectParams, SpacesParams, UpdateProjectParams};
    use sikemux_view::workspace::{SpaceInfo, WorkspaceAgent};
    use sikemux_wire::protocol::PermissionMode;

    const EE_APP_ORIGIN: &str = "https://app.sikemux.swishx.com";

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let ee_proj = dir.path().join("swishx-studio");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&ee_proj).unwrap();

    let cloud_state = Arc::new(Mutex::new(ServerState::default()));
    let cloud_api = stand_in_server(cloud_state.clone()).await;
    let ee_state = Arc::new(Mutex::new(ServerState::default()));
    let ee_api = stand_in_server(ee_state.clone()).await;

    let core = signed_in_core(&data, &cloud_api);
    let mut ee_entry = ServerEntry::from_origin(&ee_api, None, None, false).unwrap();
    ee_entry.app_origin = EE_APP_ORIGIN.to_owned();
    let ee_server = core.servers().add_or_update(ee_entry, false).unwrap();
    ee_server
        .remote
        .stand_in(SecretKey::generate(), Some("usr_swishx"), Vec::new());
    let ee_org = ee_server.canonical_org_id("org_swishx");

    workspace::set_spaces(
        &core,
        SpacesParams {
            spaces: vec![SpaceInfo {
                id: "sp-swishx".into(),
                name: "SwishX".into(),
                icon: "building".into(),
                browser_profile: None,
                org_id: Some(ee_org),
                chief: Some("agent-space-chief".into()),
                overlap_spaces: Vec::new(),
            }],
        },
    )
    .unwrap();
    let ee_info = workspace::add_project(&core, AddProjectParams::at(ee_proj.clone()))
        .await
        .unwrap();
    workspace::update_project(
        &core,
        UpdateProjectParams::space(ee_info.id.clone(), Some("sp-swishx".into())),
    )
    .unwrap();

    // Real workspace agents store project UUID (not folder path) in `agent.project`.
    core.workspaces()
        .put_agent(WorkspaceAgent {
            id: "agent-uuid-worker".into(),
            provider: "claude".into(),
            name: Some("Worker".into()),
            project: ee_info.id.clone(),
            cwd: dir.path().to_path_buf(),
            title: "Worker".into(),
            renamed: false,
            titled: false,
            lead: None,
            group: None,
            side_of: None,
            resume_id: None,
            permission_mode: PermissionMode::Auto,
            profile_id: None,
            model: None,
            model_provider: None,
            effort: None,
            tags: Vec::new(),
            keep_alive: false,
            asleep: false,
            worktree: None,
            buddy: None,
            face: None,
            pty_id: None,
            terminal: false,
            created_at: 1,
        })
        .unwrap();

    // Open agent with project UUID routes to EE (not Cloud).
    let resolved_open = server_for_page_context(&core, None, Some("agent-uuid-worker")).unwrap();
    assert_eq!(resolved_open.server_id, ee_server.server_id);

    // Space Chief routes to EE (not Cloud).
    let resolved_chief = server_for_page_context(&core, None, Some("agent-space-chief")).unwrap();
    assert_eq!(resolved_chief.server_id, ee_server.server_id);

    // Closed agent still routes to EE (not Cloud).
    workspace::close_agent(&core, "agent-uuid-worker".into()).unwrap();
    assert!(core.workspaces().agent("agent-uuid-worker").is_none());
    let resolved_closed = server_for_page_context(&core, None, Some("agent-uuid-worker")).unwrap();
    assert_eq!(resolved_closed.server_id, ee_server.server_id);

    // Sharing an unscoped page authored by that closed agent uploads to EE and returns EE origin.
    let src = ee_proj.join("closed-worker.html");
    std::fs::write(&src, "<!doctype html><body><h1>Closed Worker</h1></body>").unwrap();
    let shown = show_page(
        &core,
        show_request("", "agent-uuid-worker", &src, "Closed Worker Report"),
    )
    .await
    .unwrap();
    let page_id = shown["page"]["id"].as_str().unwrap().to_owned();
    let shared = share_page(
        &core,
        SharePageParams {
            id: page_id,
            lifetime_ms: 0,
            anyone: true,
            told: false,
            theme: String::new(),
            share_id: None,
            access_level: None,
            org_id: None,
            project_id: None,
        },
    )
    .await
    .unwrap();
    assert!(
        shared.url.starts_with(&format!("{EE_APP_ORIGIN}/p/")),
        "closed EE agent share must use EE origin, got {}",
        shared.url
    );
    assert_eq!(ee_state.locked().puts, 1);
    assert_eq!(cloud_state.locked().puts, 0);
}

#[tokio::test]
async fn share_page_defaults_to_org_on_org_project_and_self_hosted_and_strips_preview_headers() {
    let dir = tempfile::tempdir().unwrap();
    let state = Arc::new(Mutex::new(ServerState::default()));
    let base = stand_in_server(state.clone()).await;

    // 1. Personal cloud project defaults to public and sends preview headers when told=true.
    let cloud_dir = dir.path().join("cloud");
    std::fs::create_dir_all(&cloud_dir).unwrap();
    let personal_proj = dir.path().join("personal-proj");
    std::fs::create_dir_all(&personal_proj).unwrap();
    let core = signed_in_core(&cloud_dir, &base);
    let personal_src = personal_proj.join("notes.html");
    std::fs::write(&personal_src, "<p>personal</p>").unwrap();
    let personal_shown = show_page(
        &core,
        show_request(
            &personal_proj.to_string_lossy(),
            "agent-1",
            &personal_src,
            "Personal Notes",
        ),
    )
    .await
    .unwrap();
    let personal_id = personal_shown["page"]["id"].as_str().unwrap().to_owned();

    let personal_share = share_page(
        &core,
        SharePageParams {
            id: personal_id,
            lifetime_ms: 0,
            anyone: true,
            told: true,
            theme: String::new(),
            share_id: None,
            access_level: None,
            org_id: None,
            project_id: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(personal_share.access_level.as_deref(), Some("public"));
    assert!(personal_share.anyone);
    assert_eq!(personal_share.org_id, None);
    {
        let headers = &state.locked().last_headers;
        assert_eq!(
            headers.get("x-page-access").map(String::as_str),
            Some("public")
        );
        assert!(headers.contains_key("x-page-title"));
        assert!(!headers.contains_key("x-page-org-id"));
    }

    // 2. Org-linked project defaults to org-only, attaches orgId/projectId, and strips Layer 1 OG headers.
    let org_proj = dir.path().join("org-proj");
    std::fs::create_dir_all(&org_proj).unwrap();
    let added = crate::server::workspace::add_project(
        &core,
        sikemux_calls::workspace::AddProjectParams::at(org_proj.clone()),
    )
    .await
    .unwrap();
    core.workspaces()
        .mutate_projects(|projects, _, _| {
            if let Some(project) = projects.iter_mut().find(|p| p.id == added.id) {
                project.org_project = Some(sikemux_view::org_catalog::OrgProjectLink {
                    org_id: "org-acme".into(),
                    org_name: Some("Acme Corp".into()),
                    org_logo: None,
                    org_project_id: "org-proj-acme".into(),
                    slug: "org-proj".into(),
                    role: sikemux_view::org_catalog::ProjectRole::Contributor,
                    can_write: true,
                    can_manage: false,
                    can_approve_production: false,
                    git_permission: sikemux_calls::org_catalog::GitPermission::Write,
                    org_sync_state: sikemux_view::org_catalog::OrgSyncState::Active,
                    execution_policy: None,
                    access_source: Some(sikemux_calls::org_catalog::ProjectAccessSource::Direct),
                    via_break_glass: false,
                    vault_epoch: Some(1),
                    last_synced_at: Some(1),
                    paused: false,
                    discoverable: false,
                    pending_server_move: None,
                });
            }
            Ok(())
        })
        .unwrap();

    let org_src = org_proj.join("roadmap.html");
    std::fs::write(&org_src, "<p>secret roadmap</p>").unwrap();
    let org_shown = show_page(
        &core,
        show_request(
            &added.path.to_string_lossy(),
            "agent-org",
            &org_src,
            "Confidential Q4 Roadmap",
        ),
    )
    .await
    .unwrap();
    let org_page_id = org_shown["page"]["id"].as_str().unwrap().to_owned();

    let org_share = share_page(
        &core,
        SharePageParams {
            id: org_page_id.clone(),
            lifetime_ms: 0,
            anyone: true,
            told: true,
            theme: String::new(),
            share_id: None,
            access_level: None,
            org_id: None,
            project_id: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(org_share.access_level.as_deref(), Some("org"));
    assert!(!org_share.anyone);
    assert_eq!(org_share.org_id.as_deref(), Some("org-acme"));
    assert_eq!(org_share.project_id.as_deref(), Some("org-proj-acme"));
    {
        let headers = &state.locked().last_headers;
        assert_eq!(
            headers.get("x-page-access").map(String::as_str),
            Some("org")
        );
        assert_eq!(
            headers.get("x-page-org-id").map(String::as_str),
            Some("org-acme")
        );
        assert_eq!(
            headers.get("x-page-project-id").map(String::as_str),
            Some("org-proj-acme")
        );
        assert!(!headers.contains_key("x-page-title"));
        assert!(!headers.contains_key("x-page-shared-by"));
        assert!(!headers.contains_key("x-page-kind"));
    }

    // 3. Self-hosted (non-cloud) primary server defaults to org-only and strips preview headers
    //    even for an unlinked local project.
    let ee_dir = dir.path().join("ee");
    std::fs::create_dir_all(&ee_dir).unwrap();
    let ee_core = Core::new(Default::default(), Some(&ee_dir)).unwrap();
    let ee_entry = crate::server::registry::ServerEntry::from_origin(
        "https://sikemux.acme.example",
        None,
        None,
        false,
    )
    .unwrap();
    let ee_server = ee_core.servers().add_or_update(ee_entry, true).unwrap();
    ee_server
        .remote
        .stand_in(SecretKey::generate(), Some("user_ee"), Vec::new());
    ee_server.remote.set_accounts_api(&base);

    let ee_proj = dir.path().join("ee-local");
    std::fs::create_dir_all(&ee_proj).unwrap();
    let ee_src = ee_proj.join("audit.html");
    std::fs::write(&ee_src, "<p>internal audit</p>").unwrap();
    let ee_shown = show_page(
        &ee_core,
        show_request(
            &ee_proj.to_string_lossy(),
            "agent-ee",
            &ee_src,
            "Internal Security Audit",
        ),
    )
    .await
    .unwrap();
    let ee_page_id = ee_shown["page"]["id"].as_str().unwrap().to_owned();

    let ee_share = share_page(
        &ee_core,
        SharePageParams {
            id: ee_page_id,
            lifetime_ms: 0,
            anyone: true,
            told: true,
            theme: String::new(),
            share_id: None,
            access_level: None,
            org_id: None,
            project_id: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(ee_share.access_level.as_deref(), Some("org"));
    assert!(!ee_share.anyone);
    {
        let headers = &state.locked().last_headers;
        assert_eq!(
            headers.get("x-page-access").map(String::as_str),
            Some("org")
        );
        assert!(!headers.contains_key("x-page-title"));
        assert!(!headers.contains_key("x-page-shared-by"));
        assert!(!headers.contains_key("x-page-kind"));
    }

    // 4. page_share deliverable mode honors `access`, validates invalid values, and returns `access` + `orgId`.
    let org_csv = added.path.join("report.csv");
    std::fs::write(&org_csv, "metric,value\nrev,42\n").unwrap();
    let org_csv_str = org_csv.to_string_lossy().into_owned();

    let invalid = share_page_tool(
        &core,
        &HarnessRequest {
            id: "share-deliv-invalid".into(),
            project: added.path.to_string_lossy().into_owned(),
            agent_id: None,
            method: "page.share".into(),
            params: json!({
                "path": org_csv_str,
                "access": "everyone",
            }),
        },
    )
    .await;
    assert!(invalid
        .unwrap_err()
        .contains("invalid access 'everyone': expected 'org' or 'public'"));

    let default_deliv = share_page_tool(
        &core,
        &HarnessRequest {
            id: "share-deliv-default".into(),
            project: added.path.to_string_lossy().into_owned(),
            agent_id: None,
            method: "page.share".into(),
            params: json!({
                "path": org_csv_str,
                "title": "Internal Revenue CSV",
            }),
        },
    )
    .await
    .unwrap();
    assert_eq!(default_deliv["access"].as_str(), Some("org"));
    assert_eq!(default_deliv["orgId"].as_str(), Some("org-acme"));
    {
        let headers = &state.locked().last_headers;
        assert_eq!(
            headers.get("x-page-access").map(String::as_str),
            Some("org")
        );
        assert_eq!(
            headers.get("x-page-org-id").map(String::as_str),
            Some("org-acme")
        );
        assert!(!headers.contains_key("x-page-title"));
    }

    let public_deliv = share_page_tool(
        &core,
        &HarnessRequest {
            id: "share-deliv-public".into(),
            project: added.path.to_string_lossy().into_owned(),
            agent_id: None,
            method: "page.share".into(),
            params: json!({
                "path": org_csv_str,
                "title": "Public Revenue CSV",
                "access": "public",
            }),
        },
    )
    .await
    .unwrap();
    assert_eq!(public_deliv["access"].as_str(), Some("public"));
    assert_eq!(public_deliv["orgId"].as_str(), Some("org-acme"));
    {
        let headers = &state.locked().last_headers;
        assert_eq!(
            headers.get("x-page-access").map(String::as_str),
            Some("public")
        );
        assert_eq!(
            headers.get("x-page-org-id").map(String::as_str),
            Some("org-acme")
        );
        assert!(headers.contains_key("x-page-title"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn share_url_and_rebind_reject_untrusted_app_origins_and_align_page_deliverables() {
    use crate::server::harness::deliverables::share_deliverable;
    use crate::server::registry::ServerEntry;
    use crate::server::workspace;
    use sikemux_calls::harness::{PageLife, ShareDeliverableParams, ShareSource};
    use sikemux_calls::workspace::{AddProjectParams, SpacesParams, UpdateProjectParams};
    use sikemux_view::workspace::SpaceInfo;

    const EE_APP_ORIGIN: &str = "https://app.sikemux.swishx.com";

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let org_repo = dir.path().join("org-repo");
    let personal_repo = dir.path().join("personal-repo");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&org_repo).unwrap();
    std::fs::create_dir_all(&personal_repo).unwrap();

    let cloud_state = Arc::new(Mutex::new(ServerState::default()));
    let cloud_api = stand_in_server(cloud_state.clone()).await;
    let ee_state = Arc::new(Mutex::new(ServerState::default()));
    let ee_api = stand_in_server(ee_state.clone()).await;

    let core = signed_in_core(&data, &cloud_api);
    let cloud_origin = core.servers().primary().app_origin();

    // 1. Untrusted/malicious origins in recorded shares or remote-only ListedPages are rejected.
    let bad_origins = [
        "javascript:alert(1)",
        "file:///etc/passwd",
        "http://evil.tld",
        "https://user:pass@evil.tld",
        "https://evil.tld/r?u=foo",
    ];
    for bad in bad_origins {
        let formatted =
            share_url_for_recorded_server(&core, None, Some(bad), "shr_test", "key_test", || {
                core.servers().primary()
            });
        assert_eq!(
            formatted,
            format!("{cloud_origin}/p/shr_test#key_test"),
            "share_url_for_recorded_server must reject {bad:?}"
        );

        let mut remote_page = ListedPage {
            id: "dddddddddddddddddddddddddddddddd".into(),
            title: "Remote".into(),
            project: personal_repo.to_string_lossy().into_owned(),
            agent: "Remote".into(),
            agent_id: String::new(),
            shown_at: 1,
            version: 1,
            versions: 1,
            latest_id: "dddddddddddddddddddddddddddddddd".into(),
            pinned: false,
            life: PageLife::Kept,
            shared: Some(PageShare {
                url: format!("{bad}/p/shr_remote#key_remote"),
                anyone: true,
                expires_at: 0,
                problem: None,
                access_level: Some("public".into()),
                org_id: None,
                project_id: None,
            }),
            from_teammate: None,
            kind: "artifact".into(),
            is_stale: false,
            derived_from: Vec::new(),
        };
        rebind_listed_page_share_url_with(&core, &mut remote_page, &HashMap::new());
        assert_eq!(
            remote_page.shared.as_ref().map(|s| s.url.as_str()),
            Some(format!("{cloud_origin}/p/shr_remote#key_remote").as_str()),
            "rebind_listed_page_share_url_with must reject remote origin {bad:?}"
        );
    }

    // Valid remote non-default origin is preserved and normalized.
    let mut valid_remote = ListedPage {
        id: "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee".into(),
        title: "Remote EE".into(),
        project: personal_repo.to_string_lossy().into_owned(),
        agent: "Remote".into(),
        agent_id: String::new(),
        shown_at: 1,
        version: 1,
        versions: 1,
        latest_id: "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee".into(),
        pinned: false,
        life: PageLife::Kept,
        shared: Some(PageShare {
            url: "https://APP.SIKEMUX.SWISHX.COM/p/shr_ee#key_ee".into(),
            anyone: false,
            expires_at: 0,
            problem: None,
            access_level: Some("org".into()),
            org_id: Some("org_swishx".into()),
            project_id: None,
        }),
        from_teammate: None,
        kind: "artifact".into(),
        is_stale: false,
        derived_from: Vec::new(),
    };
    rebind_listed_page_share_url_with(&core, &mut valid_remote, &HashMap::new());
    assert_eq!(
        valid_remote.shared.as_ref().map(|s| s.url.as_str()),
        Some("https://app.sikemux.swishx.com/p/shr_ee#key_ee")
    );

    // 2. An EE agent authoring a ShareSource::Page under a non-empty personal project path must
    // route deliverable bundles to the EE server consistently with deliverable_has_boundary.
    let mut ee_entry = ServerEntry::from_origin(&ee_api, None, None, false).unwrap();
    ee_entry.app_origin = EE_APP_ORIGIN.to_owned();
    let ee_server = core.servers().add_or_update(ee_entry, false).unwrap();
    ee_server
        .remote
        .stand_in(SecretKey::generate(), Some("usr_swishx"), Vec::new());
    let ee_org = ee_server.canonical_org_id("org_swishx");
    workspace::set_spaces(
        &core,
        SpacesParams {
            spaces: vec![SpaceInfo {
                id: "sp-swishx".into(),
                name: "SwishX".into(),
                icon: "building".into(),
                browser_profile: None,
                org_id: Some(ee_org),
                chief: None,
                overlap_spaces: Vec::new(),
            }],
        },
    )
    .unwrap();
    let org_proj = workspace::add_project(&core, AddProjectParams::at(org_repo.clone()))
        .await
        .unwrap();
    workspace::update_project(
        &core,
        UpdateProjectParams::space(org_proj.id.clone(), Some("sp-swishx".into())),
    )
    .unwrap();
    let _personal_proj = workspace::add_project(&core, AddProjectParams::at(personal_repo.clone()))
        .await
        .unwrap();

    core.workspaces()
        .put_agent(sikemux_view::workspace::WorkspaceAgent {
            id: "agent-ee-bundle".into(),
            provider: "claude".into(),
            name: Some("EE Bundle Author".into()),
            project: org_proj.id,
            cwd: org_repo.clone(),
            title: "EE Bundle Author".into(),
            renamed: false,
            titled: false,
            lead: None,
            group: None,
            side_of: None,
            resume_id: None,
            permission_mode: sikemux_wire::protocol::PermissionMode::Auto,
            profile_id: None,
            model: None,
            model_provider: None,
            effort: None,
            tags: Vec::new(),
            keep_alive: false,
            asleep: false,
            worktree: None,
            buddy: None,
            face: None,
            pty_id: None,
            terminal: false,
            created_at: 1,
        })
        .unwrap();

    let page_src = personal_repo.join("ee-note.html");
    std::fs::write(&page_src, "<!doctype html><body><h1>EE Note</h1></body>").unwrap();
    let shown = show_page(
        &core,
        show_request(
            &personal_repo.to_string_lossy(),
            "agent-ee-bundle",
            &page_src,
            "EE Note",
        ),
    )
    .await
    .unwrap();
    let page_id = shown["page"]["id"].as_str().unwrap().to_owned();

    let extra_file = personal_repo.join("notes.txt");
    std::fs::write(&extra_file, "supporting notes").unwrap();

    let bundle_items = vec![
        ShareSource::Page {
            id: page_id.clone(),
            title: Some("EE Note".into()),
        },
        ShareSource::File {
            path: extra_file.to_string_lossy().into_owned(),
            title: Some("notes.txt".into()),
        },
    ];
    let first = share_deliverable(
        &core,
        ShareDeliverableParams {
            items: bundle_items.clone(),
            title: Some("EE Bundle".into()),
            told: false,
            strip_speaker_notes: true,
            share_id: None,
            access_level: None,
            org_id: None,
            project_id: None,
        },
    )
    .await
    .unwrap();
    assert!(
        first.share.url.starts_with(&format!("{EE_APP_ORIGIN}/p/")),
        "expected EE origin for bundle containing EE agent page under personal path, got {}",
        first.share.url
    );
    assert_eq!(ee_state.locked().puts, 1);
    assert_eq!(cloud_state.locked().puts, 0);

    // Re-sharing the same bundle must succeed in place on EE (no target/boundary mismatch).
    let second = share_deliverable(
        &core,
        ShareDeliverableParams {
            items: bundle_items,
            title: Some("EE Bundle".into()),
            told: false,
            strip_speaker_notes: true,
            share_id: Some(first.share.share_id.clone()),
            access_level: None,
            org_id: None,
            project_id: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(second.share.share_id, first.share.share_id);
    assert_eq!(second.share.url, first.share.url);
    assert_eq!(ee_state.locked().puts, 2);
    assert_eq!(cloud_state.locked().puts, 0);
}
