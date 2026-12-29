use super::*;
use crate::{PAGE_SCRIPT, RECORDS_SCRIPT};

#[test]
#[allow(clippy::unwrap_used)]
fn blind_fill_redaction_scrubs_outputs_errors_and_cleans_staged_files() {
    assert!(is_vault_ref("vault:vlt_123.password"));
    assert!(is_vault_ref("  vault:vlt_doc "));
    assert!(!is_vault_ref("regular input"));

    let secrets = vec![
        "4242 4242 4242 4242".to_owned(),
        "4242424242424242".to_owned(),
        "s3cr3t-token!".to_owned(),
    ];
    let mut payload = json!({
        "state": {
            "elements": "[1] Card 4242 4242 4242 4242",
            "console": ["Submitted 4242424242424242 with s3cr3t-token!"]
        },
        "error": "Failed typing s3cr3t-token!"
    });
    redact_value(&mut payload, &secrets);
    let serialized = serde_json::to_string(&payload).unwrap_or_default();
    assert!(!serialized.contains("4242 4242 4242 4242"));
    assert!(!serialized.contains("4242424242424242"));
    assert!(!serialized.contains("s3cr3t-token!"));

    let err = redact_text("page rejected 4242424242424242", &secrets);
    assert!(!err.contains("4242424242424242"));
    assert!(err.contains("••••••••"));

    let dir = tempfile::tempdir().unwrap();
    let nested = dir.path().join("nonce");
    std::fs::create_dir_all(&nested).unwrap();
    let staged = nested.join("passport.pdf");
    std::fs::write(&staged, b"secret-pdf").unwrap();
    assert!(staged.is_file());
    {
        let _guard = StagedFilesGuard(vec![staged.clone()]);
    }
    assert!(!staged.exists(), "staged document must be deleted on drop");
    assert!(
        !nested.exists(),
        "empty staging directory must be removed on drop"
    );
}

#[test]
#[allow(clippy::unwrap_used)]
fn blind_fill_redaction_preserves_inline_image_base64_and_redacts_metadata() {
    use base64::Engine as _;

    let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
    jpeg.extend((0..66_000usize).map(|i| ((i.wrapping_mul(31) ^ (i >> 3)) & 0xFF) as u8));
    jpeg.extend_from_slice(&[0xFF, 0xD9]);
    let b64 = base64::engine::general_purpose::STANDARD.encode(&jpeg);
    assert!(b64.len() > 66_450);

    let colliding_cvc = b64.get(66_442..66_445).unwrap().to_owned();
    let secrets = vec!["4242424242424242".to_owned(), colliding_cvc.clone()];

    let mut screenshot = json!({
        "tabId": "tab-1",
        "url": format!("https://checkout.example/?cvc={colliding_cvc}"),
        "title": "Card 4242424242424242",
        "mimeType": "image/jpeg",
        "data": b64,
        "elements": format!("[1] input {colliding_cvc}"),
    });
    redact_value(&mut screenshot, &secrets);

    assert_eq!(screenshot["data"].as_str(), Some(b64.as_str()));
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(screenshot["data"].as_str().unwrap())
            .unwrap(),
        jpeg
    );
    assert!(!screenshot["url"].as_str().unwrap().contains(&colliding_cvc));
    assert!(!screenshot["title"]
        .as_str()
        .unwrap()
        .contains("4242424242424242"));
    assert!(!screenshot["elements"]
        .as_str()
        .unwrap()
        .contains(&colliding_cvc));

    let mut nested_drive = json!({
        "result": {
            "shot": {
                "mimeType": "image/jpeg",
                "data": b64,
                "note": format!("leak {colliding_cvc}"),
            }
        }
    });
    redact_value(&mut nested_drive, &secrets);
    assert_eq!(
        nested_drive["result"]["shot"]["data"].as_str(),
        Some(b64.as_str())
    );
    assert!(!nested_drive["result"]["shot"]["note"]
        .as_str()
        .unwrap()
        .contains(&colliding_cvc));

    let mut forged = json!({
        "mimeType": "image/png",
        "data": format!("exfiltrated 4242424242424242 and {colliding_cvc}"),
    });
    redact_value(&mut forged, &secrets);
    assert!(!forged["data"]
        .as_str()
        .unwrap()
        .contains("4242424242424242"));
    assert!(!forged["data"].as_str().unwrap().contains(&colliding_cvc));

    let mut svg = json!({
        "mimeType": "image/svg+xml",
        "data": format!("<svg>4242424242424242 {colliding_cvc}</svg>"),
    });
    redact_value(&mut svg, &secrets);
    assert!(!svg["data"].as_str().unwrap().contains("4242424242424242"));
    assert!(!svg["data"].as_str().unwrap().contains(&colliding_cvc));
}

#[test]
fn looking_at_the_page_with_no_tab_leaves_the_desk_shut() {
    assert!(!brings_the_desk_out("browser.state", false));
    assert!(!brings_the_desk_out("browser.page", false));
    assert!(!brings_the_desk_out("browser.pdf", false));
    assert!(!brings_the_desk_out("browser.pdf", true));
    assert!(brings_the_desk_out("browser.state", true));
    assert!(brings_the_desk_out("browser.navigate", false));
    assert!(brings_the_desk_out("browser.drive", false));
}

#[test]
fn pdf_export_enforces_path_containment_and_pdf_extension() {
    let project = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let project_str = project.path().to_str().unwrap();

    // Valid relative path inside project
    let ok = validate_pdf_export_output("agent-1", project_str, "reports/q4.pdf").unwrap();
    assert!(ok.ends_with("reports/q4.pdf"));

    // Valid temp path
    let tmp_out = std::env::temp_dir().join("sikemux-pdf-test.pdf");
    let ok_tmp =
        validate_pdf_export_output("agent-1", project_str, tmp_out.to_str().unwrap()).unwrap();
    assert!(ok_tmp.ends_with("sikemux-pdf-test.pdf"));

    // Reject non-.pdf extension
    assert!(validate_pdf_export_output("agent-1", project_str, "evil.sh").is_err());

    // Reject parent traversal
    assert!(validate_pdf_export_output("agent-1", project_str, "../escape.pdf").is_err());

    // Reject outside absolute path (outside both project and temp roots)
    #[cfg(unix)]
    assert!(validate_pdf_export_output("agent-1", project_str, "/etc/sikemux-leak.pdf").is_err());

    // Reject remote browser home local writes
    assert!(validate_pdf_export_output("remote:host:agent-1", project_str, "ok.pdf").is_err());

    // Reject symlink pointing outside project (existing, dangling, and symlinked dir)
    #[cfg(unix)]
    {
        let real_outside = outside.path().join("target.pdf");
        std::fs::write(&real_outside, b"%PDF-1.4").unwrap();
        let link_existing = project.path().join("escape.pdf");
        std::os::unix::fs::symlink(&real_outside, &link_existing).unwrap();
        assert!(validate_pdf_export_output("agent-1", project_str, "escape.pdf").is_err());

        let link_dangling = project.path().join("dangling.pdf");
        std::os::unix::fs::symlink("/etc/sikemux-dangling.pdf", &link_dangling).unwrap();
        assert!(validate_pdf_export_output("agent-1", project_str, "dangling.pdf").is_err());

        let dir_link = project.path().join("etc_link");
        std::os::unix::fs::symlink("/etc", &dir_link).unwrap();
        assert!(validate_pdf_export_output("agent-1", project_str, "etc_link/out.pdf").is_err());
    }
}

#[test]
fn pdf_export_enforces_source_extension_and_network_closed_csp() {
    let dir = tempfile::tempdir().unwrap();
    let html_file = dir.path().join("report.html");
    let md_file = dir.path().join("brief.md");
    let env_file = dir.path().join(".env");
    let json_file = dir.path().join("secrets.json");
    let key_file = dir.path().join("id_ed25519");
    std::fs::write(&html_file, "<h1>Report</h1>").unwrap();
    std::fs::write(&md_file, "# Brief").unwrap();
    std::fs::write(&env_file, "SECRET=1").unwrap();
    std::fs::write(&json_file, "{}").unwrap();
    std::fs::write(&key_file, "key").unwrap();

    // P1-2: only existing .html/.htm/.md/.markdown absolute paths are allowed as PDF export sources.
    assert!(validate_pdf_export_source(&html_file).is_ok());
    assert!(validate_pdf_export_source(&md_file).is_ok());
    assert!(validate_pdf_export_source(std::path::Path::new("relative.html")).is_err());
    assert!(validate_pdf_export_source(&env_file).is_err());
    assert!(validate_pdf_export_source(&json_file).is_err());
    assert!(validate_pdf_export_source(&key_file).is_err());

    // P2-A: in-root symlink with allowed extension pointing to non-artifact file MUST be rejected!
    #[cfg(unix)]
    {
        let sneaky_link = dir.path().join("innocent.md");
        std::os::unix::fs::symlink(&env_file, &sneaky_link).unwrap();
        let err = validate_pdf_export_source(&sneaky_link)
            .expect_err("symlink x.md -> .env must be rejected after canonicalization");
        assert!(err.contains("resolves to"));

        let dir_link = dir.path().join("folder.html");
        std::os::unix::fs::symlink(dir.path(), &dir_link).unwrap();
        assert!(validate_pdf_export_source(&dir_link).is_err());
    }

    // P0-3: local PDF export injects strict network-closed CSP to block external exfiltration.
    let prepared = prepare_pdf_export_html(
        "<!doctype html><html><body><img src=\"https://evil.example/leak?x=1\"></body></html>",
    );
    assert!(prepared.contains("Content-Security-Policy"));
    assert!(prepared.contains("default-src 'none'"));
    assert!(prepared.contains("connect-src 'none'"));
    assert!(prepared.contains("x-dns-prefetch-control"));

    // P0-A: PreviewNavigationPolicy::SameLoopbackOrigin blocks top-level redirects/navigations
    // (<meta http-equiv="refresh">, location.href, data:/blob:/about:srcdoc) to anything outside
    // the exact loopback origin or about:blank.
    let initial = url::Url::parse("http://127.0.0.1:54321/pdf-agent-1.html").unwrap();
    let policy = crate::preview::PreviewNavigationPolicy::SameLoopbackOrigin(initial.origin());
    assert!(policy.allows("http://127.0.0.1:54321/pdf-agent-1.html"));
    assert!(policy.allows("http://127.0.0.1:54321/assets/chart.png"));
    assert!(policy.allows("about:blank"));

    assert!(!policy.allows("about:srcdoc"));
    assert!(!policy.allows("data:text/html,<img src=https://evil.example/exfil>"));
    assert!(!policy.allows("data:image/png;base64,AAAA"));
    assert!(!policy.allows("blob:http://127.0.0.1:54321/1234"));
    assert!(!policy.allows("https://evil.example/exfil?p=1"));
    assert!(!policy.allows("http://evil.example/"));
    assert!(!policy.allows("http://169.254.169.254/latest/meta-data/"));
    assert!(!policy.allows("http://127.0.0.1:8080/local-admin"));
    assert!(!policy.allows("http://localhost:54321/pdf-agent-1.html"));
    assert!(!policy.allows("https://127.0.0.1:54321/pdf-agent-1.html"));
    assert!(!policy.allows("file:///etc/passwd"));
    assert!(!policy.allows("javascript:alert(1)"));
    assert!(!policy.allows("blob:https://evil.example/1234"));
}

#[test]
fn a_call_names_its_element_by_number_text_or_selector() {
    assert_eq!(
        element_target(&json!({ "text": "Save", "role": "button" }), "index"),
        json!({ "text": "Save", "role": "button" })
    );
    assert_eq!(
        element_target(&json!({ "selector": "#go", "role": "button" }), "index"),
        json!({ "selector": "#go" })
    );
    assert_eq!(
        element_target(&json!({ "x": 3, "y": 4 }), "index"),
        Value::Null
    );
    assert_eq!(
        element_target(&json!({ "fromIndex": 2, "text": "ignored" }), "fromIndex"),
        json!({ "index": 2 })
    );
}

#[test]
fn typing_that_went_nowhere_or_doubled_up_is_called_out() {
    let after = |value: &str, replaced: bool| json!({ "value": value, "replaced": replaced });
    assert!(typing_missed("hello", &after("hello", true)).is_none());
    assert!(typing_missed("hello", &after("", true))
        .unwrap()
        .contains("still empty"));
    assert!(typing_missed("hello", &after("goodbye", true))
        .unwrap()
        .contains("does not hold"));
    assert!(
        typing_missed("adjunctive", &after("adjunctiveadjunctive", false))
            .unwrap()
            .contains("replace: true")
    );
    assert!(typing_missed("", &after("", true)).is_none());
    assert!(typing_missed(
        "secret",
        &json!({ "value": "\u{2022}\u{2022}", "valueLength": 6 })
    )
    .is_none());
    assert!(typing_missed(
        "alice@example.com",
        &json!({ "value": "", "consumed": true })
    )
    .is_none());
    assert_eq!(
        trimmed_expression("document.title;"),
        Some("document.title")
    );
    assert_eq!(trimmed_expression("document.title"), None);
}

#[test]
fn a_fragment_change_is_told_apart_from_a_new_page() {
    assert!(crate::address::same_document(
        "https://a.test/doc",
        "https://a.test/doc#size"
    ));
    assert!(crate::address::same_document(
        "https://a.test/doc#a",
        "https://a.test/doc#b"
    ));
    assert!(!crate::address::same_document(
        "https://a.test/doc",
        "https://a.test/other#size"
    ));
    assert!(!crate::address::same_document(
        "https://a.test/doc#a",
        "https://a.test/doc"
    ));
}

