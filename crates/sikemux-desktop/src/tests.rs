use super::*;
use crate::drive::{run_drive, DriveBackend};
use crate::safety::{check_key_chord_allowed, check_target_allowed, check_typed_text_allowed};
use crate::tree::{diff_snapshots, Rect, WindowInfo};
use serde_json::json;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

fn sample_window(app: &str, bundle_id: Option<&str>) -> WindowInfo {
    WindowInfo {
        window_id: 42,
        pid: 999_999,
        app: app.into(),
        bundle_id: bundle_id.map(str::to_owned),
        title: "Main".into(),
        bounds: Rect {
            x: 10.0,
            y: 20.0,
            w: 400.0,
            h: 300.0,
        },
        scale: 2.0,
        frontmost: false,
        on_current_space: true,
        minimized: false,
        elevated: false,
    }
}

fn sample_node(id: u32, role: &str, name: &str, value: Option<&str>, path: Vec<usize>) -> AxNode {
    AxNode {
        id,
        parent: None,
        depth: path.len() as u16,
        role: role.into(),
        subrole: None,
        name: Some(name.into()),
        value: value.map(str::to_owned),
        description: None,
        enabled: true,
        focused: false,
        bounds: Some(Rect {
            x: 10.0,
            y: 20.0,
            w: 80.0,
            h: 30.0,
        }),
        actions: vec!["AXPress".into()],
        path,
        unreadable: false,
    }
}

#[test]
fn safety_blocks_password_managers_sikemux_and_destructive_chords() {
    assert!(
        check_target_allowed(&sample_window("1Password", Some("com.1password.1password"))).is_err()
    );
    assert!(
        check_target_allowed(&sample_window("Passwords", Some("com.apple.Passwords"))).is_err()
    );
    assert!(check_target_allowed(&sample_window(
        "consent",
        Some("C:\\Windows\\System32\\consent.exe")
    ))
    .is_err());
    assert!(check_target_allowed(&sample_window("Sikemux", Some("com.nodelike.sikemux"))).is_err());
    assert!(
        check_target_allowed(&sample_window("Calculator", Some("com.apple.calculator"))).is_ok()
    );

    assert!(check_key_chord_allowed("q", &["cmd".into(), "shift".into()]).is_err());
    assert!(check_key_chord_allowed("q", &["cmd".into(), "ctrl".into()]).is_err());
    assert!(check_key_chord_allowed("c", &["cmd".into()]).is_ok());

    assert!(check_typed_text_allowed("rm -rf /").is_err());
    assert!(check_typed_text_allowed("2 + 2 =").is_ok());
}

#[test]
fn semantic_tree_diff_emits_compact_patches() {
    let win = sample_window("Calculator", Some("com.apple.calculator"));
    let prev = StoredSnapshot {
        generation: 1,
        snapshot: TreeSnapshot {
            window: win.clone(),
            nodes: vec![
                sample_node(1, "text", "Result", Some("0"), vec![0]),
                sample_node(2, "button", "7", None, vec![1]),
            ],
            truncated: false,
            truncation_reason: None,
            elapsed_ms: 4,
        },
    };
    let curr = StoredSnapshot {
        generation: 2,
        snapshot: TreeSnapshot {
            window: win,
            nodes: vec![
                sample_node(1, "text", "Result", Some("7"), vec![0]),
                sample_node(2, "button", "7", None, vec![1]),
                sample_node(3, "button", "Clear", None, vec![2]),
            ],
            truncated: false,
            truncation_reason: None,
            elapsed_ms: 3,
        },
    };
    let diff = diff_snapshots(&prev, &curr);
    assert_eq!(diff["unchanged"], json!(false));
    assert_eq!(diff["summary"]["changed"], json!(1));
    assert_eq!(diff["summary"]["added"], json!(1));
    assert_eq!(diff["summary"]["removed"], json!(0));
    let patch = diff["patch"].as_str().unwrap_or_default();
    assert!(patch.contains("~[s2:1] text"));
    assert!(patch.contains("+[s2:3] button"));
}

#[test]
fn screenshot_dedup_omits_unchanged_up_to_streak() {
    let mut cache = ScreenshotCache::default();
    assert!(!cache.check_and_record(42, None, "abc"));
    assert!(cache.check_and_record(42, None, "abc"));
    assert!(cache.check_and_record(42, None, "abc"));
    assert!(!cache.check_and_record(42, None, "abc"));
}

struct StubBackend;

impl DriveBackend for StubBackend {
    fn call<'a>(
        &'a self,
        method: String,
        params: Value,
    ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + 'a>> {
        Box::pin(async move {
            match method.as_str() {
                "desktop.windows" => Ok(json!({
                    "windows": [{
                        "windowId": 100,
                        "pid": 555,
                        "app": "Calculator",
                        "bundleId": "com.apple.calculator",
                        "title": "Calculator",
                        "bounds": { "x": 0, "y": 0, "w": 240, "h": 360 },
                        "scale": 2.0,
                        "frontmost": false,
                        "onCurrentSpace": true,
                        "minimized": false,
                        "elevated": false
                    }]
                })),
                "desktop.state" => {
                    if params.get("diff") == Some(&json!(true)) {
                        Ok(json!({
                            "diff": true,
                            "unchanged": false,
                            "patch": "~[s2:1] text val=\"0\"->\"7\"",
                        }))
                    } else {
                        Ok(json!({
                            "diff": false,
                            "generation": "s1",
                            "nodes": [
                                { "token": "s1:1", "role": "button", "name": "7" }
                            ]
                        }))
                    }
                }
                "desktop.act" => Ok(json!({ "ok": true, "delivery": "background" })),
                _ => Err(format!("unexpected {method}")),
            }
        })
    }
}

#[tokio::test]
async fn desktop_drive_executes_ax_first_flow_in_one_turn() {
    let cancel = Arc::new(AtomicBool::new(false));
    let notify = Arc::new(Notify::new());
    let res = run_drive(
        &StubBackend,
        r#"
            const app = await desktop.app("Calculator");
            const win = app.first();
            const t1 = await win.tree();
            const btn = t1.find("7", "button");
            await win.invoke(btn);
            const t2 = await win.tree({ diff: true });
            return { token: btn.token, patch: t2.patch };
            "#,
        Duration::from_secs(5),
        cancel,
        notify,
        None,
    )
    .await;
    assert_eq!(res["ok"], json!(true));
    assert_eq!(res["value"]["token"], json!("s1:1"));
    assert!(res["value"]["patch"]
        .as_str()
        .unwrap_or_default()
        .contains("val=\"0\"->\"7\""));
}

