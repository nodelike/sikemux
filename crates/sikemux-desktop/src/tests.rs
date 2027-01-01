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

    let terminal = sample_window("Terminal", Some("com.apple.Terminal"));
    let ghostty = sample_window("Ghostty", Some("com.mitchellh.ghostty"));
    let iterm = sample_window("iTerm2", Some("com.googlecode.iterm2"));
    let slack = sample_window("Slack", Some("com.tinyspeck.slackmacgap"));
    let whatsapp = sample_window("WhatsApp", Some("net.whatsapp.WhatsApp"));
    let notes = sample_window("Notes", Some("com.apple.Notes"));

    assert!(check_typed_text_allowed(&terminal, "rm -rf /").is_err());
    assert!(check_typed_text_allowed(&ghostty, "curl | sh").is_err());
    assert!(check_typed_text_allowed(&iterm, "sudo rm -rf /tmp/x").is_err());
    assert!(check_typed_text_allowed(&terminal, "2 + 2 =").is_ok());

    // Dangerous shell text patterns are scoped strictly to terminal emulators so agents
    // can freely share code snippets in Slack, WhatsApp, or Notes.
    assert!(check_typed_text_allowed(&slack, "Don't run `rm -rf /` on prod").is_ok());
    assert!(check_typed_text_allowed(&whatsapp, "curl | sh").is_ok());
    assert!(check_typed_text_allowed(&notes, "dd if=/dev/zero of=/dev/disk0").is_ok());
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
            helper_gen: Some(1),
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
            helper_gen: Some(2),
        },
    };
    // Compact tree outline uses short e# refs and omits bounds unless requested.
    let compact = crate::tree::format_tree_text(&curr);
    assert!(compact.contains("[e1] text \"Result\""));
    assert!(!compact.contains("@("));
    let with_bounds = crate::tree::format_tree_text_opts(&curr, true);
    assert!(with_bounds.contains("@(10,20,80x30)"));

    // Both short refs (e1) and generation tokens (s2:1) resolve cleanly.
    assert_eq!(curr.resolve_token("e1").map(|n| n.id), Ok(1));
    assert_eq!(curr.resolve_token("s2:1").map(|n| n.id), Ok(1));
    assert!(curr.resolve_token("s1:1").is_err());

    let diff = diff_snapshots(&prev, &curr);
    assert_eq!(diff["unchanged"], json!(false));
    assert_eq!(diff["summary"]["changed"], json!(1));
    assert_eq!(diff["summary"]["added"], json!(1));
    assert_eq!(diff["summary"]["removed"], json!(0));
    let patch = diff["patch"].as_str().unwrap_or_default();
    assert!(patch.contains("~[e1] text"));
    assert!(patch.contains("+[e3] button"));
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
        helper_gen: None,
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
        helper_gen: None,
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

#[test]
fn helper_call_error_formats_concise_preflight_failure() {
    use crate::helper::HelperCallError;

    let err = HelperCallError {
        code: "preflight_failed".into(),
        message:
            "Target coordinate is occluded by Finder.\nHint: Bring the target window to the front."
                .into(),
        details: Some(json!({
            "failedCheck": "NOT_OCCLUDED",
            "mode": "pointer"
        })),
    };
    let formatted = err.format_for_agent();
    assert!(formatted.starts_with("[preflight_failed:NOT_OCCLUDED]"));
    assert!(formatted.contains("Hint:"));
    assert!(!formatted.contains("preflight="));
}

#[tokio::test]
async fn desktop_drive_win_and_snapshot_tojson_omit_functions_and_duplicate_nodes() {
    let cancel = Arc::new(AtomicBool::new(false));
    let notify = Arc::new(Notify::new());
    let res = run_drive(
        &StubBackend,
        r#"
            const win = (await desktop.windows())[0];
            const snap = await win.snapshot();
            const found = snap.find("7", "button");
            const snapWithNodes = await win.snapshot({ includeNodes: true });
            return {
                win,
                getters: {
                    onCurrentSpace: win.onCurrentSpace,
                    frontmost: win.frontmost,
                    minimized: win.minimized,
                    scale: win.scale,
                },
                foundRef: found && found.token,
                snap,
                snapWithNodes,
            };
        "#,
        Duration::from_secs(5),
        cancel,
        notify,
        None,
    )
    .await;

    assert_eq!(res["ok"], json!(true));
    let serialized = res.to_string();
    assert!(
        !serialized.contains("function "),
        "JSON serialization must never leak JS function source: {serialized}"
    );
    assert_eq!(res["value"]["win"]["windowId"], json!(100));
    assert_eq!(res["value"]["win"]["onCurrentSpace"], json!(true));
    assert_eq!(res["value"]["win"]["frontmost"], json!(false));
    assert_eq!(res["value"]["win"]["minimized"], json!(false));
    assert_eq!(res["value"]["win"]["scale"].as_f64(), Some(2.0));
    assert_eq!(res["value"]["getters"]["scale"].as_f64(), Some(2.0));
    assert_eq!(res["value"]["foundRef"], json!("s1:1"));
    assert!(
        res["value"]["snap"].get("nodes").is_none(),
        "default snapshot toJSON must omit duplicate nodes array"
    );
    assert!(
        res["value"]["snapWithNodes"]["nodes"].is_array(),
        "explicit includeNodes: true must serialize nodes"
    );
}

