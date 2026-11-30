//! Cross-platform desktop automation engine and `desktop_drive` Code Mode.
//!
//! Spawns and supervises the lean on-demand `sikemux-desktop` helper binary over NDJSON,
//! keeping native OS accessibility/capture/input dependencies completely out of Sikemux's DMG.

pub mod drive;
pub mod helper;
pub mod safety;
pub mod screenshot;
pub mod tools;
pub mod tree;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{json, Map, Value};
use sikemux_process::sync::Locked;
use tokio::sync::Notify;

use crate::helper::{executable, HelperClient};
use crate::screenshot::ScreenshotCache;
use crate::tree::{AxNode, Rect, StoredSnapshot, TreeSnapshot};

const MAX_SNAPSHOTS_PER_AGENT: usize = 16;
const MAX_AGENTS_CACHED: usize = 32;

pub type DesktopResult<T> = Result<T, String>;
type CancelHandle = (Arc<AtomicBool>, Arc<Notify>);

pub trait Host: Send + Sync + 'static {
    fn data_dir(&self) -> Option<PathBuf>;
    fn emit(&self, event: &str, payload: Value);
}

pub struct DesktopManager {
    host: Arc<dyn Host>,
    helper: HelperClient,
    next_gen: AtomicU64,
    next_touch: AtomicU64,
    /// Monotonic access tick per agent for bounded cross-agent LRU eviction.
    agent_last_used: Mutex<HashMap<String, u64>>,
    /// Per-(agent_id, window_id) last stored AX snapshot for token resolution and incremental diffs.
    snapshots: Mutex<HashMap<(String, u64), StoredSnapshot>>,
    pub(crate) screenshots: Mutex<HashMap<String, ScreenshotCache>>,
    blind_secrets: Mutex<HashMap<String, Vec<String>>>,
    cancels: Mutex<HashMap<String, CancelHandle>>,
}

impl DesktopManager {
    pub fn new(host: Arc<dyn Host>) -> Self {
        Self {
            host,
            helper: HelperClient::default(),
            next_gen: AtomicU64::new(0),
            next_touch: AtomicU64::new(0),
            agent_last_used: Mutex::default(),
            snapshots: Mutex::default(),
            screenshots: Mutex::default(),
            blind_secrets: Mutex::default(),
            cancels: Mutex::default(),
        }
    }

    pub fn emit(&self, event: &str, payload: Value) {
        self.host.emit(event, payload);
    }

    pub fn drain(&self) {
        self.helper.drain();
        self.agent_last_used.locked().clear();
        self.snapshots.locked().clear();
        self.screenshots.locked().clear();
        self.blind_secrets.locked().clear();
        for (flag, notify) in self.cancels.locked().values() {
            flag.store(true, Ordering::Release);
            notify.notify_waiters();
        }
    }

    pub fn cancel(&self, agent_id: &str) {
        if let Some((flag, notify)) = self.cancels.locked().get(agent_id) {
            flag.store(true, Ordering::Release);
            notify.notify_waiters();
        }
        self.helper.cancel_agent_if_running(agent_id);
    }

    pub fn evict_agent(&self, agent_id: &str) {
        self.agent_last_used.locked().remove(agent_id);
        self.snapshots.locked().retain(|(a, _), _| a != agent_id);
        self.screenshots.locked().remove(agent_id);
        self.blind_secrets.locked().remove(agent_id);
        if let Some((flag, notify)) = self.cancels.locked().remove(agent_id) {
            flag.store(true, Ordering::Release);
            notify.notify_waiters();
        }
    }

    fn touch_agent(&self, agent_id: &str) {
        let tick = self.next_touch.fetch_add(1, Ordering::Relaxed) + 1;
        let victims: Vec<String> = {
            let mut lru = self.agent_last_used.locked();
            lru.insert(agent_id.to_owned(), tick);
            let mut evict = Vec::new();
            while lru.len() > MAX_AGENTS_CACHED {
                let Some(oldest) = lru
                    .iter()
                    .filter(|(k, _)| k.as_str() != agent_id)
                    .min_by_key(|(_, &t)| t)
                    .map(|(k, _)| k.clone())
                else {
                    break;
                };
                lru.remove(&oldest);
                evict.push(oldest);
            }
            evict
        };
        for victim in victims {
            self.evict_agent(&victim);
        }
    }

    pub(crate) fn begin_agent_run(&self, agent_id: &str) -> (Arc<AtomicBool>, Arc<Notify>) {
        self.touch_agent(agent_id);
        let flag = Arc::new(AtomicBool::new(false));
        let notify = Arc::new(Notify::new());
        self.cancels.locked().insert(
            agent_id.to_owned(),
            (Arc::clone(&flag), Arc::clone(&notify)),
        );
        (flag, notify)
    }

    pub(crate) fn agent_cancel(&self, agent_id: &str) -> Option<(Arc<AtomicBool>, Arc<Notify>)> {
        self.cancels.locked().get(agent_id).cloned()
    }