#[tokio::test]
async fn desktop_drive_cannot_swallow_human_takeover_or_held_gate() {
    struct TakeoverBackend;
    impl DriveBackend for TakeoverBackend {
        fn call<'a>(
            &'a self,
            _method: String,
            _params: Value,
        ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + 'a>> {
            Box::pin(async {
                Err("[human_takeover] Aborted immediately by physical Escape".into())
            })
        }
    }
    let cancel = Arc::new(AtomicBool::new(false));
    let notify = Arc::new(Notify::new());
    let res = run_drive(
        &TakeoverBackend,
        r#"
            try {
                await desktop.capabilities();
            } catch (_e) {
                return "swallowed";
            }
            return "continued";
            "#,
        Duration::from_secs(5),
        cancel,
        notify,
        None,
    )
    .await;
    assert_eq!(res["ok"], json!(false));
    assert!(res["heldAt"].is_object());
    assert!(res["error"]
        .as_str()
        .unwrap_or_default()
        .contains("[human_takeover]"));
}

#[test]
fn turn2_diff_never_emits_turn1_blind_secret() {
    struct NullHost;
    impl Host for NullHost {
        fn data_dir(&self) -> Option<PathBuf> {
            None
        }
        fn emit(&self, _event: &str, _payload: Value) {}
    }

    let manager = DesktopManager::new(Arc::new(NullHost));
    let agent = "agent-secret-test";
    let secret = "SuperSecretVaultToken99!";
    let win = sample_window("Notes", Some("com.apple.Notes"));

    // Turn 1: blind-fill adds secret, then state snapshot is redacted before caching.
    manager.add_blind_secrets(agent, vec![secret.into()]);
    let mut turn1 = TreeSnapshot {
        window: win.clone(),
        nodes: vec![
            AxNode {
                description: Some(format!("Field holding {secret}")),
                ..sample_node(
                    1,
                    "textfield",
                    &format!("Input {secret}"),
                    Some(secret),
                    vec![0],
                )
            },
            sample_node(2, "button", "Submit", None, vec![1]),
        ],
        truncated: false,
        truncation_reason: None,
        elapsed_ms: 2,
    };
    let secrets = manager.blind_secrets(agent);
    crate::tree::redact_snapshot(&mut turn1, &secrets);
    let (_, stored1) = manager.record_snapshot(agent, turn1);
    manager.clear_blind_secrets(agent);

    // Stored Turn 1 snapshot must never retain the plaintext secret.
    let stored1_json = serde_json::to_string(&stored1.snapshot).unwrap_or_default();
    assert!(!stored1_json.contains(secret));
    assert!(stored1_json.contains("[REDACTED]"));

    // Turn 2: field is cleared; diff_snapshots runs after Turn 1's blind secrets were cleared.
    let turn2 = TreeSnapshot {
        window: win,
        nodes: vec![
            sample_node(1, "textfield", "Input [REDACTED]", Some("cleared"), vec![0]),
            sample_node(2, "button", "Submit", None, vec![1]),
        ],
        truncated: false,
        truncation_reason: None,
        elapsed_ms: 2,
    };
    let (prev, curr) = manager.record_snapshot(agent, turn2);
    let diff = diff_snapshots(prev.as_ref().expect("previous snapshot"), &curr);
    let diff_str = diff.to_string();
    assert!(!diff_str.contains(secret));
    assert!(diff_str.contains("[REDACTED]"));
}

#[tokio::test]
async fn cancel_wakes_sleeping_drive_script_immediately() {
    let cancel = Arc::new(AtomicBool::new(false));
    let notify = Arc::new(Notify::new());
    let cancel_bg = Arc::clone(&cancel);
    let notify_bg = Arc::clone(&notify);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        cancel_bg.store(true, Ordering::Release);
        notify_bg.notify_waiters();
    });
    let started = std::time::Instant::now();
    let res = run_drive(
        &StubBackend,
        "await sleep(30000); return 'finished';",
        Duration::from_secs(10),
        cancel,
        notify,
        None,
    )
    .await;
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(res["ok"], json!(false));
    assert!(res["error"]
        .as_str()
        .unwrap_or_default()
        .contains("[human_takeover]"));
}

