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
        let mut inner = core.remote().inner.locked();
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
        .remote()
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
        .remote()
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