    pub(crate) fn agent_cancel_flag(&self, agent_id: &str) -> Option<Arc<AtomicBool>> {
        self.cancels
            .locked()
            .get(agent_id)
            .map(|(flag, _)| Arc::clone(flag))
    }

    pub(crate) fn check_and_record_screenshot(
        &self,
        agent_id: &str,
        window_id: u64,
        crop: Option<Rect>,
        sha: &str,
    ) -> bool {
        self.touch_agent(agent_id);
        self.screenshots
            .locked()
            .entry(agent_id.to_owned())
            .or_default()
            .check_and_record(window_id, crop, sha)
    }

    pub async fn call_helper(&self, request: Map<String, Value>) -> DesktopResult<Value> {
        let exe = executable(&*self.host).await?;
        self.helper
            .call(exe, request)
            .await
            .map_err(|err| err.format_for_agent())
    }

    pub(crate) async fn start_lease(&self) -> DesktopResult<(u64, u64)> {
        let mut req = Map::new();
        req.insert("type".into(), json!("lease_start"));
        let res = self.call_helper(req).await?;
        let lease_id = res.get("leaseId").and_then(Value::as_u64).unwrap_or(0);
        let escape_gen = res.get("escapeGen").and_then(Value::as_u64).unwrap_or(0);
        Ok((lease_id, escape_gen))
    }

    pub(crate) fn end_lease(&self, lease_id: u64) {
        if lease_id != 0 {
            self.helper.release_lease_if_running(lease_id);
        }
    }

    pub(crate) fn record_snapshot(
        &self,
        agent_id: &str,
        snapshot: TreeSnapshot,
    ) -> (Option<StoredSnapshot>, StoredSnapshot) {
        self.touch_agent(agent_id);
        let generation = self.next_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let window_id = snapshot.window.window_id;
        let stored = StoredSnapshot {
            generation,
            snapshot,
        };
        let mut map = self.snapshots.locked();
        let key = (agent_id.to_owned(), window_id);
        let prev = map.insert(key, stored.clone());
        // Bound per-agent snapshot cache to MAX_SNAPSHOTS_PER_AGENT windows (evict oldest gen).
        let agent_count = map.keys().filter(|(a, _)| a == agent_id).count();
        if agent_count > MAX_SNAPSHOTS_PER_AGENT {
            if let Some(oldest_key) = map
                .iter()
                .filter(|((a, _), _)| a == agent_id)
                .min_by_key(|(_, snap)| snap.generation)
                .map(|(k, _)| k.clone())
            {
                map.remove(&oldest_key);
            }
        }
        (prev, stored)
    }

    pub(crate) fn resolve_token(
        &self,
        agent_id: &str,
        window_id: u64,
        token: &str,
    ) -> DesktopResult<AxNode> {
        let guard = self.snapshots.locked();
        let stored = guard.get(&(agent_id.to_owned(), window_id)).ok_or_else(|| {
            format!("no desktop state snapshot cached for window {window_id}; call desktop state first")
        })?;
        stored.resolve_token(token).cloned()
    }

    pub(crate) fn latest_nodes(&self, agent_id: &str, window_id: u64) -> Option<Vec<AxNode>> {
        self.snapshots
            .locked()
            .get(&(agent_id.to_owned(), window_id))
            .map(|s| s.snapshot.nodes.clone())
    }

    pub(crate) fn add_blind_secrets(&self, agent_id: &str, secrets: Vec<String>) {
        let mut map = self.blind_secrets.locked();
        let entry = map.entry(agent_id.to_owned()).or_default();
        for s in secrets {
            if s.len() >= 3 && !entry.contains(&s) {
                entry.push(s);
            }
        }
    }

    pub(crate) fn blind_secrets(&self, agent_id: &str) -> Vec<String> {
        self.blind_secrets
            .locked()
            .get(agent_id)
            .cloned()
            .unwrap_or_default()
    }

    pub(crate) fn clear_blind_secrets(&self, agent_id: &str) {
        self.blind_secrets.locked().remove(agent_id);
    }
}

#[cfg(test)]
mod tests {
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

    fn sample_node(
        id: u32,
        role: &str,
        name: &str,
        value: Option<&str>,
        path: Vec<usize>,
    ) -> AxNode {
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
            check_target_allowed(&sample_window("1Password", Some("com.1password.1password")))
                .is_err()
        );
        assert!(
            check_target_allowed(&sample_window("Passwords", Some("com.apple.Passwords"))).is_err()
        );
        assert!(check_target_allowed(&sample_window(
            "consent",
            Some("C:\\Windows\\System32\\consent.exe")
        ))
        .is_err());
        assert!(
            check_target_allowed(&sample_window("Sikemux", Some("com.nodelike.sikemux"))).is_err()
        );
        assert!(
            check_target_allowed(&sample_window("Calculator", Some("com.apple.calculator")))
                .is_ok()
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
}