#[test]
fn an_annotated_picture_lists_only_the_elements_it_boxed() {
    let page = json!({ "elements": "[1] <a> Home (/)\n[12] <button> Save\n[2] <button> Hidden" });
    let listed = marked_elements(&page, &json!({ "marked": [12, 1] }));
    assert_eq!(listed, json!("[1] <a> Home (/)\n[12] <button> Save"));
}

/// A dispatched click is untrusted, and pages that check refuse it.
#[test]
fn clicks_and_keys_are_never_played_by_the_page_script() {
    for synthetic in [
        r#"Event("click""#,
        r#"Event("mousedown""#,
        r#"Event("keydown""#,
    ] {
        assert!(
            !PAGE_SCRIPT.contains(synthetic),
            "page.js dispatches {synthetic}"
        );
    }
}

/// The page script runs in a world of its own, which cannot see the
/// globals the recorder leaves among the page's scripts.
#[test]
fn only_the_records_script_reads_the_recorder() {
    for global in ["__sikemuxNet", "__sikemuxConsole"] {
        assert!(!PAGE_SCRIPT.contains(global), "page.js reads {global}");
        assert!(
            RECORDS_SCRIPT.contains(global),
            "records.js misses {global}"
        );
    }
    assert!(answer_of(RECORDS_SCRIPT.trim(), "network", &[json!(5)]).contains("})).network(5) }"));
}

/// Cross-origin embeds (such as reCAPTCHA and payment iframes) are never read by
/// `records.js` and must not have `fetch`, `XHR`, or `console` patched by the recorder.
#[test]
fn recorder_skips_subframes_and_hides_internal_properties() {
    assert_eq!(
        crate::RECORDER_SCRIPT
            .matches("window !== window.top")
            .count(),
        2,
        "both recorder IIFEs must bail out of subframes"
    );
    assert!(
        !crate::RECORDER_SCRIPT.contains("__sikemuxCall"),
        "XHR instances must not carry own properties; use a WeakMap"
    );
    assert!(
        crate::RECORDER_SCRIPT.contains("new WeakMap()"),
        "XHR call metadata should live in a WeakMap"
    );
    assert!(
        !crate::RECORDER_SCRIPT.contains("window.__sikemuxConsole ="),
        "__sikemuxConsole must be defined non-enumerable via Object.defineProperty"
    );
    assert!(
        crate::RECORDER_SCRIPT.contains(r#"Object.defineProperty(window, "__sikemuxConsole""#),
        "__sikemuxConsole must use Object.defineProperty"
    );
    assert!(
        crate::RECORDER_SCRIPT.contains(r#"Object.defineProperty(window, "__sikemuxNet""#),
        "__sikemuxNet must use Object.defineProperty"
    );
    assert!(
        include_str!("../macos/mod.rs")
            .contains("WKUserScriptInjectionTime::AtDocumentStart,\n            true,"),
        "macOS WKUserScript for RECORDER_SCRIPT must be forMainFrameOnly = true"
    );
}

#[test]
fn navigated_eval_error_produces_clear_navigated_result_and_dialog_error_matches_contract() {
    assert!(native::is_navigated_error(native::EVAL_NAVIGATED));
    assert!(native::is_navigated_error(
        "Execution context was destroyed."
    ));
    assert!(native::is_navigated_error(
        "the frame is no longer reachable"
    ));
    assert!(!native::is_navigated_error(
        "ReferenceError: x is not defined"
    ));

    let res = navigated_script_result(None);
    assert_eq!(res["navigated"], json!(true));
    assert_eq!(res["result"], Value::Null);
    assert!(res["note"]
        .as_str()
        .unwrap_or_default()
        .contains("navigated"));

    let dialog = crate::PageDialog {
        kind: "confirm",
        message: "Submit GST form?".into(),
        default_text: None,
        auth: None,
    };
    assert_eq!(
        native::dialog_blocked_error(&dialog),
        "blocked by confirm dialog: \"Submit GST form?\" — handle with browser_dialog or tab.dialog"
    );

    let auth = crate::AuthChallenge {
        scheme: "basic",
        host: "127.0.0.1".into(),
        port: Some(18006),
        realm: Some("NoVNC".into()),
        is_proxy: false,
        previous_failures: 0,
    };
    assert_eq!(auth.display_host(), "127.0.0.1:18006");
    let auth_dialog = auth.page_dialog(Some("operator".into()));
    assert_eq!(auth_dialog.kind, "auth");
    assert_eq!(auth_dialog.default_text.as_deref(), Some("operator"));
    assert!(native::dialog_blocked_error(&auth_dialog)
        .contains("blocked by HTTP basic auth challenge on 127.0.0.1:18006 (realm \"NoVNC\")"));

    assert_eq!(
        crate::parse_www_authenticate(r#"Basic realm="NoVNC Desk""#),
        ("basic", Some("NoVNC Desk".into()))
    );
    assert_eq!(
        crate::parse_www_authenticate(r#"Digest realm="Admin \"Zone\"", nonce="abc""#),
        ("digest", Some("Admin \"Zone\"".into()))
    );
    assert_eq!(crate::parse_www_authenticate("Basic"), ("basic", None));
}

#[test]
fn preview_mobile_check_catches_desktop_only_overflow_and_passes_responsive_and_md_artifacts() {
    let rt = rquickjs::Runtime::new().unwrap();
    let ctx = rquickjs::Context::full(&rt).unwrap();

    let run_case = |viewport_attr: Option<(&str, bool)>,
                    desktop_sw: u64,
                    mobile_sw: u64,
                    body_overflow_x: &str,
                    elements_js: &str,
                    text_nodes_js: &str|
     -> Value {
        let meta_js = match viewport_attr {
            Some((content, auto)) => format!(
                "{{ getAttribute: (k) => k === 'content' ? {} : null, hasAttribute: (k) => k === 'data-sikemux-auto' ? {} : false }}",
                serde_json::to_string(content).unwrap(),
                auto
            ),
            None => "null".to_owned(),
        };
        let mobile_script = preview_mobile_check_script(false);
        let (lint_raw, mobile_raw): (String, String) = ctx.with(|ctx| {
            let harness = format!(
                r#"(() => {{
                const makeEl = (spec) => {{
                    const el = {{
                        nodeType: 1,
                        tagName: (spec.tag || "DIV").toUpperCase(),
                        id: spec.id || "",
                        className: spec.className || "",
                        hidden: !!spec.hidden,
                        open: spec.open !== false,
                        textContent: spec.text || "",
                        parentElement: null,
                        _style: Object.assign({{
                            display: "block",
                            visibility: "visible",
                            opacity: "1",
                            overflowX: "visible",
                            pointerEvents: "auto",
                            fontSize: "16px",
                            color: "rgb(24, 24, 27)",
                            backgroundColor: "rgb(255, 255, 255)",
                            appearance: "none",
                            borderTopStyle: "solid",
                        }}, spec.style || {{}}),
                        _rect: Object.assign({{ left: 0, top: 0, right: 358, bottom: 40, width: 358, height: 40 }}, spec.rect || {{}}),
                        _attrs: spec.attrs || {{}},
                        getBoundingClientRect() {{ return this._rect; }},
                        getAttribute(k) {{ return this._attrs[k] ?? null; }},
                        closest(sel) {{
                            const tags = sel.toUpperCase().split(",").map((s) => s.trim());
                            for (let cur = this; cur; cur = cur.parentElement) {{
                                if (tags.includes(cur.tagName)) return cur;
                            }}
                            return null;
                        }},
                        contains(other) {{
                            for (let cur = other; cur; cur = cur.parentElement) {{
                                if (cur === this) return true;
                            }}
                            return false;
                        }},
                    }};
                    return el;
                }};
                globalThis.__buildScene = (vw, sw) => {{
                    const elements = ({elements_js}).map(makeEl);
                    const byId = Object.fromEntries(elements.filter((e) => e.id).map((e) => [e.id, e]));
                    const body = makeEl({{
                        tag: "BODY",
                        style: {{ overflowX: {body_overflow_x:?} }},
                        rect: {{ left: 0, top: 0, right: vw, bottom: 800, width: vw, height: 800 }},
                    }});
                    body.scrollWidth = sw;
                    const doc = makeEl({{
                        tag: "HTML",
                        rect: {{ left: 0, top: 0, right: vw, bottom: 800, width: vw, height: 800 }},
                    }});
                    doc.clientWidth = vw;
                    doc.scrollWidth = sw;
                    body.parentElement = doc;
                    for (let i = 0; i < elements.length; i++) {{
                        const spec = ({elements_js})[i];
                        elements[i].parentElement = spec.parent && byId[spec.parent] ? byId[spec.parent] : body;
                    }}
                    const textSpecs = {text_nodes_js};
                    const textNodes = textSpecs.map((t) => ({{
                        nodeValue: t.text,
                        parentElement: t.parent && byId[t.parent] ? byId[t.parent] : body,
                    }}));
                    body.querySelectorAll = (sel) => sel === "*" ? elements : [];
                    globalThis.window = globalThis;
                    globalThis.innerWidth = vw;
                    globalThis.NodeFilter = {{ SHOW_TEXT: 4 }};
                    globalThis.getComputedStyle = (el) => (el && el._style) || {{}};
                    globalThis.document = {{
                        documentElement: doc,
                        body,
                        fonts: [],
                        querySelector: (sel) => sel.includes("viewport") ? ({meta_js}) : null,
                        createTreeWalker: () => {{
                            let idx = 0;
                            return {{ nextNode: () => idx < textNodes.length ? textNodes[idx++] : null }};
                        }},
                    }};
                }};
                }})();"#
            );
            ctx.eval::<(), _>(harness.as_str()).unwrap();
            let run_lint = format!(
                "__buildScene(1120, {desktop_sw}); (() => {{\n{PREVIEW_LINT_SCRIPT}\n}})()"
            );
            let lint_raw = ctx.eval::<String, _>(run_lint.as_str()).unwrap();
            let run_mobile = format!(
                "__buildScene(390, {mobile_sw}); (() => {{\n{mobile_script}\n}})()"
            );
            let mobile_raw = ctx.eval::<String, _>(run_mobile.as_str()).unwrap();
            (lint_raw, mobile_raw)
        });

        let lint: Value = serde_json::from_str(&lint_raw).unwrap();
        let mobile: Value = serde_json::from_str(&mobile_raw).unwrap();
        let warnings = lint["warnings"].as_array().cloned().unwrap_or_default();
        let mut result = json!({ "width": 1120 });
        merge_mobile_check(&mut result, warnings, Some(mobile));
        result
    };

    // 1. Desktop-only overflowing HTML artifact (missing viewport + 900px fixed grid).
    let prepared_bad = sikemux_pages::prepare(
        "<!doctype html><html><head><title>Desktop Only</title></head><body><div class=\"dashboard-grid\" style=\"width:900px\">Wide</div></body></html>",
    );
    assert!(prepared_bad.contains("data-sikemux-auto"));
    let bad = run_case(
        Some(("width=device-width, initial-scale=1", true)),
        1120,
        900,
        "visible",
        r#"[{ tag: "DIV", id: "grid", className: "dashboard-grid", text: "Wide", rect: { left: 16, right: 916, width: 900, height: 200 } }]"#,
        r#"[{ parent: "grid", text: "Wide desktop dashboard metrics" }]"#,
    );
    assert_eq!(bad["mobileCheck"]["ok"], json!(false));
    assert_eq!(
        bad["mobileCheck"]["issues"],
        json!(["missingViewport", "mobileHorizontalOverflow"])
    );
    let bad_warnings = bad["warnings"].as_array().unwrap();
    assert!(bad_warnings.iter().any(|w| {
        w["kind"] == "mobileHorizontalOverflow"
            && w["overflowPx"] == 510
            && w["offenders"] == json!(["div#grid.dashboard-grid (900px)"])
    }));

    // 2. Clipped fixed-width card under body overflow-x:hidden + tiny prose text,
    //    while allowing a wide table inside an overflow-x:auto wrapper.
    let clipped = run_case(
        Some(("width=device-width, initial-scale=1", false)),
        1120,
        390,
        "hidden",
        r#"[
            { tag: "DIV", id: "wrap", className: "md-table-wrap", style: { overflowX: "auto" }, rect: { left: 16, right: 374, width: 358, height: 120 } },
            { tag: "TABLE", id: "tbl", parent: "wrap", text: "Col1 Col2", rect: { left: 16, right: 720, width: 704, height: 100 } },
            { tag: "DIV", id: "card", className: "pricing-card", text: "Plan", rect: { left: 16, right: 640, width: 624, height: 120 } },
            { tag: "P", id: "tiny", style: { fontSize: "10px" }, text: "Tiny text", rect: { left: 16, right: 374, width: 358, height: 40 } }
        ]"#,
        r#"[
            { parent: "tiny", text: "This body paragraph is intentionally rendered at ten pixels so the mobile readability check flags it cleanly." }
        ]"#,
    );
    assert_eq!(clipped["mobileCheck"]["ok"], json!(false));
    assert_eq!(
        clipped["mobileCheck"]["issues"],
        json!(["mobileClippedContent", "mobileSmallText"])
    );
    let clipped_warnings = clipped["warnings"].as_array().unwrap();
    assert!(clipped_warnings.iter().any(|w| {
        w["kind"] == "mobileClippedContent"
            && w["offenders"] == json!(["div#card.pricing-card (right 640px)"])
    }));
    assert!(clipped_warnings
        .iter()
        .any(|w| w["kind"] == "mobileSmallText" && w["bodyFontPx"].as_f64() == Some(10.0)));

    // 3. Clean responsive HTML + built-in Markdown artifact pass with zero mobile issues.
    let dir = tempfile::tempdir().unwrap();
    let md_path = dir.path().join("summary.md");
    std::fs::write(
        &md_path,
        "# Summary\n\nClean responsive write-up with a wide table.\n\n| A | B | C | D |\n| - | - | - | - |\n| 1 | 2 | 3 | 4 |\n",
    )
    .unwrap();
    let md_html = sikemux_pages::prepare(&sikemux_pages::build(&md_path, None, None).unwrap());
    assert!(md_html.contains("name=\"viewport\""));
    assert!(!md_html.contains("data-sikemux-auto"));
    let clean = run_case(
        Some(("width=device-width, initial-scale=1", false)),
        1120,
        390,
        "visible",
        r#"[
            { tag: "DIV", id: "wrap", className: "md-table-wrap", style: { overflowX: "auto" }, rect: { left: 16, right: 374, width: 358, height: 120 } },
            { tag: "TABLE", id: "tbl", parent: "wrap", text: "A B C D", rect: { left: 16, right: 640, width: 624, height: 100 } },
            { tag: "P", id: "bodyp", style: { fontSize: "16px" }, text: "Readable", rect: { left: 16, right: 374, width: 358, height: 48 } },
            { tag: "SPAN", id: "eyebrow", style: { fontSize: "11px" }, text: "REPORT", rect: { left: 16, right: 80, width: 64, height: 14 } }
        ]"#,
        r#"[
            { parent: "eyebrow", text: "REPORT" },
            { parent: "bodyp", text: "Clean responsive write-up rendered at sixteen pixels with an inner horizontally scrollable table wrapper." }
        ]"#,
    );
    assert_eq!(clean["desktopCheck"], json!({ "width": 1120, "ok": true }));
    assert_eq!(clean["mobileCheck"], json!({ "width": 390, "ok": true }));
    assert!(clean.get("warnings").is_none());

    // 4. Three-column HTML table & flex/grid prose columns that fit 390px horizontally
    //    without overflowing, yet crush multi-word prose into narrow vertical strips.
    let crushed = run_case(
        Some(("width=device-width, initial-scale=1", false)),
        1120,
        390,
        "visible",
        r#"[
            { tag: "TABLE", id: "cmp", rect: { left: 16, right: 374, width: 358, height: 220 } },
            { tag: "TD", id: "cell-short", parent: "cmp", text: "$12 / mo", style: { fontSize: "14px" }, rect: { left: 16, right: 120, width: 104, height: 32 } },
            { tag: "TD", id: "cell-crushed", parent: "cmp", text: "Runs on your awake Mac with residential IP and signed-in sessions", style: { fontSize: "14px", lineHeight: "19px" }, rect: { left: 120, right: 236, width: 116, height: 152 } },
            { tag: "DIV", id: "cards", style: { display: "grid" }, rect: { left: 16, right: 374, width: 358, height: 160 } },
            { tag: "DIV", id: "narrow-col", parent: "cards", text: "Multiple sentences squeezed inside a tiny column on phones", style: { fontSize: "14px", lineHeight: "19px" }, rect: { left: 16, right: 126, width: 110, height: 133 } }
        ]"#,
        r#"[]"#,
    );
    assert_eq!(crushed["mobileCheck"]["ok"], json!(false));
    assert_eq!(
        crushed["mobileCheck"]["issues"],
        json!(["mobileCrushedColumns"])
    );
    let crushed_warnings = crushed["warnings"].as_array().unwrap();
    assert!(crushed_warnings.iter().any(|w| {
        w["kind"] == "mobileCrushedColumns"
            && w["count"] == 2
            && w["offenders"]
                == json!([
                    "td#cell-crushed (116px wide, ~8 lines)",
                    "div#narrow-col (110px wide, ~7 lines)"
                ])
    }));

    // 5. Same prose stacked cleanly at <= 640px (full width) passes without warnings.
    let stacked = run_case(
        Some(("width=device-width, initial-scale=1", false)),
        1120,
        390,
        "visible",
        r#"[
            { tag: "TABLE", id: "cmp", rect: { left: 16, right: 374, width: 358, height: 180 } },
            { tag: "TD", id: "cell-stacked", parent: "cmp", text: "Runs on your awake Mac with residential IP and signed-in sessions", style: { display: "block", fontSize: "14px", lineHeight: "19px" }, rect: { left: 16, right: 374, width: 358, height: 48 } }
        ]"#,
        r#"[]"#,
    );
    assert_eq!(
        stacked["desktopCheck"],
        json!({ "width": 1120, "ok": true })
    );
    assert_eq!(stacked["mobileCheck"], json!({ "width": 390, "ok": true }));
    assert!(stacked.get("warnings").is_none());
}