#[test]
fn missing_permission_detection_matches_only_actionable_macos_tcc_gaps() {
    use crate::helper::{
        response_indicates_missing_accessibility, response_indicates_missing_permissions,
        HelperCallError,
    };

    let ax_err = Err(HelperCallError::new(
        "permission_denied",
        "Accessibility permission is not granted on macOS.",
    ));
    assert!(response_indicates_missing_permissions("state", &ax_err));
    assert!(response_indicates_missing_accessibility("state", &ax_err));

    let screen_err = Err(HelperCallError::new(
        "permission_denied",
        "Screen Recording permission is not granted.",
    ));
    assert!(response_indicates_missing_permissions(
        "screenshot",
        &screen_err
    ));
    assert!(!response_indicates_missing_accessibility(
        "screenshot",
        &screen_err
    ));

    let other_err = Err(HelperCallError::new("window_not_found", "no window"));
    assert!(!response_indicates_missing_permissions("state", &other_err));
    assert!(!response_indicates_missing_accessibility(
        "state", &other_err
    ));

    let mac_missing_ax = Ok(json!({
        "os": "macos",
        "permissions": {
            "accessibility": false,
            "screenRecording": true,
            "inputMonitoring": false
        }
    }));
    assert!(response_indicates_missing_permissions(
        "capabilities",
        &mac_missing_ax
    ));
    assert!(response_indicates_missing_accessibility(
        "capabilities",
        &mac_missing_ax
    ));

    let mac_missing_screen = Ok(json!({
        "os": "macos",
        "permissions": {
            "accessibility": true,
            "screenRecording": false,
            "inputMonitoring": false
        }
    }));
    assert!(response_indicates_missing_permissions(
        "capabilities",
        &mac_missing_screen
    ));
    assert!(!response_indicates_missing_accessibility(
        "capabilities",
        &mac_missing_screen
    ));

    let mac_missing_input = Ok(json!({
        "os": "macos",
        "permissions": {
            "accessibility": true,
            "screenRecording": true,
            "inputMonitoring": false
        }
    }));
    assert!(response_indicates_missing_permissions(
        "capabilities",
        &mac_missing_input
    ));
    assert!(!response_indicates_missing_accessibility(
        "capabilities",
        &mac_missing_input
    ));

    let mac_ready = Ok(json!({
        "os": "macos",
        "permissions": {
            "accessibility": true,
            "screenRecording": true,
            "inputMonitoring": true
        }
    }));
    assert!(!response_indicates_missing_permissions(
        "capabilities",
        &mac_ready
    ));
    assert!(!response_indicates_missing_accessibility(
        "capabilities",
        &mac_ready
    ));

    let linux_missing = Ok(json!({
        "os": "linux",
        "permissions": {
            "accessibility": false,
            "screenRecording": false,
            "inputMonitoring": false
        }
    }));
    assert!(!response_indicates_missing_permissions(
        "capabilities",
        &linux_missing
    ));
    assert!(!response_indicates_missing_accessibility(
        "capabilities",
        &linux_missing
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn helper_client_recycles_helper_after_missing_macos_permissions() {
    use crate::helper::{HelperClient, Program};

    let script = r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"type":"capabilities"'*)
      case "$line" in
        *'"deny":true'*)
          printf '{"id":%s,"type":"result","pid":%s,"skipPrompt":"%s","os":"macos","permissions":{"accessibility":false,"screenRecording":true,"inputMonitoring":false}}\n' "$id" "$$" "${SIKEMUX_DESKTOP_SKIP_AX_PROMPT:-}"
          ;;
        *)
          printf '{"id":%s,"type":"result","pid":%s,"skipPrompt":"%s","os":"macos","permissions":{"accessibility":true,"screenRecording":true,"inputMonitoring":true}}\n' "$id" "$$" "${SIKEMUX_DESKTOP_SKIP_AX_PROMPT:-}"
          ;;
      esac
      ;;
    *'"type":"state"'*)
      printf '{"id":%s,"type":"error","code":"permission_denied","message":"Accessibility permission is not granted on macOS."}\n' "$id"
      ;;
  esac
done
"#;
    let program = Program {
        path: PathBuf::from("/bin/sh"),
        args: vec!["-c".into(), script.into()],
    };
    let client = HelperClient::default();

    let mut cap_denied = Map::new();
    cap_denied.insert("type".into(), json!("capabilities"));
    cap_denied.insert("deny".into(), json!(true));
    let r1 = client
        .call(program.clone(), cap_denied)
        .await
        .expect("capabilities reply 1");
    assert_eq!(r1["skipPrompt"], json!("1"));
    let pid1 = r1["pid"].as_u64().expect("pid1");

    // Previous capabilities reported accessibility: false on macOS, so the next call must respawn
    // to bypass macOS HIServices' per-process AXIsProcessTrusted() cache.
    let mut cap_ok = Map::new();
    cap_ok.insert("type".into(), json!("capabilities"));
    let r2 = client
        .call(program.clone(), cap_ok.clone())
        .await
        .expect("capabilities reply 2");
    let pid2 = r2["pid"].as_u64().expect("pid2");
    assert_ne!(pid1, pid2, "helper must respawn after missing macOS TCC");

    // Once macOS Accessibility & Screen Recording are granted, the long-lived helper stays alive.
    let r3 = client
        .call(program.clone(), cap_ok.clone())
        .await
        .expect("capabilities reply 3");
    let pid3 = r3["pid"].as_u64().expect("pid3");
    assert_eq!(pid2, pid3, "healthy helper should be reused");

    // A permission_denied error also marks the helper stale so the retry spawns fresh.
    let mut state_req = Map::new();
    state_req.insert("type".into(), json!("state"));
    let err = client
        .call(program.clone(), state_req)
        .await
        .expect_err("state should return permission_denied");
    assert_eq!(err.code, "permission_denied");

    let r4 = client
        .call(program, cap_ok)
        .await
        .expect("capabilities reply 4");
    let pid4 = r4["pid"].as_u64().expect("pid4");
    assert_ne!(pid3, pid4, "helper must respawn after permission_denied");

    client.drain();
}

#[cfg(unix)]
#[tokio::test]
async fn helper_client_preserves_active_lease_and_retires_stale_helper_on_lease_end() {
    use crate::helper::{HelperClient, Program};

    let script = r#"
lease=0
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"type":"lease_start"'*)
      lease=$((lease + 1))
      printf '{"id":%s,"type":"result","pid":%s,"leaseId":%s,"escapeGen":0}\n' "$id" "$$" "$lease"
      ;;
    *'"type":"capabilities"'*)
      case "$line" in
        *'"missing":"input"'*)
          printf '{"id":%s,"type":"result","pid":%s,"os":"macos","permissions":{"accessibility":true,"screenRecording":true,"inputMonitoring":false}}\n' "$id" "$$"
          ;;
        *)
          printf '{"id":%s,"type":"result","pid":%s,"os":"macos","permissions":{"accessibility":false,"screenRecording":true,"inputMonitoring":false}}\n' "$id" "$$"
          ;;
      esac
      ;;
    *'"type":"windows"'*)
      printf '{"id":%s,"type":"result","pid":%s,"windows":[]}\n' "$id" "$$"
      ;;
    *'"type":"lease_end"'*)
      printf '{"id":%s,"type":"result","ok":true}\n' "$id"
      ;;
  esac
done
"#;
    let program = Program {
        path: PathBuf::from("/bin/sh"),
        args: vec!["-c".into(), script.into()],
    };
    let client = HelperClient::default();

    let mut lease_req = Map::new();
    lease_req.insert("type".into(), json!("lease_start"));
    let l1 = client
        .call(program.clone(), lease_req.clone())
        .await
        .expect("lease 1");
    let pid1 = l1["pid"].as_u64().expect("pid1");
    let lease1 = l1["leaseId"].as_u64().expect("lease1");

    // Capabilities reports missing Accessibility inside the active lease.
    let mut cap_req = Map::new();
    cap_req.insert("type".into(), json!("capabilities"));
    let c1 = client
        .call(program.clone(), cap_req)
        .await
        .expect("capabilities 1");
    assert_eq!(c1["pid"].as_u64(), Some(pid1));

    // Subsequent call in the same desktop_drive turn must stay on pid1 rather than
    // killing the active lease mid-turn and leaving a fresh helper with stale_permissions=false.
    let mut win_req = Map::new();
    win_req.insert("type".into(), json!("windows"));
    let w1 = client
        .call(program.clone(), win_req)
        .await
        .expect("windows 1");
    assert_eq!(
        w1["pid"].as_u64(),
        Some(pid1),
        "helper must not recycle mid-lease"
    );

    // Ending the lease retires the stale helper so the next turn re-queries macOS TCC fresh.
    client.release_lease_if_running(lease1);

    let l2 = client
        .call(program.clone(), lease_req.clone())
        .await
        .expect("lease 2");
    let pid2 = l2["pid"].as_u64().expect("pid2");
    let lease2 = l2["leaseId"].as_u64().expect("lease2");
    assert_ne!(
        pid1, pid2,
        "stale helper must retire once its active lease ends"
    );

    // Missing Input Monitoring alone must also retire the helper when the lease ends.
    let mut cap_input = Map::new();
    cap_input.insert("type".into(), json!("capabilities"));
    cap_input.insert("missing".into(), json!("input"));
    let c2 = client
        .call(program.clone(), cap_input)
        .await
        .expect("capabilities 2");
    assert_eq!(c2["pid"].as_u64(), Some(pid2));
    client.release_lease_if_running(lease2);

    let l3 = client.call(program, lease_req).await.expect("lease 3");
    let pid3 = l3["pid"].as_u64().expect("pid3");
    assert_ne!(
        pid2, pid3,
        "helper with missing Input Monitoring must retire after lease ends"
    );

    client.drain();
}