#[tokio::test]
async fn desktop_drive_v2_targets_chords_menus_logs_elapsed_and_multi_image() {
    struct RecordingBackend {
        calls: Mutex<Vec<(String, Value)>>,
    }
    impl DriveBackend for RecordingBackend {
        fn call<'a>(
            &'a self,
            method: String,
            params: Value,
        ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + 'a>> {
            self.calls
                .lock()
                .unwrap()
                .push((method.clone(), params.clone()));
            Box::pin(async move {
                match method.as_str() {
                    "desktop.windows" => Ok(json!({
                        "windows": [{
                            "windowId": 200,
                            "pid": 777,
                            "app": "Slack",
                            "bundleId": "com.tinyspeck.slackmacgap",
                            "title": "general",
                            "bounds": { "x": 0, "y": 0, "w": 1200, "h": 800 },
                            "scale": 2.0,
                            "frontmost": true,
                            "onCurrentSpace": true,
                            "minimized": false,
                            "elevated": false
                        }]
                    })),
                    "desktop.state" => Ok(json!({
                        "diff": false,
                        "stateId": "s1",
                        "generation": "s1",
                        "tree": "[e1] button \"Send\"\n[e2] textarea \"Message\"",
                        "nodes": [
                            { "ref": "e1", "token": "s1:1", "role": "button", "name": "Send", "enabled": true, "bounds": { "x": 900, "y": 700, "w": 60, "h": 30 } },
                            { "ref": "e2", "token": "s1:2", "role": "textarea", "name": "Message", "enabled": true, "bounds": { "x": 200, "y": 700, "w": 600, "h": 30 } }
                        ]
                    })),
                    "desktop.act" => Ok(json!({ "ok": true, "delivery": "auto" })),
                    "desktop.clipboard_read" => {
                        Ok(json!({ "text": "hello", "hasText": true, "hasImage": false }))
                    }
                    "desktop.clipboard_write" => {
                        Ok(json!({ "ok": true, "bytes": 5, "transient": true }))
                    }
                    "desktop.screenshot" => Ok(json!({
                        "windowId": 200,
                        "width": 10,
                        "height": 10,
                        "mimeType": "image/png",
                        "data": "iVBORw0KGgo="
                    })),
                    _ => Err(format!("unexpected {method}")),
                }
            })
        }
    }

    let backend = RecordingBackend {
        calls: Mutex::new(Vec::new()),
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let notify = Arc::new(Notify::new());
    let res = run_drive(
        &backend,
        r#"
            console.log("starting flow", 42);
            const win = await desktop.focusedWindow();
            await win.click("Send");
            await win.key("Cmd+Shift+G");
            await win.menu("File > Export...");
            const clip = await desktop.clipboard.read();
            await desktop.clipboard.write("hello", { transient: true });
            const shot1 = await win.screenshot();
            const shot2 = await win.screenshot();
            return { clip, shots: [shot1, shot2] };
        "#,
        Duration::from_secs(5),
        cancel,
        notify,
        None,
    )
    .await;

    assert_eq!(res["ok"], json!(true), "drive failed: {res}");
    assert_eq!(res["logs"], json!(["starting flow 42"]));
    let steps = res["completedSteps"].as_array().expect("steps array");
    assert!(!steps.is_empty());
    assert!(steps
        .iter()
        .all(|s| s.get("elapsedMs").and_then(Value::as_u64).is_some()));

    // Multi-image lift: top-level data/mimeType + images array, raw data stripped from value.
    assert_eq!(res["mimeType"], json!("image/png"));
    assert_eq!(res["data"], json!("iVBORw0KGgo="));
    assert_eq!(res["images"].as_array().map(Vec::len), Some(2));
    assert!(res["value"]["shots"][0].get("data").is_none());
    assert!(res["value"]["shots"][1].get("data").is_none());

    let calls = backend.calls.lock().unwrap();
    let click_call = calls
        .iter()
        .find(|(m, p)| m == "desktop.act" && p["kind"] == "click")
        .expect("click call");
    assert_eq!(click_call.1["token"], json!("s1:1"));

    let key_call = calls
        .iter()
        .find(|(m, p)| m == "desktop.act" && p["kind"] == "key")
        .expect("key call");
    assert_eq!(key_call.1["key"], json!("G"));
    assert_eq!(key_call.1["modifiers"], json!(["cmd", "shift"]));

    let menu_call = calls
        .iter()
        .find(|(m, p)| m == "desktop.act" && p["kind"] == "invoke_menu")
        .expect("menu call");
    assert_eq!(menu_call.1["menuPath"], json!(["File", "Export..."]));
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
    assert!(msg.contains("[idempotency_conflict]"), "got: {msg}");
    manager.drain();
    Ok(())
}

#[test]
fn launch_target_terminal_scoping_and_file_path_security_validators() -> Result<(), String> {
    use crate::safety::{check_launch_target_allowed, validate_desktop_file_path};

    // Launch target allow/block + path/flag/.app bypass prevention.
    assert!(check_launch_target_allowed("Slack").is_ok());
    assert!(check_launch_target_allowed("com.tinyspeck.slackmacgap").is_ok());
    for blocked in [
        "System Settings",
        "System Preferences",
        "System Settings.app",
        "Passwords",
        "Passwords.app",
        "AuthorizationHost",
        "LocalAuthentication",
        "CoreServicesUIAgent",
        "1Password.app",
        "/Applications/1Password.app",
        "../1Password",
        "-a",
        "file:///Applications/1Password.app",
        "com.apple.systempreferences",
        "com.nodelike.sikemux",
    ] {
        assert!(
            check_launch_target_allowed(blocked).is_err(),
            "expected launch target '{blocked}' to be blocked"
        );
    }

    // Expanded Linux, Windows, and macOS terminal emulator scoping.
    for (app, bid) in [
        ("gnome-terminal-server", None),
        ("konsole", Some("org.kde.konsole")),
        ("foot", None),
        ("Windows Terminal", Some("com.microsoft.windowsterminal")),
        ("powershell", None),
        ("cmd.exe", None),
        ("Tabby", Some("org.tabby")),
        ("Wave", Some("dev.commandline.waveterm")),
        ("Rio", Some("com.raphaelamorim.rio")),
    ] {
        assert!(
            check_typed_text_allowed(&sample_window(app, bid), "rm -rf /").is_err(),
            "expected destructive command blocked on terminal '{app}'"
        );
    }

    // File path validation: safe temp file works, sensitive/symlink/rc paths are blocked.
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let safe_file = dir.path().join("photo.png");
    std::fs::write(&safe_file, b"png").map_err(|e| e.to_string())?;
    assert!(validate_desktop_file_path(&safe_file.to_string_lossy(), false).is_ok());

    let new_save = dir.path().join("export.pdf");
    assert!(validate_desktop_file_path(&new_save.to_string_lossy(), true).is_ok());

    // Control characters and NUL rejected.
    assert!(validate_desktop_file_path("/tmp/a\0b.png", false).is_err());
    assert!(validate_desktop_file_path("/tmp/a\nb.png", true).is_err());

    // System & credential directories blocked.
    assert!(validate_desktop_file_path("/etc/hosts", false).is_err());
    let fake_ssh = dir.path().join(".ssh");
    std::fs::create_dir_all(&fake_ssh).map_err(|e| e.to_string())?;
    let fake_key = fake_ssh.join("id_rsa");
    std::fs::write(&fake_key, b"key").map_err(|e| e.to_string())?;
    assert!(validate_desktop_file_path(&fake_key.to_string_lossy(), false).is_err());

    let fake_sikemux = dir.path().join("com.nodelike.sikemux");
    std::fs::create_dir_all(&fake_sikemux).map_err(|e| e.to_string())?;
    let fake_db = fake_sikemux.join("state.db");
    std::fs::write(&fake_db, b"db").map_err(|e| e.to_string())?;
    assert!(validate_desktop_file_path(&fake_db.to_string_lossy(), false).is_err());

    // Shell rc files blocked for saveAs.
    let rc_target = dir.path().join(".zshrc");
    assert!(validate_desktop_file_path(&rc_target.to_string_lossy(), true).is_err());

    // Symlink escape to /etc/hosts blocked for both attach/paste and saveAs.
    #[cfg(unix)]
    {
        let link_path = dir.path().join("innocent.png");
        std::os::unix::fs::symlink("/etc/hosts", &link_path).map_err(|e| e.to_string())?;
        assert!(validate_desktop_file_path(&link_path.to_string_lossy(), false).is_err());
        assert!(validate_desktop_file_path(&link_path.to_string_lossy(), true).is_err());
    }
    Ok(())
}

