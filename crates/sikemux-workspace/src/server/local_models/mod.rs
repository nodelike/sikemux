//! Local inference runner discovery watcher: combines vendor-neutral `local-models.d`
//! manifests, bounded loopback auto-probing, and optional native telemetry adapters.

pub mod manifest;
pub mod probe;
pub mod telemetry;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sikemux_process::sync::Locked;
use sikemux_view::model_providers::LocalRunnerMeta;
use tokio::sync::Notify;

use crate::launch::providers::{DiscoveredModelFacts, LocalDiscoveryUpdate, Provider};
use crate::server::serving::ServeParts;
use crate::server::watch_hub::WatchHandle;
use crate::server::workspace_state::{WorkspaceCore, WorkspaceParts};
use crate::server::Core;

use self::manifest::{load_manifests, manifest_dirs, HostPort};
use self::probe::{
    probe_custom_local, probe_loopback_ports, probe_manifest, DiscoveredRunner, WELL_KNOWN_PORTS,
};

const ACTIVE_TTL: Duration = Duration::from_secs(30);
const IDLE_TTL: Duration = Duration::from_secs(120);
const WATCH_DEBOUNCE: Duration = Duration::from_millis(150);
const ERROR_REPROBE_MIN_GAP: Duration = Duration::from_millis(500);

#[derive(Clone, Default)]
pub struct LocalDiscoverySnapshot {
    pub runner_meta: BTreeMap<String, LocalRunnerMeta>,
    pub models: BTreeMap<String, Vec<String>>,
    pub fingerprints: BTreeMap<(String, String), String>,
    pub probed_at: Option<Instant>,
}

impl LocalDiscoverySnapshot {
    pub fn has_active_runners(&self) -> bool {
        !self.runner_meta.is_empty()
    }
}

#[derive(Default)]
struct WatcherState {
    snapshot: LocalDiscoverySnapshot,
    last_reprobe_trigger: Option<Instant>,
}

pub struct LocalModelWatcher {
    enabled: bool,
    state: Arc<Mutex<WatcherState>>,
    wake: Arc<Notify>,
}

impl Default for LocalModelWatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalModelWatcher {
    pub fn new() -> Self {
        Self::with_enabled(true)
    }