// ---------------------------------------------------------------------------
// Track 1 (Decision #1118): state_id binding, 7-point preflight + FOCUS_OWNER,
// same-lease successor observation, and action idempotency keys.
// ---------------------------------------------------------------------------

struct TestNullHost;
impl Host for TestNullHost {
    fn data_dir(&self) -> Option<PathBuf> {
        None
    }
    fn emit(&self, _event: &str, _payload: Value) {}
}

fn allow_all_check() -> Box<crate::safety::CheckWrite> {
    Box::new(|_what, _target, _title| Box::pin(async { Ok(()) }))
}

struct MockPreflightProbe {
    window: Option<crate::preflight::LiveWindowState>,
    hit: crate::preflight::HitTestResult,
    occlusion: crate::preflight::OcclusionResult,
    focus: crate::preflight::FocusOwnerResult,
}

impl crate::preflight::PreflightProbe for MockPreflightProbe {
    fn live_window(&self, _window_id: u64, _pid: u32) -> Option<crate::preflight::LiveWindowState> {
        self.window.clone()
    }

    fn hit_test(
        &self,
        _window_id: u64,
        _pid: u32,
        _x: f64,
        _y: f64,
    ) -> crate::preflight::HitTestResult {
        self.hit.clone()
    }

    fn occlusion_at(&self, _window_id: u64, _x: f64, _y: f64) -> crate::preflight::OcclusionResult {
        self.occlusion.clone()
    }

    fn focus_owner(&self) -> crate::preflight::FocusOwnerResult {
        self.focus.clone()
    }
}

fn healthy_probe(win: &WindowInfo) -> MockPreflightProbe {
    MockPreflightProbe {
        window: Some(crate::preflight::LiveWindowState {
            exists: true,
            visible: true,
            minimized: false,
            on_current_space: true,
            app_hidden: false,
            bounds: win.bounds,
        }),
        hit: crate::preflight::HitTestResult::Matched {
            pid: win.pid,
            role: Some("AXButton".into()),
        },
        occlusion: crate::preflight::OcclusionResult::Clear,
        focus: crate::preflight::FocusOwnerResult::Owner {
            pid: win.pid,
            app: Some(win.app.clone()),
            window_id: Some(win.window_id),
        },
    }
}

#[test]
fn pointer_preflight_passes_all_7_checks_when_window_is_clear() {
    use crate::preflight::{
        evaluate_pointer_preflight, PointerPreflightInput, PreflightCheck, PreflightStatus,
        DEFAULT_BOUNDS_TOLERANCE_PX,
    };

    let win = sample_window("Calculator", Some("com.apple.calculator"));
    let probe = healthy_probe(&win);
    let report = evaluate_pointer_preflight(
        &probe,
        &PointerPreflightInput {
            window: &win,
            points: vec![(50.0, 60.0)],
            expected_window_bounds: Some(Rect {
                x: win.bounds.x + 3.0,
                y: win.bounds.y - 2.0,
                w: win.bounds.w,
                h: win.bounds.h,
            }),
            expected_element_bounds: Some(Rect {
                x: 40.0,
                y: 50.0,
                w: 40.0,
                h: 24.0,
            }),
            live_element_bounds: Some(Rect {
                x: 42.0,
                y: 50.0,
                w: 40.0,
                h: 24.0,
            }),
            bounds_tolerance_px: DEFAULT_BOUNDS_TOLERANCE_PX,
        },
    );
    assert!(report.ok);
    assert!(report.failed_check.is_none());
    assert_eq!(report.checks.len(), 7);
    let expected_order = [
        PreflightCheck::RootExists,
        PreflightCheck::Visible,
        PreflightCheck::NotMinimized,
        PreflightCheck::BoundsTolerance,
        PreflightCheck::InsideRoot,
        PreflightCheck::HitTest,
        PreflightCheck::NotOccluded,
    ];
    for (result, expected_check) in report.checks.iter().zip(expected_order.iter()) {
        assert_eq!(result.check, *expected_check);
        assert_eq!(result.status, PreflightStatus::Pass);
    }
}