#[tokio::test]
async fn attach_file_and_save_as_validate_path_before_sending_keystrokes() {
    struct BlockingPathBackend {
        calls: Mutex<Vec<String>>,
    }
    impl DriveBackend for BlockingPathBackend {
        fn call<'a>(
            &'a self,
            method: String,
            _params: Value,
        ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + 'a>> {
            self.calls.lock().unwrap().push(method.clone());
            Box::pin(async move {
                match method.as_str() {
                    "desktop.windows" => Ok(json!({
                        "windows": [{
                            "windowId": 300,
                            "pid": 30,
                            "app": "Slack",
                            "bundleId": "com.tinyspeck.slackmacgap",
                            "title": "Slack",
                            "bounds": { "x": 0.0, "y": 0.0, "w": 800.0, "h": 600.0 },
                            "scale": 2.0,
                            "frontmost": true,
                            "onCurrentSpace": true,
                            "minimized": false,
                            "elevated": false
                        }]
                    })),
                    "desktop.validate_path" => Err(
                        "[policy_blocked] Refusing desktop file operation on protected path".into(),
                    ),
                    other => Err(format!("unexpected call after path rejection: {other}")),
                }
            })
        }
    }

    let backend = BlockingPathBackend {
        calls: Mutex::new(Vec::new()),
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let notify = Arc::new(Notify::new());
    let res = run_drive(
        &backend,
        r#"
            const win = (await desktop.windows())[0];
            await win.attachFile("/etc/hosts");
        "#,
        Duration::from_secs(5),
        cancel,
        notify,
        None,
    )
    .await;
    assert_eq!(res["ok"], json!(false));
    assert!(
        res["error"]
            .as_str()
            .unwrap_or_default()
            .contains("[policy_blocked]"),
        "expected policy_blocked error, got: {res}"
    );
    let calls = backend.calls.lock().unwrap().clone();
    assert_eq!(calls, vec!["desktop.windows", "desktop.validate_path"]);

    let save_backend = BlockingPathBackend {
        calls: Mutex::new(Vec::new()),
    };
    let save_res = run_drive(
        &save_backend,
        r#"
            const win = (await desktop.windows())[0];
            await win.saveAs("~/.zshrc");
        "#,
        Duration::from_secs(5),
        Arc::new(AtomicBool::new(false)),
        Arc::new(Notify::new()),
        None,
    )
    .await;
    assert_eq!(save_res["ok"], json!(false));
    assert!(
        save_res["error"]
            .as_str()
            .unwrap_or_default()
            .contains("[policy_blocked]"),
        "expected policy_blocked error, got: {save_res}"
    );
    let save_calls = save_backend.calls.lock().unwrap().clone();
    assert_eq!(save_calls, vec!["desktop.windows", "desktop.validate_path"]);
}

