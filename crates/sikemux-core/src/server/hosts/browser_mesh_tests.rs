use super::*;
use crate::server::access::Peer;
use crate::server::connection::ClientConn;
use crate::server::harness;
use crate::server::hosts::machine;
use crate::server::hosts::{adopt, LINK_ALPN};
use crate::server::remote::StoredLink;
use crate::server::ServerCore;
use sikemux_calls::remote::AdmittedBy;
use sikemux_wire::protocol::{FrameKind, ServerMessage, WindowAnswer};

fn decode_window_call(frame: &[u8]) -> Option<(u64, WindowCall)> {
    if frame.get(4) != Some(&(FrameKind::Control as u8)) {
        return None;
    }
    match serde_json::from_slice::<ServerMessage>(&frame[5..]).ok()? {
        ServerMessage::WindowCall { call_id, call } => Some((call_id, call)),
        _ => None,
    }
}

async fn dispatch_preview(core: &Arc<Core>, request: HarnessRequest) -> Result<Value, String> {
    harness::dispatch_for_test(core, request).await
}

const TINY_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
    0x42, 0x60, 0x82,
];

fn remote_core(dir: &Path, secret: &iroh::SecretKey) -> Arc<Core> {
    let core = Core::new(Default::default(), Some(dir)).expect("core");
    {
        let primary = core.servers().primary();
        let mut inner = primary.remote.inner.locked();
        inner.direct_only = true;
        inner.secret = Some(secret.clone());
        inner.stored.owner = Some("user_2test".into());
        inner.stored.enabled = true;
    }
    core
}

async fn link_headless_and_browser_home(
    temple_dir: &Path,
    sanctum_dir: &Path,
) -> (
    Arc<Core>,
    Arc<Core>,
    iroh::Endpoint,
    iroh::Endpoint,
    String,
    String,
    u64,
    tokio::sync::mpsc::UnboundedReceiver<Arc<[u8]>>,
) {
    let ep_temple = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .alpns(vec![LINK_ALPN.to_vec()])
        .bind()
        .await
        .expect("temple endpoint");
    let ep_sanctum = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .alpns(vec![LINK_ALPN.to_vec()])
        .bind()
        .await
        .expect("sanctum endpoint");
    let temple = remote_core(temple_dir, ep_temple.secret_key());
    let sanctum = remote_core(sanctum_dir, ep_sanctum.secret_key());
    let id_temple = ep_temple.id().to_string();
    let id_sanctum = ep_sanctum.id().to_string();

    temple
        .servers()
        .primary()
        .remote
        .add_link(
            StoredLink {
                id: id_sanctum.clone(),
                name: "sanctum".into(),
                platform: "macos".into(),
                kind: Some(HostKind::Laptop),
                addresses: Vec::new(),
                linked_at: 0,
                last_seen: None,
            },
            AdmittedBy::Ticket,
        )
        .expect("link sanctum on temple");
    sanctum
        .servers()
        .primary()
        .remote
        .add_link(
            StoredLink {
                id: id_temple.clone(),
                name: "temple".into(),
                platform: "linux".into(),
                kind: Some(HostKind::Server),
                addresses: Vec::new(),
                linked_at: 0,
                last_seen: None,
            },
            AdmittedBy::Ticket,
        )
        .expect("link temple on sanctum");

    let addr_temple = ep_temple.addr();
    let accept = tokio::spawn({
        let ep_temple = ep_temple.clone();
        async move {
            ep_temple
                .accept()
                .await
                .expect("incoming")
                .await
                .expect("conn temple")
        }
    });
    let conn_sanctum = ep_sanctum
        .connect(addr_temple, LINK_ALPN)
        .await
        .expect("conn sanctum");
    let conn_temple = accept.await.expect("join accept");
    adopt(&temple, &id_sanctum, conn_temple);
    adopt(&sanctum, &id_temple, conn_sanctum);

    let (window, frames) = ClientConn::inside(&sanctum, Peer::App);
    let window_id = window.id;
    sanctum.window().register(window);
    assert!(sanctum.window().is_open());
    assert!(!temple.window().is_open());

    temple.hosts().machines.record_status_at(
        id_sanctum.clone(),
        machine::status_here(&sanctum),
        epoch_ms(),
    );
    assert!(remote_home(&temple).is_some());

    (
        temple, sanctum, ep_temple, ep_sanctum, id_temple, id_sanctum, window_id, frames,
    )
}

#[tokio::test]
async fn remote_page_preview_transfers_tmp_html_with_local_assets_and_cleans_up() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (temple, sanctum, _ep_t, _ep_s, _id_t, _id_s, window_id, mut frames) =
        link_headless_and_browser_home(&dir.path().join("temple"), &dir.path().join("sanctum"))
            .await;

    let caller_tmp = tempfile::Builder::new()
        .prefix("sikemux-test-preview-src-")
        .tempdir_in(sikemux_process::files::usable_temp_dir())
        .expect("caller temp dir");
    std::fs::write(caller_tmp.path().join("hero.png"), TINY_PNG).expect("write png");
    std::fs::write(
        caller_tmp.path().join("styles.css"),
        "body { color: #123456; }",
    )
    .expect("write css");
    std::fs::write(caller_tmp.path().join("app.js"), "window.__loaded = true;").expect("write js");
    let source = caller_tmp.path().join("mockup.html");
    std::fs::write(
        &source,
        r#"<!doctype html><html><head><link rel="stylesheet" href="styles.css"></head><body><img src="hero.png"><script src="app.js"></script></body></html>"#,
    )
    .expect("write html");
    let source_for_window = source.clone();

    let window_task = tokio::spawn({
        let sanctum = sanctum.clone();
        async move {
            while let Some(frame) = frames.recv().await {
                if let Some((call_id, WindowCall::Harness { request })) = decode_window_call(&frame)
                {
                    let req: HarnessRequest =
                        serde_json::from_value(request).expect("harness request");
                    assert_eq!(req.method, "browser.page");
                    assert_eq!(req.project, "");
                    assert_eq!(
                        req.params.get("_prebuilt").and_then(Value::as_bool),
                        Some(true)
                    );
                    let staged = PathBuf::from(
                        req.params
                            .get("path")
                            .and_then(Value::as_str)
                            .expect("staged path"),
                    );
                    assert_ne!(staged, source_for_window);
                    assert!(staged.is_file());

                    let roots = sikemux_pages::allowed_page_roots(
                        &req.project,
                        req.agent_id.as_deref(),
                        &staged,
                    );
                    let root_refs: Vec<&Path> = roots.iter().map(PathBuf::as_path).collect();
                    let html = sikemux_pages::read_prebuilt(&staged, &root_refs)
                        .expect("read_prebuilt on browser home");
                    assert!(html.contains("data:image/png;base64,"));
                    assert!(html.contains("color: #123456"));
                    assert!(html.contains("window.__loaded = true;"));

                    sanctum.window().answer(
                        window_id,
                        call_id,
                        WindowAnswer::Value {
                            value: json!({
                                "width": 1120,
                                "viewportHeight": 800,
                                "contentHeight": 420,
                                "console": [],
                                "warnings": [],
                            }),
                        },
                    );
                    return staged;
                }
            }
            panic!("browser home never received WindowCall::Harness");
        }
    });

    let project_dir = dir.path().join("temple-project");
    std::fs::create_dir_all(&project_dir).expect("project dir");
    let response = dispatch_preview(
        &temple,
        HarnessRequest {
            id: "preview-1".into(),
            project: project_dir.display().to_string(),
            agent_id: Some("agent-okina".into()),
            method: "browser.page".into(),
            params: json!({
                "path": source,
                "picture": false,
            }),
        },
    )
    .await
    .expect("remote browser.page should succeed");

    assert_eq!(response.get("width").and_then(Value::as_u64), Some(1120));
    let staged_path = window_task.await.expect("window task");
    assert!(
        !staged_path.exists(),
        "staged preview file should be cleaned up on browser home"
    );
    assert!(
        !staged_path.parent().expect("staged parent").exists(),
        "isolated staged preview directory should be cleaned up on browser home"
    );
}