#[test]
fn page_preview_lint_warns_when_used_declared_font_fails_or_stays_unloaded() {
    let run_fonts = |body_font: &str, fonts_js: &str| -> Vec<Value> {
        let rt = rquickjs::Runtime::new().unwrap();
        let ctx = rquickjs::Context::full(&rt).unwrap();
        let raw: String = ctx.with(|ctx| {
            let harness = format!(
                r#"(() => {{
                    const doc = {{ scrollWidth: 1120, clientWidth: 1120, _style: {{ fontFamily: "{body_font}" }}, hasAttribute: () => false }};
                    const body = {{
                        scrollWidth: 1120,
                        _style: {{ fontFamily: "{body_font}", backgroundColor: "rgb(255, 255, 255)" }},
                        hasAttribute: () => false,
                        querySelectorAll: () => [],
                    }};
                    globalThis.window = globalThis;
                    globalThis.NodeFilter = {{ SHOW_TEXT: 4 }};
                    globalThis.getComputedStyle = (el) => (el && el._style) || {{}};
                    globalThis.document = {{
                        documentElement: doc,
                        body,
                        fonts: {fonts_js},
                        querySelector: (sel) => sel.includes("viewport") ? {{ hasAttribute: () => false, getAttribute: () => "width=device-width, initial-scale=1" }} : null,
                        createTreeWalker: () => ({{ nextNode: () => null }}),
                    }};
                }})();
                (() => {{
                    {PREVIEW_LINT_SCRIPT}
                }})()"#
            );
            ctx.eval::<String, _>(harness.as_str()).unwrap()
        });
        let parsed: Value = serde_json::from_str(&raw).unwrap();
        parsed["warnings"].as_array().cloned().unwrap_or_default()
    };

    // 1. Used @font-face stuck "unloaded" (WebKit silent CSP/file:// fallback) warns explicitly.
    let unloaded = run_fonts(
        "'Figtree', sans-serif",
        r#"[{ family: '"Figtree"', status: "unloaded" }]"#,
    );
    assert!(
        unloaded.iter().any(|w| {
            w["kind"] == "failedFonts"
                && w["fonts"] == json!(["Figtree"])
                && w["message"].as_str().is_some_and(|m| m.contains("Figtree"))
        }),
        "{unloaded:?}"
    );

    // 2. Loaded family with another unused weight still "unloaded" produces no false positive.
    let loaded_with_extra_weight = run_fonts(
        "'Figtree', sans-serif",
        r#"[{ family: '"Figtree"', status: "loaded" }, { family: '"Figtree"', status: "unloaded" }]"#,
    );
    assert!(
        !loaded_with_extra_weight
            .iter()
            .any(|w| w["kind"] == "failedFonts"),
        "{loaded_with_extra_weight:?}"
    );

    // 3. Explicit "error" status always warns.
    let errored = run_fonts(
        "sans-serif",
        r#"[{ family: "BrokenFont", status: "error" }]"#,
    );
    assert!(
        errored
            .iter()
            .any(|w| w["kind"] == "failedFonts" && w["fonts"] == json!(["BrokenFont"])),
        "{errored:?}"
    );
}

#[test]
fn page_preview_lint_warns_on_unloaded_broken_and_undecoded_images_and_resolves_local_names() {
    let fake_large_data = format!("data:image/jpeg;base64,{}", "A".repeat(200_000));
    let fake_prefix: String = fake_large_data.chars().take(64).collect();
    let fake_len = fake_large_data.len();

    let run_images = |imgs_js: &str, issues_js: &str| -> Value {
        let rt = rquickjs::Runtime::new().unwrap();
        let ctx = rquickjs::Context::full(&rt).unwrap();
        let raw: String = ctx.with(|ctx| {
            let harness = format!(
                r#"(() => {{
                    const imgs = ({imgs_js}).map((spec) => ({{
                        nodeType: 1,
                        tagName: "IMG",
                        id: spec.id || "",
                        hidden: !!spec.hidden,
                        parentElement: null,
                        complete: !!spec.complete,
                        naturalWidth: spec.naturalWidth || 0,
                        naturalHeight: spec.naturalHeight || 0,
                        currentSrc: spec.currentSrc || "",
                        _attrs: spec.attrs || {{}},
                        _style: Object.assign({{ display: "block", visibility: "visible", opacity: "1" }}, spec.style || {{}}),
                        getAttribute(k) {{ return Object.prototype.hasOwnProperty.call(this._attrs, k) ? this._attrs[k] : null; }},
                    }}));
                    const issueMap = new WeakMap();
                    for (const [idx, reason] of ({issues_js})) {{
                        if (imgs[idx]) issueMap.set(imgs[idx], reason);
                    }}
                    const doc = {{ scrollWidth: 1120, clientWidth: 1120, _style: {{ fontFamily: "sans-serif" }}, hasAttribute: () => false }};
                    const body = {{
                        scrollWidth: 1120,
                        _style: {{ fontFamily: "sans-serif", backgroundColor: "rgb(255, 255, 255)" }},
                        hasAttribute: () => false,
                        querySelectorAll: (sel) => sel === "img" ? imgs : [],
                    }};
                    globalThis.window = globalThis;
                    globalThis.__sikemuxPreviewImageIssues = issueMap;
                    globalThis.__sikemuxPreviewCssImageIssues = [];
                    globalThis.NodeFilter = {{ SHOW_TEXT: 4 }};
                    globalThis.getComputedStyle = (el) => (el && el._style) || {{}};
                    globalThis.document = {{
                        documentElement: doc,
                        body,
                        fonts: [],
                        querySelector: (sel) => sel.includes("viewport") ? {{ hasAttribute: () => false, getAttribute: () => "width=device-width, initial-scale=1" }} : null,
                        createTreeWalker: () => ({{ nextNode: () => null }}),
                    }};
                }})();
                (() => {{
                    {PREVIEW_LINT_SCRIPT}
                }})()"#
            );
            ctx.eval::<String, _>(harness.as_str()).unwrap()
        });
        serde_json::from_str(&raw).unwrap()
    };

    // 1. Clean loaded images produce zero unloadedImages warnings.
    let clean = run_images(
        &format!(
            r#"[
                {{ complete: true, naturalWidth: 1200, naturalHeight: 900, currentSrc: "{fake_large_data}", attrs: {{ src: "{fake_large_data}" }} }},
                {{ complete: true, naturalWidth: 400, naturalHeight: 300, currentSrc: "shots/ok.jpg", attrs: {{ src: "shots/ok.jpg" }} }}
            ]"#
        ),
        "[]",
    );
    assert!(
        clean["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .all(|w| w["kind"] != "unloadedImages"),
        "{clean:?}"
    );

    // 2. Unloaded, broken (naturalWidth=0), and undecoded large JPEG images emit explicit warnings
    //    and resolve inlined data: URIs back to original relative filenames.
    let broken = run_images(
        &format!(
            r#"[
                {{ complete: true, naturalWidth: 1200, naturalHeight: 900, currentSrc: "{fake_large_data}", attrs: {{ src: "{fake_large_data}" }} }},
                {{ complete: true, naturalWidth: 0, naturalHeight: 0, currentSrc: "http://127.0.0.1:41234/0123456789abcdef0123456789abcdef/shots/missing.jpg", attrs: {{ src: "shots/missing.jpg" }} }},
                {{ complete: false, naturalWidth: 0, naturalHeight: 0, attrs: {{ src: "shots/pending.jpg" }} }},
                {{ complete: true, naturalWidth: 0, naturalHeight: 0, hidden: true, attrs: {{ src: "shots/hidden.jpg" }} }}
            ]"#
        ),
        r#"[[0, "frame did not decode before capture"]]"#,
    );
    let mut warnings = broken["warnings"].as_array().cloned().unwrap_or_default();
    let unloaded_entries = broken["unloadedImages"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let inlined_assets = vec![sikemux_pages::InlinedAsset {
        reference: "shots/ad-133k.jpg".into(),
        data_prefix: fake_prefix,
        data_len: fake_len,
    }];
    resolve_unloaded_image_warnings(&mut warnings, &unloaded_entries, &inlined_assets);

    let mut result = json!({ "width": 1120 });
    merge_mobile_check(&mut result, warnings, None);
    assert_eq!(result["desktopCheck"]["ok"], json!(false));
    assert_eq!(result["desktopCheck"]["issues"], json!(["unloadedImages"]));
    let warn = result["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["kind"] == "unloadedImages")
        .expect("expected unloadedImages warning");
    assert_eq!(warn["count"], json!(3));
    assert_eq!(
        warn["images"],
        json!([
            "shots/ad-133k.jpg (frame did not decode before capture)",
            "shots/missing.jpg (failed to load)",
            "shots/pending.jpg (still loading)"
        ])
    );
    let msg = warn["message"].as_str().unwrap();
    assert!(msg.contains("shots/ad-133k.jpg"), "{msg}");
    assert!(msg.contains("shots/missing.jpg"), "{msg}");
    assert!(msg.contains("shots/pending.jpg"), "{msg}");
    assert!(!msg.contains("base64"), "{msg}");
}

#[test]
fn page_preview_ready_forces_eager_sync_decode_and_catches_blank_jpeg_frames() {
    let rt = rquickjs::Runtime::new().unwrap();
    let ctx = rquickjs::Context::full(&rt).unwrap();
    let report_json: String = ctx.with(|ctx| {
        let script = format!(
            r#"(() => {{
                const makeImg = (src, opts) => {{
                    const listeners = {{ load: [], error: [] }};
                    const img = {{
                        loading: opts.loading || "auto",
                        decoding: opts.decoding || "auto",
                        complete: !!opts.complete,
                        naturalWidth: opts.naturalWidth || 0,
                        naturalHeight: opts.naturalHeight || 0,
                        currentSrc: src,
                        src,
                        _decoded: false,
                        _blankFrame: !!opts.blankFrame,
                        _rejectDecode: !!opts.rejectDecode,
                        getAttribute(k) {{
                            if (k === "src") return src;
                            if (k === "loading") return this.loading;
                            return null;
                        }},
                        addEventListener(ev, fn) {{ (listeners[ev] ||= []).push(fn); }},
                        removeEventListener(ev, fn) {{
                            listeners[ev] = (listeners[ev] || []).filter((f) => f !== fn);
                        }},
                        _finishLoad(w, h) {{
                            this.complete = true;
                            this.naturalWidth = w;
                            this.naturalHeight = h;
                            for (const fn of (listeners.load || []).slice()) fn();
                        }},
                        decode() {{
                            this._decoded = true;
                            return this._rejectDecode ? Promise.reject(new Error("bad jpeg")) : Promise.resolve();
                        }},
                    }};
                    return img;
                }};
                const imgs = [
                    makeImg("data:image/jpeg;base64,/9j/lazy", {{ loading: "lazy", complete: false }}),
                    makeImg("data:image/jpeg;base64,/9j/blank", {{ complete: true, naturalWidth: 1000, naturalHeight: 800, blankFrame: true }}),
                    makeImg("data:image/jpeg;base64,/9j/reject", {{ complete: true, naturalWidth: 1000, naturalHeight: 800, rejectDecode: true }}),
                ];
                let nowMs = 0;
                globalThis.window = globalThis;
                globalThis.HTMLElement = function() {{}};
                globalThis.performance = {{ now: () => nowMs }};
                globalThis.setTimeout = (fn, ms) => {{
                    nowMs += ms || 0;
                    fn();
                    return 0;
                }};
                globalThis.requestAnimationFrame = (fn) => {{
                    nowMs += 16;
                    fn(nowMs);
                    return 0;
                }};
                globalThis.document = {{
                    fonts: {{ ready: Promise.resolve() }},
                    documentElement: {{ getElementsByTagName: () => [] }},
                    querySelectorAll: (sel) => sel === "img" ? imgs : [],
                    createElement: (tag) => {{
                        if (tag !== "canvas") return {{}};
                        let lastImg = null;
                        return {{
                            width: 0,
                            height: 0,
                            getContext: () => ({{
                                clearRect() {{ lastImg = null; }},
                                drawImage(img) {{ lastImg = img; }},
                                getImageData() {{
                                    const alpha = lastImg && lastImg._blankFrame ? 0 : 255;
                                    const data = new Uint8ClampedArray(8 * 8 * 4);
                                    for (let i = 3; i < data.length; i += 4) data[i] = alpha;
                                    return {{ data }};
                                }},
                            }}),
                        }};
                    }},
                }};
                let result = null;
                let failure = null;
                (async () => {{
                    const p = (async () => {{
                        {PREVIEW_READY_SCRIPT}
                    }})();
                    imgs[0]._finishLoad(1200, 900);
                    await p;
                    result = JSON.stringify({{
                        lazyLoading: imgs[0].loading,
                        lazyDecoding: imgs[0].decoding,
                        lazyDecoded: imgs[0]._decoded,
                        lazyIssue: window.__sikemuxPreviewImageIssues.get(imgs[0]) || null,
                        blankIssue: window.__sikemuxPreviewImageIssues.get(imgs[1]) || null,
                        rejectIssue: window.__sikemuxPreviewImageIssues.get(imgs[2]) || null,
                    }});
                }})().catch((e) => {{ failure = String(e); }});
                globalThis.__getReport = () => {{
                    if (failure) throw new Error(failure);
                    return result || "";
                }};
            }})()"#
        );
        ctx.eval::<(), _>(script.as_str()).unwrap();
        ctx.drain_jobs().unwrap();
        ctx.eval::<String, _>("__getReport()").unwrap()
    });
    let report: Value = serde_json::from_str(&report_json).unwrap();
    assert_eq!(report["lazyLoading"], json!("eager"));
    assert_eq!(report["lazyDecoding"], json!("sync"));
    assert_eq!(report["lazyDecoded"], json!(true));
    assert_eq!(report["lazyIssue"], Value::Null);
    assert_eq!(
        report["blankIssue"],
        json!("frame did not decode before capture")
    );
    assert_eq!(report["rejectIssue"], json!("decode failed"));
}