#[test]
fn pointer_preflight_catches_all_7_failure_modes_with_structured_errors() {
    use crate::preflight::{
        evaluate_pointer_preflight, HitTestResult, OcclusionResult, PointerPreflightInput,
        PreflightCheck, PreflightStatus, DEFAULT_BOUNDS_TOLERANCE_PX,
    };

    let win = sample_window("Calculator", Some("com.apple.calculator"));
    let base_input = PointerPreflightInput {
        window: &win,
        points: vec![(50.0, 60.0)],
        expected_window_bounds: Some(win.bounds),
        expected_element_bounds: None,
        live_element_bounds: None,
        bounds_tolerance_px: DEFAULT_BOUNDS_TOLERANCE_PX,
    };

    // 1. ROOT_EXISTS
    let mut probe = healthy_probe(&win);
    probe.window = None;
    let r = evaluate_pointer_preflight(&probe, &base_input);
    assert!(!r.ok);
    assert_eq!(r.failed_check, Some(PreflightCheck::RootExists));
    assert!(r
        .format_error()
        .starts_with("[preflight_failed:ROOT_EXISTS]"));

    // 2. VISIBLE (off current Space)
    let mut probe = healthy_probe(&win);
    if let Some(ref mut w) = probe.window {
        w.on_current_space = false;
    }
    let r = evaluate_pointer_preflight(&probe, &base_input);
    assert!(!r.ok);
    assert_eq!(r.failed_check, Some(PreflightCheck::Visible));
    assert!(r.format_error().starts_with("[preflight_failed:VISIBLE]"));

    // 3. NOT_MINIMIZED (even when macOS CGWindowList reports visible=false & on_current_space=false)
    let mut probe = healthy_probe(&win);
    if let Some(ref mut w) = probe.window {
        w.minimized = true;
        w.visible = false;
        w.on_current_space = false;
    }
    let r = evaluate_pointer_preflight(&probe, &base_input);
    assert!(!r.ok);
    assert_eq!(r.failed_check, Some(PreflightCheck::NotMinimized));
    assert!(r
        .format_error()
        .starts_with("[preflight_failed:NOT_MINIMIZED]"));

    // 4a. BOUNDS_TOLERANCE (window drifted beyond tolerance)
    let mut probe = healthy_probe(&win);
    if let Some(ref mut w) = probe.window {
        w.bounds.x += 40.0;
    }
    let r = evaluate_pointer_preflight(&probe, &base_input);
    assert!(!r.ok);
    assert_eq!(r.failed_check, Some(PreflightCheck::BoundsTolerance));
    assert!(r
        .format_error()
        .starts_with("[preflight_failed:BOUNDS_TOLERANCE]"));

    // 4b. BOUNDS_TOLERANCE (element drifted beyond tolerance)
    let probe = healthy_probe(&win);
    let el_input = PointerPreflightInput {
        expected_element_bounds: Some(Rect {
            x: 20.0,
            y: 30.0,
            w: 60.0,
            h: 24.0,
        }),
        live_element_bounds: Some(Rect {
            x: 60.0,
            y: 30.0,
            w: 60.0,
            h: 24.0,
        }),
        ..base_input.clone()
    };
    let r = evaluate_pointer_preflight(&probe, &el_input);
    assert!(!r.ok);
    assert_eq!(r.failed_check, Some(PreflightCheck::BoundsTolerance));

    // 5. INSIDE_ROOT
    let probe = healthy_probe(&win);
    let outside_input = PointerPreflightInput {
        points: vec![(900.0, 900.0)],
        ..base_input.clone()
    };
    let r = evaluate_pointer_preflight(&probe, &outside_input);
    assert!(!r.ok);
    assert_eq!(r.failed_check, Some(PreflightCheck::InsideRoot));
    assert!(r
        .format_error()
        .starts_with("[preflight_failed:INSIDE_ROOT]"));

    // 6a. HIT_TEST (wrong owner)
    let mut probe = healthy_probe(&win);
    probe.hit = HitTestResult::WrongOwner {
        pid: 1234,
        app: Some("Finder".into()),
        role: Some("AXWindow".into()),
    };
    let r = evaluate_pointer_preflight(&probe, &base_input);
    assert!(!r.ok);
    assert_eq!(r.failed_check, Some(PreflightCheck::HitTest));
    assert!(r.format_error().starts_with("[preflight_failed:HIT_TEST]"));

    // 6b. HIT_TEST (no element)
    let mut probe = healthy_probe(&win);
    probe.hit = HitTestResult::NoElement;
    let r = evaluate_pointer_preflight(&probe, &base_input);
    assert!(!r.ok);
    assert_eq!(r.failed_check, Some(PreflightCheck::HitTest));

    // 6c. HIT_TEST unavailable is Skipped rather than failing spuriously
    let mut probe = healthy_probe(&win);
    probe.hit = HitTestResult::Unavailable;
    let r = evaluate_pointer_preflight(&probe, &base_input);
    assert!(r.ok);
    let hit_entry = r.checks.iter().find(|c| c.check == PreflightCheck::HitTest);
    assert_eq!(hit_entry.map(|c| c.status), Some(PreflightStatus::Skipped));

    // 7a. NOT_OCCLUDED (normal occluding window)
    let mut probe = healthy_probe(&win);
    probe.occlusion = OcclusionResult::Occluded {
        window_id: 777,
        owner: "NotificationCenter".into(),
        layer: 25,
        security_surface: false,
    };
    let r = evaluate_pointer_preflight(&probe, &base_input);
    assert!(!r.ok);
    assert_eq!(r.failed_check, Some(PreflightCheck::NotOccluded));
    assert!(r
        .format_error()
        .starts_with("[preflight_failed:NOT_OCCLUDED]"));

    // 7b. NOT_OCCLUDED (security surface gives security-specific hint)
    let mut probe = healthy_probe(&win);
    probe.occlusion = OcclusionResult::Occluded {
        window_id: 888,
        owner: "SecurityAgent".into(),
        layer: 1000,
        security_surface: true,
    };
    let r = evaluate_pointer_preflight(&probe, &base_input);
    assert!(!r.ok);
    assert_eq!(r.failed_check, Some(PreflightCheck::NotOccluded));
    assert!(r.hint.as_deref().unwrap_or_default().contains("security"));

    // 7c. NOT_OCCLUDED (target window not visible in z-order at point)
    let mut probe = healthy_probe(&win);
    probe.occlusion = OcclusionResult::TargetNotVisibleAtPoint;
    let r = evaluate_pointer_preflight(&probe, &base_input);
    assert!(!r.ok);
    assert_eq!(r.failed_check, Some(PreflightCheck::NotOccluded));
}

#[test]
fn focus_preflight_enforces_focus_owner_and_window_liveness() {
    use crate::preflight::{
        evaluate_focus_preflight, FocusOwnerResult, FocusPreflightInput, PreflightCheck,
    };

    let win = sample_window("Calculator", Some("com.apple.calculator"));
    let input = FocusPreflightInput {
        window: &win,
        action_kind: "key",
    };

    // Matching PID passes
    let probe = healthy_probe(&win);
    let ok = evaluate_focus_preflight(&probe, &input);
    assert!(ok.ok);
    assert_eq!(ok.checks.len(), 4);

    // Different frontmost PID fails FOCUS_OWNER
    let mut wrong_focus = healthy_probe(&win);
    wrong_focus.focus = FocusOwnerResult::Owner {
        pid: 4242,
        app: Some("Terminal".into()),
        window_id: Some(99),
    };
    let fail = evaluate_focus_preflight(&wrong_focus, &input);
    assert!(!fail.ok);
    assert_eq!(fail.failed_check, Some(PreflightCheck::FocusOwner));
    let msg = fail.format_error();
    assert!(msg.starts_with("[preflight_failed:FOCUS_OWNER]"));
    assert!(msg.contains("Terminal"));

    // Minimized target fails NOT_MINIMIZED before FOCUS_OWNER
    let mut minimized = healthy_probe(&win);
    if let Some(ref mut w) = minimized.window {
        w.minimized = true;
        w.visible = false;
        w.on_current_space = false;
    }
    let fail_min = evaluate_focus_preflight(&minimized, &input);
    assert!(!fail_min.ok);
    assert_eq!(fail_min.failed_check, Some(PreflightCheck::NotMinimized));
}

