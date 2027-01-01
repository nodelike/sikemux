//! Cross-platform desktop automation engine and `desktop_drive` Code Mode.
//!
//! Spawns and supervises the lean on-demand `sikemux-desktop` helper binary over NDJSON,
//! keeping native OS accessibility/capture/input dependencies completely out of Sikemux's DMG.

pub mod drive;
pub mod helper;
pub mod idempotency;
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

use crate::helper::{executable, response_indicates_missing_accessibility, HelperClient};
use crate::idempotency::{IdempotencyCache, IdempotencyLookup};
use crate::screenshot::ScreenshotCache;
use crate::tree::{AxNode, Rect, StoredSnapshot, TreeSnapshot, WindowInfo};

const MAX_SNAPSHOTS_PER_AGENT: usize = 16;
const MAX_AGENTS_CACHED: usize = 32;
const MAX_KNOWN_WINDOWS: usize = 128;

pub type DesktopResult<T> = Result<T, String>;
type CancelHandle = (Arc<AtomicBool>, Arc<Notify>);

pub trait Host: Send + Sync + 'static {
    fn data_dir(&self) -> Option<PathBuf>;
    fn emit(&self, event: &str, payload: Value);
    /// Prompts macOS Accessibility from the GUI app bundle once per session so TCC registers
    /// `Sikemux.app` (`com.nodelike.sikemux`) rather than a headless helper child.
    fn request_accessibility_once(&self) {}
}

pub struct DesktopManager {
    host: Arc<dyn Host>,
    helper: HelperClient,
    #[cfg(test)]
    helper_override: Option<crate::helper::Program>,
    next_gen: AtomicU64,
    next_touch: AtomicU64,
    /// Monotonic access tick per agent for bounded cross-agent LRU eviction.
    agent_last_used: Mutex<HashMap<String, u64>>,
    /// Per-(agent_id, window_id) last stored AX snapshot for token resolution and incremental diffs.
    snapshots: Mutex<HashMap<(String, u64), StoredSnapshot>>,
    /// Recently observed window metadata keyed by window_id to avoid redundant list_windows IPCs.
    known_windows: Mutex<HashMap<u64, WindowInfo>>,
    pub(crate) screenshots: Mutex<HashMap<String, ScreenshotCache>>,
    idempotency: Mutex<HashMap<String, IdempotencyCache>>,
    blind_secrets: Mutex<HashMap<String, Vec<String>>>,
    cancels: Mutex<HashMap<String, CancelHandle>>,
    /// Window IDs (e.g., Sikemux floating HUD pill) excluded from screen captures.
    excluded_window_ids: Mutex<Vec<u64>>,
}