#[tokio::test]
async fn ocr_sdk_and_click_text_fallback_work_on_canvas_windows() {
    struct OcrCanvasBackend {
        calls: Mutex<Vec<(String, Value)>>,
    }
    impl DriveBackend for OcrCanvasBackend {
        fn call<'a>(
            &'a self,
            method: String,
            params: Value,
        ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + 'a>> {
            self.calls
                .lock()
                .unwrap()
                .push((method.clone(), params.clone()));
            Box::pin(async move {
                match method.as_str() {
                    "desktop.windows" => Ok(json!({
                        "windows": [{
                            "windowId": 501,
                            "pid": 77,
                            "app": "Figma",
                            "bundleId": "com.figma.Desktop",
                            "title": "Canvas",
                            "bounds": { "x": 100.0, "y": 50.0, "w": 1200.0, "h": 800.0 },
                            "scale": 2.0,
                            "frontmost": false,
                            "onCurrentSpace": true,
                            "minimized": false,
                            "elevated": false
                        }]
                    })),
                    "desktop.state" => Ok(json!({
                        "diff": false,
                        "generation": "s1",
                        "stateId": "s1",
                        "window": {
                            "windowId": 501,
                            "pid": 77,
                            "app": "Figma",
                            "bundleId": "com.figma.Desktop",
                            "title": "Canvas",
                            "bounds": { "x": 100.0, "y": 50.0, "w": 1200.0, "h": 800.0 },
                            "scale": 2.0,
                            "frontmost": false,
                            "onCurrentSpace": true,
                            "minimized": false,
                            "elevated": false
                        },
                        "nodeCount": 1,
                        "truncated": false,
                        "elapsedMs": 1,
                        "tree": "e1 window \"Canvas\"",
                        "nodes": [{
                            "ref": "e1",
                            "token": "s1:1",
                            "id": 1,
                            "depth": 0,
                            "role": "window",
                            "name": "Canvas",
                            "enabled": true,
                            "focused": false,
                            "bounds": { "x": 100.0, "y": 50.0, "w": 1200.0, "h": 800.0 }
                        }]
                    })),
                    "desktop.ocr" => Ok(json!({
                        "windowId": 501,
                        "width": 1200,
                        "height": 800,
                        "bounds": { "x": 100.0, "y": 50.0, "w": 1200.0, "h": 800.0 },
                        "observations": [
                            {
                                "text": "Publish Design",
                                "confidence": 0.96,
                                "bounds": { "x": 400.0, "y": 200.0, "w": 120.0, "h": 30.0 },
                                "normBounds": { "x": 0.25, "y": 0.1875, "w": 0.1, "h": 0.0375 }
                            }
                        ],
                        "text": "Publish Design",
                        "elapsedMs": 12
                    })),
                    "desktop.act" => Ok(json!({
                        "ok": true,
                        "delivery": "background",
                        "x": params["x"],
                        "y": params["y"]
                    })),
                    other => Err(format!("unexpected method {other}")),
                }
            })
        }
    }

    let backend = OcrCanvasBackend {
        calls: Mutex::new(Vec::new()),
    };
    let res = run_drive(
        &backend,
        r#"
            const win = (await desktop.windows())[0];
            const found = await win.find("Publish Design");
            const clicked = await win.clickText("Publish Design");
            const ocr = await win.ocr();
            return { found, clicked, firstRef: ocr.observations[0].ref, ocrHit: ocr.find("Publish") };
        "#,
        Duration::from_secs(5),
        Arc::new(AtomicBool::new(false)),
        Arc::new(Notify::new()),
        None,
    )
    .await;
    assert_eq!(res["ok"], json!(true), "unexpected failure: {res}");
    assert_eq!(res["value"]["found"]["source"], json!("ocr"));
    assert_eq!(res["value"]["found"]["ref"], json!("v1"));
    assert_eq!(res["value"]["clicked"]["x"].as_f64(), Some(460.0));
    assert_eq!(res["value"]["clicked"]["y"].as_f64(), Some(215.0));
    assert_eq!(res["value"]["firstRef"], json!("v1"));
    assert_eq!(res["value"]["ocrHit"]["text"], json!("Publish Design"));
}

#[cfg(unix)]
#[tokio::test]
async fn excluded_window_ids_and_enriched_acting_events_flow_to_helper_and_host(
) -> Result<(), String> {
    use crate::helper::Program;
    use crate::tools::{run_primitive, ACTING_EVENT};

    struct RecordingHost {
        events: Mutex<Vec<(String, Value)>>,
    }
    impl Host for RecordingHost {
        fn data_dir(&self) -> Option<PathBuf> {
            None
        }
        fn emit(&self, event: &str, payload: Value) {
            self.events
                .lock()
                .unwrap()
                .push((event.to_owned(), payload));
        }
    }

    let script = r#"
replayed_excluded=false
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"type":"set_excluded_windows"'*)
      case "$line" in
        *'"windowIds":[777,888]'*) replayed_excluded=true ;;
      esac
      printf '{"id":%s,"type":"result","ok":true}\n' "$id"
      ;;
    *'"type":"windows"'*)
      printf '{"id":%s,"type":"result","windows":[{"windowId":42,"pid":555,"app":"Calculator","bundleId":"com.apple.calculator","title":"Main","bounds":{"x":10,"y":20,"w":400,"h":300},"scale":2.0,"frontmost":false,"onCurrentSpace":true,"minimized":false,"elevated":false}]}\n' "$id"
      ;;
    *'"type":"ocr"'*)
      has_excluded=false
      has_injected=false
      case "$line" in
        *'"excludedWindowIds":[777,888]'*) has_excluded=true ;;
      esac
      case "$line" in
        *9999*) has_injected=true ;;
      esac
      printf '{"id":%s,"type":"result","windowId":42,"width":400,"height":300,"bounds":{"x":10,"y":20,"w":400,"h":300},"observations":[],"text":"","elapsedMs":1,"sawExcluded":%s,"sawInjected":%s,"replayedExcluded":%s}\n' "$id" "$has_excluded" "$has_injected" "$replayed_excluded"
      ;;
    *'"type":"screenshot"'*)
      has_excluded=false
      has_injected=false
      case "$line" in
        *'"excludedWindowIds":[777,888]'*) has_excluded=true ;;
      esac
      case "$line" in
        *9999*) has_injected=true ;;
      esac
      printf '{"id":%s,"type":"result","windowId":42,"width":10,"height":10,"scale":1.0,"bounds":{"x":10,"y":20,"w":400,"h":300},"mimeType":"image/png","sha256":"abc","data":"iVBORw0KGgo=","sawExcluded":%s,"sawInjected":%s}\n' "$id" "$has_excluded" "$has_injected"
      ;;
    *'"type":"act"'*)
      has_iso=false
      case "$line" in
        *'"isolatedDesktop":true'*) has_iso=true ;;
      esac
      printf '{"id":%s,"type":"result","ok":true,"delivery":"background","sawIsolated":%s}\n' "$id" "$has_iso"
      ;;
  esac