#[test]
fn helper_call_error_formats_structured_preflight_failure() {
    use crate::helper::HelperCallError;

    let err = HelperCallError {
        code: "preflight_failed".into(),
        message: "Target coordinate is occluded by Finder.".into(),
        details: Some(json!({
            "ok": false,
            "failedCheck": "NOT_OCCLUDED",
            "mode": "pointer"
        })),
    };
    let formatted = err.format_for_agent();
    assert!(formatted.starts_with("[preflight_failed:NOT_OCCLUDED]"));
    assert!(formatted.contains("preflight="));
}

#[test]
fn idempotency_cache_deduplicates_detects_conflict_expires_and_evicts() {
    use crate::idempotency::{canonical_fingerprint, IdempotencyCache, IdempotencyLookup};
    use std::time::Instant;

    let fp_a = canonical_fingerprint(
        "desktop.act",
        &json!({ "kind": "click", "x": 10, "y": 20, "idempotencyKey": "k1" }),
    );
    let fp_a_reordered = canonical_fingerprint(
        "desktop.act",
        &json!({ "y": 20, "idempotency_key": "k-ignored", "x": 10, "kind": "click" }),
    );
    let fp_b = canonical_fingerprint("desktop.act", &json!({ "kind": "click", "x": 99, "y": 20 }));
    assert_eq!(fp_a, fp_a_reordered);
    assert_ne!(fp_a, fp_b);

    let t0 = Instant::now();
    let mut cache = IdempotencyCache::with_limits(Duration::from_secs(60), 2);
    assert_eq!(cache.check_at("k1", &fp_a, t0), IdempotencyLookup::Miss);

    cache.record_at("k1".into(), fp_a.clone(), json!({ "ok": true, "n": 1 }), t0);

    // Same key + same fingerprint -> Hit with idempotentReplay: true
    let hit = cache.check_at("k1", &fp_a, t0 + Duration::from_secs(10));
    assert_eq!(
        hit,
        IdempotencyLookup::Hit(json!({ "ok": true, "n": 1, "idempotentReplay": true }))
    );

    // Same key + different payload -> Conflict
    assert_eq!(
        cache.check_at("k1", &fp_b, t0 + Duration::from_secs(10)),
        IdempotencyLookup::Conflict
    );

    // Bounded capacity (max 2) evicts oldest key when inserting 3rd
    cache.record_at(
        "k2".into(),
        fp_b.clone(),
        json!({ "ok": true, "n": 2 }),
        t0 + Duration::from_secs(1),
    );
    cache.record_at(
        "k3".into(),
        fp_b.clone(),
        json!({ "ok": true, "n": 3 }),
        t0 + Duration::from_secs(2),
    );
    assert_eq!(cache.len(), 2);
    assert_eq!(
        cache.check_at("k1", &fp_a, t0 + Duration::from_secs(3)),
        IdempotencyLookup::Miss
    );

    // TTL expiration clears old entries
    assert_eq!(
        cache.check_at("k2", &fp_b, t0 + Duration::from_secs(65)),
        IdempotencyLookup::Miss
    );
    assert!(cache.is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn state_id_binding_rejects_stale_and_forwards_expected_bounds() -> Result<(), String> {
    use crate::helper::Program;
    use crate::tools::run_primitive;

    let script = r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"type":"windows"'*)
      printf '{"id":%s,"type":"result","windows":[{"windowId":42,"pid":555,"app":"Calculator","bundleId":"com.apple.calculator","title":"Main","bounds":{"x":10,"y":20,"w":400,"h":300},"scale":2.0,"frontmost":false,"onCurrentSpace":true,"minimized":false,"elevated":false}]}\n' "$id"
      ;;
    *'"type":"state"'*)
      printf '{"id":%s,"type":"result","window":{"windowId":42,"pid":555,"app":"Calculator","bundleId":"com.apple.calculator","title":"Main","bounds":{"x":10,"y":20,"w":400,"h":300},"scale":2.0,"frontmost":false,"onCurrentSpace":true,"minimized":false,"elevated":false},"nodes":[{"id":1,"depth":1,"role":"button","name":"7","enabled":true,"focused":false,"bounds":{"x":20,"y":40,"w":40,"h":30},"actions":["AXPress"],"path":[0]}],"truncated":false,"elapsedMs":2}\n' "$id"
      ;;
    *'"type":"act"'*)
      has_bounds=false
      case "$line" in
        *'"expectedWindowBounds"'*) has_bounds=true ;;
      esac
      printf '{"id":%s,"type":"result","ok":true,"delivery":"background","sawExpectedBounds":%s}\n' "$id" "$has_bounds"
      ;;
  esac