    pub fn with_enabled(enabled: bool) -> Self {
        Self {
            enabled,
            state: Arc::default(),
            wake: Arc::new(Notify::new()),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Requests an asynchronous re-probe (e.g. after a local `ModelProxy` 502/503/connect error),
    /// rate-limited so bursts coalesce into a single loopback sweep.
    pub fn trigger_reprobe(&self, _reason: &str) {
        if !self.enabled {
            return;
        }
        let mut state = self.state.locked();
        if state
            .last_reprobe_trigger
            .is_some_and(|at| at.elapsed() < ERROR_REPROBE_MIN_GAP)
        {
            return;
        }
        state.last_reprobe_trigger = Some(Instant::now());
        drop(state);
        self.wake.notify_one();
    }

    /// Wakes the background watcher when the cached snapshot is missing or older than `ACTIVE_TTL`,
    /// without blocking the caller.
    pub fn trigger_if_stale(&self) {
        if !self.enabled {
            return;
        }
        let stale = self
            .state
            .locked()
            .snapshot
            .probed_at
            .is_none_or(|at| at.elapsed() >= ACTIVE_TTL);
        if stale {
            self.trigger_reprobe("stale");
        }
    }

    /// Latest cached local discovery snapshot without blocking on a fresh probe.
    pub fn snapshot(&self) -> LocalDiscoverySnapshot {
        self.state.locked().snapshot.clone()
    }

    /// Cached local runner metadata (discovery source, limits, live telemetry) for `provider_id`.
    pub fn meta_for(&self, provider_id: &str) -> Option<LocalRunnerMeta> {
        self.state
            .locked()
            .snapshot
            .runner_meta
            .get(provider_id)
            .cloned()
    }

    /// Performs one full bounded sweep: `local-models.d` manifests, unclaimed well-known
    /// loopback ports, and user-added custom local providers. Updates `Providers` and invalidates
    /// cached tool-call checks if any model fingerprint changed.
    pub async fn probe_now(&self, core: &Core) -> LocalDiscoverySnapshot {
        if !self.enabled {
            return LocalDiscoverySnapshot::default();
        }
        let data_dir = core.data_dir().clone();
        let manifests =
            sikemux_base::runtime::spawn_blocking(move || load_manifests(data_dir.as_deref()))
                .await
                .unwrap_or_default();

        let custom_locals: Vec<Arc<Provider>> = core
            .workspaces()
            .providers()
            .map(|store| store.custom_local_providers())
            .unwrap_or_default();

        let mut claimed_ports = BTreeSet::new();
        for loaded in &manifests {
            for hp in loaded.claimed_host_ports() {
                claimed_ports.insert(hp);
            }
        }
        for custom in &custom_locals {
            if let Some(hp) = HostPort::from_url(&custom.openai) {
                claimed_ports.insert(hp);
            }
        }

        let manifest_tasks: Vec<_> = manifests
            .into_iter()
            .map(|loaded| sikemux_base::runtime::spawn_task_value(probe_manifest(loaded)))
            .collect();
        let custom_tasks: Vec<_> = custom_locals
            .into_iter()
            .map(|provider| {
                sikemux_base::runtime::spawn_task_value(async move {
                    let models = probe_custom_local(&provider).await;
                    (provider.id.clone(), models)
                })
            })
            .collect();

        let auto_runners = probe_loopback_ports(WELL_KNOWN_PORTS, &claimed_ports).await;

        let mut discovered: Vec<DiscoveredRunner> = Vec::new();
        let mut seen_ids = BTreeSet::new();
        for task in manifest_tasks {
            if let Ok(Some(runner)) = task.await {
                if seen_ids.insert(runner.provider.id.clone()) {
                    discovered.push(runner);
                }
            }
        }
        for runner in auto_runners {
            if seen_ids.insert(runner.provider.id.clone()) {
                discovered.push(runner);
            }
        }

        let mut providers_vec = Vec::with_capacity(discovered.len());
        let mut keys: HashMap<String, String> = HashMap::new();
        let mut models: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut model_facts: BTreeMap<String, BTreeMap<String, DiscoveredModelFacts>> =
            BTreeMap::new();
        let mut runner_meta: BTreeMap<String, LocalRunnerMeta> = BTreeMap::new();
        let mut fingerprints: BTreeMap<(String, String), String> = BTreeMap::new();

        for runner in discovered {
            let id = runner.provider.id.clone();
            if let Some(token) = runner.auth_token {
                keys.insert(id.clone(), token);
            }
            if !runner.models.is_empty() {
                models.insert(id.clone(), runner.models);
            }
            for (model_id, facts) in &runner.model_facts {
                if let Some(fp) = &facts.fingerprint {
                    fingerprints.insert((id.clone(), model_id.clone()), fp.clone());
                }
            }
            if let Some(telemetry) = &runner.meta.telemetry {
                for loaded in &telemetry.loaded_models {
                    if let Some(fp) = &loaded.fingerprint {
                        fingerprints.insert((id.clone(), loaded.id.clone()), fp.clone());
                    }
                }
            }
            if !runner.model_facts.is_empty() {
                model_facts.insert(id.clone(), runner.model_facts);
            }
            runner_meta.insert(id, runner.meta);
            providers_vec.push(Arc::new(runner.provider));
        }

        for task in custom_tasks {
            if let Ok((id, Some(served))) = task.await {
                if !served.is_empty() {
                    models.insert(id, served);
                }
            }
        }

        if let Some(store) = core.workspaces().providers() {
            store.apply_local_discovery(LocalDiscoveryUpdate {
                providers: providers_vec,
                keys,
                models: models.clone(),
                model_facts,
            });
        }

        let changed_models = {
            let mut state = self.state.locked();
            let mut changed = Vec::new();
            for (key, next_fp) in &fingerprints {
                if let Some(prev_fp) = state.snapshot.fingerprints.get(key) {
                    if prev_fp != next_fp {
                        changed.push(key.clone());
                    }
                }
            }
            state.snapshot = LocalDiscoverySnapshot {
                runner_meta,
                models,
                fingerprints,
                probed_at: Some(Instant::now()),
            };
            changed
        };

        for (provider_id, model_id) in changed_models {
            core.workspaces()
                .model_checks
                .forget_model(&provider_id, &model_id);
        }

        self.state.locked().snapshot.clone()
    }

    /// Long-running watcher task: immediate startup probe, filesystem watch on
    /// `local-models.d` (150ms debounce with ancestor fallback), immediate re-probe on
    /// `trigger_reprobe`, and adaptive background TTL (30s active / 120s idle).
    pub async fn run(core: Arc<Core>) {
        let watcher = &core.workspaces().local_models;
        if !watcher.is_enabled() {
            return;
        }
        let dirs = manifest_dirs(core.data_dir().as_deref());
        let _ = watcher.probe_now(&core).await;

        let (fs_tx, mut fs_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        let mut armed = arm_watches(&core, &dirs, &fs_tx);

        loop {
            let active = watcher.state.locked().snapshot.has_active_runners()
                || !core.running_agents().is_empty();
            let ttl = if active { ACTIVE_TTL } else { IDLE_TTL };

            tokio::select! {
                Some(()) = fs_rx.recv() => {
                    tokio::time::sleep(WATCH_DEBOUNCE).await;
                    while fs_rx.try_recv().is_ok() {}
                    if needs_rearm(&armed) {
                        armed = arm_watches(&core, &dirs, &fs_tx);
                    }
                    let _ = watcher.probe_now(&core).await;
                }
                _ = watcher.wake.notified() => {
                    let _ = watcher.probe_now(&core).await;
                }
                _ = tokio::time::sleep(ttl) => {
                    let _ = watcher.probe_now(&core).await;
                }
            }
        }
    }
}

struct ArmedWatch {
    target: PathBuf,
    watching_target: bool,
    _guard: WatchHandle,
}

fn arm_watches(
    core: &Core,
    dirs: &[PathBuf],
    tx: &tokio::sync::mpsc::UnboundedSender<()>,
) -> Vec<ArmedWatch> {
    let mut guards = Vec::new();
    for dir in dirs {
        let (watch_dir, watching_target) = if dir.is_dir() {
            (dir.clone(), true)
        } else if let Some(ancestor) = nearest_existing_ancestor(dir) {
            (ancestor, false)
        } else {
            continue;
        };
        let sender = tx.clone();
        if let Ok(guard) =
            core.watch_hub()
                .watch(&watch_dir, notify::RecursiveMode::NonRecursive, move |_| {
                    let _ = sender.send(());
                })
        {
            guards.push(ArmedWatch {
                target: dir.clone(),
                watching_target,
                _guard: guard,
            });
        }
    }
    guards
}

fn needs_rearm(armed: &[ArmedWatch]) -> bool {
    armed
        .iter()
        .any(|watch| !watch.watching_target && watch.target.is_dir())
}

fn nearest_existing_ancestor(path: &Path) -> Option<PathBuf> {
    path.ancestors()
        .skip(1)
        .find(|dir| dir.is_dir())
        .map(Path::to_path_buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_watcher_skips_reprobe_triggers_and_stays_empty() {
        let watcher = LocalModelWatcher::with_enabled(false);
        assert!(!watcher.is_enabled());
        watcher.trigger_if_stale();
        watcher.trigger_reprobe("test");
        assert!(watcher.state.locked().last_reprobe_trigger.is_none());
        let snapshot = watcher.snapshot();
        assert!(snapshot.runner_meta.is_empty());
        assert!(snapshot.models.is_empty());
        assert!(snapshot.probed_at.is_none());
    }
}