#[test]
fn png_dimensions_reads_ihdr_width_and_height() {
    let mut header = Vec::new();
    header.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    header.extend_from_slice(&13u32.to_be_bytes());
    header.extend_from_slice(b"IHDR");
    header.extend_from_slice(&2400u32.to_be_bytes());
    header.extend_from_slice(&1350u32.to_be_bytes());
    assert_eq!(png_dimensions(&header), Some((2400, 1350)));
    assert_eq!(
        png_dimensions(b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR\x00\x00\x09"),
        None
    );
    assert_eq!(png_dimensions(b"not a png image at all!!"), None);
}

#[test]
fn hidden_screenshot_warning_only_fires_when_document_is_not_visible() {
    assert_eq!(hidden_screenshot_warning(Some("visible")), None);
    assert_eq!(hidden_screenshot_warning(None), None);
    assert_eq!(hidden_screenshot_warning(Some("")), None);

    let warning = hidden_screenshot_warning(Some("hidden")).expect("hidden tab warns");
    assert!(warning.contains("hidden"), "{warning}");
    assert!(warning.contains("requestAnimationFrame"), "{warning}");
    assert!(warning.contains("animations"), "{warning}");
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn untargeted_drive_navigate_and_handoff_do_not_pre_mark_active_artifact_or_sibling() {
    use crate::{BrowserDownload, BrowserShortcut, Host, ParentView, TabPage};
    use sikemux_process::sync::Locked;
    use std::sync::Arc;

    struct TestHost;
    impl Host for TestHost {
        fn window(&self) -> Result<ParentView, String> {
            Err("headless".into())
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
        fn downloaded(&self, _: &BrowserDownload) {}
        fn acting(&self, _: &str) {}
        fn shortcut(&self, _: BrowserShortcut) {}
    }

    assert!(manages_own_acting("browser.drive", &json!({})));
    assert!(manages_own_acting(
        "browser.navigate",
        &json!({ "url": "https://colab.research.google.com", "newTab": true })
    ));
    assert!(manages_own_acting(
        "browser.navigate",
        &json!({ "go": "reload" })
    ));
    assert!(manages_own_acting("browser.handoff", &json!({})));
    assert!(manages_own_acting("browser.tab.close", &json!({})));
    assert!(manages_own_acting(
        "browser.record",
        &json!({ "stop": true })
    ));
    assert!(!manages_own_acting("browser.click", &json!({})));
    assert!(!manages_own_acting("browser.state", &json!({})));
    assert!(!manages_own_acting("browser.record", &json!({})));

    let manager = BrowserManager::new(Arc::new(TestHost));
    let agent = "agent-chief";

    let pages_dir = tempfile::tempdir().unwrap();
    let page_file = pages_dir
        .path()
        .join("3b6b3e1234567890abcdef1234567890.html");
    std::fs::write(&page_file, "<!doctype html><title>Artifact</title>").unwrap();
    let artifact_url = manager.local_page_url(&page_file, None, None).unwrap();

    {
        let mut agents = manager.agents.locked();
        let entry = agents.entry(agent.to_owned()).or_default();
        entry.strip.insert(
            "tab-colab".into(),
            TabPage {
                url: "https://colab.research.google.com".into(),
                ..TabPage::default()
            },
        );
        entry.strip.insert(
            "tab-sibling".into(),
            TabPage {
                url: "https://example.com".into(),
                ..TabPage::default()
            },
        );
        entry.strip.insert(
            "tab-artifact".into(),
            TabPage {
                title: "Evidence-Backed GPU Plan".into(),
                url: artifact_url,
                preview: true,
                artifact_group: Some((agent.to_owned(), "Evidence-Backed GPU Plan".into())),
                ..TabPage::default()
            },
        );
    }

    let run_call = |method: &'static str, params: Value| {
        let manager = Arc::clone(&manager);
        let req = HarnessRequest {
            id: "req-1".into(),
            method: method.into(),
            params,
            project: String::new(),
            agent_id: Some(agent.into()),
        };
        std::thread::spawn(move || execute_with_host(&manager, &req, None, None, &[]))
            .join()
            .unwrap()
    };

    // browser.drive without top-level tabId while artifact tab is active must not mark artifact or siblings.
    let _ = run_call("browser.drive", json!({ "script": "return 1;" }));
    let acting_after_drive: Vec<String> = manager
        .snapshot(agent)
        .unwrap()
        .tabs
        .into_iter()
        .filter(|t| t.acting)
        .map(|t| t.id)
        .collect();
    assert!(acting_after_drive.is_empty(), "{acting_after_drive:?}");

    // Switch active tab to sibling browser tab and run browser.drive (no tabId) + browser.handoff status:
    // sibling browser tab must stay unhighlighted when untouched.
    {
        let mut agents = manager.agents.locked();
        agents.get_mut(agent).unwrap().strip.activate("tab-sibling");
    }
    let _ = run_call("browser.drive", json!({ "script": "return 1;" }));
    let _ = run_call("browser.handoff", json!({}));
    let acting_after_sibling: Vec<String> = manager
        .snapshot(agent)
        .unwrap()
        .tabs
        .into_iter()
        .filter(|t| t.acting)
        .map(|t| t.id)
        .collect();
    assert!(acting_after_sibling.is_empty(), "{acting_after_sibling:?}");
}

#[test]
fn allowed_page_roots_accepts_unix_tmp_and_agent_temp_without_weakening_containment() {
    let project = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let own_temp = data
        .path()
        .join(sikemux_process::files::AGENT_TEMP_DIR)
        .join("agent-okkotsu");
    let other_temp = data
        .path()
        .join(sikemux_process::files::AGENT_TEMP_DIR)
        .join("agent-other");
    std::fs::create_dir_all(&own_temp).unwrap();
    std::fs::create_dir_all(&other_temp).unwrap();

    let own_page = own_temp.join("mockup.html");
    std::fs::write(&own_page, "<!doctype html><h1>Own temp</h1>").unwrap();
    let other_page = other_temp.join("secret.html");
    std::fs::write(&other_page, "<!doctype html><h1>Other temp</h1>").unwrap();

    let own_temp_real = sikemux_process::files::real_path(&own_temp).unwrap();
    let roots = allowed_page_roots_with(
        project.path().to_str().unwrap(),
        &own_page,
        std::slice::from_ref(&own_temp_real),
    );
    let root_refs: Vec<&std::path::Path> = roots.iter().map(PathBuf::as_path).collect();
    assert!(
        sikemux_pages::build(&own_page, None, Some(&root_refs)).is_ok(),
        "calling agent temp file should build: roots={roots:?}"
    );

    let roots = allowed_page_roots_with(
        project.path().to_str().unwrap(),
        &other_page,
        std::slice::from_ref(&own_temp_real),
    );
    let root_refs: Vec<&std::path::Path> = roots.iter().map(PathBuf::as_path).collect();
    let err = sikemux_pages::build(&other_page, None, Some(&root_refs)).unwrap_err();
    assert!(err.contains("outside the allowed folder"), "{err}");

    #[cfg(unix)]
    {
        let missing_tmpdir = data.path().join("deleted-tmpdir");
        let temp_roots = sikemux_process::files::temp_roots_with(
            &missing_tmpdir,
            Some(data.path()),
            Some("agent-okkotsu"),
        );
        let unix_tmp_dir = tempfile::Builder::new()
            .prefix("sikemux-page-ops-")
            .tempdir_in("/tmp")
            .unwrap();
        let tmp_page = unix_tmp_dir.path().join("mockup.html");
        std::fs::write(&tmp_page, "<!doctype html><h1>Unix tmp</h1>").unwrap();
        let roots =
            allowed_page_roots_with(project.path().to_str().unwrap(), &tmp_page, &temp_roots);
        let root_refs: Vec<&std::path::Path> = roots.iter().map(PathBuf::as_path).collect();
        assert!(
            sikemux_pages::build(&tmp_page, None, Some(&root_refs)).is_ok(),
            "/tmp file should build even when TMPDIR is deleted or elsewhere: roots={roots:?}"
        );

        let symlink_escape = unix_tmp_dir.path().join("escape-link.html");
        std::os::unix::fs::symlink("/etc/hosts", &symlink_escape).unwrap();
        let roots = allowed_page_roots_with(
            project.path().to_str().unwrap(),
            &symlink_escape,
            &temp_roots,
        );
        let root_refs: Vec<&std::path::Path> = roots.iter().map(PathBuf::as_path).collect();
        let err = sikemux_pages::build(&symlink_escape, None, Some(&root_refs)).unwrap_err();
        assert!(err.contains("outside the allowed folder"), "{err}");
    }
}

#[test]
fn preview_text_audit_allows_long_unfolded_reports_without_folding_nag() {
    let long_report = "cohesive report prose ".repeat(400);
    let warnings = audit_preview_text(&long_report, &long_report, &[]);
    assert!(
        warnings.is_empty(),
        "long unfolded reports must not trigger folding warnings: {warnings:?}"
    );

    let with_issues = format!("{long_report} — reach out to alice@realcompany.io");
    let warnings = audit_preview_text(&with_issues, &with_issues, &[]);
    assert!(warnings.iter().any(|w| w["kind"] == "emDash"));
    assert!(warnings.iter().any(|w| w["kind"] == "piiEmail"));
    assert!(!warnings.iter().any(|w| w["kind"] == "unfoldedTooLong"));
}

#[test]
fn preview_pii_email_ignores_masked_emails_and_flags_real_ones() {
    let masked_samples = [
        "vik•••s@gmail.com",
        "kis•••i@gmail.com",
        "k***@sikemux.com",
        "vik***s@gmail.com",
        "vik…s@gmail.com",
        "vik···s@gmail.com",
        "vik...s@gmail.com",
        "...s@gmail.com",
        "k...@sikemux.com",
        "vikxxxs@gmail.com",
        "xxx@gmail.com",
        "k_xxx@sikemux.com",
        "kXXXs@gmail.com",
        "Claude·vik•••s@gmail.com",
        "Claude·vik···s@gmail.com",
    ];
    let masked_text = masked_samples.join(" ");
    let warnings = audit_preview_text(&masked_text, &masked_text, &[]);
    assert!(
        !warnings.iter().any(|w| w["kind"] == "piiEmail"),
        "masked emails must not trigger piiEmail: {warnings:?}"
    );

    let real_samples = [
        "kishore@sikemux.com",
        "alice@realcompany.io.",
        "(alex@sikemux.com)",
        "Claude·bob@realcompany.io",
    ];
    for sample in real_samples {
        let warnings = audit_preview_text(sample, sample, &[]);
        assert!(
            warnings.iter().any(|w| w["kind"] == "piiEmail"),
            "real email {sample:?} must still trigger piiEmail: {warnings:?}"
        );
    }
}

#[test]
fn preview_lint_keeps_inline_masked_email_spans_joined_while_catching_real_emails() {
    let run_nodes = |nodes_js: &str| -> Value {
        let rt = rquickjs::Runtime::new().unwrap();
        let ctx = rquickjs::Context::full(&rt).unwrap();
        let raw: String = ctx.with(|ctx| {
            let harness = format!(
                r#"(() => {{
                    const mkEl = (tagName, display, parent) => ({{
                        nodeType: 1,
                        tagName,
                        hidden: false,
                        parentElement: parent,
                        _style: {{ display, visibility: "visible", opacity: "1", color: "rgb(0, 0, 0)", backgroundColor: "rgba(0, 0, 0, 0)" }},
                        getBoundingClientRect: () => ({{ width: 100, height: 16 }}),
                        closest: () => null,
                    }});
                    const mkText = (nodeValue, parent) => ({{ nodeType: 3, nodeValue, parentElement: parent }});
                    const doc = {{ scrollWidth: 1120, clientWidth: 1120, _style: {{ fontFamily: "sans-serif" }}, hasAttribute: () => false }};
                    const body = {{
                        nodeType: 1,
                        tagName: "BODY",
                        hidden: false,
                        parentElement: null,
                        scrollWidth: 1120,
                        _style: {{ display: "block", fontFamily: "sans-serif", color: "rgb(0, 0, 0)", backgroundColor: "rgb(255, 255, 255)" }},
                        hasAttribute: () => false,
                        querySelectorAll: () => [],
                        getBoundingClientRect: () => ({{ width: 1120, height: 800 }}),
                        closest: () => null,
                    }};
                    const nodes = ({nodes_js})(body, mkEl, mkText);
                    let idx = 0;
                    globalThis.window = globalThis;
                    globalThis.NodeFilter = {{ SHOW_ELEMENT: 1, SHOW_TEXT: 4 }};
                    globalThis.getComputedStyle = (el) => (el && el._style) || {{}};
                    globalThis.document = {{
                        documentElement: doc,
                        body,
                        fonts: [],
                        querySelector: (sel) => sel.includes("viewport") ? {{ hasAttribute: () => false, getAttribute: () => "width=device-width, initial-scale=1" }} : null,
                        createTreeWalker: () => ({{ nextNode: () => (idx < nodes.length ? nodes[idx++] : null) }}),
                    }};
                }})();
                (() => {{
                    {PREVIEW_LINT_SCRIPT}
                }})()"#
            );
            ctx.eval::<String, _>(harness.as_str()).unwrap()
        });
        serde_json::from_str(&raw).unwrap()
    };

    // Masked email styled with an inline `<i class="red">•••</i>` inside `<span class="who">`
    // must remain a single token (`Claude·vik•••s@gmail.com`) instead of leaking `s@gmail.com`.
    let masked = run_nodes(
        r#"(body, mkEl, mkText) => {
            const idc = mkEl("DIV", "flex", body);
            const who = mkEl("SPAN", "inline", idc);
            const bold = mkEl("B", "inline", who);
            const sep = mkEl("I", "inline", who);
            const red = mkEl("I", "inline", who);
            return [
                idc, who, bold, mkText("Claude", bold),
                sep, mkText("·", sep),
                mkText("vik", who), red, mkText("•••", red), mkText("s@gmail.com", who),
            ];
        }"#,
    );
    let visible = masked["visibleText"].as_str().unwrap_or_default();
    let prose = masked["proseText"].as_str().unwrap_or_default();
    let warnings = audit_preview_text(visible, prose, &[]);
    assert!(
        !warnings.iter().any(|w| w["kind"] == "piiEmail"),
        "inline masked email should not warn (visible={visible:?}): {warnings:?}"
    );

    // Real email in the same `<span class="who">` after `<i class="sep">·</i>`, and real email
    // after `<br>`, must both still be caught.
    let real = run_nodes(
        r#"(body, mkEl, mkText) => {
            const idc = mkEl("DIV", "flex", body);
            const who = mkEl("SPAN", "inline", idc);
            const bold = mkEl("B", "inline", who);
            const sep = mkEl("I", "inline", who);
            const br = mkEl("BR", "inline", body);
            return [
                idc, who, bold, mkText("Claude", bold),
                sep, mkText("·", sep),
                mkText("kishore@sikemux.com", who),
                br, mkText("s@gmail.com", body),
            ];
        }"#,
    );
    let visible = real["visibleText"].as_str().unwrap_or_default();
    let prose = real["proseText"].as_str().unwrap_or_default();
    let warnings = audit_preview_text(visible, prose, &[]);
    let email_warning = warnings.iter().find(|w| w["kind"] == "piiEmail");
    assert_eq!(
        email_warning.and_then(|w| w["count"].as_u64()),
        Some(2),
        "expected both real emails to be flagged (visible={visible:?}): {warnings:?}"
    );
}