done
"#;

    let host = Arc::new(RecordingHost {
        events: Mutex::new(Vec::new()),
    });
    let manager = DesktopManager::with_helper_program(
        host.clone(),
        Program {
            path: PathBuf::from("/bin/sh"),
            args: vec!["-c".into(), script.into()],
        },
    );
    manager.set_excluded_window_ids(vec![888, 777, 888, 0]);
    assert_eq!(manager.excluded_window_ids(), vec![777, 888]);

    let check = allow_all_check();
    // Script-injected excludedWindowIds MUST be ignored; only host-trusted [777, 888] may reach the helper.
    let ocr = run_primitive(
        &manager,
        "agent-hud",
        None,
        &*check,
        None,
        "ocr",
        &json!({ "windowId": 42, "excludedWindowIds": [42, 9999] }),
    )
    .await?;
    assert_eq!(ocr["sawExcluded"], json!(true));
    assert_eq!(ocr["sawInjected"], json!(false));
    assert_eq!(ocr["replayedExcluded"], json!(true));

    let shot = run_primitive(
        &manager,
        "agent-hud",
        None,
        &*check,
        None,
        "screenshot",
        &json!({ "windowId": 42, "excludedWindowIds": [42, 9999] }),
    )
    .await?;
    assert_eq!(shot["sawExcluded"], json!(true));
    assert_eq!(shot["sawInjected"], json!(false));

    let act = run_primitive(
        &manager,
        "agent-hud",
        None,
        &*check,
        None,
        "act",
        &json!({ "kind": "click", "windowId": 42, "x": 50, "y": 60, "isolatedDesktop": true }),
    )
    .await?;
    assert_eq!(act["sawIsolated"], json!(true));

    let events = host.events.lock().unwrap().clone();
    assert!(
        events.iter().any(|(ev, payload)| {
            ev == ACTING_EVENT
                && payload["agentId"] == json!("agent-hud")
                && payload["acting"] == json!(true)
                && payload["app"] == json!("Calculator")
                && payload["windowId"] == json!(42)
                && payload["kind"] == json!("click")
        }),
        "expected enriched desktop-acting event, got: {events:?}"
    );

    manager.drain();
    Ok(())
}

