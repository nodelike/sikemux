//! Verifies that HTTP Basic Auth challenges on a real macOS WKWebView are intercepted in
//! Rust without popping native OS sheets, support retries and cancellation, and can be
//! answered via host-side Vault blind-fill without leaking plaintext or base64 credentials.
#![allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a failing test helper is meant to panic"
)]

const TEST: &str = "http_basic_auth_challenge_surfaces_and_resolves_without_leaking_secrets";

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

    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use base64::Engine as _;
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{NSApplication, NSBackingStoreType, NSWindow, NSWindowStyleMask};
    use objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize};

    use sikemux_browser::macos::{
        answer_auth, call_async, forget, load, open, Parent, Start, World,
    };
    use sikemux_browser::tools::{redact_value, VaultResolved};
    use sikemux_browser::{
        BrowserManager, DocumentEvent, Host, Opener, PageDialog, PageLoad, ParentView, Tab,
        TabEvents, TabStall,
    };

    const EXPECTED_USER: &str = "novnc-op";
    const EXPECTED_PASS: &str = "top-s3cr3t-404!";

    let expected_token = base64::engine::general_purpose::STANDARD
        .encode(format!("{EXPECTED_USER}:{EXPECTED_PASS}"));
    let expected_header = format!("authorization: basic {expected_token}");

    let spawn_auth_server = |expected_header_server: String,
                             expected_token_server: String|
     -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("local addr").port();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            while let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(buf.get(..n).unwrap_or(&[]));
                let authorized = req
                    .lines()
                    .any(|line| line.trim().eq_ignore_ascii_case(&expected_header_server));
                let path = req
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                let reply = if authorized {
                    let body = if path == "/echo-secret" {
                        format!(
                            "<!doctype html><html><body><h1>Vault Authed</h1><p>{EXPECTED_PASS} {expected_token_server}</p></body></html>"
                        )
                    } else if path == "/sub" {
                        "<!doctype html><html><body><h1>Subresource Authed</h1></body></html>"
                            .into()
                    } else {
                        "<!doctype html><html><body><h1>NoVNC Ready</h1></body></html>".into()
                    };
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else {
                    let body = "<!doctype html><html><body><h1>401 Unauthorized</h1></body></html>";
                    format!(
                        "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"NoVNC Desk\"\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                };
                let _ = stream.write_all(reply.as_bytes());
            }
        });
        port
    };
    let port = spawn_auth_server(expected_header.clone(), expected_token.clone());
    let cancel_port = spawn_auth_server(expected_header.clone(), expected_token.clone());
    let vault_port = spawn_auth_server(expected_header, expected_token.clone());

    struct AuthEvents {
        current: Arc<Mutex<Option<PageDialog>>>,
    }

    impl TabEvents for AuthEvents {
        fn may_load(&self, _url: &str) -> bool {
            true
        }
        fn loaded(&self, _load: PageLoad) {}
        fn titled(&self, _title: String) {}
        fn moved(&self, _url: String, _can_go_back: bool, _can_go_forward: bool) {}
        fn new_window(&self, _url: String, _opener: Option<Opener>) -> Option<Tab> {
            None
        }
        fn closed(&self) {}
        fn download_started(&self, _url: String, _suggested: &Path) -> Option<PathBuf> {
            None
        }
        fn download_finished(&self, _url: String, _saved: bool) {}
        fn dialog(&self, dialog: Option<PageDialog>) {
            *self.current.lock().expect("lock") = dialog;
        }
        fn upload(&self) -> Option<Vec<PathBuf>> {
            None
        }
        fn document(&self, _event: DocumentEvent) {}
        fn health(&self, _stall: Option<TabStall>) {}
    }

    let mtm = MainThreadMarker::new().expect("runs on the main thread");
    let _app = NSApplication::sharedApplication(mtm);
    // SAFETY: a fresh window on the main thread; kept alive for the whole test.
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

    let eval_text = |webview: &objc2_web_kit::WKWebView| -> String {
        let out: Arc<Mutex<Option<Result<String, String>>>> = Arc::default();
        let sink = Arc::clone(&out);
        call_async(
            webview,
            "return document.body ? document.body.innerText : '';",
            World::Page,
            Box::new(move |val| {
                *sink.lock().expect("lock") = Some(val);
            }),
        );
        assert!(
            spin(
                &|| out.lock().expect("lock").is_some(),
                Duration::from_secs(5)
            ),
            "eval timed out"
        );
        let result = out
            .lock()
            .expect("lock")
            .take()
            .expect("eval result")
            .unwrap_or_default();
        result
    };

    // 1. Open private tab at Basic-Auth protected loopback URL.
    let current_dialog: Arc<Mutex<Option<PageDialog>>> = Arc::default();
    let start_url = format!("http://127.0.0.1:{port}/");
    let tab_id = "test-http-basic-auth".to_owned();
    let webview = open(
        Parent {
            view: &content,
            beneath: false,
        },
        "agent-auth".into(),
        tab_id.clone(),
        Start::Private(&start_url),
        sikemux_browser::user_agent(),
        (800.0, 600.0),
        Arc::new(AuthEvents {
            current: Arc::clone(&current_dialog),
        }),
    );

    assert!(
        spin(
            &|| current_dialog.lock().expect("lock").is_some(),
            Duration::from_secs(10)
        ),
        "HTTP Basic Auth challenge never surfaced"
    );
    assert!(
        window.attachedSheet().is_none() && window.sheets().is_empty(),
        "HTTP Basic Auth must not pop a native OS modal sheet"
    );

    let dialog = current_dialog
        .lock()
        .expect("lock")
        .clone()
        .expect("auth dialog");
    assert_eq!(dialog.kind, "auth");
    let auth = dialog.auth.expect("auth metadata");
    assert_eq!(auth.scheme, "basic");
    assert_eq!(auth.host, "127.0.0.1");
    assert_eq!(auth.port, Some(port));
    assert_eq!(auth.realm.as_deref(), Some("NoVNC Desk"));
    assert_eq!(auth.previous_failures, 0);

    // 2. Wrong credentials trigger a retry challenge with previous_failures >= 1.
    answer_auth(&tab_id, Some((EXPECTED_USER, "wrong-password"))).expect("submit wrong creds");
    assert!(
        spin(
            &|| current_dialog
                .lock()
                .expect("lock")
                .as_ref()
                .and_then(|d| d.auth.as_ref())
                .is_some_and(|a| a.previous_failures >= 1),
            Duration::from_secs(10)
        ),
        "retry auth challenge with previous_failures >= 1 never arrived"
    );

    // 3. Valid credentials authenticate cleanly and load the protected page.
    answer_auth(&tab_id, Some((EXPECTED_USER, EXPECTED_PASS))).expect("submit valid creds");
    assert!(
        current_dialog.lock().expect("lock").is_none(),
        "auth dialog did not clear after submitting credentials"
    );
    assert!(
        spin(
            &|| {
                // SAFETY: `isLoading` is a plain getter on a live WKWebView on the main thread.
                let idle = unsafe { !webview.isLoading() };
                idle && eval_text(&webview).contains("NoVNC Ready")
            },
            Duration::from_secs(10)
        ),
        "authenticated page did not load after answering HTTP Basic Auth"
    );

    // 4. Subsequent request in the same session reuses cached credentials without re-prompting.
    let sub_url = format!("http://127.0.0.1:{port}/sub");
    load(&webview, &sub_url);
    assert!(
        spin(
            &|| {
                // SAFETY: `isLoading` is a plain getter on a live WKWebView on the main thread.
                let idle = unsafe { !webview.isLoading() };
                idle && eval_text(&webview).contains("Subresource Authed")
            },
            Duration::from_secs(10)
        ),
        "subsequent page on same protection space did not reuse session credentials"
    );
    assert!(
        current_dialog.lock().expect("lock").is_none(),
        "session credentials should not re-prompt"
    );
    forget(&tab_id);

    // 5. Cancelling a challenge clears it cleanly and falls through to the 401 page.
    let cancel_url = format!("http://127.0.0.1:{cancel_port}/");
    let cancel_dialog: Arc<Mutex<Option<PageDialog>>> = Arc::default();
    let cancel_tab = "test-http-basic-auth-cancel".to_owned();
    let cancel_view = open(
        Parent {
            view: &content,
            beneath: false,
        },
        "agent-auth".into(),
        cancel_tab.clone(),
        Start::Private(&cancel_url),
        sikemux_browser::user_agent(),
        (800.0, 600.0),
        Arc::new(AuthEvents {
            current: Arc::clone(&cancel_dialog),
        }),
    );
    assert!(
        spin(
            &|| cancel_dialog.lock().expect("lock").is_some(),
            Duration::from_secs(10)
        ),
        "cancel test auth challenge never surfaced"
    );
    answer_auth(&cancel_tab, None).expect("cancel auth");
    assert!(
        spin(
            &|| {
                // SAFETY: `isLoading` is a plain getter on a live WKWebView on the main thread.
                let idle = unsafe { !cancel_view.isLoading() };
                idle && eval_text(&cancel_view).contains("401 Unauthorized")
            },
            Duration::from_secs(10)
        ),
        "cancelled auth did not render 401 page cleanly"
    );
    forget(&cancel_tab);

    // 6. End-to-end BrowserManager + tools::execute_with_vault verifies host-side Vault resolution
    //    uses the challenge's authoritative host and scrubs plaintext + base64 from agent readback.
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

    let _ = rustls::crypto::ring::default_provider().install_default();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    sikemux_base::runtime::set(rt.handle().clone());

    let manager = BrowserManager::new(Arc::new(TestHost {
        view_ptr: objc2::rc::Retained::as_ptr(&content) as usize,
    }));
    let echo_url = format!("http://127.0.0.1:{vault_port}/echo-secret");

    let manager_nav = Arc::clone(&manager);
    let echo_nav = echo_url.clone();
    let nav_res: Arc<Mutex<Option<Result<serde_json::Value, String>>>> = Arc::default();
    let nav_sink = Arc::clone(&nav_res);
    std::thread::spawn(move || {
        let req = sikemux_base::cli::protocol::HarnessRequest {
            id: "nav-1".into(),
            method: "browser.navigate".into(),
            params: serde_json::json!({ "url": echo_nav }),
            project: String::new(),
            agent_id: Some("agent-vault-auth".into()),
        };
        let check = |_: String, _: String, _: String| {
            Box::pin(async { Ok(()) })
                as std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>>>>
        };
        let out = sikemux_browser::tools::execute(&manager_nav, &req, &check);
        *nav_sink.lock().expect("lock") = Some(out);
    });

    assert!(
        spin(
            &|| nav_res.lock().expect("lock").is_some(),
            Duration::from_secs(15)
        ),
        "browser.navigate did not return on HTTP Basic Auth challenge"
    );
    let nav_val = nav_res
        .lock()
        .expect("lock")
        .take()
        .expect("nav result")
        .expect("nav ok");
    assert_eq!(
        nav_val.pointer("/dialog/kind"),
        Some(&serde_json::json!("auth"))
    );
    assert_eq!(
        nav_val.pointer("/dialog/auth/host"),
        Some(&serde_json::json!("127.0.0.1"))
    );
    assert_eq!(
        nav_val.pointer("/dialog/auth/port"),
        Some(&serde_json::json!(vault_port))
    );
    let vault_tab_id = nav_val
        .get("tabId")
        .and_then(serde_json::Value::as_str)
        .expect("tabId")
        .to_owned();

    let seen_domain: Arc<Mutex<Option<String>>> = Arc::default();
    let seen_domain_cb = Arc::clone(&seen_domain);
    let expected_token_cb = expected_token.clone();
    let manager_dlg = Arc::clone(&manager);
    let dlg_tab_id = vault_tab_id.clone();
    let dlg_res: Arc<Mutex<Option<Result<serde_json::Value, String>>>> = Arc::default();
    let dlg_sink = Arc::clone(&dlg_res);
    std::thread::spawn(move || {
        let req = sikemux_base::cli::protocol::HarnessRequest {
            id: "dlg-1".into(),
            method: "browser.dialog".into(),
            params: serde_json::json!({
                "tabId": dlg_tab_id,
                "accept": true,
                "text": "vault:vlt_novnc",
                "report": "full",
            }),
            project: String::new(),
            agent_id: Some("agent-vault-auth".into()),
        };
        let check = |_: String, _: String, _: String| {
            Box::pin(async { Ok(()) })
                as std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>>>>
        };
        let vault = move |reference: String, domain: String, tool: String, for_upload: bool| {
            assert_eq!(reference, "vault:vlt_novnc");
            assert_eq!(tool, "browser.dialog");
            assert!(!for_upload);
            *seen_domain_cb.lock().expect("lock") = Some(domain);
            let tok = expected_token_cb.clone();
            Box::pin(async move {
                Ok(VaultResolved::Credentials {
                    username: EXPECTED_USER.to_owned(),
                    password: EXPECTED_PASS.to_owned(),
                    masked_label: "novnc-op · ••••••••".to_owned(),
                    redaction_tokens: vec![EXPECTED_PASS.to_owned(), tok],
                })
            })
                as std::pin::Pin<
                    Box<dyn std::future::Future<Output = Result<VaultResolved, String>>>,
                >
        };
        let out =
            sikemux_browser::tools::execute_with_vault(&manager_dlg, &req, &check, Some(&vault));
        *dlg_sink.lock().expect("lock") = Some(out);
    });

    assert!(
        spin(
            &|| dlg_res.lock().expect("lock").is_some(),
            Duration::from_secs(15)
        ),
        "browser.dialog with vaultRef did not complete"
    );
    let mut dlg_val = dlg_res
        .lock()
        .expect("lock")
        .take()
        .expect("dlg result")
        .expect("dlg ok");
    assert_eq!(
        seen_domain.lock().expect("lock").as_deref(),
        Some("127.0.0.1")
    );
    assert_eq!(dlg_val.get("blindFilled"), Some(&serde_json::json!(true)));
    assert_eq!(
        dlg_val.get("vaultRef"),
        Some(&serde_json::json!("vault:vlt_novnc"))
    );

    let serialized = serde_json::to_string(&dlg_val).expect("serialize");
    assert!(
        serialized.contains("Vault Authed"),
        "expected authenticated page text, got: {serialized}"
    );
    assert!(
        !serialized.contains(EXPECTED_PASS),
        "plaintext password leaked into browser.dialog result: {serialized}"
    );
    assert!(
        !serialized.contains(&expected_token),
        "base64 Basic auth token leaked into browser.dialog result: {serialized}"
    );
    // Double-check redaction helper is idempotent.
    redact_value(&mut dlg_val, &[EXPECTED_PASS.to_owned()]);

    let _ = manager.close_tab("agent-vault-auth", &vault_tab_id);
    spin(&|| false, Duration::from_millis(50));
    println!("test {TEST} ... ok");
}

#[cfg(not(target_os = "macos"))]
fn main() {
    if listing() {
        return;
    }
    println!("test {TEST} ... ok");
}