#[tokio::test]
async fn remote_page_preview_transfers_markdown_and_over_2mib_inlined_page() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (temple, sanctum, _ep_t, _ep_s, _id_t, _id_s, window_id, mut frames) =
        link_headless_and_browser_home(&dir.path().join("temple"), &dir.path().join("sanctum"))
            .await;

    let caller_tmp = tempfile::Builder::new()
        .prefix("sikemux-test-preview-md-")
        .tempdir_in(sikemux_process::files::usable_temp_dir())
        .expect("caller temp dir");
    std::fs::write(caller_tmp.path().join("shot.png"), TINY_PNG).expect("write png");
    let md_source = caller_tmp.path().join("notes.md");
    std::fs::write(&md_source, "# Remote Preview\n\n![Shot](shot.png)\n").expect("write md");

    // 1.7 MiB PNG becomes ~2.27 MiB base64 inlined (> MAX_SOURCE_BYTES 2 MiB, < MAX_PAGE_BYTES 15 MiB).
    let big_png = vec![0xABu8; 1_700_000];
    std::fs::write(caller_tmp.path().join("big.png"), &big_png).expect("write big png");
    let big_html_source = caller_tmp.path().join("big.html");
    std::fs::write(
        &big_html_source,
        r#"<!doctype html><html><body><img src="big.png"></body></html>"#,
    )
    .expect("write big html");

    let window_task = tokio::spawn({
        let sanctum = sanctum.clone();
        async move {
            let mut seen = Vec::new();
            while let Some(frame) = frames.recv().await {
                if let Some((call_id, WindowCall::Harness { request })) = decode_window_call(&frame)
                {
                    let req: HarnessRequest =
                        serde_json::from_value(request).expect("harness request");
                    let staged = PathBuf::from(
                        req.params
                            .get("path")
                            .and_then(Value::as_str)
                            .expect("staged path"),
                    );
                    let roots = sikemux_pages::allowed_page_roots(
                        &req.project,
                        req.agent_id.as_deref(),
                        &staged,
                    );
                    let root_refs: Vec<&Path> = roots.iter().map(PathBuf::as_path).collect();
                    let html = sikemux_pages::read_prebuilt(&staged, &root_refs)
                        .expect("read_prebuilt should handle markdown and >2 MiB prebuilt HTML");
                    seen.push((staged, html));
                    sanctum.window().answer(
                        window_id,
                        call_id,
                        WindowAnswer::Value {
                            value: json!({ "ok": true }),
                        },
                    );
                    if seen.len() == 2 {
                        return seen;
                    }
                }
            }
            panic!("expected two browser.page calls");
        }
    });

    let project_dir = dir.path().join("temple-project");
    std::fs::create_dir_all(&project_dir).expect("project dir");
    dispatch_preview(
        &temple,
        HarnessRequest {
            id: "preview-md".into(),
            project: project_dir.display().to_string(),
            agent_id: Some("agent-okina".into()),
            method: "browser.page".into(),
            params: json!({ "path": md_source, "picture": false }),
        },
    )
    .await
    .expect("markdown preview should succeed");

    dispatch_preview(
        &temple,
        HarnessRequest {
            id: "preview-big".into(),
            project: project_dir.display().to_string(),
            agent_id: Some("agent-okina".into()),
            method: "browser.page".into(),
            params: json!({ "path": big_html_source, "picture": false }),
        },
    )
    .await
    .expect(">2 MiB inlined preview should succeed");

    let seen = window_task.await.expect("window task");
    assert!(seen[0].1.contains("Remote Preview"));
    assert!(seen[0].1.contains("data:image/png;base64,"));
    assert!(seen[1].1.len() > 2 * 1024 * 1024);
    assert!(seen[1].1.contains("data:image/png;base64,"));
    for (staged, _) in seen {
        assert!(!staged.exists());
    }
}

