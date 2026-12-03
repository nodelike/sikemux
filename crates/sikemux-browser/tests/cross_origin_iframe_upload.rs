//! Reproduces the bug where `browser_upload` at `{x, y}` inside a cross-origin iframe
//! opened the native file chooser and uploaded the file cleanly, yet returned a false-negative
//! `"a file chooser took the files, but no file input on the page changed"` error (and dropped
//! any staged Vault file before async reads completed).
#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a failing test helper is meant to panic"
)]

const TEST: &str = "cross_origin_iframe_upload_succeeds_without_false_negative";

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

    const PAN_BYTES: &[u8] = b"%PDF-1.4\nCROSS-ORIGIN-IFRAME-PAN-BYTES\n%%EOF";
    const SAME_ORIGIN_BYTES: &[u8] = b"%PDF-1.4\nSAME-ORIGIN-IFRAME-BYTES\n%%EOF";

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

    let uploaded_bodies: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::default();

    // Cross-origin iframe server (distinct port => distinct origin).
    let iframe_listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind iframe");
    let iframe_port = iframe_listener.local_addr().expect("iframe addr").port();
    let iframe_uploads = Arc::clone(&uploaded_bodies);
    std::thread::spawn(move || {
        let iframe_html = r#"<!doctype html>
<html>
<body style="margin:0;padding:0">
  <div style="position:fixed;left:0;top:0;width:300px;height:100px">
    <input id="idv-file" type="file" style="display:none" />
    <button id="upload-btn" type="button" style="width:300px;height:100px;display:block">Upload PAN</button>
  </div>
  <div id="empty-zone" style="position:fixed;left:0;top:110px;width:300px;height:90px">No chooser here</div>
  <script>
    const input = document.getElementById("idv-file");
    document.getElementById("upload-btn").addEventListener("click", () => input.click());
    input.addEventListener("change", (ev) => {
      const file = ev.target.files && ev.target.files[0];
      if (!file) return;
      setTimeout(async () => {
        await fetch("/upload/cross-origin", { method: "PUT", body: file });
      }, 250);
    });
  </script>
</body>
</html>"#;
        while let Ok((mut stream, _)) = iframe_listener.accept() {
            let Some((method, path, body)) = read_request(&mut stream) else {
                continue;
            };
            let reply = if method == "GET" && path == "/iframe" {
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    iframe_html.len(),
                    iframe_html
                )
            } else if method == "PUT" && path == "/upload/cross-origin" {
                iframe_uploads
                    .lock()
                    .expect("lock")
                    .insert("cross-origin".to_owned(), body);
                "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_owned()
            } else {
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_owned()
            };
            let _ = stream.write_all(reply.as_bytes());
        }
    });

    // Parent page server (also serves a same-origin iframe).
    let parent_listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind parent");
    let parent_port = parent_listener.local_addr().expect("parent addr").port();
    let parent_uploads = Arc::clone(&uploaded_bodies);
    std::thread::spawn(move || {
        let parent_html = format!(
            r#"<!doctype html>
<html>
<body style="margin:0;padding:0">
  <iframe id="payments" src="http://127.0.0.1:{iframe_port}/iframe" style="position:fixed;left:40px;top:40px;width:300px;height:200px;border:0"></iframe>
  <iframe id="same-origin" src="/same-origin" style="position:fixed;left:40px;top:260px;width:300px;height:100px;border:0"></iframe>
</body>
</html>"#
        );
        let same_origin_html = r#"<!doctype html>
<html>
<body style="margin:0;padding:0">
  <input id="inner-file" type="file" style="display:none" />
  <button id="same-btn" type="button" style="width:300px;height:100px;display:block">Same-origin upload</button>
  <script>
    const input = document.getElementById("inner-file");
    document.getElementById("same-btn").addEventListener("click", () => input.click());
    input.addEventListener("change", async (ev) => {
      const file = ev.target.files && ev.target.files[0];
      if (!file) return;
      await fetch("/upload/same-origin", { method: "PUT", body: file });
    });
  </script>
</body>
</html>"#;
        while let Ok((mut stream, _)) = parent_listener.accept() {
            let Some((method, path, body)) = read_request(&mut stream) else {
                continue;
            };
            let reply = if method == "GET" && path == "/" {
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    parent_html.len(),
                    parent_html
                )
            } else if method == "GET" && path == "/same-origin" {
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    same_origin_html.len(),
                    same_origin_html
                )
            } else if method == "PUT" && path == "/upload/same-origin" {
                parent_uploads
                    .lock()
                    .expect("lock")
                    .insert("same-origin".to_owned(), body);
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

    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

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
                agent_id: Some("agent-idv".into()),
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
                sikemux_browser::tools::execute_with_vault(&mgr, &req, Some(&vault))
            } else {
                sikemux_browser::tools::execute(&mgr, &req)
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

    let nav = run_tool(
        &manager,
        "browser.navigate",
        json!({ "url": format!("http://127.0.0.1:{parent_port}/") }),
        None,
    )
    .expect("navigate to parent");
    let tab_id = nav
        .get("tabId")
        .and_then(Value::as_str)
        .expect("tabId")
        .to_owned();

    // Give both iframes a moment to finish loading.
    spin(&|| false, Duration::from_millis(300));

    // 1. Clicking upload button inside cross-origin iframe at {x, y} succeeds cleanly
    //    and retains the staged Vault file for the iframe's delayed async PUT.
    let pan_staged = stage_private(staging_root.path(), "nonce-idv", "pan-card.pdf", PAN_BYTES);
    let res = run_tool(
        &manager,
        "browser.upload",
        json!({
            "tabId": tab_id,
            "x": 120,
            "y": 90,
            "paths": ["vault:vlt_pan"]
        }),
        Some((pan_staged.clone(), "pan-card.pdf".to_owned())),
    )
    .expect("cross-origin iframe browser.upload must not false-negative");
    assert_eq!(res.get("blindUploaded"), Some(&json!(true)));
    assert_eq!(res.get("crossOriginFrame"), Some(&json!(true)));
    assert_eq!(res.get("uploaded"), Some(&json!(["pan-card.pdf"])));
    assert!(
        res.get("note")
            .and_then(Value::as_str)
            .is_some_and(|n| n.contains("cross-origin frame")),
        "expected explanatory note on cross-origin upload: {res}"
    );
    let res_json = serde_json::to_string(&res).expect("serialize");
    assert!(!res_json.contains(&pan_staged.display().to_string()));
    assert!(!res_json.contains("CROSS-ORIGIN-IFRAME-PAN-BYTES"));
    assert!(
        pan_staged.is_file(),
        "staged file must stay on disk for delayed async reads in the cross-origin iframe"
    );
    assert!(
        spin(
            &|| uploaded_bodies
                .lock()
                .expect("lock")
                .contains_key("cross-origin"),
            Duration::from_secs(5)
        ),
        "cross-origin iframe async PUT did not complete"
    );
    assert_eq!(
        uploaded_bodies
            .lock()
            .expect("lock")
            .get("cross-origin")
            .map(Vec::as_slice),
        Some(PAN_BYTES)
    );

    // 2. Clicking a non-file area inside the cross-origin iframe still fails and cleans up staging.
    let miss_staged = stage_private(staging_root.path(), "nonce-miss", "miss.pdf", b"miss");
    let miss_dir = miss_staged.parent().expect("miss dir").to_path_buf();
    let miss_err = run_tool(
        &manager,
        "browser.upload",
        json!({
            "tabId": tab_id,
            "x": 120,
            "y": 200,
            "paths": ["vault:vlt_miss"]
        }),
        Some((miss_staged.clone(), "miss.pdf".to_owned())),
    );
    assert!(
        miss_err.is_err(),
        "clicking empty space in cross-origin iframe must fail"
    );
    assert!(
        !miss_staged.exists() && !miss_dir.exists(),
        "failed cross-origin upload leaked staged file"
    );

    // 3. Same-origin iframe upload is verified via DOM change listener (not marked crossOriginFrame).
    let same_staged = stage_private(
        staging_root.path(),
        "nonce-same",
        "same.pdf",
        SAME_ORIGIN_BYTES,
    );
    let same_res = run_tool(
        &manager,
        "browser.upload",
        json!({
            "tabId": tab_id,
            "x": 120,
            "y": 300,
            "paths": ["vault:vlt_same"]
        }),
        Some((same_staged.clone(), "same.pdf".to_owned())),
    )
    .expect("same-origin iframe browser.upload must succeed");
    assert_eq!(same_res.get("crossOriginFrame"), None);
    assert!(
        spin(
            &|| uploaded_bodies
                .lock()
                .expect("lock")
                .contains_key("same-origin"),
            Duration::from_secs(5)
        ),
        "same-origin iframe PUT did not complete"
    );
    assert_eq!(
        uploaded_bodies
            .lock()
            .expect("lock")
            .get("same-origin")
            .map(Vec::as_slice),
        Some(SAME_ORIGIN_BYTES)
    );

    manager.close_tab("agent-idv", &tab_id).expect("close tab");
    println!("test {TEST} ... ok");
}

#[cfg(not(target_os = "macos"))]
fn main() {
    if listing() {
        return;
    }
    println!("test {TEST} ... ok");
}
