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
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value};
use sikemux_process::sync::Locked;

use crate::helper::{executable, HelperClient};
use crate::screenshot::ScreenshotCache;
use crate::tree::{AxNode, StoredSnapshot, TreeSnapshot};

pub type DesktopResult<T> = Result<T, String>;

pub trait Host: Send + Sync + 'static {
    fn data_dir(&self) -> Option<PathBuf>;
    fn emit(&self, event: &str, payload: Value);
}

pub struct DesktopManager {
    host: Arc<dyn Host>,
    helper: HelperClient,
    next_gen: AtomicU64,
    /// Per-(agent_id, window_id) last stored AX snapshot for token resolution and incremental diffs.
    snapshots: Mutex<HashMap<(String, u64), StoredSnapshot>>,
    pub(crate) screenshots: Mutex<HashMap<String, ScreenshotCache>>,
    blind_secrets: Mutex<HashMap<String, Vec<String>>>,
}

impl DesktopManager {
    pub fn new(host: Arc<dyn Host>) -> Self {
        Self {
            host,
            helper: HelperClient::default(),
            next_gen: AtomicU64::new(0),
            snapshots: Mutex::default(),
            screenshots: Mutex::default(),
            blind_secrets: Mutex::default(),
        }
    }

    pub fn emit(&self, event: &str, payload: Value) {
        self.host.emit(event, payload);
    }

    pub fn drain(&self) {
        self.helper.drain();
    }

    pub fn cancel(&self, _agent_id: &str) {
        self.helper.cancel_if_running();
    }

    pub async fn call_helper(&self, request: Map<String, Value>) -> DesktopResult<Value> {
        let exe = executable(&*self.host).await?;
        self.helper
            .call(exe, request)
            .await
            .map_err(|err| err.format_for_agent())
    }

    pub(crate) fn record_snapshot(
        &self,
        agent_id: &str,
        snapshot: TreeSnapshot,
    ) -> (Option<StoredSnapshot>, StoredSnapshot) {
        let generation = self.next_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let window_id = snapshot.window.window_id;
        let stored = StoredSnapshot {
            generation,
            snapshot,
        };
        let prev = self
            .snapshots
            .locked()
            .insert((agent_id.to_owned(), window_id), stored.clone());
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
                                "nodes": []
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
        let res = run_drive(
            &StubBackend,
            r#"
            const app = await desktop.app("Calculator");
            const win = app.first();
            const tree = await win.tree();
            const seven = tree.find("7", "button");
            if (!seven) throw new Error("missing button 7");
            await win.invoke(seven.token);
            const diff = await win.tree({ diff: true });
            return { token: seven.token, patch: diff.patch };
            "#,
            Duration::from_secs(5),
        )
        .await;
        assert_eq!(res["ok"], json!(true));
        assert_eq!(res["value"]["token"], json!("s1:1"));
        assert_eq!(
            res["value"]["patch"],
            json!("~[s2:1] text val=\"0\"->\"7\"")
        );
    }
}