#[tokio::test]
async fn remote_page_preview_localizes_selector_saved_and_cleans_remote_copy() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (temple, sanctum, _ep_t, _ep_s, _id_t, _id_s, window_id, mut frames) =
        link_headless_and_browser_home(&dir.path().join("temple"), &dir.path().join("sanctum"))
            .await;

    let caller_tmp = tempfile::Builder::new()
        .prefix("sikemux-test-preview-sel-")
        .tempdir_in(sikemux_process::files::usable_temp_dir())
        .expect("caller temp dir");
    let source = caller_tmp.path().join("card.html");
    std::fs::write(&source, "<!doctype html><body><div id='c'>hi</div></body>").expect("write");

    let fake_jpg = b"fake-jpeg-bytes-for-selector";
    let remote_saved = sikemux_process::files::usable_temp_dir().join(format!(
        "sikemux-element-{}.jpg",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::write(&remote_saved, fake_jpg).expect("write remote saved");
    let remote_saved_for_window = remote_saved.clone();

    let window_task = tokio::spawn({
        let sanctum = sanctum.clone();
        async move {
            while let Some(frame) = frames.recv().await {
                if let Some((call_id, WindowCall::Harness { .. })) = decode_window_call(&frame) {
                    sanctum.window().answer(
                        window_id,
                        call_id,
                        WindowAnswer::Value {
                            value: json!({
                                "saved": remote_saved_for_window,
                                "mimeType": "image/jpeg",
                                "data": base64::engine::general_purpose::STANDARD.encode(fake_jpg),
                            }),
                        },
                    );
                    return;
                }
            }
        }
    });

    let project_dir = dir.path().join("temple-project");
    std::fs::create_dir_all(&project_dir).expect("project dir");
    let answer = dispatch_preview(
        &temple,
        HarnessRequest {
            id: "preview-sel".into(),
            project: project_dir.display().to_string(),
            agent_id: Some("agent-okina".into()),
            method: "browser.page".into(),
            params: json!({ "path": source, "selector": "#c" }),
        },
    )
    .await
    .expect("selector preview should succeed");
    window_task.await.expect("window task");

    assert!(
        !remote_saved.exists(),
        "remote browser home element screenshot should be cleaned up"
    );
    let local_saved = PathBuf::from(
        answer
            .get("saved")
            .and_then(Value::as_str)
            .expect("localized saved path"),
    );
    assert_ne!(local_saved, remote_saved);
    assert_eq!(
        std::fs::read(&local_saved).expect("read local saved"),
        fake_jpg
    );
    let _ = std::fs::remove_file(&local_saved);
}

#[tokio::test]
async fn remote_page_preview_enforces_containment_and_rejects_bodyless_calls() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (temple, sanctum, _ep_t, _ep_s, id_temple, _id_s, _window_id, mut frames) =
        link_headless_and_browser_home(&dir.path().join("temple"), &dir.path().join("sanctum"))
            .await;

    // A secret file outside the project and outside any temp root.
    let home_secret = dir.path().join("outside-secret.html");
    std::fs::write(&home_secret, "<html><body>secret</body></html>").expect("write secret");
    // Override with a non-temp location only if tempdir itself lives inside /tmp: place a symlink
    // inside a temp dir pointing to /etc/hosts (outside allowed roots on Unix).
    #[cfg(unix)]
    {
        let caller_tmp = tempfile::Builder::new()
            .prefix("sikemux-test-preview-escape-")
            .tempdir_in(sikemux_process::files::usable_temp_dir())
            .expect("caller temp dir");
        let escape_link = caller_tmp.path().join("escape.html");
        std::os::unix::fs::symlink("/etc/hosts", &escape_link).expect("symlink");

        let project_dir = dir.path().join("proj");
        std::fs::create_dir_all(&project_dir).expect("project dir");
        let err = dispatch_preview(
            &temple,
            HarnessRequest {
                id: "preview-escape".into(),
                project: project_dir.display().to_string(),
                agent_id: Some("agent-okina".into()),
                method: "browser.page".into(),
                params: json!({
                    "path": escape_link,
                    "_prebuilt": true,
                }),
            },
        )
        .await
        .expect_err("symlink escape must be rejected on caller host");
        assert!(
            err.contains("outside the allowed folder"),
            "unexpected error: {err}"
        );
    }

    // Browser Home must never receive a WindowCall when caller containment fails.
    assert!(
        frames.try_recv().is_err(),
        "rejected preview must not forward to browser home"
    );

    // Direct call_here without a transferred body must be rejected on Browser Home, even with
    // a forged `_prebuilt: true` flag.
    let err = call_here(
        &sanctum,
        &id_temple,
        BrowserCallParams {
            method: "browser.page".into(),
            params: json!({
                "path": home_secret,
                "_prebuilt": true,
            }),
            agent_id: Some("agent-okina".into()),
            project: dir.path().display().to_string(),
        },
        None,
    )
    .await
    .expect_err("bodyless remote browser.page must be rejected");
    assert!(
        err.to_string()
            .contains("remote page preview requires transferred page content"),
        "unexpected error: {err}"
    );
}

#[tokio::test]
async fn remote_browser_prefers_spawning_lead_host_over_idle_secondary_mac() {
    use crate::server::hosts::machine::PressureLevel;
    use crate::server::hosts::team::{Foreign, Role as ForeignRole};
    use sikemux_wire::protocol::AgentStatus;

    let dir = tempfile::tempdir().expect("tempdir");
    let (
        temple,
        sanctum,
        ep_temple,
        _ep_s,
        id_temple,
        id_sanctum,
        _sanctum_win,
        mut sanctum_frames,
    ) = link_headless_and_browser_home(&dir.path().join("temple"), &dir.path().join("sanctum"))
        .await;

    // Link a second Browser Home (`throne`, the spawning lead's host) with elevated pressure
    // and more active agents than idle `sanctum`.
    let ep_throne = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .alpns(vec![LINK_ALPN.to_vec()])
        .bind()
        .await
        .expect("throne endpoint");
    let throne = remote_core(&dir.path().join("throne"), ep_throne.secret_key());
    let id_throne = ep_throne.id().to_string();

    temple
        .servers()
        .primary()
        .remote
        .add_link(
            StoredLink {
                id: id_throne.clone(),
                name: "throne".into(),
                platform: "macos".into(),
                kind: Some(HostKind::Laptop),
                addresses: Vec::new(),
                linked_at: 0,
                last_seen: None,
            },
            AdmittedBy::Ticket,
        )
        .expect("link throne on temple");
    throne
        .servers()
        .primary()
        .remote
        .add_link(
            StoredLink {
                id: id_temple.clone(),
                name: "temple".into(),
                platform: "linux".into(),
                kind: Some(HostKind::Server),
                addresses: Vec::new(),
                linked_at: 0,
                last_seen: None,
            },
            AdmittedBy::Ticket,
        )
        .expect("link temple on throne");

    let addr_temple = ep_temple.addr();
    let accept = tokio::spawn({
        let ep_temple = ep_temple.clone();
        async move {
            ep_temple
                .accept()
                .await
                .expect("incoming throne")
                .await
                .expect("conn temple<-throne")
        }
    });
    let conn_throne = ep_throne
        .connect(addr_temple, LINK_ALPN)
        .await
        .expect("conn throne->temple");
    let conn_temple = accept.await.expect("join accept throne");
    adopt(&temple, &id_throne, conn_temple);
    adopt(&throne, &id_temple, conn_throne);

    let (throne_window, mut throne_frames) = ClientConn::inside(&throne, Peer::App);
    let throne_win_id = throne_window.id;
    throne.window().register(throne_window);

    let mut sanctum_status = machine::status_here(&sanctum);
    sanctum_status.os = "macos".into();
    sanctum_status.active_agents = 0;
    sanctum_status.pressure.memory = PressureLevel::None;
    temple
        .hosts()
        .machines
        .record_status_at(id_sanctum.clone(), sanctum_status, epoch_ms());

    let mut throne_status = machine::status_here(&throne);
    throne_status.os = "macos".into();
    throne_status.active_agents = 5;
    throne_status.pressure.memory = PressureLevel::Elevated;
    throne_status.pressure.disk = PressureLevel::Elevated;
    temple
        .hosts()
        .machines
        .record_status_at(id_throne.clone(), throne_status, epoch_ms());

    // Register @Chief on throne as the foreign lead of @Kakyuu on temple.
    let project_path = dir.path().join("proj");
    std::fs::create_dir_all(&project_path).expect("proj dir");
    let project = project_path.display().to_string();
    temple.hosts().team.add(Foreign {
        agent_id: "agent-chief".into(),
        host: id_throne.clone(),
        name: "Chief".into(),
        cli: "antigravity".into(),
        project: project.clone(),
        parent: None,
        role: ForeignRole::Lead,
        status: AgentStatus::Working,
        said: None,
        active_at: Some(epoch_ms()),
        last_heard: Some(epoch_ms()),
        repo: None,
        remote_only: false,
        landed: None,
        landed_head: None,
        branch: None,
        pending: Some("test-lead".into()),
        permission_mode: None,
    });
    temple.names().adopt(
        crate::server::names::Adopted {
            agent_id: "agent-kakyuu",
            name: "Kakyuu",
            project: project.clone(),
            parent: Some("agent-chief"),
            provider: "antigravity",
            reports: true,
            task: None,
        },
        Default::default(),
    );

    let chosen = remote_home_for(&temple, Some("agent-kakyuu")).expect("remote browser home");
    assert_eq!(
        chosen.0, id_throne,
        "must route to spawning lead host throne, not idle sanctum ({id_sanctum})"
    );

    let throne_task = tokio::spawn({
        let throne = throne.clone();
        async move {
            while let Some(frame) = throne_frames.recv().await {
                if let Some((call_id, WindowCall::Harness { request })) = decode_window_call(&frame)
                {
                    let req: HarnessRequest =
                        serde_json::from_value(request).expect("harness request");
                    assert_eq!(req.method, "browser.navigate");
                    assert_eq!(
                        req.agent_id.as_deref(),
                        Some(remote_browser_agent_id(&id_temple, "agent-kakyuu").as_str())
                    );
                    throne.window().answer(
                        throne_win_id,
                        call_id,
                        WindowAnswer::Value {
                            value: json!({ "url": "https://mail.google.com/", "host": "throne" }),
                        },
                    );
                    return;
                }
            }
            panic!("throne never received browser.navigate");
        }
    });

    let answer = dispatch_preview(
        &temple,
        HarnessRequest {
            id: "nav-1".into(),
            project,
            agent_id: Some("agent-kakyuu".into()),
            method: "browser.navigate".into(),
            params: json!({ "url": "https://mail.google.com/" }),
        },
    )
    .await
    .expect("remote browser.navigate should succeed on throne");
    assert_eq!(answer.get("host").and_then(Value::as_str), Some("throne"));
    throne_task.await.expect("throne answered");

    // Idle secondary Mac sanctum must never receive a WindowCall for @Kakyuu.
    assert!(
        sanctum_frames.try_recv().is_err(),
        "sanctum must not receive browser calls for a worker whose lead lives on throne"
    );
}