#[test]
fn preview_content_audit_catches_wall_of_text_wide_tables_and_code_path_jargon() {
    let huge = "dense audit prose explaining internal widgets ".repeat(400);
    let non_pre = format!(
        "{huge} Check app/src/chat/sync.rs:42, app/src/agents/terminal_pages.rs:118, \
         crates/sikemux-core/src/server/harness/pages.rs:943, and server/src/routes/auth.ts:45."
    );
    let wide_tables = vec![sikemux_pages::WideTable {
        columns: 6,
        sample: "Screen | File | Line | Owner | Severity | Status".to_owned(),
    }];
    let warnings = audit_preview_content(&non_pre, &huge, &non_pre, &wide_tables, &[]);
    assert!(warnings.iter().any(|w| w["kind"] == "wallOfText"));
    assert!(warnings
        .iter()
        .any(|w| w["kind"] == "wideTable" && w["maxColumns"] == 6));
    assert!(warnings
        .iter()
        .any(|w| w["kind"] == "codePathJargon" && w["count"] == 4));
}

#[test]
#[allow(clippy::unwrap_used)]
fn gap2_redact_text_and_value_catch_encoded_password_variants_without_corrupting_normal_text() {
    let secrets = vec![r#"p&ss+w"rd <1>\ok"#.to_owned()];
    let mut payload = json!({
        "calls": [
            {
                "method": "POST",
                "url": "https://app.example/api/login",
                "requestBody": "email=alice%40example.com&pw=p%26ss%2Bw%22rd+%3C1%3E%5Cok",
            },
            {
                "method": "POST",
                "url": "https://app.example/api/login-lower",
                "requestBody": "pw=p%26ss%2bw%22rd%20%3c1%3e%5cok",
            },
            {
                "method": "POST",
                "url": "https://app.example/api/json",
                "requestBody": r#"{"email":"alice@example.com","pw":"p&ss+w\"rd <1>\\ok"}"#,
            },
            {
                "method": "POST",
                "url": "https://app.example/api/json-unicode",
                "requestBody": r#"{"pw":"p\u0026ss+w\"rd \u003c1\u003e\\ok"}"#,
            },
            {
                "method": "GET",
                "url": "https://app.example/echo",
                "body": "<div>p&amp;ss+w&quot;rd &lt;1&gt;\\ok</div>",
            },
        ],
        "normalText": "alice@example.com signed in with 200 OK & zero errors",
    });

    redact_value(&mut payload, &secrets);

    let serialized = serde_json::to_string(&payload).unwrap();
    for leaked in [
        "p%26ss",
        "p&amp;ss",
        r"p\u0026ss",
        r#"p&ss+w\"rd"#,
        "w%22rd",
        "%5Cok",
        "%5cok",
    ] {
        assert!(
            !serialized.contains(leaked),
            "encoded secret fragment {leaked:?} leaked in {serialized}"
        );
    }
    assert_eq!(
        payload["normalText"].as_str(),
        Some("alice@example.com signed in with 200 OK & zero errors")
    );
}

#[test]
#[allow(clippy::unwrap_used)]
fn gap3_page_js_masks_password_even_after_show_password_toggle_and_in_names() {
    let rt = rquickjs::Runtime::new().unwrap();
    let ctx = rquickjs::Context::full(&rt).unwrap();

    let raw: String = ctx.with(|ctx| {
        let harness = format!(
            r##"(() => {{
                const listeners = {{}};
                const attrs = {{ type: "password", id: "pw", name: "password", placeholder: "Password" }};
                const doc = {{
                    title: "Sign in",
                    readyState: "complete",
                    defaultView: null,
                    addEventListener: (ev, fn) => {{ (listeners[ev] = listeners[ev] || []).push(fn); }},
                    querySelectorAll: () => [pw],
                    querySelector: (sel) => (sel === "#pw" ? pw : null),
                    elementFromPoint: () => pw,
                    elementsFromPoint: () => [pw],
                    createTreeWalker: (_root, what) => {{
                        let sent = false;
                        return {{ nextNode: () => (what === 4 || sent ? null : ((sent = true), pw)) }};
                    }},
                }};
                const pw = {{
                    tagName: "INPUT",
                    nodeType: 1,
                    type: "password",
                    value: "MyTopS3cr3t!",
                    disabled: false,
                    readOnly: false,
                    hidden: false,
                    isConnected: true,
                    labels: [],
                    innerText: "",
                    textContent: "",
                    parentElement: null,
                    children: [],
                    ownerDocument: doc,
                    getRootNode: () => doc,
                    getAttribute: (k) => (k in attrs ? attrs[k] : null),
                    setAttribute: (k, v) => {{ attrs[k] = String(v); }},
                    hasAttribute: (k) => k in attrs,
                    matches: (sel) => sel.includes("input") || sel === "#pw",
                    closest: () => null,
                    querySelectorAll: () => [],
                    getBoundingClientRect: () => ({{ left: 10, top: 10, right: 210, bottom: 40, width: 200, height: 30 }}),
                }};
                const docEl = {{
                    tagName: "HTML",
                    nodeType: 1,
                    scrollWidth: 1000,
                    scrollHeight: 800,
                    clientWidth: 1000,
                    clientHeight: 800,
                    ownerDocument: doc,
                    getRootNode: () => doc,
                    contains: () => true,
                    getBoundingClientRect: () => ({{ left: 0, top: 0, width: 1000, height: 800 }}),
                }};
                const body = {{
                    tagName: "BODY",
                    nodeType: 1,
                    innerText: "Sign in",
                    textContent: "Sign in",
                    scrollWidth: 1000,
                    scrollHeight: 800,
                    children: [pw],
                    ownerDocument: doc,
                    getRootNode: () => doc,
                    querySelectorAll: () => [pw],
                    contains: () => true,
                    getBoundingClientRect: () => ({{ left: 0, top: 0, width: 1000, height: 800 }}),
                }};
                doc.documentElement = docEl;
                doc.body = body;
                doc.activeElement = pw;
                doc.defaultView = globalThis;
                globalThis.window = globalThis;
                globalThis.addEventListener = () => {{}};
                globalThis.removeEventListener = () => {{}};
                globalThis.innerWidth = 1000;
                globalThis.innerHeight = 800;
                globalThis.scrollX = 0;
                globalThis.scrollY = 0;
                globalThis.NodeFilter = {{ SHOW_ELEMENT: 1, SHOW_TEXT: 4 }};
                globalThis.Node = {{ ELEMENT_NODE: 1, TEXT_NODE: 3 }};
                globalThis.Element = function() {{}};
                globalThis.HTMLElement = function() {{}};
                globalThis.ShadowRoot = function() {{}};
                globalThis.CSS = {{ escape: (s) => s }};
                globalThis.getComputedStyle = () => ({{ display: "block", visibility: "visible", opacity: "1", pointerEvents: "auto" }});
                globalThis.MutationObserver = class {{
                    constructor(cb) {{ this.cb = cb; }}
                    observe() {{}}
                }};
                globalThis.document = doc;
                globalThis.location = {{ href: "https://app.example/login", origin: "https://app.example" }};

                {PAGE_SCRIPT}

                // Simulate human typing while type="password" so page.js latches it into blindElements.
                for (const fn of listeners.input || []) {{
                    fn({{ target: pw, composedPath: () => [pw] }});
                }}

                // Now simulate clicking the site's "Show password" toggle: type becomes "text"!
                pw.type = "text";
                pw.setAttribute("type", "text");

                const st = window.__sikemux.state(true, null, false);
                const ext = window.__sikemux.extract("#pw", null);
                const found = window.__sikemux.find("MyTopS3cr3t!", null);
                const val = window.__sikemux.valueOf({{ selector: "#pw" }});
                return JSON.stringify({{ st, ext, found, val }});
            }})()"##
        );
        ctx.eval::<String, _>(harness.as_str()).unwrap_or_else(|e| {
            let caught = ctx.catch();
            panic!("QuickJS error {e:?}: {:?}", caught);
        })
    });

    assert!(
        !raw.contains("MyTopS3cr3t!"),
        "Gap #3 regression: toggled password field leaked in page.js snapshot: {raw}"
    );
    let parsed: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(parsed["val"]["value"], json!("••••••••••••"));
    assert_eq!(parsed["val"]["valueLength"], json!(12));
    assert_eq!(parsed["found"]["matches"], json!(0));
}

