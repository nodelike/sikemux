use super::*;
use crate::server::remote;
use crate::server::remote_state::RemoteParts;
use crate::server::ServerCore;
use iroh::SecretKey;
use std::collections::HashMap;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

#[derive(Default)]
struct ServerState {
    stored: HashMap<String, String>,
    ended: HashMap<String, bool>,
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
                loop {
                    let mut line = String::new();
                    if stream.read_line(&mut line).await.unwrap_or(0) == 0 {
                        break;
                    }
                    let lower = line.trim().to_ascii_lowercase();
                    if lower.is_empty() {
                        break;
                    }
                    if let Some(value) = lower.strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap_or(0);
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
    core.remote()
        .stand_in(SecretKey::generate(), Some("user_2abc"), Vec::new());
    core.remote().set_accounts_api(base);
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
    assert!(matches!(
        listed[0].life,
        sikemux_calls::harness::PageLife::Goes { .. }
    ));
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