#[tokio::test]
async fn remote_vault_routes_list_fill_and_request_to_lead_host_without_exposing_secrets() {
    use crate::server::agent_vault;
    use crate::server::hosts::team::{Foreign, Role as ForeignRole};
    use crate::server::hosts::vault_mesh;
    use sikemux_calls::vault::{
        VaultCategory, VaultFieldInput, VaultFieldKind, VaultRequestsParams,
        VaultResolveBrowserParams, VaultResolvedBrowser, VaultScope, VaultSource,
        VaultUpsertParams,
    };
    use sikemux_wire::protocol::AgentStatus;

    let dir = tempfile::tempdir().expect("tempdir");
    // Reuse the two-host link helper: `temple` is headless Linux, `throne` is the lead Mac.
    let (temple, throne, _ep_t, _ep_h, id_temple, id_throne, throne_win_id, mut throne_frames) =
        link_headless_and_browser_home(&dir.path().join("temple"), &dir.path().join("throne"))
            .await;

    temple
        .agent_vault()
        .use_test_key(Some(&dir.path().join("temple")));
    throne
        .agent_vault()
        .use_test_key(Some(&dir.path().join("throne")));

    let throne_project_path = dir.path().join("throne-proj");
    let temple_project_path = dir.path().join("temple-proj");
    std::fs::create_dir_all(&throne_project_path).expect("throne proj dir");
    std::fs::create_dir_all(&temple_project_path).expect("temple proj dir");
    let throne_project = throne_project_path.display().to_string();
    let temple_project = temple_project_path.display().to_string();

    // Seed a real secret entry on `throne` ONLY (`temple` has 0 local entries).
    let secret_value = "SuperSecretOvhPass#98765!";
    let saved = agent_vault::upsert(
        &throne,
        VaultUpsertParams {
            id: None,
            category: VaultCategory::Secrets,
            scope: VaultScope::Personal,
            title: "OVHcloud Account".into(),
            subtitle: None,
            domains: vec!["ovhcloud.com".into()],
            fields: vec![
                VaultFieldInput {
                    key: "email".into(),
                    label: "Email".into(),
                    kind: VaultFieldKind::Email,
                    sensitive: false,
                    value: Some("owner@example.com".into()),
                    op_ref: None,
                },
                VaultFieldInput {
                    key: "password".into(),
                    label: "Password".into(),
                    kind: VaultFieldKind::Password,
                    sensitive: true,
                    value: Some(secret_value.into()),
                    op_ref: None,
                },
            ],
            document: None,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            agent_readable: None,
        },
    )
    .expect("seed vault entry on throne");

    // Register bidirectional team membership: @Chief (throne) <-> @Kakyuu (temple).
    temple.hosts().team.add(Foreign {
        agent_id: "agent-chief".into(),
        host: id_throne.clone(),
        name: "Chief".into(),
        cli: "antigravity".into(),
        project: temple_project.clone(),
        parent: None,
        role: ForeignRole::Lead,
        status: AgentStatus::Working,
        said: None,
        active_at: Some(epoch_ms()),
        last_heard: Some(epoch_ms()),
        repo: None,
        remote_only: false,
        landed: None,
        landed_head: None,
        branch: None,
        pending: Some("test-lead".into()),
        permission_mode: None,
    });
    temple.names().adopt(
        crate::server::names::Adopted {
            agent_id: "agent-kakyuu",
            name: "Kakyuu",
            project: temple_project.clone(),
            parent: Some("agent-chief"),
            provider: "antigravity",
            reports: true,
            task: None,
        },
        Default::default(),
    );

    throne.names().name_chief("agent-chief", &throne_project);
    throne.hosts().team.add(Foreign {
        agent_id: "agent-kakyuu".into(),
        host: id_temple.clone(),
        name: "Kakyuu".into(),
        cli: "antigravity".into(),
        project: throne_project.clone(),
        parent: Some("agent-chief".into()),
        role: ForeignRole::Worker,
        status: AgentStatus::Working,
        said: None,
        active_at: Some(epoch_ms()),
        last_heard: Some(epoch_ms()),
        repo: None,
        remote_only: false,
        landed: None,
        landed_head: None,
        branch: None,
        // Keep `pending` set so the link-startup `Team { agents: [] }` resync does not prune
        // this synthetic worker before the test exercises `vault.*`.
        pending: Some("test-spawn".into()),
        permission_mode: None,
    });
    throne.names().adopt(
        crate::server::names::Adopted {
            agent_id: "agent-kakyuu",
            name: "Kakyuu",
            project: throne_project.clone(),
            parent: Some("agent-chief"),
            provider: "antigravity",
            reports: true,
            task: None,
        },
        Default::default(),
    );

    // 1. `vault.list` on temple forwards to throne and returns metadata with ZERO plaintext secrets.
    let listed = dispatch_preview(
        &temple,
        HarnessRequest {
            id: "vlist-1".into(),
            project: temple_project.clone(),
            agent_id: Some("agent-kakyuu".into()),
            method: "vault.list".into(),
            params: json!({}),
        },
    )
    .await
    .expect("remote vault.list should return throne's vault entries");
    assert_eq!(listed.get("count").and_then(Value::as_u64), Some(1));
    let listed_json = listed.to_string();
    assert!(
        listed_json.contains(&saved.id),
        "missing entry id: {listed_json}"
    );
    assert!(
        !listed_json.contains(secret_value),
        "plaintext secret leaked over vault.list!"
    );

    // 2. Unauthorized non-team agent on linked host is rejected on throne's vaultCall handler.
    let rogue_err = vault_mesh::call_here(
        &throne,
        &id_temple,
        vault_mesh::VaultCallParams {
            method: "vault.list".into(),
            params: json!({}),
            agent_id: Some("agent-rogue".into()),
            lead_id: None,
            project: temple_project.clone(),
        },
    )
    .await
    .expect_err("non-team agent must be denied vault access");
    assert!(
        rogue_err.to_string().contains("not a team worker"),
        "unexpected error: {rogue_err}"
    );

    // 3. `vault.fill` on temple executes on throne against throne's Browser Home with the
    //    remote worker's scoped browser agent_id, never sending plaintext across the wire.
    let expected_ref = format!("vault:{}.password", saved.id);
    let expected_scoped = remote_browser_agent_id(&id_temple, "agent-kakyuu");
    let fill_window_task = tokio::spawn({
        let throne = throne.clone();
        let expected_ref = expected_ref.clone();
        let expected_scoped = expected_scoped.clone();
        async move {
            while let Some(frame) = throne_frames.recv().await {
                if let Some((call_id, WindowCall::Harness { request })) = decode_window_call(&frame)
                {
                    let req: HarnessRequest =
                        serde_json::from_value(request).expect("harness request");
                    assert_eq!(req.method, "browser.type");
                    assert_eq!(req.agent_id.as_deref(), Some(expected_scoped.as_str()));
                    assert_eq!(
                        req.params.get("text").and_then(Value::as_str),
                        Some(expected_ref.as_str())
                    );
                    // Simulate WebKit on throne calling vaultResolveBrowser locally.
                    let resolved = agent_vault::resolve_for_browser(
                        &throne,
                        VaultResolveBrowserParams {
                            reference: expected_ref.clone(),
                            agent_id: expected_scoped.clone(),
                            domain: "ovhcloud.com".into(),
                            tool: "browser.type".into(),
                            for_upload: false,
                        },
                    )
                    .await
                    .expect("local blind-fill resolution on throne");
                    assert!(matches!(resolved, VaultResolvedBrowser::Text { .. }));
                    throne.window().answer(
                        throne_win_id,
                        call_id,
                        WindowAnswer::Value {
                            value: json!({ "filled": true, "masked": "••••••••" }),
                        },
                    );
                    return;
                }
            }
            panic!("throne never received browser.type from remote vault.fill");
        }
    });

    let filled = dispatch_preview(
        &temple,
        HarnessRequest {
            id: "vfill-1".into(),
            project: temple_project.clone(),
            agent_id: Some("agent-kakyuu".into()),
            method: "vault.fill".into(),
            params: json!({
                "ref": expected_ref,
                "field": "Password",
            }),
        },
    )
    .await
    .expect("remote vault.fill should succeed via throne");
    assert_eq!(filled.get("filled").and_then(Value::as_bool), Some(true));
    assert!(!filled.to_string().contains(secret_value));
    fill_window_task.await.expect("fill window task");

    // Verify audit log recorded `@Kakyuu` (unwrapped from `remote:<tag>:agent-kakyuu`).
    let audit = agent_vault::audit_log(&throne, Default::default()).expect("audit log");
    assert!(
        audit.iter().any(|row| row.actor == "@Kakyuu"),
        "expected @Kakyuu in throne audit log, got: {audit:?}"
    );

    // 4. `vault.request` rejects remote local `filePath`, and opens native card on throne.
    let file_err = dispatch_preview(
        &temple,
        HarnessRequest {
            id: "vreq-file".into(),
            project: temple_project.clone(),
            agent_id: Some("agent-kakyuu".into()),
            method: "vault.request".into(),
            params: json!({
                "category": "documents",
                "title": "KYC PDF",
                "filePath": "/etc/passwd",
                "waitMs": 0,
            }),
        },
    )
    .await
    .expect_err("remote vault.request must reject filePath");
    assert!(
        file_err.contains("filePath cannot be uploaded from a remote host"),
        "unexpected error: {file_err}"
    );

    let req_answer = dispatch_preview(
        &temple,
        HarnessRequest {
            id: "vreq-1".into(),
            project: temple_project,
            agent_id: Some("agent-kakyuu".into()),
            method: "vault.request".into(),
            params: json!({
                "category": "details",
                "title": "OVH KYC ID",
                "fields": ["idNumber"],
                "waitMs": 0,
            }),
        },
    )
    .await
    .expect("remote vault.request should open pending card on throne");
    assert_eq!(
        req_answer.get("status").and_then(Value::as_str),
        Some("pending")
    );

    let throne_requests = agent_vault::requests(&throne, VaultRequestsParams::default());
    assert_eq!(throne_requests.len(), 1);
    assert_eq!(throne_requests[0].agent_id, "agent-kakyuu");
    assert_eq!(throne_requests[0].agent_name, "Kakyuu");
    assert_eq!(throne_requests[0].project, throne_project);

    let temple_requests = agent_vault::requests(&temple, VaultRequestsParams::default());
    assert!(
        temple_requests.is_empty(),
        "temple must not hold local vault card"
    );
}