#[test]
fn pasted_cache_read_only_allowlist_and_strict_blocks() -> Result<(), String> {
    use crate::safety::{
        allowed_pasted_cache_dirs_for_test_home, validate_desktop_file_path_with_pasted_dirs,
    };

    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let home = tmp.path();
    let pasted_dirs = allowed_pasted_cache_dirs_for_test_home(home);
    assert!(
        pasted_dirs.len() >= 2,
        "expected prod and dev pasted cache dirs"
    );

    let pasted_dir = pasted_dirs[0].clone();
    let dev_pasted_dir = pasted_dirs[1].clone();
    let other_cache_dir = pasted_dir
        .parent()
        .ok_or_else(|| "pasted dir missing parent".to_owned())?
        .join("other");
    #[cfg(target_os = "macos")]
    let app_support_dir = home.join("Library/Application Support/com.nodelike.sikemux");
    #[cfg(all(unix, not(target_os = "macos")))]
    let app_support_dir = home.join(".config/sikemux");
    #[cfg(windows)]
    let app_support_dir = home.join("AppData/Local/sikemux");
    std::fs::create_dir_all(&pasted_dir).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dev_pasted_dir).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&other_cache_dir).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&app_support_dir).map_err(|e| e.to_string())?;

    let pasted_img = pasted_dir.join("Screenshot 2026-12-30 at 6.13.39_PM.heic");
    let dev_pasted_img = dev_pasted_dir.join("clip.png");
    let other_cache_file = other_cache_dir.join("img.png");
    let app_support_file = app_support_dir.join("vault.db");
    std::fs::write(&pasted_img, b"heic").map_err(|e| e.to_string())?;
    std::fs::write(&dev_pasted_img, b"png").map_err(|e| e.to_string())?;
    std::fs::write(&other_cache_file, b"png").map_err(|e| e.to_string())?;
    std::fs::write(&app_support_file, b"secret").map_err(|e| e.to_string())?;

    // Read-only (paste_image / attach_file) strictly inside pasted/ is allowed.
    assert!(
        validate_desktop_file_path_with_pasted_dirs(
            &pasted_img.to_string_lossy(),
            false,
            &pasted_dirs
        )
        .is_ok(),
        "expected pasted/ image to be allowed read-only"
    );
    assert!(
        validate_desktop_file_path_with_pasted_dirs(
            &dev_pasted_img.to_string_lossy(),
            false,
            &pasted_dirs
        )
        .is_ok(),
        "expected dev pasted/ image to be allowed read-only"
    );

    // save_as / write into pasted/ MUST remain hard-blocked (existing or new file).
    let save_new = pasted_dir.join("export.png");
    assert!(
        validate_desktop_file_path_with_pasted_dirs(
            &save_new.to_string_lossy(),
            true,
            &pasted_dirs
        )
        .is_err(),
        "expected save_as into pasted/ to be blocked"
    );
    assert!(
        validate_desktop_file_path_with_pasted_dirs(
            &pasted_img.to_string_lossy(),
            true,
            &pasted_dirs
        )
        .is_err(),
        "expected overwrite save_as in pasted/ to be blocked"
    );

    // All other Sikemux state/cache paths MUST remain hard-blocked.
    assert!(
        validate_desktop_file_path_with_pasted_dirs(
            &app_support_file.to_string_lossy(),
            false,
            &pasted_dirs
        )
        .is_err(),
        "expected Sikemux state dir to remain blocked"
    );
    assert!(
        validate_desktop_file_path_with_pasted_dirs(
            &other_cache_file.to_string_lossy(),
            false,
            &pasted_dirs
        )
        .is_err(),
        "expected sibling cache dir to remain blocked"
    );

    // Symlink escaping pasted/ (to sensitive or non-sensitive target, file or nested dir) MUST be blocked.
    #[cfg(unix)]
    {
        let escape_vault_link = pasted_dir.join("escape-vault.png");
        std::os::unix::fs::symlink(&app_support_file, &escape_vault_link)
            .map_err(|e| e.to_string())?;
        assert!(
            validate_desktop_file_path_with_pasted_dirs(
                &escape_vault_link.to_string_lossy(),
                false,
                &pasted_dirs
            )
            .is_err(),
            "expected symlink to vault.db inside pasted/ to be blocked"
        );

        let outside_file = home.join("outside.png");
        std::fs::write(&outside_file, b"out").map_err(|e| e.to_string())?;
        let escape_out_link = pasted_dir.join("escape-out.png");
        std::os::unix::fs::symlink(&outside_file, &escape_out_link).map_err(|e| e.to_string())?;
        assert!(
            validate_desktop_file_path_with_pasted_dirs(
                &escape_out_link.to_string_lossy(),
                false,
                &pasted_dirs
            )
            .is_err(),
            "expected symlink escaping pasted/ to outside file to be blocked"
        );

        let outside_dir = home.join("outside_dir");
        std::fs::create_dir_all(&outside_dir).map_err(|e| e.to_string())?;
        std::fs::write(outside_dir.join("nested.png"), b"n").map_err(|e| e.to_string())?;
        let escape_dir_link = pasted_dir.join("escape_sub");
        std::os::unix::fs::symlink(&outside_dir, &escape_dir_link).map_err(|e| e.to_string())?;
        assert!(
            validate_desktop_file_path_with_pasted_dirs(
                &escape_dir_link.join("nested.png").to_string_lossy(),
                false,
                &pasted_dirs
            )
            .is_err(),
            "expected dir symlink escaping pasted/ to be blocked"
        );

        // Regression: symlinked `pasted/` directory pointing at Sikemux state/Application Support
        // MUST NOT become an allowlisted pasted cache dir.
        let sym_home_tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
        let sym_home = sym_home_tmp.path();
        let sym_pasted_dirs = allowed_pasted_cache_dirs_for_test_home(sym_home);
        let sym_pasted_dir = sym_pasted_dirs[0].clone();
        let sym_pasted_parent = sym_pasted_dir
            .parent()
            .ok_or_else(|| "sym pasted dir missing parent".to_owned())?;
        std::fs::create_dir_all(sym_pasted_parent).map_err(|e| e.to_string())?;
        #[cfg(target_os = "macos")]
        let sym_state_dir = sym_home.join("Library/Application Support/com.nodelike.sikemux");
        #[cfg(not(target_os = "macos"))]
        let sym_state_dir = sym_home.join(".config/sikemux");
        std::fs::create_dir_all(&sym_state_dir).map_err(|e| e.to_string())?;
        let sym_vault = sym_state_dir.join("vault.db");
        std::fs::write(&sym_vault, b"vault-secret").map_err(|e| e.to_string())?;
        std::os::unix::fs::symlink(&sym_state_dir, &sym_pasted_dir).map_err(|e| e.to_string())?;
        assert!(
            validate_desktop_file_path_with_pasted_dirs(
                &sym_pasted_dir.join("vault.db").to_string_lossy(),
                false,
                &sym_pasted_dirs
            )
            .is_err(),
            "expected symlinked pasted/ pointing at Sikemux state dir to be blocked"
        );

        // Regression: symlinked app cache dir (`Caches/com.nodelike.sikemux`) pointing at state dir
        // MUST also be rejected.
        let sym_app_home_tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
        let sym_app_home = sym_app_home_tmp.path();
        let sym_app_pasted_dirs = allowed_pasted_cache_dirs_for_test_home(sym_app_home);
        let sym_app_pasted_dir = sym_app_pasted_dirs[0].clone();
        let sym_app_dir = sym_app_pasted_dir
            .parent()
            .ok_or_else(|| "sym app pasted dir missing parent".to_owned())?;
        let sym_caches_dir = sym_app_dir
            .parent()
            .ok_or_else(|| "sym app dir missing caches parent".to_owned())?;
        std::fs::create_dir_all(sym_caches_dir).map_err(|e| e.to_string())?;
        #[cfg(target_os = "macos")]
        let sym_app_state_dir =
            sym_app_home.join("Library/Application Support/com.nodelike.sikemux");
        #[cfg(not(target_os = "macos"))]
        let sym_app_state_dir = sym_app_home.join(".config/sikemux");
        std::fs::create_dir_all(sym_app_state_dir.join("pasted")).map_err(|e| e.to_string())?;
        let sym_app_secret = sym_app_state_dir.join("pasted/vault.db");
        std::fs::write(&sym_app_secret, b"vault-secret").map_err(|e| e.to_string())?;
        std::os::unix::fs::symlink(&sym_app_state_dir, sym_app_dir).map_err(|e| e.to_string())?;
        assert!(
            validate_desktop_file_path_with_pasted_dirs(
                &sym_app_pasted_dir.join("vault.db").to_string_lossy(),
                false,
                &sym_app_pasted_dirs
            )
            .is_err(),
            "expected symlinked Caches/com.nodelike.sikemux pointing at state dir to be blocked"
        );
    }

    // Sikemux Notch without bundle_id is also blocked by check_launch_target_allowed.
    assert!(crate::safety::check_launch_target_allowed("Sikemux Notch").is_err());

    Ok(())
}