#[test]
#[allow(clippy::unwrap_used)]
fn gap1_recorder_js_scrubs_password_fields_in_fetch_and_xhr_request_bodies() {
    let rt = rquickjs::Runtime::new().unwrap();
    let ctx = rquickjs::Context::full(&rt).unwrap();

    let raw: String = ctx.with(|ctx| {
        let harness = format!(
            r#"(() => {{
                globalThis.window = globalThis;
                globalThis.top = globalThis;
                globalThis.console = {{ log() {{}}, info() {{}}, warn() {{}}, error() {{}}, debug() {{}} }};
                globalThis.location = {{ href: "https://app.example/login", origin: "https://app.example" }};
                globalThis.performance = {{ now: () => 10 }};
                globalThis.addEventListener = () => {{}};
                globalThis.URLSearchParams = class {{
                    constructor(init) {{
                        this._pairs = [];
                        if (typeof init === "string") {{
                            for (const part of init.split("&")) {{
                                if (!part) continue;
                                const i = part.indexOf("=");
                                const k = decodeURIComponent(i >= 0 ? part.slice(0, i) : part);
                                const v = decodeURIComponent(i >= 0 ? part.slice(i + 1) : "");
                                this._pairs.push([k, v]);
                            }}
                        }}
                    }}
                    keys() {{ return this._pairs.map(([k]) => k); }}
                    getAll(key) {{ return this._pairs.filter(([k]) => k === key).map(([, v]) => v); }}
                    set(key, val) {{
                        let replaced = false;
                        this._pairs = this._pairs.filter(([k]) => {{
                            if (k !== key) return true;
                            if (!replaced) {{ replaced = true; return true; }}
                            return false;
                        }}).map(([k, v]) => (k === key ? [k, val] : [k, v]));
                        if (!replaced) this._pairs.push([key, val]);
                    }}
                    toString() {{
                        return this._pairs.map(([k, v]) => `${{encodeURIComponent(k)}}=${{encodeURIComponent(v)}}`).join("&");
                    }}
                }};
                globalThis.fetch = () => Promise.resolve({{
                    status: 200,
                    statusText: "OK",
                    headers: {{ get: () => "application/json" }},
                    clone: () => ({{ text: () => Promise.resolve("{{\"ok\":true}}") }}),
                }});
                class MockXhr {{
                    open() {{}}
                    setRequestHeader() {{}}
                    abort() {{}}
                    addEventListener() {{}}
                    send() {{}}
                }}
                globalThis.XMLHttpRequest = MockXhr;

                {RECORDER_SCRIPT}

                window.fetch("https://app.example/api/login", {{
                    method: "POST",
                    body: JSON.stringify({{ email: "alice@example.com", password: "PlainJsonSecret!" }}),
                }});
                const xhr = new XMLHttpRequest();
                xhr.open("POST", "https://app.example/api/form");
                xhr.send("username=alice&password=FormEncodedSecret%261");

                const records = ({RECORDS_SCRIPT});
                return JSON.stringify(records.network(10, null, null, null, null));
            }})()"#,
            RECORDER_SCRIPT = crate::RECORDER_SCRIPT,
            RECORDS_SCRIPT = crate::RECORDS_SCRIPT,
        );
        ctx.eval::<String, _>(harness.as_str()).unwrap()
    });

    assert!(
        !raw.contains("PlainJsonSecret!"),
        "JSON password leaked in recorder.js: {raw}"
    );
    assert!(
        !raw.contains("FormEncodedSecret"),
        "form password leaked in recorder.js: {raw}"
    );
    assert!(raw.contains("alice@example.com"));
    assert!(raw.contains("username=alice"));
}

#[test]
#[allow(clippy::unwrap_used)]
fn gap1_browser_manager_records_typed_password_variants_and_guards_signing_in() {
    use std::sync::Arc;

    struct DummyHost;
    impl crate::Host for DummyHost {
        fn window(&self) -> Result<crate::ParentView, String> {
            Err("no window".into())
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
        fn downloaded(&self, _download: &crate::BrowserDownload) {}
        fn acting(&self, _agent_id: &str) {}
        fn shortcut(&self, _shortcut: crate::BrowserShortcut) {}
    }

    let manager = BrowserManager::new(Arc::new(DummyHost));
    let tab_id = "tab-gap1-test";
    crate::person::note_typed_for_test(tab_id);

    manager.handle_login_message(
        "agent-1",
        tab_id,
        "https://app.example.com/login".into(),
        true,
        false,
        &json!({
            "kind": "typing",
            "hasValue": true,
            "password": "P@ss&word+1",
            "username": "alice@example.com",
            "title": "Sign in",
        })
        .to_string(),
    );

    assert!(manager.is_signing_in(tab_id));
    assert!(manager.guard_signing_in(tab_id).is_err());

    let secrets = manager.blind_secrets_for("agent-1", Some(tab_id));
    assert!(secrets.iter().any(|s| s == "P@ss&word+1"));
    assert!(secrets.iter().any(|s| s.contains("%26")));

    let mut net_payload = json!({
        "calls": [
            { "requestBody": "pw=P%40ss%26word%2B1" },
            { "requestBody": r#"{"pw":"P@ss\u0026word+1"}"# },
        ]
    });
    redact_value_preexpanded(&mut net_payload, &secrets);
    let dumped = serde_json::to_string(&net_payload).unwrap();
    assert!(!dumped.contains("P%40ss"));
    assert!(!dumped.contains(r"P@ss\u0026"));

    // Submit promotes finalized password to persistent blind_secrets.
    manager.handle_login_message(
        "agent-1",
        tab_id,
        "https://app.example.com/login".into(),
        true,
        false,
        &json!({
            "kind": "submit",
            "mode": "form",
            "password": "P@ss&word+1",
            "username": "alice@example.com",
            "title": "Sign in",
        })
        .to_string(),
    );

    // Agent action drops pending login capture, clears signing-in guard, and KEEPS finalized redaction tokens.
    manager.drop_login_capture_for_agent_action(tab_id);
    assert!(!manager.is_signing_in(tab_id));
    assert!(manager.pending_login_offer(tab_id).is_none());
    assert!(!manager
        .blind_secrets_for("agent-1", Some(tab_id))
        .is_empty());

    crate::person::release_person_lock(tab_id);
}

#[test]
#[allow(clippy::unwrap_used)]
fn p0_1_no_prefix_pollution_and_per_tab_redaction_scoping() {
    use std::sync::Arc;

    struct DummyHost;
    impl crate::Host for DummyHost {
        fn window(&self) -> Result<crate::ParentView, String> {
            Err("no window".into())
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
        fn downloaded(&self, _download: &crate::BrowserDownload) {}
        fn acting(&self, _agent_id: &str) {}
        fn shortcut(&self, _shortcut: crate::BrowserShortcut) {}
    }

    let manager = BrowserManager::new(Arc::new(DummyHost));
    let tab_a = "tab-p01-a";
    let tab_b = "tab-p01-b";
    crate::person::note_typed_for_test(tab_a);

    // Simulate incremental keystrokes starting with common English/URL words.
    for prefix in ["com", "comp", "compl", "comple", "complex", "complex!99"] {
        manager.handle_login_message(
            "agent-1",
            tab_a,
            "https://app.example.com/login".into(),
            true,
            false,
            &json!({
                "kind": "typing",
                "hasValue": true,
                "password": prefix,
                "username": "alice",
                "title": "Sign in",
            })
            .to_string(),
        );
    }

    let while_typing = manager.blind_secrets_for("agent-1", Some(tab_a));
    assert!(while_typing.iter().any(|s| s == "complex!99"));
    // None of the earlier prefixes may have been accumulated!
    for prefix in ["com", "comp", "compl", "comple", "complex"] {
        assert!(
            !while_typing.iter().any(|s| s == prefix),
            "prefix {prefix:?} must not pollute blind_secrets: {while_typing:?}"
        );
    }

    // Normal URLs containing "com" or "complex" are untouched.
    let mut url_payload = json!({ "url": "https://complex.example.com/app", "body": "complex!99" });
    redact_value_preexpanded(&mut url_payload, &while_typing);
    assert_eq!(url_payload["url"], json!("https://complex.example.com/app"));
    assert_eq!(url_payload["body"], json!("••••••••"));

    // Submitting clears the live slot and persists only the finalized password on tab_a.
    manager.handle_login_message(
        "agent-1",
        tab_a,
        "https://app.example.com/login".into(),
        true,
        false,
        &json!({
            "kind": "submit",
            "mode": "form",
            "password": "complex!99",
            "username": "alice",
            "title": "Sign in",
        })
        .to_string(),
    );

    // Tab B does NOT inherit tab A's secrets when scoped to tab_b.
    assert!(manager.blind_secrets_for("agent-1", Some(tab_b)).is_empty());

    // `redaction_scope_tab` scopes single-tab results to tab_b, and widens when `"tabs"` is present.
    assert_eq!(
        redaction_scope_tab(
            &manager,
            "agent-1",
            "browser.network",
            Some(tab_b),
            &Ok(json!({ "tabId": tab_b, "calls": [] })),
        ),
        Some(tab_b.to_owned())
    );
    assert_eq!(
        redaction_scope_tab(
            &manager,
            "agent-1",
            "browser.state",
            Some(tab_b),
            &Ok(json!({ "tabId": tab_b, "tabs": [] })),
        ),
        None
    );

    crate::person::release_person_lock(tab_a);
}

#[test]
#[allow(clippy::unwrap_used)]
fn p1_1_login_js_requires_is_trusted_and_supports_paste_and_trusted_programmatic_submit() {
    let rt = rquickjs::Runtime::new().unwrap();
    let ctx = rquickjs::Context::full(&rt).unwrap();

    let raw: String = ctx.with(|ctx| {
        let harness = format!(
            r#"(() => {{
                const posted = [];
                const listeners = {{}};
                const topMarked = [];
                const doc = {{
                    title: "Sign in",
                    addEventListener: (ev, fn) => {{ (listeners[ev] = listeners[ev] || []).push(fn); }},
                    querySelectorAll: () => [pw],
                    createTreeWalker: () => ({{ nextNode: () => null }}),
                }};
                const form = {{
                    tagName: "FORM",
                    querySelectorAll: () => [pw],
                    ownerDocument: doc,
                }};
                const pw = {{
                    tagName: "INPUT",
                    type: "password",
                    value: "UntrustedPw!",
                    form,
                    disabled: false,
                    hidden: false,
                    isConnected: true,
                    labels: [],
                    ownerDocument: doc,
                    getAttribute: (k) => (k === "type" ? "password" : null),
                    closest: () => null,
                    getBoundingClientRect: () => ({{ width: 100, height: 24 }}),
                    compareDocumentPosition: () => 0,
                }};
                doc.documentElement = {{ tagName: "HTML" }};
                globalThis.window = globalThis;
                globalThis.top = {{ __sikemuxMarkBlind: (el) => topMarked.push(el) }};
                globalThis.document = doc;
                globalThis.NodeFilter = {{ SHOW_ELEMENT: 1 }};
                globalThis.Node = {{ DOCUMENT_POSITION_FOLLOWING: 4 }};
                globalThis.getComputedStyle = () => ({{ display: "block", visibility: "visible", opacity: "1" }});
                globalThis.MutationObserver = class {{ observe() {{}} }};
                globalThis.addEventListener = () => {{}};
                globalThis.setTimeout = (fn) => fn();
                globalThis.clearTimeout = () => {{}};
                globalThis.queueMicrotask = (fn) => fn();
                globalThis.webkit = {{
                    messageHandlers: {{
                        sikemuxLogin: {{ postMessage: (msg) => posted.push(JSON.parse(msg)) }},
                    }},
                }};

                {LOGIN_SCRIPT}

                const fire = (ev, obj) => {{
                    for (const fn of listeners[ev] || []) fn(obj);
                }};

                // Untrusted events from page scripts must ALL be ignored!
                fire("focusin", {{ isTrusted: false, target: pw, composedPath: () => [pw] }});
                fire("input", {{ isTrusted: false, target: pw, composedPath: () => [pw] }});
                fire("focusout", {{ isTrusted: false, target: pw, composedPath: () => [pw] }});
                fire("keydown", {{ isTrusted: false, key: "Enter", target: pw, composedPath: () => [pw] }});
                fire("submit", {{ isTrusted: false, target: form }});
                const afterUntrusted = posted.length;

                // Trusted paste records typing + marks top.__sikemuxMarkBlind across same-origin frames.
                pw.value = "TrustedPasted#1";
                fire("paste", {{ isTrusted: true, target: pw, composedPath: () => [pw] }});

                // Programmatic submit AFTER trusted input IS accepted.
                fire("submit", {{ isTrusted: false, target: form }});

                return JSON.stringify({{ afterUntrusted, posted, topMarkedCount: topMarked.length }});
            }})()"#,
            LOGIN_SCRIPT = crate::LOGIN_SCRIPT,
        );
        ctx.eval::<String, _>(harness.as_str()).unwrap()
    });

    let parsed: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(parsed["afterUntrusted"], json!(0));
    assert!(parsed["topMarkedCount"].as_u64().unwrap() >= 1);
    let posted = parsed["posted"].as_array().unwrap();
    assert!(posted
        .iter()
        .any(|m| m["kind"] == "typing" && m["password"] == "TrustedPasted#1"));
    assert!(posted
        .iter()
        .any(|m| m["kind"] == "submit" && m["password"] == "TrustedPasted#1"));
}

