//! Reproduces the bug where blind-uploading a Vault privateTempFile via `browser_upload`
//! or `browser_drive` (`tab.upload`) hung on sites that read and stream the chosen `File`
//! asynchronously after the input's `change` event (e.g. fetching a presigned URL and
//! running `PUT` ~300ms later). Verifies both paths succeed without leaking paths or bytes
//! and clean up staged files on error, top-level navigation, and tab close.
#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a failing test helper is meant to panic"
)]

const TEST: &str = "vault_blind_upload_survives_delayed_async_read_and_cleans_up";

fn listing() -> bool {
    let args: Vec<String> = std::env::args().collect();
    if !args.iter().any(|arg| arg == "--list") {
        return false;
    }
    if cfg!(target_os = "macos") && !args.iter().any(|arg| arg == "--ignored") {
        println!("{TEST}: test");
    }
    true
}

#[cfg(target_os = "macos")]
fn main() {
    if listing() {
        return;
    }

    use std::collections::HashMap;
    use std::io::{Read, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{NSApplication, NSBackingStoreType, NSWindow, NSWindowStyleMask};
    use objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize};
    use serde_json::{json, Value};

    use sikemux_browser::tools::VaultResolved;
    use sikemux_browser::{BrowserManager, Host, ParentView};

    const PAN_BYTES: &[u8] = b"%PDF-1.4\nSECRET-PAN-DOCUMENT-BYTES-9876543210\n%%EOF";
    const PASSPORT_BYTES: &[u8] = b"%PDF-1.4\nSECRET-PASSPORT-DOCUMENT-BYTES-1234567890\n%%EOF";

    let uploaded_bodies: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::default();
    let uploaded_server = Arc::clone(&uploaded_bodies);

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("local addr").port();
    std::thread::spawn(move || {
        fn read_request(stream: &mut std::net::TcpStream) -> Option<(String, String, Vec<u8>)> {
            let mut raw = Vec::new();
            let mut chunk = [0u8; 4096];
            let header_end = loop {
                let n = stream.read(&mut chunk).ok()?;
                if n == 0 {
                    return None;
                }
                raw.extend_from_slice(chunk.get(..n)?);
                if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            };
            let head = String::from_utf8_lossy(raw.get(..header_end)?).into_owned();
            let first = head.lines().next()?;
            let mut parts = first.split_whitespace();
            let method = parts.next()?.to_owned();
            let path = parts.next()?.to_owned();
            let content_len: usize = head
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse().ok())
                        .flatten()
                })
                .unwrap_or(0);
            let mut body = raw.get(header_end..)?.to_vec();
            while body.len() < content_len {
                let n = stream.read(&mut chunk).ok()?;
                if n == 0 {
                    break;
                }
                body.extend_from_slice(chunk.get(..n)?);
            }
            body.truncate(content_len);
            Some((method, path, body))
        }

        let html = r#"<!doctype html>
<html>
<body>
  <input id="pan" type="file" />
  <input id="passport" type="file" />
  <button id="plain-btn" type="button">Not a file input</button>
  <div id="status">idle</div>
  <script>
    function wire(id, kind) {
      document.getElementById(id).addEventListener("change", (ev) => {
        const file = ev.target.files && ev.target.files[0];
        if (!file) return;
        setTimeout(async () => {
          try {
            const presign = await fetch("/presign?kind=" + kind).then((r) => r.json());
            const res = await fetch(presign.url, { method: "PUT", body: file });
            document.getElementById("status").textContent = kind + ":" + res.status;
          } catch (err) {
            document.getElementById("status").textContent = kind + ":error:" + err;
          }
        }, 350);
      });
    }
    wire("pan", "pan");
    wire("passport", "passport");
  </script>