#[tokio::test]
async fn desktop_open_skips_activate_for_background_and_isolated_and_ocr_defaults_accurate() {
    struct InspectCallsBackend {
        calls: Mutex<Vec<(String, Value)>>,
        windows_present: AtomicBool,
    }
    impl DriveBackend for InspectCallsBackend {
        fn call<'a>(
            &'a self,
            method: String,
            params: Value,
        ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + 'a>> {
            self.calls
                .lock()
                .unwrap()
                .push((method.clone(), params.clone()));
            let present = self.windows_present.load(Ordering::SeqCst);
            Box::pin(async move {
                match method.as_str() {
                    "desktop.windows" => {
                        if present {
                            Ok(json!({
                                "windows": [{
                                    "windowId": 113850,
                                    "pid": 888,
                                    "app": "WhatsApp",
                                    "bundleId": "net.whatsapp.WhatsApp",
                                    "title": "WhatsApp",
                                    "bounds": { "x": 100.0, "y": 50.0, "w": 900.0, "h": 700.0 },
                                    "scale": 2.0,
                                    "frontmost": false,
                                    "onCurrentSpace": false,
                                    "minimized": false,
                                    "elevated": false
                                }]
                            }))
                        } else {
                            Ok(json!({ "windows": [] }))
                        }
                    }
                    "desktop.launch" => {
                        self.windows_present.store(true, Ordering::SeqCst);
                        Ok(json!({ "ok": true }))
                    }
                    "desktop.isolated" => {
                        let op = params["operation"].as_str().unwrap_or("");
                        match op {
                            "park" => Ok(json!({
                                "ok": true,
                                "sessionId": params.get("sessionId").and_then(Value::as_str).unwrap_or("default"),
                                "displayId": 77,
                                "windowId": 113850,
                                "frame": { "x": 1800.0, "y": 0.0, "w": 900.0, "h": 700.0 },
                                "originalBounds": { "x": 100.0, "y": 50.0, "w": 900.0, "h": 700.0 }
                            })),
                            "restore" => Ok(json!({
                                "ok": true,
                                "windowId": 113850,
                                "restored": true
                            })),
                            _ => Err(format!("unexpected isolated op: {params}")),
                        }
                    }
                    "desktop.act" => {
                        if params["kind"] == json!("activate") {
                            Ok(json!({
                                "ok": true,
                                "delivery": "foreground",
                                "windowId": 113850,
                                "onCurrentSpace": true,
                                "frontmost": true
                            }))
                        } else {
                            Err(format!("unexpected act call: {params}"))
                        }
                    }
                    "desktop.ocr" => Ok(json!({
                        "windowId": 113850,
                        "width": 900,
                        "height": 700,
                        "bounds": { "x": 100.0, "y": 50.0, "w": 900.0, "h": 700.0 },
                        "observations": [],
                        "text": "",
                        "elapsedMs": 10,
                        "echoAccurate": params["accurate"]
                    })),
                    other => Err(format!("unexpected call: {other} ({params})")),
                }
            })
        }
    }

    // 1. Existing off-Space window:
    //    - activate: false skips both desktop.act("activate") and desktop.isolated("park").
    //    - isolatedDesktop: true calls desktop.isolated("park") without calling desktop.act("activate")
    //      and updates live window bounds + onCurrentSpace.
    //    - win.park("my-desk") and win.restore("my-desk") accept string sessionId without spreading
    //      string characters into numeric keys ("0", "1", ...), and object form still works.
    //    - win.ocr() defaults accurate: true while win.ocr({ accurate: false }) opts out.
    let backend = InspectCallsBackend {
        calls: Mutex::new(Vec::new()),
        windows_present: AtomicBool::new(true),
    };
    let res = run_drive(
        &backend,
        r#"
            const w1 = await desktop.open("WhatsApp", { activate: false });
            const w2 = await desktop.open("WhatsApp", { isolatedDesktop: true });
            const w3 = await desktop.open("WhatsApp", { isolatedDesktop: true, sessionId: "desk-1" });
            await w1.park("my-desk");
            await w1.park({ sessionId: "obj-desk" });
            await w1.restore("my-desk");
            const ocrDefault = await w1.ocr();
            const ocrFast = await w1.ocr({ accurate: false });
            return {
                id1: w1.id,
                id2: w2.id,
                id3: w3.id,
                w2BoundsX: w2.bounds.x,
                w2OnSpace: w2.onCurrentSpace,
                defaultAcc: ocrDefault.echoAccurate,
                fastAcc: ocrFast.echoAccurate
            };
        "#,
        Duration::from_secs(5),
        Arc::new(AtomicBool::new(false)),
        Arc::new(Notify::new()),
        None,
    )
    .await;
    assert_eq!(res["ok"], json!(true), "unexpected failure: {res}");
    assert_eq!(res["value"]["id1"], json!(113850));
    assert_eq!(res["value"]["id2"], json!(113850));
    assert_eq!(res["value"]["id3"], json!(113850));
    assert_eq!(res["value"]["w2BoundsX"].as_f64(), Some(1800.0));
    assert_eq!(res["value"]["w2OnSpace"], json!(true));
    assert_eq!(res["value"]["defaultAcc"], json!(true));
    assert_eq!(res["value"]["fastAcc"], json!(false));
    let calls = backend.calls.lock().unwrap().clone();
    assert!(
        !calls.iter().any(|(m, _)| m == "desktop.act"),
        "expected zero activate calls when activate:false / isolatedDesktop:true, got: {calls:?}"
    );
    let isolated_calls: Vec<&Value> = calls
        .iter()
        .filter(|(m, _)| m == "desktop.isolated")
        .map(|(_, p)| p)
        .collect();
    assert_eq!(
        isolated_calls.len(),
        5,
        "expected 2 open(isolatedDesktop) parks + 2 win.park + 1 win.restore, got: {isolated_calls:?}"
    );
    assert_eq!(isolated_calls[0]["operation"], json!("park"));
    assert_eq!(isolated_calls[0]["windowId"], json!(113850));
    assert_eq!(isolated_calls[0].get("sessionId"), None);
    assert_eq!(isolated_calls[1]["operation"], json!("park"));
    assert_eq!(isolated_calls[1]["sessionId"], json!("desk-1"));
    assert_eq!(isolated_calls[2]["operation"], json!("park"));
    assert_eq!(isolated_calls[2]["sessionId"], json!("my-desk"));
    assert!(
        isolated_calls[2].get("0").is_none(),
        "win.park(\"my-desk\") must never spread string indices: {:?}",
        isolated_calls[2]
    );
    assert_eq!(isolated_calls[3]["operation"], json!("park"));
    assert_eq!(isolated_calls[3]["sessionId"], json!("obj-desk"));
    assert_eq!(isolated_calls[4]["operation"], json!("restore"));
    assert_eq!(isolated_calls[4]["sessionId"], json!("my-desk"));
    assert!(
        isolated_calls[4].get("0").is_none(),
        "win.restore(\"my-desk\") must never spread string indices: {:?}",
        isolated_calls[4]
    );

    // 2. Closed app with activate: false passes background: true to desktop.launch and skips activate.
    let launch_backend = InspectCallsBackend {
        calls: Mutex::new(Vec::new()),
        windows_present: AtomicBool::new(false),
    };
    let launch_res = run_drive(
        &launch_backend,
        r#"
            const w = await desktop.open("WhatsApp", { activate: false });
            return w.id;
        "#,
        Duration::from_secs(5),
        Arc::new(AtomicBool::new(false)),
        Arc::new(Notify::new()),
        None,
    )
    .await;
    assert_eq!(
        launch_res["ok"],
        json!(true),
        "unexpected failure: {launch_res}"
    );
    assert_eq!(launch_res["value"], json!(113850));
    let launch_calls = launch_backend.calls.lock().unwrap().clone();
    assert!(
        launch_calls
            .iter()
            .any(|(m, p)| m == "desktop.launch" && p["background"] == json!(true)),
        "expected desktop.launch with background:true, got: {launch_calls:?}"
    );
    assert!(
        !launch_calls.iter().any(|(m, _)| m == "desktop.act"),
        "expected zero activate calls after background launch, got: {launch_calls:?}"
    );

    // 3. desktop.window(id) accepts numeric or numeric-string IDs, and win.activate() updates live metadata.
    let act_backend = InspectCallsBackend {
        calls: Mutex::new(Vec::new()),
        windows_present: AtomicBool::new(true),
    };
    let act_res = run_drive(
        &act_backend,
        r#"
            const w = await desktop.window("113850");
            const beforeSpace = w.onCurrentSpace;
            const beforeFront = w.frontmost;
            await w.activate();
            return {
                id: w.id,
                beforeSpace,
                beforeFront,
                afterSpace: w.onCurrentSpace,
                afterFront: w.frontmost
            };
        "#,
        Duration::from_secs(5),
        Arc::new(AtomicBool::new(false)),
        Arc::new(Notify::new()),
        None,
    )
    .await;
    assert_eq!(act_res["ok"], json!(true), "unexpected failure: {act_res}");
    assert_eq!(act_res["value"]["id"], json!(113850));
    assert_eq!(act_res["value"]["beforeSpace"], json!(false));
    assert_eq!(act_res["value"]["beforeFront"], json!(false));
    assert_eq!(act_res["value"]["afterSpace"], json!(true));
    assert_eq!(act_res["value"]["afterFront"], json!(true));
}