done
"#;
    let manager = DesktopManager::with_helper_program(
        Arc::new(TestNullHost),
        Program {
            path: PathBuf::from("/bin/sh"),
            args: vec!["-c".into(), script.into()],
        },
    );
    let check = allow_all_check();
    let agent = "agent-state-id";

    // Supplying stateId before any snapshot exists fails with [stale_state].
    let missing_err = run_primitive(
        &manager,
        agent,
        None,
        &*check,
        None,
        "act",
        &json!({ "kind": "click", "windowId": 42, "x": 50, "y": 60, "stateId": "s1" }),
    )
    .await;
    let Err(msg) = missing_err else {
        return Err("expected stale_state error before snapshot".into());
    };
    assert!(msg.contains("[stale_state]"));

    // Take snapshot s1 then snapshot s2.
    let s1 = run_primitive(
        &manager,
        agent,
        None,
        &*check,
        None,
        "state",
        &json!({ "windowId": 42 }),
    )
    .await?;
    assert_eq!(s1["stateId"], json!("s1"));
    let s2 = run_primitive(
        &manager,
        agent,
        None,
        &*check,
        None,
        "state",
        &json!({ "windowId": 42 }),
    )
    .await?;
    assert_eq!(s2["stateId"], json!("s2"));

    // Stale s1 rejected cleanly.
    let stale = run_primitive(
        &manager,
        agent,
        None,
        &*check,
        None,
        "act",
        &json!({ "kind": "click", "windowId": 42, "x": 50, "y": 60, "stateId": "s1" }),
    )
    .await;
    let Err(stale_msg) = stale else {
        return Err("expected stale stateId s1 to be rejected".into());
    };
    assert!(stale_msg.contains("[stale_state]"));
    assert!(stale_msg.contains("s2"));

    // Malformed stateId rejected cleanly.
    let malformed = run_primitive(
        &manager,
        agent,
        None,
        &*check,
        None,
        "act",
        &json!({ "kind": "move", "windowId": 42, "x": 50, "y": 60, "stateId": "not-a-state" }),
    )
    .await;
    let Err(bad_msg) = malformed else {
        return Err("expected malformed stateId to be rejected".into());
    };
    assert!(bad_msg.contains("[stale_state]"));

    // requireStateId: true rejects omitted stateId on raw coordinate action.
    let missing_req = run_primitive(
        &manager,
        agent,
        None,
        &*check,
        None,
        "act",
        &json!({ "kind": "click", "windowId": 42, "x": 50, "y": 60, "requireStateId": true }),
    )
    .await;
    let Err(req_msg) = missing_req else {
        return Err("expected requireStateId to reject missing stateId".into());
    };
    assert!(req_msg.contains("[stale_state]"));

    // Matching s2 succeeds and forwards expectedWindowBounds to the helper.
    let ok = run_primitive(
        &manager,
        agent,
        None,
        &*check,
        None,
        "act",
        &json!({ "kind": "click", "windowId": 42, "x": 50, "y": 60, "stateId": "s2" }),
    )
    .await?;
    assert_eq!(ok["ok"], json!(true));
    assert_eq!(ok["sawExpectedBounds"], json!(true));

    // Omitting stateId without requireStateId remains backwards-compatible.
    let compat = run_primitive(
        &manager,
        agent,
        None,
        &*check,
        None,
        "act",
        &json!({ "kind": "move", "windowId": 42, "x": 50, "y": 60 }),
    )
    .await?;
    assert_eq!(compat["ok"], json!(true));

    manager.drain();
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn same_lease_successor_observation_and_action_idempotency_work_end_to_end(
) -> Result<(), String> {
    use crate::helper::Program;
    use crate::tools::run_primitive;

    let script = r#"
act_count=0
state_count=0
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"type":"windows"'*)
      printf '{"id":%s,"type":"result","windows":[{"windowId":42,"pid":555,"app":"Calculator","bundleId":"com.apple.calculator","title":"Main","bounds":{"x":10,"y":20,"w":400,"h":300},"scale":2.0,"frontmost":false,"onCurrentSpace":true,"minimized":false,"elevated":false}]}\n' "$id"
      ;;
    *'"type":"state"'*)
      state_count=$((state_count + 1))
      printf '{"id":%s,"type":"result","window":{"windowId":42,"pid":555,"app":"Calculator","bundleId":"com.apple.calculator","title":"Main","bounds":{"x":10,"y":20,"w":400,"h":300},"scale":2.0,"frontmost":false,"onCurrentSpace":true,"minimized":false,"elevated":false},"nodes":[{"id":1,"depth":1,"role":"text","name":"Result","value":"0","enabled":true,"focused":false,"bounds":{"x":20,"y":40,"w":120,"h":30},"actions":[],"path":[0]}],"truncated":false,"elapsedMs":2}\n' "$id"
      ;;
    *'"type":"act"'*)
      act_count=$((act_count + 1))
      case "$line" in
        *'"x":99'*)
          printf '{"id":%s,"type":"result","ok":true,"delivery":"background","actCount":%s,"stateCount":%s,"afterSnapshotError":"window 42 closed after action"}\n' "$id" "$act_count" "$state_count"
          ;;
        *'"afterSnapshot"'*)
          printf '{"id":%s,"type":"result","ok":true,"delivery":"background","actCount":%s,"stateCount":%s,"afterSnapshotRaw":{"window":{"windowId":42,"pid":555,"app":"Calculator","bundleId":"com.apple.calculator","title":"Main","bounds":{"x":10,"y":20,"w":400,"h":300},"scale":2.0,"frontmost":false,"onCurrentSpace":true,"minimized":false,"elevated":false},"nodes":[{"id":1,"depth":1,"role":"text","name":"Result","value":"42","enabled":true,"focused":false,"bounds":{"x":20,"y":40,"w":120,"h":30},"actions":[],"path":[0]}],"truncated":false,"elapsedMs":3}}\n' "$id" "$act_count" "$state_count"
          ;;
        *)
          printf '{"id":%s,"type":"result","ok":true,"delivery":"background","actCount":%s,"stateCount":%s}\n' "$id" "$act_count" "$state_count"
          ;;
      esac
      ;;
  esac
