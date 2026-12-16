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