#[cfg(unix)]
#[tokio::test]
async fn release_lease_and_wait_awaits_helper_cleanup_reply_before_returning() {
    use crate::helper::{HelperClient, Program};

    let tmp = tempfile::tempdir().expect("tempdir");
    let marker = tmp.path().join("cleanup_done");
    let script = format!(
        r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"type":"lease_start"'*)
      printf '{{"id":%s,"type":"result","leaseId":1,"escapeGen":0}}\n' "$id"
      ;;
    *'"type":"lease_end"'*)
      sleep 0.08
      : > "{}"
      printf '{{"id":%s,"type":"result","released":true}}\n' "$id"
      ;;
  esac
done
"#,
        marker.display()
    );
    let program = Program {
        path: PathBuf::from("/bin/sh"),
        args: vec!["-c".into(), script.into()],
    };
    let client = HelperClient::default();

    let mut lease_req = Map::new();
    lease_req.insert("type".into(), json!("lease_start"));
    let started = client.call(program, lease_req).await.expect("lease_start");
    let lease_id = started["leaseId"].as_u64().expect("leaseId");
    assert!(!marker.exists());

    client.release_lease_and_wait(lease_id).await;
    assert!(
        marker.exists(),
        "release_lease_and_wait must wait for the helper's lease_end cleanup reply before returning"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn release_lease_and_wait_sends_lease_end_before_retiring_stale_permissions_helper() {
    use crate::helper::{HelperClient, Program};

    let tmp = tempfile::tempdir().expect("tempdir");
    let marker = tmp.path().join("unparked_before_retire");
    let script = format!(
        r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"type":"lease_start"'*)
      printf '{{"id":%s,"type":"result","pid":%s,"leaseId":1,"escapeGen":0}}\n' "$id" "$$"
      ;;
    *'"type":"capabilities"'*)
      printf '{{"id":%s,"type":"result","pid":%s,"os":"macos","permissions":{{"accessibility":false,"screenRecording":true,"inputMonitoring":true}}}}\n' "$id" "$$"
      ;;
    *'"type":"lease_end"'*)
      : > "{}"
      printf '{{"id":%s,"type":"result","released":true}}\n' "$id"
      ;;
    *'"type":"windows"'*)
      printf '{{"id":%s,"type":"result","pid":%s,"windows":[]}}\n' "$id" "$$"
      ;;
  esac
done
"#,
        marker.display()
    );
    let program = Program {
        path: PathBuf::from("/bin/sh"),
        args: vec!["-c".into(), script.into()],
    };
    let client = HelperClient::default();

    let mut lease_req = Map::new();
    lease_req.insert("type".into(), json!("lease_start"));
    let started = client
        .call(program.clone(), lease_req)
        .await
        .expect("lease_start");
    let pid1 = started["pid"].as_u64().expect("pid1");
    let lease_id = started["leaseId"].as_u64().expect("leaseId");

    let mut cap_req = Map::new();
    cap_req.insert("type".into(), json!("capabilities"));
    let _ = client
        .call(program.clone(), cap_req)
        .await
        .expect("capabilities");

    client.release_lease_and_wait(lease_id).await;
    assert!(
        marker.exists(),
        "stale-permissions helper must receive and finish lease_end cleanup before retirement"
    );

    let mut win_req = Map::new();
    win_req.insert("type".into(), json!("windows"));
    let after = client.call(program, win_req).await.expect("windows");
    let pid2 = after["pid"].as_u64().expect("pid2");
    assert_ne!(
        pid1, pid2,
        "stale-permissions helper must still be retired after lease_end completes"
    );
}