#[tokio::test]
async fn sticky_headless_tab_pin_survives_desktop_wakeup_and_releases_on_close() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (temple, sanctum, _ep_t, _ep_s, _id_t, id_sanctum, sanctum_win_id, mut sanctum_frames) =
        link_headless_and_browser_home(&dir.path().join("temple"), &dir.path().join("sanctum"))
            .await;

    // Start with sanctum asleep (desktop window closed -> browser_home = false, no "browser" cap)
    // and temple's headless browser ready.
    let mut sleeping = machine::status_here(&sanctum);
    sleeping.browser_home = false;
    sleeping.capabilities.retain(|cap| cap != "browser");
    temple
        .hosts()
        .machines
        .record_status_at(id_sanctum.clone(), sleeping, epoch_ms());
    assert!(remote_desktop_home(&temple).is_none());

    let (headless_conn, mut headless_frames) = ClientConn::inside(&temple, Peer::App);
    let headless_id = headless_conn.id;
    temple.window().register_headless_browser(headless_conn);
    assert!(!temple.window().is_open());
    assert!(temple.window().has_headless_browser());
    assert!(matches!(active(&temple), Some(BrowserHome::LocalHeadless)));

    let temple_for_headless = temple.clone();
    let headless_task = tokio::spawn(async move {
        let mut methods = Vec::new();
        while let Some(frame) = headless_frames.recv().await {
            if let Some((call_id, WindowCall::Harness { request })) = decode_window_call(&frame) {
                let req: HarnessRequest = serde_json::from_value(request).expect("req");
                let method = req.method.clone();
                let value = match method.as_str() {
                    "browser.navigate" => {
                        json!({ "tabId": "tab-h1", "url": "https://example.com" })
                    }
                    "browser.state" => {
                        json!({ "tabId": "tab-h1", "tabs": [{ "tabId": "tab-h1" }] })
                    }
                    "browser.tab.close" => json!({ "closed": "tab-h1", "tabs": [] }),
                    _ => json!({ "ok": true }),
                };
                methods.push(method);
                temple_for_headless.window().answer(
                    headless_id,
                    call_id,
                    WindowAnswer::Value { value },
                );
                if methods.len() == 4 {
                    return methods;
                }
            }
        }
        methods
    });

    let sanctum_for_win = sanctum.clone();
    let desktop_task = tokio::spawn(async move {
        while let Some(frame) = sanctum_frames.recv().await {
            if let Some((call_id, WindowCall::Harness { request })) = decode_window_call(&frame) {
                let req: HarnessRequest = serde_json::from_value(request).expect("req");
                sanctum_for_win.window().answer(
                    sanctum_win_id,
                    call_id,
                    WindowAnswer::Value {
                        value: json!({ "tabId": "tab-mac-1", "routedTo": "sanctum" }),
                    },
                );
                return req.method;
            }
        }
        panic!("desktop sanctum never received post-unpin navigate");
    });

    // 1. Navigate while sanctum is asleep -> routes to LocalHeadless and pins agent + tab-h1.
    let nav1 = dispatch_preview(
        &temple,
        HarnessRequest {
            id: "h-nav-1".into(),
            project: "/tmp".into(),
            agent_id: Some("agent-sticky".into()),
            method: "browser.navigate".into(),
            params: json!({ "url": "https://example.com" }),
        },
    )
    .await
    .expect("headless navigate");
    assert_eq!(nav1.get("tabId").and_then(Value::as_str), Some("tab-h1"));

    // 2. Wake sanctum (desktop Browser Home online).
    temple.hosts().machines.record_status_at(
        id_sanctum.clone(),
        machine::status_here(&sanctum),
        epoch_ms(),
    );
    assert!(remote_desktop_home(&temple).is_some());
    assert_eq!(
        status_json(&temple)
            .get("headlessAvailable")
            .and_then(Value::as_bool),
        Some(true)
    );

    // 3. Follow-up call by pinned agent MUST stay on LocalHeadless (no split-brain).
    let state1 = dispatch_preview(
        &temple,
        HarnessRequest {
            id: "h-state-1".into(),
            project: "/tmp".into(),
            agent_id: Some("agent-sticky".into()),
            method: "browser.state".into(),
            params: json!({ "tabId": "tab-h1" }),
        },
    )
    .await
    .expect("sticky headless state");
    assert_eq!(state1.get("tabId").and_then(Value::as_str), Some("tab-h1"));

    // 4. Explicit `local: true` bypasses awake desktop peer for a fresh agent.
    let local_opt = dispatch_preview(
        &temple,
        HarnessRequest {
            id: "h-local-opt".into(),
            project: "/tmp".into(),
            agent_id: Some("agent-fresh".into()),
            method: "browser.navigate".into(),
            params: json!({ "url": "https://example.org", "local": true }),
        },
    )
    .await
    .expect("explicit local: true navigate");
    assert_eq!(
        local_opt.get("tabId").and_then(Value::as_str),
        Some("tab-h1")
    );

    // 5. Closing the last headless tab unpins agent-sticky.
    dispatch_preview(
        &temple,
        HarnessRequest {
            id: "h-close-1".into(),
            project: "/tmp".into(),
            agent_id: Some("agent-sticky".into()),
            method: "browser.tab.close".into(),
            params: json!({ "tabId": "tab-h1" }),
        },
    )
    .await
    .expect("close headless tab");
    assert!(temple
        .hosts()
        .browser_routes
        .pinned_for(Some("agent-sticky"), Some("tab-h1"))
        .is_none());

    // 6. Next navigate from agent-sticky now routes to awake desktop sanctum.
    let nav2 = dispatch_preview(
        &temple,
        HarnessRequest {
            id: "h-nav-2".into(),
            project: "/tmp".into(),
            agent_id: Some("agent-sticky".into()),
            method: "browser.navigate".into(),
            params: json!({ "url": "https://example.net" }),
        },
    )
    .await
    .expect("post-unpin navigate to sanctum");
    assert_eq!(
        nav2.get("routedTo").and_then(Value::as_str),
        Some("sanctum")
    );

    let headless_methods = headless_task.await.expect("headless task");
    assert_eq!(
        headless_methods,
        vec![
            "browser.navigate",
            "browser.state",
            "browser.navigate",
            "browser.tab.close",
        ]
    );
    assert_eq!(
        desktop_task.await.expect("desktop task"),
        "browser.navigate"
    );
}