</body>
</html>"#;

        while let Ok((mut stream, _)) = listener.accept() {
            let Some((method, path, body)) = read_request(&mut stream) else {
                continue;
            };
            let reply = if method == "GET" && path == "/" {
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    html.len(),
                    html
                )
            } else if method == "GET" && path == "/next" {
                let next = "<!doctype html><html><body><h1>Done</h1></body></html>";
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    next.len(),
                    next
                )
            } else if method == "GET" && path.starts_with("/presign?kind=") {
                let kind = path.trim_start_matches("/presign?kind=");
                let payload = format!(r#"{{"url":"/upload/{kind}"}}"#);
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    payload.len(),
                    payload
                )
            } else if method == "PUT" && path.starts_with("/upload/") {
                let kind = path.trim_start_matches("/upload/").to_owned();
                uploaded_server.lock().expect("lock").insert(kind, body);
                "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_owned()
            } else {
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_owned()
            };
            let _ = stream.write_all(reply.as_bytes());
        }
    });

    struct TestHost {
        view_ptr: usize,
    }
    impl Host for TestHost {
        fn window(&self) -> Result<ParentView, String> {
            Ok(ParentView {
                view: self.view_ptr as *mut std::ffi::c_void,
                beneath: false,
                ground: None,
            })
        }
        fn state_dir(&self) -> Option<PathBuf> {
            None
        }
        fn cache_dir(&self) -> Option<PathBuf> {
            None
        }
        fn videos_dir(&self) -> Option<PathBuf> {
            None
        }
        fn tabs_changed(&self) {}
        fn downloaded(&self, _: &sikemux_browser::BrowserDownload) {}
        fn shortcut(&self, _: sikemux_browser::BrowserShortcut) {}
        fn acting(&self, _: &str) {}
    }

    let mtm = MainThreadMarker::new().expect("runs on the main thread");
    let _app = NSApplication::sharedApplication(mtm);
    // SAFETY: a fresh window on the main thread; kept alive to the end and never closed.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(100.0, 100.0), NSSize::new(800.0, 600.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: the window is owned here, so AppKit must not free it on close.
    unsafe { window.setReleasedWhenClosed(false) };
    let content = window.contentView().expect("content view");

    let spin = |until: &dyn Fn() -> bool, limit: Duration| {
        let deadline = Instant::now() + limit;
        while Instant::now() < deadline {
            if until() {
                return true;
            }
            NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.02));
        }
        false
    };

    let _ = rustls::crypto::ring::default_provider().install_default();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    sikemux_base::runtime::set(rt.handle().clone());

    let manager = BrowserManager::new(Arc::new(TestHost {
        view_ptr: objc2::rc::Retained::as_ptr(&content) as usize,
    }));
    let staging_root = tempfile::tempdir().expect("staging tempdir");
    let stage_private = |root: &Path, nonce: &str, name: &str, bytes: &[u8]| -> PathBuf {
        let dir = root.join(nonce);
        std::fs::create_dir_all(&dir).expect("create nonce dir");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("chmod 0700");
        let file = dir.join(name);
        std::fs::write(&file, bytes).expect("write staged doc");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600))
            .expect("chmod 0600");
        file
    };

    let run_tool = |manager: &Arc<BrowserManager>,
                    method: &str,
                    params: Value,
                    vault_file: Option<(PathBuf, String)>|
     -> Result<Value, String> {
        let result: Arc<Mutex<Option<Result<Value, String>>>> = Arc::default();
        let sink = Arc::clone(&result);
        let mgr = Arc::clone(manager);
        let method = method.to_owned();
        std::thread::spawn(move || {
            let req = sikemux_base::cli::protocol::HarnessRequest {
                id: "req".into(),
                method,
                params,
                project: String::new(),
                agent_id: Some("agent-kyc".into()),
            };
            let check = |_: String, _: String, _: String| {
                Box::pin(async { Ok(()) })
                    as std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>>>>
            };
            let out = if let Some((staged_path, display_name)) = vault_file {
                let vault = move |_reference: String,
                                  _domain: String,
                                  _tool: String,
                                  for_upload: bool| {
                    assert!(for_upload);
                    let staged_path = staged_path.clone();
                    let display_name = display_name.clone();
                    Box::pin(async move {
                        Ok(VaultResolved::File {
                            staged_path,
                            display_name,
                        })
                    })
                        as std::pin::Pin<
                            Box<dyn std::future::Future<Output = Result<VaultResolved, String>>>,
                        >
                };
                sikemux_browser::tools::execute_with_vault(&mgr, &req, &check, Some(&vault))
            } else {
                sikemux_browser::tools::execute(&mgr, &req, &check)
            };
            *sink.lock().expect("lock") = Some(out);
        });
        assert!(
            spin(
                &|| result.lock().expect("lock").is_some(),
                Duration::from_secs(20)
            ),
            "browser tool did not return in time"
        );
        let out = result.lock().expect("lock").take().expect("result");
        out
    };

    let form_url = format!("http://127.0.0.1:{port}/");
    let nav = run_tool(
        &manager,
        "browser.navigate",
        json!({ "url": form_url }),
        None,
    )
    .expect("navigate to form");
    let tab_id = nav
        .get("tabId")
        .and_then(Value::as_str)
        .expect("tabId")
        .to_owned();

    // 1. Direct browser_upload with a Vault privateTempFile survives the 350ms async PUT.
    let pan_staged = stage_private(staging_root.path(), "nonce-pan", "pan-card.pdf", PAN_BYTES);
    let pan_dir = pan_staged.parent().expect("pan dir").to_path_buf();
    let pan_res = run_tool(
        &manager,
        "browser.upload",
        json!({ "tabId": tab_id, "selector": "#pan", "paths": ["vault:vlt_pan"] }),
        Some((pan_staged.clone(), "pan-card.pdf".to_owned())),
    )
    .expect("browser.upload pan");
    assert_eq!(pan_res.get("blindUploaded"), Some(&json!(true)));
    let pan_json = serde_json::to_string(&pan_res).expect("serialize");
    assert!(
        !pan_json.contains(&pan_staged.display().to_string()),
        "staged path leaked into browser.upload result: {pan_json}"
    );
    assert!(
        !pan_json.contains("SECRET-PAN-DOCUMENT-BYTES"),
        "document bytes leaked into browser.upload result: {pan_json}"
    );
    assert!(
        pan_staged.is_file(),
        "staged file was unlinked before WebKit's delayed async upload read it"
    );
    assert!(
        spin(
            &|| uploaded_bodies.lock().expect("lock").contains_key("pan"),
            Duration::from_secs(5)
        ),
        "delayed async PUT for PAN card never completed"
    );
    assert_eq!(
        uploaded_bodies
            .lock()
            .expect("lock")
            .get("pan")
            .map(Vec::as_slice),
        Some(PAN_BYTES)
    );

    // 2. browser_drive `tab.upload` shares the same fix and keeps earlier files on the tab alive.
    let passport_staged = stage_private(
        staging_root.path(),
        "nonce-passport",
        "passport.pdf",
        PASSPORT_BYTES,
    );
    let passport_dir = passport_staged
        .parent()
        .expect("passport dir")
        .to_path_buf();
    let drive_res = run_tool(
        &manager,
        "browser.drive",
        json!({
            "tabId": tab_id,
            "script": r##"const tab = browser.tab(); return await tab.upload("#passport", "vault:vlt_passport");"##,
        }),
        Some((passport_staged.clone(), "passport.pdf".to_owned())),
    )
    .expect("browser.drive tab.upload passport");
    let drive_json = serde_json::to_string(&drive_res).expect("serialize drive");
    assert!(
        drive_res.get("error").is_none(),
        "browser.drive script failed: {drive_json}"
    );
    assert!(
        drive_json.contains("\"blindUploaded\":true"),
        "expected blindUploaded in browser.drive result: {drive_json}"
    );
    assert!(
        !drive_json.contains(&passport_staged.display().to_string()),
        "staged path leaked into browser.drive result: {drive_json}"
    );
    assert!(
        pan_staged.is_file(),
        "second upload on same tab must not unlink first upload before form submit"
    );
    assert!(
        spin(
            &|| uploaded_bodies
                .lock()
                .expect("lock")
                .contains_key("passport"),
            Duration::from_secs(5)
        ),
        "delayed async PUT for passport via tab.upload never completed"
    );
    assert_eq!(
        uploaded_bodies
            .lock()
            .expect("lock")
            .get("passport")
            .map(Vec::as_slice),
        Some(PASSPORT_BYTES)
    );

    // 3. Failed upload cleans up its staged file and nonce dir immediately.
    let failed_staged = stage_private(
        staging_root.path(),
        "nonce-fail",
        "bad.pdf",
        b"should-be-deleted",
    );
    let failed_dir = failed_staged.parent().expect("failed dir").to_path_buf();
    let fail_err = run_tool(
        &manager,
        "browser.upload",
        json!({ "tabId": tab_id, "selector": "#plain-btn", "paths": ["vault:vlt_fail"] }),
        Some((failed_staged.clone(), "bad.pdf".to_owned())),
    );
    assert!(fail_err.is_err(), "clicking non-file button must fail");
    assert!(
        !failed_staged.exists() && !failed_dir.exists(),
        "failed upload leaked staged file or nonce dir"
    );

    // 4. Navigating to a new page cleans up both retained staged files and their nonce dirs.
    let next_url = format!("http://127.0.0.1:{port}/next");
    run_tool(
        &manager,
        "browser.navigate",
        json!({ "tabId": tab_id, "url": next_url }),
        None,
    )
    .expect("navigate to /next");
    assert!(
        spin(
            &|| !pan_staged.exists()
                && !pan_dir.exists()
                && !passport_staged.exists()
                && !passport_dir.exists(),
            Duration::from_secs(5)
        ),
        "staged files were not cleaned up after navigating away"
    );

    // 5. Closing a tab cleans up retained staged files immediately.
    run_tool(
        &manager,
        "browser.navigate",
        json!({ "tabId": tab_id, "url": form_url }),
        None,
    )
    .expect("navigate back to form");
    let close_staged = stage_private(
        staging_root.path(),
        "nonce-close",
        "pan-card.pdf",
        PAN_BYTES,
    );
    let close_dir = close_staged.parent().expect("close dir").to_path_buf();
    run_tool(
        &manager,
        "browser.upload",
        json!({ "tabId": tab_id, "selector": "#pan", "paths": ["vault:vlt_pan"] }),
        Some((close_staged.clone(), "pan-card.pdf".to_owned())),
    )
    .expect("upload before tab close");
    assert!(close_staged.is_file());
    manager.close_tab("agent-kyc", &tab_id).expect("close tab");
    assert!(
        !close_staged.exists() && !close_dir.exists(),
        "closing tab did not clean up retained staged file"
    );

    println!("test {TEST} ... ok");
}

#[cfg(not(target_os = "macos"))]
fn main() {
    if listing() {
        return;
    }
    println!("test {TEST} ... ok");
}