impl DesktopManager {
    pub fn new(host: Arc<dyn Host>) -> Self {
        Self {
            host,
            helper: HelperClient::default(),
            #[cfg(test)]
            helper_override: None,
            next_gen: AtomicU64::new(0),
            next_touch: AtomicU64::new(0),
            agent_last_used: Mutex::default(),
            snapshots: Mutex::default(),
            known_windows: Mutex::default(),
            screenshots: Mutex::default(),
            idempotency: Mutex::default(),
            blind_secrets: Mutex::default(),
            cancels: Mutex::default(),
            excluded_window_ids: Mutex::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_helper_program(
        host: Arc<dyn Host>,
        program: crate::helper::Program,
    ) -> Self {
        Self {
            helper_override: Some(program),
            ..Self::new(host)
        }
    }

    pub fn emit(&self, event: &str, payload: Value) {
        self.host.emit(event, payload);
    }

    /// Registers host overlay/HUD window IDs to exclude from desktop screen captures
    /// (`SCContentFilter(display:excludingWindows:)` on macOS).
    pub fn set_excluded_window_ids(&self, mut window_ids: Vec<u64>) {
        window_ids.retain(|&id| id != 0);
        window_ids.sort_unstable();
        window_ids.dedup();
        {
            let mut guard = self.excluded_window_ids.locked();
            *guard = window_ids.clone();
        }
        self.helper.set_excluded_windows_if_running(&window_ids);
    }

    pub fn excluded_window_ids(&self) -> Vec<u64> {
        self.excluded_window_ids.locked().clone()
    }

    pub fn drain(&self) {
        self.helper.drain();
        self.agent_last_used.locked().clear();
        self.snapshots.locked().clear();
        self.known_windows.locked().clear();
        self.screenshots.locked().clear();
        self.idempotency.locked().clear();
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
        self.idempotency.locked().remove(agent_id);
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
        let kind = request
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        #[cfg(test)]
        let reply = if let Some(program) = self.helper_override.clone() {
            self.helper.call(program, request).await
        } else {
            let exe = executable(&*self.host).await?;
            self.helper.call(exe, request).await
        };
        #[cfg(not(test))]
        let reply = {
            let exe = executable(&*self.host).await?;
            self.helper.call(exe, request).await
        };
        if response_indicates_missing_accessibility(&kind, &reply) {
            self.host.request_accessibility_once();
        }
        reply.map_err(|err| err.format_for_agent())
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

    pub(crate) async fn end_lease_await(&self, lease_id: u64) {
        if lease_id != 0 {
            self.helper.release_lease_and_wait(lease_id).await;
        }
    }

    pub(crate) fn remember_windows(&self, windows: &[WindowInfo]) {
        let mut map = self.known_windows.locked();
        if map.len() + windows.len() > MAX_KNOWN_WINDOWS {
            map.clear();
        }
        for w in windows {
            map.insert(w.window_id, w.clone());
        }
    }

    pub(crate) fn remember_window(&self, window: &WindowInfo) {
        let mut map = self.known_windows.locked();
        if map.len() >= MAX_KNOWN_WINDOWS && !map.contains_key(&window.window_id) {
            map.clear();
        }
        map.insert(window.window_id, window.clone());
    }

    pub(crate) fn cached_window(&self, window_id: u64, pid: Option<u32>) -> Option<WindowInfo> {
        let guard = self.known_windows.locked();
        let win = guard.get(&window_id)?;
        if pid.is_some_and(|p| win.pid != p) {
            return None;
        }
        Some(win.clone())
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

    pub(crate) fn validate_state_id(
        &self,
        agent_id: &str,
        window_id: u64,
        state_id: &str,
    ) -> DesktopResult<StoredSnapshot> {
        let guard = self.snapshots.locked();
        let stored = guard.get(&(agent_id.to_owned(), window_id)).ok_or_else(|| {
            format!(
                "[stale_state] no desktop state snapshot cached for window {window_id} to validate stateId '{state_id}'; call desktop state first"
            )
        })?;
        stored.validate_state_id(state_id)?;
        Ok(stored.clone())
    }

    pub(crate) fn latest_snapshot(&self, agent_id: &str, window_id: u64) -> Option<StoredSnapshot> {
        self.snapshots
            .locked()
            .get(&(agent_id.to_owned(), window_id))
            .cloned()
    }

    pub(crate) fn latest_nodes(&self, agent_id: &str, window_id: u64) -> Option<Vec<AxNode>> {
        self.snapshots
            .locked()
            .get(&(agent_id.to_owned(), window_id))
            .map(|s| s.snapshot.nodes.clone())
    }

    pub(crate) fn check_idempotency(
        &self,
        agent_id: &str,
        key: &str,
        fingerprint: &str,
    ) -> IdempotencyLookup {
        self.touch_agent(agent_id);
        self.idempotency
            .locked()
            .entry(agent_id.to_owned())
            .or_default()
            .check(key, fingerprint)
    }

    pub(crate) fn record_idempotency(
        &self,
        agent_id: &str,
        key: String,
        fingerprint: String,
        response: Value,
    ) {
        self.touch_agent(agent_id);
        self.idempotency
            .locked()
            .entry(agent_id.to_owned())
            .or_default()
            .record(key, fingerprint, response);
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
mod tests;