#[tokio::test]
async fn org_shed_blocks_browser_and_vault_mesh_and_personal_vault_scope() {
    use crate::server::agent_vault;
    use crate::server::host_mode::{HostMode, ERR_SHED_PERSONAL_SCOPE_FORBIDDEN};
    use crate::server::ServerConfig;
    use sikemux_calls::vault::{
        VaultCategory, VaultFieldInput, VaultFieldKind, VaultResolveBrowserParams,
        VaultResolvedBrowser, VaultScope, VaultSource, VaultUpsertParams,
    };

    let dir = tempfile::tempdir().expect("tempdir");
    let shed_dir = dir.path().join("shed");
    let throne_dir = dir.path().join("throne");

    let ep_shed = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .alpns(vec![LINK_ALPN.to_vec()])
        .bind()
        .await
        .expect("shed endpoint");
    let ep_throne = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .alpns(vec![LINK_ALPN.to_vec()])
        .bind()
        .await
        .expect("throne endpoint");

    sikemux_process::user_environment::stand_ins_only_from_now();
    let shed = Core::built(
        ServerConfig {
            data_dir: Some(shed_dir.clone()),
            host_mode: HostMode::OrgShed,
            shed_org_id: Some("org_acme".into()),
            ..ServerConfig::new(PathBuf::new())
        },
        crate::server::socket::not_listening(),
        0,
    )
    .expect("shed core");
    shed.agent_vault().use_test_key(Some(&shed_dir));
    {
        let primary = shed.servers().primary();
        let mut inner = primary.remote.inner.locked();
        inner.direct_only = true;
        inner.secret = Some(ep_shed.secret_key().clone());
        inner.stored.owner = Some("user_org_admin".into());
        inner.stored.enabled = true;
    }
    let throne = remote_core(&throne_dir, ep_throne.secret_key());
    let id_shed = ep_shed.id().to_string();
    let id_throne = ep_throne.id().to_string();

    // Even if a desktop peer is linked and reports browser_home: true, OrgShed MUST ignore it.
    shed.servers()
        .primary()
        .remote
        .add_link(
            StoredLink {
                id: id_throne.clone(),
                name: "throne".into(),
                platform: "macos".into(),
                kind: Some(HostKind::Laptop),
                addresses: Vec::new(),
                linked_at: 0,
                last_seen: None,
            },
            AdmittedBy::Ticket,
        )
        .expect("link throne");
    throne
        .servers()
        .primary()
        .remote
        .add_link(
            StoredLink {
                id: id_shed.clone(),
                name: "shed".into(),
                platform: "linux".into(),
                kind: Some(HostKind::Server),
                addresses: Vec::new(),
                linked_at: 0,
                last_seen: None,
            },
            AdmittedBy::Ticket,
        )
        .expect("link shed");

    let addr_shed = ep_shed.addr();
    let accept = tokio::spawn({
        let ep_shed = ep_shed.clone();
        async move {
            ep_shed
                .accept()
                .await
                .expect("accept")
                .await
                .expect("conn shed")
        }
    });
    let conn_throne = ep_throne
        .connect(addr_shed, LINK_ALPN)
        .await
        .expect("connect shed");
    let conn_shed = accept.await.expect("join accept");
    adopt(&shed, &id_throne, conn_shed);
    adopt(&throne, &id_shed, conn_throne);

    let (throne_win, _throne_frames) = ClientConn::inside(&throne, Peer::App);
    throne.window().register(throne_win);
    shed.hosts().machines.record_status_at(
        id_throne.clone(),
        machine::status_here(&throne),
        epoch_ms(),
    );

    let (shed_headless, _shed_frames) = ClientConn::inside(&shed, Peer::App);
    shed.window().register_headless_browser(shed_headless);

    assert!(remote_desktop_home(&shed).is_none());
    assert!(remote_headless_home(&shed).is_none());
    assert!(crate::server::hosts::vault_mesh::remote_home_for(&shed, None).is_none());
    assert!(matches!(active(&shed), Some(BrowserHome::LocalHeadless)));

    let target = resolve_target(
        &shed,
        &HarnessRequest {
            id: "shed-nav".into(),
            project: "/tmp".into(),
            agent_id: Some("agent-org".into()),
            method: "browser.navigate".into(),
            params: json!({ "url": "https://portal.acme.internal" }),
        },
    )
    .expect("shed resolves locally");
    assert_eq!(target, BrowserTarget::LocalHeadless);

    // Verify OrgShed rejects creating a Personal entry via the API, and also seed a
    // pre-existing Personal entry directly into the store to verify defense-in-depth filtering
    // in `vault.list`, `vault.fill`, and `resolve_for_browser`.
    let personal_params = VaultUpsertParams {
        id: None,
        scope: VaultScope::Personal,
        category: VaultCategory::Secrets,
        title: "Personal Gmail".into(),
        subtitle: None,
        domains: vec!["gmail.com".into()],
        fields: vec![VaultFieldInput {
            key: "password".into(),
            label: "Password".into(),
            kind: VaultFieldKind::Password,
            sensitive: true,
            value: Some("personal-secret".into()),
            op_ref: None,
        }],
        document: None,
        source: VaultSource::Sikemux,
        delivery_mode: None,
        agent_readable: None,
    };
    let upsert_personal_err = agent_vault::upsert(&shed, personal_params.clone())
        .expect_err("org-shed upsert must reject personal scope");
    assert!(upsert_personal_err
        .message
        .contains(ERR_SHED_PERSONAL_SCOPE_FORBIDDEN));
    let personal = shed
        .agent_vault()
        .store
        .locked()
        .upsert(personal_params, "test-seed")
        .expect("seed pre-existing personal entry directly in store");
    let org_entry = agent_vault::upsert(
        &shed,
        VaultUpsertParams {
            id: None,
            scope: VaultScope::Org {
                org_id: "org_acme".into(),
                org_name: Some("Acme".into()),
            },
            category: VaultCategory::Secrets,
            title: "Acme Staging".into(),
            subtitle: None,
            domains: vec!["staging.acme.internal".into()],
            fields: vec![VaultFieldInput {
                key: "password".into(),
                label: "Password".into(),
                kind: VaultFieldKind::Password,
                sensitive: true,
                value: Some("org-secret".into()),
                op_ref: None,
            }],
            document: None,
            source: VaultSource::Sikemux,
            delivery_mode: None,
            agent_readable: None,
        },
    )
    .expect("save org entry");

    // 1. `vault.list` in OrgShed hides Personal entries and returns only Org entries.
    let listed = dispatch_preview(
        &shed,
        HarnessRequest {
            id: "shed-vlist".into(),
            project: "/tmp".into(),
            agent_id: Some("agent-org".into()),
            method: "vault.list".into(),
            params: json!({}),
        },
    )
    .await
    .expect("shed vault.list");
    assert_eq!(listed.get("count").and_then(Value::as_u64), Some(1));
    assert!(!listed.to_string().contains(&personal.id));
    assert!(listed.to_string().contains(&org_entry.id));

    // 2. `vault.fill` and `resolve_for_browser` refuse Personal entries with ERR_SHED_PERSONAL_SCOPE_FORBIDDEN.
    let fill_err = dispatch_preview(
        &shed,
        HarnessRequest {
            id: "shed-vfill-personal".into(),
            project: "/tmp".into(),
            agent_id: Some("agent-org".into()),
            method: "vault.fill".into(),
            params: json!({
                "ref": format!("vault:{}.password", personal.id),
                "field": "Password",
            }),
        },
    )
    .await
    .expect_err("personal vault.fill must be rejected on OrgShed");
    assert!(
        fill_err.contains(ERR_SHED_PERSONAL_SCOPE_FORBIDDEN),
        "unexpected error: {fill_err}"
    );

    let resolve_personal_err = agent_vault::resolve_for_browser(
        &shed,
        VaultResolveBrowserParams {
            reference: format!("vault:{}.password", personal.id),
            agent_id: "agent-org".into(),
            domain: "gmail.com".into(),
            tool: "browser.type".into(),
            for_upload: false,
        },
    )
    .await
    .expect_err("personal resolve_for_browser must be rejected on OrgShed");
    assert!(resolve_personal_err
        .message
        .contains(ERR_SHED_PERSONAL_SCOPE_FORBIDDEN));

    let resolve_org_ok = agent_vault::resolve_for_browser(
        &shed,
        VaultResolveBrowserParams {
            reference: format!("vault:{}.password", org_entry.id),
            agent_id: "agent-org".into(),
            domain: "staging.acme.internal".into(),
            tool: "browser.type".into(),
            for_upload: false,
        },
    )
    .await
    .expect("org entry resolve_for_browser should succeed on OrgShed");
    assert!(matches!(resolve_org_ok, VaultResolvedBrowser::Text { .. }));
}