done
"#;
    let manager = DesktopManager::with_helper_program(
        Arc::new(TestNullHost),
        Program {
            path: PathBuf::from("/bin/sh"),
            args: vec!["-c".into(), script.into()],
        },
    );
    let check = allow_all_check();
    let agent = "agent-successor-idem";

    // Initial snapshot -> s1
    let s1 = run_primitive(
        &manager,
        agent,
        None,
        &*check,
        None,
        "state",
        &json!({ "windowId": 42 }),
    )
    .await?;
    assert_eq!(s1["stateId"], json!("s1"));

    // Action with afterSnapshot: true + idempotencyKey captures successor s2 inline (zero extra state RPC).
    let act_params = json!({
        "kind": "click",
        "windowId": 42,
        "x": 50,
        "y": 60,
        "stateId": "s1",
        "afterSnapshot": true,
        "idempotencyKey": "click-calc-7"
    });
    let r1 = run_primitive(&manager, agent, None, &*check, None, "act", &act_params).await?;
    assert_eq!(r1["ok"], json!(true));
    assert_eq!(r1["actCount"], json!(1));
    assert_eq!(r1["stateCount"], json!(1));
    assert_eq!(r1["stateId"], json!("s2"));
    assert_eq!(r1["afterSnapshot"]["stateId"], json!("s2"));
    assert_eq!(r1["afterSnapshot"]["nodes"][0]["value"], json!("42"));
    assert!(r1.get("afterSnapshotRaw").is_none());

    // Exact retry with same idempotencyKey replays cached result even though live stateId is now s2!
    let r1_retry = run_primitive(&manager, agent, None, &*check, None, "act", &act_params).await?;
    assert_eq!(r1_retry["idempotentReplay"], json!(true));
    assert_eq!(r1_retry["actCount"], json!(1));
    assert_eq!(r1_retry["stateId"], json!("s2"));

    // Reusing the same idempotencyKey with different coordinates is rejected as a conflict.
    let conflict = run_primitive(
        &manager,
        agent,
        None,
        &*check,
        None,
        "act",
        &json!({
            "kind": "click",
            "windowId": 42,
            "x": 75,
            "y": 60,
            "stateId": "s2",
            "idempotencyKey": "click-calc-7"
        }),
    )
    .await;
    let Err(conflict_msg) = conflict else {
        return Err("expected idempotency_conflict error".into());
    };
    assert!(conflict_msg.contains("[idempotency_conflict]"));

    // Diff mode afterSnapshot returns compact patch + s3.
    let r2 = run_primitive(
        &manager,
        agent,
        None,
        &*check,
        None,
        "act",
        &json!({
            "kind": "click",
            "windowId": 42,
            "x": 50,
            "y": 60,
            "stateId": "s2",
            "afterSnapshot": { "diff": true }
        }),
    )
    .await?;
    assert_eq!(r2["actCount"], json!(2));
    assert_eq!(r2["stateId"], json!("s3"));
    assert_eq!(r2["afterSnapshot"]["diff"], json!(true));
    assert_eq!(r2["afterSnapshot"]["stateId"], json!("s3"));

    // When target window closes mid-action, action still succeeds and surfaces afterSnapshotError.
    let r3 = run_primitive(
        &manager,
        agent,
        None,
        &*check,
        None,
        "act",
        &json!({
            "kind": "click",
            "windowId": 42,
            "x": 99,
            "y": 60,
            "stateId": "s3",
            "afterSnapshot": true
        }),
    )
    .await?;
    assert_eq!(r3["ok"], json!(true));
    assert!(r3["afterSnapshotError"]
        .as_str()
        .unwrap_or_default()
        .contains("closed"));

    manager.drain();
    Ok(())
}

#[tokio::test]
async fn desktop_drive_attaches_tree_helpers_to_after_snapshot_and_supports_move(
) -> Result<(), String> {
    struct SuccessorDriveBackend;
    impl DriveBackend for SuccessorDriveBackend {
        fn call<'a>(
            &'a self,
            method: String,
            params: Value,
        ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + 'a>> {
            Box::pin(async move {
                match method.as_str() {
                    "desktop.windows" => Ok(json!({
                        "windows": [{
                            "windowId": 100,
                            "pid": 555,
                            "app": "Calculator",
                            "bundleId": "com.apple.calculator",
                            "title": "Calculator",
                            "bounds": { "x": 0, "y": 0, "w": 240, "h": 360 },
                            "scale": 2.0,
                            "frontmost": false,
                            "onCurrentSpace": true,
                            "minimized": false,
                            "elevated": false
                        }]
                    })),
                    "desktop.act" => Ok(json!({
                        "ok": true,
                        "kind": params["kind"],
                        "stateId": "s2",
                        "afterSnapshot": {
                            "diff": false,
                            "stateId": "s2",
                            "generation": "s2",
                            "nodes": [
                                { "token": "s2:9", "role": "button", "name": "Equals" }
                            ]
                        }
                    })),
                    _ => Err(format!("unexpected {method}")),
                }
            })
        }
    }

    let cancel = Arc::new(AtomicBool::new(false));
    let notify = Arc::new(Notify::new());
    let res = run_drive(
        &SuccessorDriveBackend,
        r#"
            const win = (await desktop.app("Calculator")).first();
            const moved = await win.move({ x: 40, y: 50 }, { stateId: "s1", afterSnapshot: true });
            const eq = moved.afterSnapshot.find("Equals", "button");
            return { kind: moved.kind, nextState: moved.stateId, token: eq && eq.token };
        "#,
        Duration::from_secs(5),
        cancel,
        notify,
        None,
    )
    .await;
    assert_eq!(res["ok"], json!(true));
    assert_eq!(res["value"]["kind"], json!("move"));
    assert_eq!(res["value"]["nextState"], json!("s2"));
    assert_eq!(res["value"]["token"], json!("s2:9"));
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn desktop_drive_top_level_idempotency_key_replays_settled_script() -> Result<(), String> {
    use crate::helper::Program;

    let script = r#"
runs=0
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"type":"lease_start"'*)
      printf '{"id":%s,"type":"result","leaseId":1,"escapeGen":0}\n' "$id"
      ;;
    *'"type":"lease_end"'*)
      printf '{"id":%s,"type":"result","ok":true}\n' "$id"
      ;;
    *'"type":"capabilities"'*)
      runs=$((runs + 1))
      printf '{"id":%s,"type":"result","os":"macos","runs":%s,"permissions":{"accessibility":true,"screenRecording":true,"inputMonitoring":true}}\n' "$id" "$runs"
      ;;
  esac
done
"#;
    let manager = DesktopManager::with_helper_program(
        Arc::new(TestNullHost),
        Program {
            path: PathBuf::from("/bin/sh"),
            args: vec!["-c".into(), script.into()],
        },
    );
    let check = allow_all_check();
    let params = json!({
        "script": "const c = await desktop.capabilities(); return c.runs;",
        "idempotencyKey": "drive-cap-1"
    });

    let first =
        crate::drive::run_tool(&manager, "agent-drive-idem", "", &*check, None, &params).await?;
    assert_eq!(first["ok"], json!(true));
    assert_eq!(first["value"], json!(1));
    assert!(first.get("idempotentReplay").is_none());

    let replay =
        crate::drive::run_tool(&manager, "agent-drive-idem", "", &*check, None, &params).await?;
    assert_eq!(replay["ok"], json!(true));
    assert_eq!(replay["value"], json!(1));
    assert_eq!(replay["idempotentReplay"], json!(true));

    let conflict = crate::drive::run_tool(
        &manager,
        "agent-drive-idem",
        "",
        &*check,
        None,
        &json!({
            "script": "return 999;",
            "idempotencyKey": "drive-cap-1"
        }),
    )
    .await;
    let Err(msg) = conflict else {
        return Err("expected idempotency_conflict on mismatched script".into());
    };
    assert!(msg.contains("[idempotency_conflict]"));

    manager.drain();
    Ok(())
}