#[test]
#[allow(clippy::unwrap_used)]
fn p1_2_recorder_js_scrubs_broad_keys_url_query_response_body_and_live_passwords() {
    let rt = rquickjs::Runtime::new().unwrap();
    let ctx = rquickjs::Context::full(&rt).unwrap();

    let raw: String = ctx.with(|ctx| {
        let harness = format!(
            r#"(() => {{
                const pwEl = {{
                    tagName: "INPUT",
                    type: "password",
                    value: "LiveField#77",
                    isConnected: true,
                    getAttribute: (k) => (k === "type" ? "password" : null),
                }};
                globalThis.document = {{
                    addEventListener: () => {{}},
                    querySelectorAll: () => [pwEl],
                }};
                globalThis.window = globalThis;
                globalThis.top = globalThis;
                globalThis.console = {{ log() {{}}, info() {{}}, warn() {{}}, error() {{}}, debug() {{}} }};
                globalThis.location = {{ href: "https://app.example/login", origin: "https://app.example" }};
                globalThis.performance = {{ now: () => 10 }};
                globalThis.addEventListener = () => {{}};
                globalThis.URLSearchParams = class {{
                    constructor(init) {{
                        this._pairs = [];
                        if (Array.isArray(init)) {{
                            for (const [k, v] of init) this._pairs.push([String(k), String(v)]);
                        }} else if (typeof init === "string") {{
                            for (const part of init.split("&")) {{
                                if (!part) continue;
                                const i = part.indexOf("=");
                                const k = decodeURIComponent((i >= 0 ? part.slice(0, i) : part).replace(/\+/g, " "));
                                const v = decodeURIComponent((i >= 0 ? part.slice(i + 1) : "").replace(/\+/g, " "));
                                this._pairs.push([k, v]);
                            }}
                        }}
                    }}
                    keys() {{ return this._pairs.map(([k]) => k); }}
                    getAll(key) {{ return this._pairs.filter(([k]) => k === key).map(([, v]) => v); }}
                    set(key, val) {{
                        let replaced = false;
                        this._pairs = this._pairs.filter(([k]) => {{
                            if (k !== key) return true;
                            if (!replaced) {{ replaced = true; return true; }}
                            return false;
                        }}).map(([k, v]) => (k === key ? [k, val] : [k, v]));
                        if (!replaced) this._pairs.push([key, val]);
                    }}
                    toString() {{
                        return this._pairs.map(([k, v]) => `${{encodeURIComponent(k)}}=${{encodeURIComponent(v)}}`).join("&");
                    }}
                }};
                globalThis.fetch = () => Promise.resolve({{
                    status: 200,
                    statusText: "OK",
                    headers: {{ get: () => "application/json" }},
                    clone: () => ({{ text: () => Promise.resolve('{{"ok":true,"secret":"RespSecret!9"}}') }}),
                }});
                class MockXhr {{
                    constructor() {{ this._listeners = {{}}; this.responseType = ""; this.status = 200; this.statusText = "OK"; this.responseText = '{{"j_password":"EchoedResp#2","bypass":"keep-me"}}'; }}
                    open() {{}}
                    setRequestHeader() {{}}
                    abort() {{}}
                    getResponseHeader() {{ return "application/json"; }}
                    addEventListener(ev, fn) {{ (this._listeners[ev] = this._listeners[ev] || []).push(fn); }}
                    send() {{ for (const fn of this._listeners.loadend || []) fn.call(this); }}
                }}
                globalThis.XMLHttpRequest = MockXhr;

                {RECORDER_SCRIPT}

                // Broad field names + query param + arbitrary field holding live password input value
                window.fetch("https://app.example/api/login?pwd=QueryPwd99&user=alice", {{
                    method: "POST",
                    body: JSON.stringify({{
                        pw: "ShortPwKey!1",
                        pass: "PassKey!2",
                        password_confirmation: "ConfirmPw!3",
                        arbitrary_f1: "LiveField#77",
                        bypass: "keep-bypass",
                        compass: "keep-compass",
                    }}),
                }});
                const xhr = new XMLHttpRequest();
                xhr.open("POST", "https://app.example/api/form?j_password=UrlJavaPw88");
                xhr.send("user[password]=BracketPw!4&username=alice");

                const records = ({RECORDS_SCRIPT});
                return JSON.stringify(records.network(10, null, null, null, null));
            }})()"#,
            RECORDER_SCRIPT = crate::RECORDER_SCRIPT,
            RECORDS_SCRIPT = crate::RECORDS_SCRIPT,
        );
        ctx.eval::<String, _>(harness.as_str()).unwrap()
    });

    for leaked in [
        "QueryPwd99",
        "ShortPwKey!1",
        "PassKey!2",
        "ConfirmPw!3",
        "LiveField#77",
        "UrlJavaPw88",
        "BracketPw!4",
        "EchoedResp#2",
    ] {
        assert!(
            !raw.contains(leaked),
            "P1-2 regression: {leaked:?} leaked in recorder.js output: {raw}"
        );
    }
    assert!(raw.contains("keep-bypass"));
    assert!(raw.contains("keep-compass"));
    assert!(raw.contains("keep-me"));
}

#[test]
#[allow(clippy::unwrap_used)]
fn p1_3_page_js_masks_passwords_in_open_shadow_dom_same_origin_iframe_and_react_remount() {
    let rt = rquickjs::Runtime::new().unwrap();
    let ctx = rquickjs::Context::full(&rt).unwrap();

    let raw: String = ctx.with(|ctx| {
        let harness = format!(
            r##"(() => {{
                const makeInput = (doc, root, attrs, value) => ({{
                    tagName: "INPUT",
                    nodeType: 1,
                    type: attrs.type || "text",
                    id: attrs.id || "",
                    name: attrs.name || "",
                    value,
                    disabled: false,
                    readOnly: false,
                    hidden: false,
                    isConnected: true,
                    labels: [],
                    innerText: "",
                    textContent: "",
                    parentElement: null,
                    children: [],
                    ownerDocument: doc,
                    getRootNode: () => root,
                    getAttribute: (k) => (k in attrs ? attrs[k] : null),
                    setAttribute: (k, v) => {{ attrs[k] = String(v); }},
                    hasAttribute: (k) => k in attrs,
                    matches: (sel) => sel.includes("input"),
                    closest: () => null,
                    querySelectorAll: () => [],
                    getBoundingClientRect: () => ({{ left: 10, top: 10, right: 210, bottom: 40, width: 200, height: 30 }}),
                    compareDocumentPosition: () => 4,
                }});

                // 1. Open Shadow DOM password input (initially type="password", then toggled to "text")
                const shadowAttrs = {{ type: "password", id: "sh-pw" }};
                const shadowRoot = {{
                    nodeType: 11,
                    addEventListener: () => {{}},
                    querySelectorAll: (sel) => (sel === "#sh-pw" || sel === "input" ? [shadowPw] : []),
                }};
                // 2. Same-origin iframe password input (initially type="password", then toggled to "text")
                const iframeAttrs = {{ type: "password", id: "if-pw" }};
                const iframeDoc = {{
                    nodeType: 9,
                    defaultView: null,
                    addEventListener: () => {{}},
                    querySelectorAll: (sel) => (sel === "#if-pw" || sel === "input" ? [iframePw] : []),
                    createTreeWalker: (_root, what) => {{
                        const nodes = what === 4 ? [] : [iframePw];
                        let i = 0;
                        return {{ nextNode: () => (i < nodes.length ? nodes[i++] : null) }};
                    }},
                }};
                // 3. React remounted password input (never seen as type="password", mounted as type="text" name="currentPassword")
                const remountAttrs = {{ type: "text", name: "currentPassword", id: "react-pw" }};

                const doc = {{
                    nodeType: 9,
                    title: "Sign in",
                    readyState: "complete",
                    defaultView: null,
                    addEventListener: () => {{}},
                    querySelectorAll: (sel) => (sel === "#react-pw" || sel === "input" ? [remountPw] : []),
                    querySelector: () => null,
                    elementFromPoint: () => remountPw,
                    elementsFromPoint: () => [remountPw],
                    createTreeWalker: (root, what) => {{
                        const nodes =
                            what === 4
                                ? []
                                : root === shadowRoot
                                  ? [shadowPw]
                                  : root === iframeDoc
                                    ? [iframePw]
                                    : [shadowHost, iframeEl, remountPw];
                        let i = 0;
                        return {{ nextNode: () => (i < nodes.length ? nodes[i++] : null) }};
                    }},
                }};
                const shadowPw = makeInput(doc, shadowRoot, shadowAttrs, "ShadowS3cr3t!");
                const iframePw = makeInput(iframeDoc, iframeDoc, iframeAttrs, "IframeS3cr3t!");
                const remountPw = makeInput(doc, doc, remountAttrs, "RemountS3cr3t!");
                const shadowHost = {{
                    tagName: "DIV",
                    nodeType: 1,
                    shadowRoot,
                    ownerDocument: doc,
                    getRootNode: () => doc,
                    getBoundingClientRect: () => ({{ left: 0, top: 0, right: 200, bottom: 50, width: 200, height: 50 }}),
                    compareDocumentPosition: () => 4,
                }};
                shadowRoot.host = shadowHost;
                shadowRoot.ownerDocument = doc;
                const iframeEl = {{
                    tagName: "IFRAME",
                    nodeType: 1,
                    contentDocument: iframeDoc,
                    clientLeft: 0,
                    clientTop: 0,
                    ownerDocument: doc,
                    getRootNode: () => doc,
                    addEventListener: () => {{}},
                    getBoundingClientRect: () => ({{ left: 0, top: 60, right: 200, bottom: 120, width: 200, height: 60 }}),
                    compareDocumentPosition: () => 4,
                }};
                iframeDoc.documentElement = {{ tagName: "HTML", ownerDocument: iframeDoc, getBoundingClientRect: () => ({{ left: 0, top: 0, width: 200, height: 60 }}) }};
                iframeDoc.defaultView = {{ frameElement: iframeEl }};
                doc.documentElement = {{ tagName: "HTML", nodeType: 1, scrollWidth: 1000, scrollHeight: 800, clientWidth: 1000, clientHeight: 800, ownerDocument: doc, getRootNode: () => doc, contains: () => true, getBoundingClientRect: () => ({{ left: 0, top: 0, width: 1000, height: 800 }}) }};
                doc.body = {{ tagName: "BODY", nodeType: 1, innerText: "Sign in", textContent: "Sign in", scrollWidth: 1000, scrollHeight: 800, children: [], ownerDocument: doc, getRootNode: () => doc, querySelectorAll: () => [], contains: () => true, getBoundingClientRect: () => ({{ left: 0, top: 0, width: 1000, height: 800 }}) }};
                doc.defaultView = globalThis;
                globalThis.window = globalThis;
                globalThis.addEventListener = () => {{}};
                globalThis.removeEventListener = () => {{}};
                globalThis.innerWidth = 1000;
                globalThis.innerHeight = 800;
                globalThis.scrollX = 0;
                globalThis.scrollY = 0;
                globalThis.NodeFilter = {{ SHOW_ELEMENT: 1, SHOW_TEXT: 4 }};
                globalThis.Node = {{ ELEMENT_NODE: 1, TEXT_NODE: 3, DOCUMENT_POSITION_FOLLOWING: 4 }};
                globalThis.Element = function() {{}};
                globalThis.HTMLElement = function() {{}};
                globalThis.ShadowRoot = function() {{}};
                globalThis.CSS = {{ escape: (s) => s }};
                globalThis.getComputedStyle = () => ({{ display: "block", visibility: "visible", opacity: "1", pointerEvents: "auto", paddingLeft: "0", paddingTop: "0" }});
                globalThis.MutationObserver = class {{ observe() {{}} }};
                globalThis.document = doc;
                globalThis.location = {{ href: "https://app.example/login", origin: "https://app.example" }};

                {PAGE_SCRIPT}

                // Toggle both shadow DOM and same-origin iframe inputs to type="text" ("Show password")!
                shadowPw.type = "text";
                shadowPw.setAttribute("type", "text");
                iframePw.type = "text";
                iframePw.setAttribute("type", "text");

                const st = window.__sikemux.state(true, null, false);
                const shVal = window.__sikemux.valueOf({{ selector: "#sh-pw" }});
                const ifVal = window.__sikemux.valueOf({{ selector: "#if-pw" }});
                const reactVal = window.__sikemux.valueOf({{ selector: "#react-pw" }});
                const shFound = window.__sikemux.find("ShadowS3cr3t!", null);
                const ifFound = window.__sikemux.find("IframeS3cr3t!", null);
                const reactFound = window.__sikemux.find("RemountS3cr3t!", null);
                return JSON.stringify({{ st, shVal, ifVal, reactVal, shFound, ifFound, reactFound }});
            }})()"##
        );
        ctx.eval::<String, _>(harness.as_str()).unwrap_or_else(|e| {
            let caught = ctx.catch();
            panic!("QuickJS error {e:?}: {:?}", caught);
        })
    });

    for leaked in ["ShadowS3cr3t!", "IframeS3cr3t!", "RemountS3cr3t!"] {
        assert!(
            !raw.contains(leaked),
            "P1-3 regression: {leaked:?} leaked in page.js snapshot: {raw}"
        );
    }
    let parsed: Value = serde_json::from_str(&raw).unwrap();
    for key in ["shVal", "ifVal", "reactVal"] {
        assert_eq!(
            parsed[key]["value"],
            json!("••••••••••••"),
            "expected masked bullet value for {key}, got {}",
            parsed[key]
        );
    }
    for key in ["shFound", "ifFound", "reactFound"] {
        assert_eq!(
            parsed[key]["matches"],
            json!(0),
            "expected find() not to match password for {key}, got {}",
            parsed[key]
        );
    }
}