#[tokio::test]
async fn headless_linux_peer_fallback_serves_remote_browser_and_takeover_pin() {
    let dir = tempfile::tempdir().expect("tempdir");
    let temple_dir = dir.path().join("temple");
    let monolith_dir = dir.path().join("monolith");

    let ep_temple = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .alpns(vec![LINK_ALPN.to_vec()])
        .bind()
        .await
        .expect("temple ep");
    let ep_monolith = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .alpns(vec![LINK_ALPN.to_vec()])
        .bind()
        .await
        .expect("monolith ep");

    let temple = remote_core(&temple_dir, ep_temple.secret_key());
    let monolith = remote_core(&monolith_dir, ep_monolith.secret_key());
    let id_temple = ep_temple.id().to_string();
    let id_monolith = ep_monolith.id().to_string();

    temple
        .servers()
        .primary()
        .remote
        .add_link(
            StoredLink {
                id: id_monolith.clone(),
                name: "monolith".into(),
                platform: "linux".into(),
                kind: Some(HostKind::Server),
                addresses: Vec::new(),
                linked_at: 0,
                last_seen: None,
            },
            AdmittedBy::Ticket,
        )
        .expect("link monolith");
    monolith
        .servers()
        .primary()
        .remote
        .add_link(
            StoredLink {
                id: id_temple.clone(),
                name: "temple".into(),
                platform: "linux".into(),
                kind: Some(HostKind::Server),
                addresses: Vec::new(),
                linked_at: 0,
                last_seen: None,
            },
            AdmittedBy::Ticket,
        )
        .expect("link temple");

    let addr_temple = ep_temple.addr();
    let accept = tokio::spawn({
        let ep_temple = ep_temple.clone();
        async move {
            ep_temple
                .accept()
                .await
                .expect("accept")
                .await
                .expect("conn temple")
        }
    });
    let conn_monolith = ep_monolith
        .connect(addr_temple, LINK_ALPN)
        .await
        .expect("connect temple");
    let conn_temple = accept.await.expect("join accept");
    adopt(&temple, &id_monolith, conn_temple);
    adopt(&monolith, &id_temple, conn_monolith);

    // Neither host has a desktop window; only monolith has headless browserd registered.
    let (mono_headless, mut mono_frames) = ClientConn::inside(&monolith, Peer::App);
    let mono_headless_id = mono_headless.id;
    monolith.window().register_headless_browser(mono_headless);
    assert!(!monolith.window().is_open());
    assert!(!temple.window().is_open());

    let mono_status = machine::status_here(&monolith);
    assert!(!mono_status.browser_home);
    assert!(mono_status.browser_headless);
    temple
        .hosts()
        .machines
        .record_status_at(id_monolith.clone(), mono_status, epoch_ms());

    assert!(remote_desktop_home(&temple).is_none());
    assert!(matches!(
        active(&temple),
        Some(BrowserHome::RemoteHeadless { .. })
    ));
    assert_eq!(
        status_json(&temple).get("mode").and_then(Value::as_str),
        Some("remote-headless")
    );

    let expected_scoped = remote_browser_agent_id(&id_temple, "agent-okina");
    let monolith_task = tokio::spawn({
        let monolith = monolith.clone();
        let expected_scoped = expected_scoped.clone();
        async move {
            let mut seen = Vec::new();
            while let Some(frame) = mono_frames.recv().await {
                if let Some((call_id, WindowCall::Harness { request })) = decode_window_call(&frame)
                {
                    let req: HarnessRequest = serde_json::from_value(request).expect("req");
                    assert_eq!(req.agent_id.as_deref(), Some(expected_scoped.as_str()));
                    let value = match req.method.as_str() {
                        "browser.navigate" => {
                            json!({ "tabId": "tab-m1", "url": "https://example.com" })
                        }
                        "browser.takeover.pin" => {
                            let allowed = req
                                .params
                                .get("allowedAgents")
                                .and_then(Value::as_array)
                                .expect("allowedAgents");
                            assert!(allowed
                                .iter()
                                .any(|v| v.as_str() == Some(expected_scoped.as_str())));
                            json!({
                                "tab": {
                                    "tabId": "tab-m1",
                                    "url": "https://example.com/captcha",
                                    "title": "Verify",
                                    "agentId": expected_scoped,
                                }
                            })
                        }
                        _ => json!({ "ok": true }),
                    };
                    seen.push(req.method);
                    monolith.window().answer(
                        mono_headless_id,
                        call_id,
                        WindowAnswer::Value { value },
                    );
                    if seen.len() == 2 {
                        return seen;
                    }
                }
            }
            seen
        }
    });

    // 1. Navigate from temple falls back to monolith's headless browser (Rule 6).
    let nav = dispatch_preview(
        &temple,
        HarnessRequest {
            id: "peer-h-nav".into(),
            project: "/tmp".into(),
            agent_id: Some("agent-okina".into()),
            method: "browser.navigate".into(),
            params: json!({ "url": "https://example.com" }),
        },
    )
    .await
    .expect("peer headless navigate");
    assert_eq!(nav.get("tabId").and_then(Value::as_str), Some("tab-m1"));

    // 2. Takeover pin via forward_browser_to scopes allowedAgents and unwraps tab.agentId.
    let pinned = forward_browser_to(
        &temple,
        &id_monolith,
        "monolith",
        HarnessRequest {
            id: "peer-h-pin".into(),
            project: "/tmp".into(),
            agent_id: Some("agent-okina".into()),
            method: "browser.takeover.pin".into(),
            params: json!({
                "tabId": "tab-m1",
                "allowedAgents": ["agent-okina"],
            }),
        },
    )
    .await
    .expect("peer takeover pin");
    assert_eq!(
        pinned
            .get("tab")
            .and_then(|t| t.get("agentId"))
            .and_then(Value::as_str),
        Some("agent-okina")
    );
    assert_eq!(
        monolith_task.await.expect("monolith task"),
        vec!["browser.navigate", "browser.takeover.pin"]
    );
}