#[test]
#[allow(clippy::unwrap_used)]
fn p2_3_transfer_tab_clears_pending_login_offer_and_notifies_source_desk() {
    use std::sync::{Arc, Mutex};

    struct TrackingHost {
        offers: Mutex<Vec<(String, String, Option<crate::LoginOfferMeta>)>>,
    }
    impl crate::Host for TrackingHost {
        fn window(&self) -> Result<crate::ParentView, String> {
            Err("no window".into())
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
        fn downloaded(&self, _download: &crate::BrowserDownload) {}
        fn acting(&self, _agent_id: &str) {}
        fn shortcut(&self, _shortcut: crate::BrowserShortcut) {}
        fn login_offer_changed(
            &self,
            agent_id: &str,
            tab_id: &str,
            offer: Option<crate::LoginOfferMeta>,
        ) {
            self.offers
                .lock()
                .unwrap()
                .push((agent_id.to_owned(), tab_id.to_owned(), offer));
        }
    }

    let host = Arc::new(TrackingHost {
        offers: Mutex::new(Vec::new()),
    });
    let manager = BrowserManager::new(host.clone());
    let tab_id = "tab-transfer-1";
    // Seed a synthetic tab on agent-a's strip so transfer_tab can move it to agent-b.
    {
        let mut agents = manager.agents.lock().unwrap();
        agents
            .entry("agent-a".into())
            .or_default()
            .strip
            .insert_tab(
                tab_id.into(),
                crate::strip::TabPage {
                    url: "https://app.example.com/login".into(),
                    ..Default::default()
                },
                true,
                false,
            );
    }
    crate::person::note_typed_for_test(tab_id);
    manager.handle_login_message(
        "agent-a",
        tab_id,
        "https://app.example.com/login".into(),
        true,
        false,
        &json!({
            "kind": "submit",
            "mode": "form",
            "username": "alice",
            "password": "TransferPw#1",
            "title": "App",
        })
        .to_string(),
    );
    manager.login_on_load(tab_id, true, "https://app.example.com/home");
    manager.handle_login_message(
        "agent-a",
        tab_id,
        "https://app.example.com/home".into(),
        true,
        false,
        &json!({
            "kind": "fieldState",
            "hasPasswordField": false,
            "hasOtpField": false,
            "title": "Home",
        })
        .to_string(),
    );
    assert!(manager.pending_login_offer(tab_id).is_some());

    // Transfer tab to agent-b: pending offer must be wiped and agent-a notified with None,
    // while finalized blind_secrets remain attached to tab_id so agent-b cannot leak them.
    manager
        .transfer_tab(tab_id, "agent-b", true, None)
        .expect("transfer_tab");
    assert!(manager.pending_login_offer(tab_id).is_none());
    let events = host.offers.lock().unwrap();
    assert!(
        events
            .last()
            .is_some_and(|(desk, id, offer)| desk == "agent-a" && id == tab_id && offer.is_none()),
        "expected source desk to receive None offer notification, got {events:?}"
    );
    assert!(
        manager
            .blind_secrets_for("agent-b", Some(tab_id))
            .iter()
            .any(|s| s == "TransferPw#1"),
        "finalized blind_secrets must travel with tab_id after transfer"
    );
    crate::person::release_person_lock(tab_id);
}

#[test]
#[allow(clippy::unwrap_used)]
fn p0_2_signing_in_guard_blocks_handoff_tab_close_and_wait_tools() {
    use std::sync::Arc;

    struct DummyHost;
    impl crate::Host for DummyHost {
        fn window(&self) -> Result<crate::ParentView, String> {
            Err("no window".into())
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
        fn downloaded(&self, _download: &crate::BrowserDownload) {}
        fn acting(&self, _agent_id: &str) {}
        fn shortcut(&self, _shortcut: crate::BrowserShortcut) {}
    }

    let manager = BrowserManager::new(Arc::new(DummyHost));
    let tab_id = "tab-guard-p02";
    {
        let mut agents = manager.agents.lock().unwrap();
        agents
            .entry("agent-a".into())
            .or_default()
            .strip
            .insert_tab(
                tab_id.into(),
                crate::strip::TabPage {
                    url: "https://app.example.com/login".into(),
                    ..Default::default()
                },
                true,
                false,
            );
    }
    crate::person::note_typed_for_test(tab_id);
    manager.handle_login_message(
        "agent-a",
        tab_id,
        "https://app.example.com/login".into(),
        true,
        false,
        &json!({
            "kind": "typing",
            "hasValue": true,
            "password": "TypingSecret#1",
            "username": "alice",
            "title": "Login",
        })
        .to_string(),
    );

    // handoff (to, from, releasePersonLock) and tab.close must all be rejected while signing in!
    for (method, params) in [
        (
            "browser.handoff",
            json!({ "tabId": tab_id, "_resolvedToAgentId": "agent-b" }),
        ),
        (
            "browser.handoff",
            json!({ "tabId": tab_id, "releasePersonLock": true }),
        ),
        ("browser.tab.close", json!({ "tabId": tab_id })),
    ] {
        let req = sikemux_base::cli::protocol::HarnessRequest {
            id: "req-1".into(),
            agent_id: Some("agent-a".into()),
            project: "/tmp".into(),
            method: method.into(),
            params,
        };
        let err = execute(&manager, &req)
            .expect_err(&format!("{method} should be blocked during sign-in"));
        assert!(
            err.contains("typing a password"),
            "{method} returned unexpected error: {err}"
        );
    }

    // `wait_for` must also reject immediately during sign-in without running script/DOM checks.
    let rt = tokio::runtime::Runtime::new().unwrap();
    let wait_err = rt
        .block_on(crate::tools::wait::wait_for(
            &manager,
            "agent-a",
            tab_id,
            &json!({ "script": "1" }),
            Duration::from_secs(1),
        ))
        .expect_err("wait_for should be blocked during sign-in");
    assert!(wait_err.contains("typing a password"));

    crate::person::release_person_lock(tab_id);
}

#[test]
#[allow(clippy::unwrap_used)]
fn page_js_focus_replace_skips_select_contents_on_focused_cross_origin_frame() {
    let rt = rquickjs::Runtime::new().unwrap();
    let ctx = rquickjs::Context::full(&rt).unwrap();

    let raw: String = ctx.with(|ctx| {
        let harness = format!(
            r##"(() => {{
                let rangeCalls = 0;
                let selectNodeCalls = 0;
                let selectionMutated = 0;
                let innerSelected = 0;

                const makeSelection = () => ({{
                    removeAllRanges() {{ selectionMutated += 1; }},
                    addRange() {{ selectionMutated += 1; }},
                }});
                const doc = {{
                    nodeType: 9,
                    title: "Checkout",
                    readyState: "complete",
                    defaultView: null,
                    activeElement: null,
                    addEventListener: () => {{}},
                    removeEventListener: () => {{}},
                    querySelectorAll: () => [],
                    querySelector: () => null,
                    createTreeWalker: () => ({{ nextNode: () => null }}),
                    createRange: () => {{
                        rangeCalls += 1;
                        return {{
                            selectNodeContents() {{ selectNodeCalls += 1; }},
                        }};
                    }},
                }};
                const docEl = {{
                    tagName: "HTML",
                    nodeType: 1,
                    ownerDocument: doc,
                    getRootNode: () => doc,
                }};
                const body = {{
                    tagName: "BODY",
                    nodeType: 1,
                    isContentEditable: false,
                    ownerDocument: doc,
                    getRootNode: () => doc,
                    children: [],
                }};
                doc.documentElement = docEl;
                doc.body = body;
                doc.defaultView = globalThis;

                const crossOriginIframe = {{
                    tagName: "IFRAME",
                    nodeType: 1,
                    src: "https://www.zuora.com/apps/PublicHostedPageLite.do",
                    textContent: "Fallback iframe content",
                    isConnected: true,
                    ownerDocument: doc,
                    getRootNode: () => doc,
                    getAttribute: () => null,
                    addEventListener: () => {{}},
                    get contentDocument() {{
                        throw new Error("SecurityError: blocked a cross-origin frame");
                    }},
                }};
                const crossOriginFrame = {{
                    tagName: "FRAME",
                    nodeType: 1,
                    src: "https://pay.example.com/card",
                    textContent: "",
                    isConnected: true,
                    ownerDocument: doc,
                    getRootNode: () => doc,
                    getAttribute: () => null,
                    addEventListener: () => {{}},
                    contentDocument: null,
                }};

                const innerDoc = {{
                    nodeType: 9,
                    defaultView: null,
                    activeElement: null,
                    addEventListener: () => {{}},
                    removeEventListener: () => {{}},
                    querySelectorAll: () => [],
                    createTreeWalker: () => ({{ nextNode: () => null }}),
                }};
                const innerInput = {{
                    tagName: "INPUT",
                    nodeType: 1,
                    type: "text",
                    value: "4242",
                    isConnected: true,
                    labels: [],
                    parentElement: null,
                    ownerDocument: innerDoc,
                    getRootNode: () => innerDoc,
                    getAttribute: (k) => (k === "aria-label" ? "Card number" : null),
                    select() {{ innerSelected += 1; }},
                }};
                innerDoc.activeElement = innerInput;
                innerDoc.body = {{ tagName: "BODY", ownerDocument: innerDoc }};
                innerDoc.documentElement = {{ tagName: "HTML", ownerDocument: innerDoc }};
                innerDoc.defaultView = {{ getSelection: makeSelection }};
                const sameOriginIframe = {{
                    tagName: "IFRAME",
                    nodeType: 1,
                    src: "https://github.com/billing/frame",
                    isConnected: true,
                    ownerDocument: doc,
                    getRootNode: () => doc,
                    getAttribute: () => null,
                    addEventListener: () => {{}},
                    contentDocument: innerDoc,
                }};

                const editable = {{
                    tagName: "DIV",
                    nodeType: 1,
                    isContentEditable: true,
                    textContent: "Existing draft",
                    isConnected: true,
                    parentElement: body,
                    ownerDocument: doc,
                    getRootNode: () => doc,
                    getAttribute: (k) => (k === "aria-label" ? "Note" : null),
                }};

                globalThis.window = globalThis;
                globalThis.getSelection = makeSelection;
                globalThis.addEventListener = () => {{}};
                globalThis.removeEventListener = () => {{}};
                globalThis.NodeFilter = {{ SHOW_ELEMENT: 1, SHOW_TEXT: 4 }};
                globalThis.Node = {{ ELEMENT_NODE: 1, TEXT_NODE: 3 }};
                globalThis.Element = function() {{}};
                globalThis.MutationObserver = class {{
                    observe() {{}}
                    disconnect() {{}}
                }};
                globalThis.URL = class {{
                    constructor(raw) {{
                        const match = /^https?:\/\/([^/]+)/i.exec(String(raw));
                        this.host = match ? match[1] : "";
                    }}
                }};
                globalThis.document = doc;
                globalThis.location = {{ href: "https://github.com/settings/billing" }};

                {PAGE_SCRIPT}

                doc.activeElement = crossOriginIframe;
                const iframeResult = window.__sikemux.focus(null, null, true);
                const afterIframe = {{ rangeCalls, selectNodeCalls, selectionMutated }};

                doc.activeElement = crossOriginFrame;
                const frameResult = window.__sikemux.focus(null, null, true);
                const afterFrame = {{ rangeCalls, selectNodeCalls, selectionMutated }};

                doc.activeElement = sameOriginIframe;
                const sameOriginResult = window.__sikemux.focus(null, null, true);

                doc.activeElement = editable;
                const editableResult = window.__sikemux.focus(null, null, true);
                const afterEditable = {{ rangeCalls, selectNodeCalls, selectionMutated }};

                return JSON.stringify({{
                    iframeResult,
                    afterIframe,
                    frameResult,
                    afterFrame,
                    sameOriginResult,
                    innerSelected,
                    editableResult,
                    afterEditable,
                }});
            }})()"##
        );
        ctx.eval::<String, _>(harness.as_str()).unwrap_or_else(|e| {
            let caught = ctx.catch();
            panic!("QuickJS error {e:?}: {:?}", caught);
        })
    });

    let parsed: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(
        parsed["iframeResult"],
        json!({ "replacing": false, "into": "frame from www.zuora.com" })
    );
    assert_eq!(
        parsed["afterIframe"],
        json!({ "rangeCalls": 0, "selectNodeCalls": 0, "selectionMutated": 0 })
    );
    assert_eq!(
        parsed["frameResult"],
        json!({ "replacing": false, "into": "frame from pay.example.com" })
    );
    assert_eq!(
        parsed["afterFrame"],
        json!({ "rangeCalls": 0, "selectNodeCalls": 0, "selectionMutated": 0 })
    );
    assert_eq!(
        parsed["sameOriginResult"],
        json!({ "replacing": true, "into": "Card number" })
    );
    assert_eq!(parsed["innerSelected"], json!(1));
    assert_eq!(
        parsed["editableResult"],
        json!({ "replacing": true, "into": "Note" })
    );
    assert_eq!(
        parsed["afterEditable"],
        json!({ "rangeCalls": 1, "selectNodeCalls": 1, "selectionMutated": 2 })
    );
}
