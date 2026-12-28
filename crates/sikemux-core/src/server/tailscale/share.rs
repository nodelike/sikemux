//! Lifecycle manager for Sikemux-owned Tailscale Serve (tailnet-private) and Funnel (public)
//! process shares.
//!
//! Ownership boundary: every LocalAPI write performs a serialized GET -> merge/remove -> POST
//! touching ONLY the bindings recorded by this Sikemux core instance, never overwriting or
//! deleting pre-existing user entries in `serve-config`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sikemux_calls::ports::PortOwner;
use sikemux_calls::tailscale::{
    TailscaleFunnelStartParams, TailscaleFunnelStopParams, TailscaleShareOutcome,
    TailscaleShareStartParams, TailscaleShareStopParams, TailscaleShareStopResult,
    TailscaleSharesParams, TailscaleSharesView,
};
use sikemux_process::sync::Locked;
use sikemux_view::changed::Topic;
use sikemux_view::tailscale::{
    HostBlockedHint, ProcessShare, ProcessShareSummary, ShareBlocker, StoppedShareNotice,
    TailscaleCapabilities, TailscaleState, LINUX_OPERATOR_COMMAND, MAX_FUNNEL_PORTS,
};

use crate::server::changed::{ChangedCore, What};
use crate::server::kept::Kept;
use crate::server::parts::Parts;
use crate::server::{Core, CoreError, CoreResult};

use super::localapi::{self, Endpoint, LocalApiError};
use super::probe;
use super::serve_config::{
    allocate_funnel_port, apply_funnel_entry, apply_serve_entry, cert_log_notice_blocker,
    classify_localapi_error, format_https_url, funnel_not_approved_blocker, https_disabled_blocker,
    parse_serve_config, remove_all_owned, remove_owned_binding, tailscale_unavailable_blocker,
    OwnedBinding, ServeConfig, FUNNEL_PORTS, TAILSCALE_FUNNEL_ADMIN_URL, TAILSCALE_HTTPS_ADMIN_URL,
};
use super::status::StatusSnapshot;

const SHARE_STATE_FILE: &str = "tailscale-share-state.json";
const MAX_STOPPED_NOTICES: usize = 16;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedShareState {
    #[serde(default)]
    cert_log_acknowledged: bool,
}

#[derive(Clone, Debug)]
struct ActiveShare {
    execution_id: String,
    project: String,
    task_id: String,
    label: String,
    local_port: u16,
    dns_name: String,
    private_port: Option<u16>,
    private_url: Option<String>,
    public_port: Option<u16>,
    public_url: Option<String>,
    public_started_at: Option<u64>,
    host_blocked_hint: Option<HostBlockedHint>,
    updated_at: u64,
}

impl ActiveShare {
    fn to_view(&self) -> ProcessShare {
        ProcessShare {
            execution_id: self.execution_id.clone(),
            project: self.project.clone(),
            task_id: self.task_id.clone(),
            label: self.label.clone(),
            local_port: self.local_port,
            private_port: self.private_port,
            private_url: self.private_url.clone(),
            public_port: self.public_port,
            public_url: self.public_url.clone(),
            public_started_at: self.public_started_at,
            host_blocked_hint: self.host_blocked_hint.clone(),
            updated_at: self.updated_at,
        }
    }

    fn to_summary(&self) -> ProcessShareSummary {
        ProcessShareSummary {
            local_port: self.local_port,
            private_url: self.private_url.clone(),
            public_url: self.public_url.clone(),
            public_started_at: self.public_started_at,
            host_blocked_hint: self.host_blocked_hint.clone(),
        }
    }

    fn owned_bindings(&self) -> Vec<OwnedBinding> {
        let mut ports = BTreeSet::new();
        if let Some(p) = self.private_port {
            ports.insert(p);
        }
        if let Some(p) = self.public_port {
            ports.insert(p);
        }
        ports
            .into_iter()
            .map(|port| OwnedBinding {
                dns_name: self.dns_name.clone(),
                port,
            })
            .collect()
    }
}

/// Private-only Serve intent preserved across a process restart.
/// Public Funnel is NEVER stored here and NEVER auto-reopened on restart.
#[derive(Clone, Debug)]
struct PendingRestart {
    previous_execution_id: String,
    project: String,
    task_id: String,
    label: String,
    local_port: u16,
    dns_name: String,
    private_port: u16,
}

struct ShareState {
    active: BTreeMap<String, ActiveShare>,
    pending_restarts: HashMap<String, PendingRestart>,
    restarting_previous: HashSet<String>,
    stopped_notices: VecDeque<StoppedShareNotice>,
    next_notice_id: u64,
    persisted: PersistedShareState,
    linux_operator_needed: bool,
    external_funnel_ports: BTreeSet<u16>,
}

pub(crate) struct ShareManager {
    /// Serializes all LocalAPI GET -> modify -> POST transactions.
    ops_lock: tokio::sync::Mutex<()>,
    state: Mutex<ShareState>,
    kept: Kept,
}

impl ShareManager {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        let kept = Kept::new(data_dir, SHARE_STATE_FILE);
        let persisted: PersistedShareState = kept.load();
        Self {
            ops_lock: tokio::sync::Mutex::new(()),
            state: Mutex::new(ShareState {
                active: BTreeMap::new(),
                pending_restarts: HashMap::new(),
                restarting_previous: HashSet::new(),
                stopped_notices: VecDeque::new(),
                next_notice_id: 1,
                persisted,
                linux_operator_needed: false,
                external_funnel_ports: BTreeSet::new(),
            }),
            kept,
        }
    }

    pub(crate) fn flush(&self) {
        self.kept.flush();
    }

    pub(crate) fn flush_until(&self, deadline: std::time::Instant) -> bool {
        self.kept.flush_until(deadline)
    }

    #[cfg(test)]
    pub(crate) fn seed_test_active_share(
        &self,
        execution_id: &str,
        project: &str,
        task_id: &str,
        label: &str,
        local_port: u16,
    ) {
        let mut state = self.state.locked();
        state.active.insert(
            execution_id.to_owned(),
            ActiveShare {
                execution_id: execution_id.to_owned(),
                project: project.to_owned(),
                task_id: task_id.to_owned(),
                label: label.to_owned(),
                local_port,
                dns_name: "studio.tail1234.ts.net".to_owned(),
                private_port: Some(local_port),
                private_url: Some(format!("https://studio.tail1234.ts.net:{local_port}")),
                public_port: None,
                public_url: None,
                public_started_at: None,
                host_blocked_hint: None,
                updated_at: 100,
            },
        );
    }

    pub(crate) fn capabilities(&self, snapshot: &StatusSnapshot) -> TailscaleCapabilities {
        let state = self.state.locked();
        let connected = snapshot.state == TailscaleState::Connected;
        let https_enabled = connected && snapshot.https_enabled;
        let https_disabled = connected && !snapshot.https_enabled;
        let funnel_capable = connected && snapshot.funnel_capable;
        let funnel_not_approved = connected && !snapshot.funnel_capable;
        let is_linux = is_linux_host(snapshot);
        let linux_operator_needed = connected && is_linux && state.linux_operator_needed;

        let mut used_funnel_ports = state.external_funnel_ports.clone();
        for share in state.active.values() {
            if let Some(port) = share.public_port {
                used_funnel_ports.insert(port);
            }
        }
        let funnel_ports_used = used_funnel_ports
            .iter()
            .filter(|p| FUNNEL_PORTS.contains(p))
            .count();

        TailscaleCapabilities {
            self_dns_name: connected.then(|| snapshot.self_dns_name.clone()).flatten(),
            self_host_name: connected.then(|| snapshot.self_host_name.clone()).flatten(),
            https_enabled,
            https_disabled,
            funnel_capable,
            funnel_not_approved,
            linux_operator_needed,
            linux_operator_command: linux_operator_needed
                .then(|| LINUX_OPERATOR_COMMAND.to_owned()),
            cert_log_notice: connected && !state.persisted.cert_log_acknowledged,
            cert_log_acknowledged: state.persisted.cert_log_acknowledged,
            funnel_ports_used,
            funnel_ports_max: MAX_FUNNEL_PORTS,
            funnel_ports_exhausted: funnel_ports_used >= MAX_FUNNEL_PORTS,
            https_admin_url: https_disabled.then(|| TAILSCALE_HTTPS_ADMIN_URL.to_owned()),
            funnel_admin_url: funnel_not_approved.then(|| TAILSCALE_FUNNEL_ADMIN_URL.to_owned()),
        }
    }

    pub(crate) fn active_shares(&self, project: Option<&str>) -> Vec<ProcessShare> {
        let state = self.state.locked();
        state
            .active
            .values()
            .filter(|share| project.is_none_or(|p| share.project == p))
            .map(ActiveShare::to_view)
            .collect()
    }

    pub(crate) fn stopped_notices(&self, project: Option<&str>) -> Vec<StoppedShareNotice> {
        let state = self.state.locked();
        state
            .stopped_notices
            .iter()
            .filter(|notice| project.is_none_or(|p| notice.project == p))
            .cloned()
            .collect()
    }

    pub(crate) fn share_summary_for(&self, execution_id: &str) -> Option<ProcessShareSummary> {
        self.state
            .locked()
            .active
            .get(execution_id)
            .map(ActiveShare::to_summary)
    }

    pub(crate) fn shares_view(
        &self,
        snapshot: &StatusSnapshot,
        params: TailscaleSharesParams,
    ) -> TailscaleSharesView {
        let project = params.project.as_deref();
        TailscaleSharesView {
            capabilities: self.capabilities(snapshot),
            shares: self.active_shares(project),
            stopped_shares: self.stopped_notices(project),
        }
    }

    pub(crate) fn acknowledge_cert_log(
        &self,
        core: &Core,
        snapshot: &StatusSnapshot,
    ) -> TailscaleCapabilities {
        {
            let mut state = self.state.locked();
            if !state.persisted.cert_log_acknowledged {
                state.persisted.cert_log_acknowledged = true;
                self.kept.save_soon(&state.persisted);
            }
        }
        core.changed(What::Read(Topic::Tailscale));
        self.capabilities(snapshot)
    }

    /// Starts or refreshes a private (tailnet-only HTTPS) Tailscale Serve share for a running process.
    pub(crate) async fn start_private(
        &self,
        core: &Core,
        endpoint: Option<Endpoint>,
        snapshot: StatusSnapshot,
        params: TailscaleShareStartParams,
    ) -> CoreResult<TailscaleShareOutcome> {
        if params.acknowledge_cert_log {
            self.acknowledge_cert_log(core, &snapshot);
        }

        let Some((endpoint, dns_name, host_name)) = self.check_ready(&snapshot, endpoint, false)
        else {
            let blocker = self.preflight_blocker(&snapshot, false);
            return Ok(TailscaleShareOutcome {
                share: None,
                blocker: Some(blocker),
                capabilities: self.capabilities(&snapshot),
            });
        };

        let target = resolve_running_process(core, &params.execution_id, params.port)?;
        let _guard = self.ops_lock.lock().await;

        let mut config = match self.read_config(&endpoint, &snapshot, &host_name).await {
            Ok(cfg) => cfg,
            Err(blocker) => {
                core.changed(What::Read(Topic::Tailscale));
                return Ok(TailscaleShareOutcome {
                    share: None,
                    blocker: Some(blocker),
                    capabilities: self.capabilities(&snapshot),
                });
            }
        };

        let existing = self
            .state
            .locked()
            .active
            .get(&target.execution_id)
            .cloned();
        let serve_port = target.local_port;
        let already_owned_by_self = existing.as_ref().is_some_and(|s| {
            s.private_port == Some(serve_port) || s.public_port == Some(serve_port)
        });

        // If re-pointing to a different port, remove the previous private binding (unless shared with Funnel).
        if let Some(prev) = &existing {
            if let Some(old_port) = prev.private_port {
                if old_port != serve_port && prev.public_port != Some(old_port) {
                    let old_binding = OwnedBinding {
                        dns_name: prev.dns_name.clone(),
                        port: old_port,
                    };
                    remove_owned_binding(&mut config, &old_binding, false, false);
                }
            }
        }

        if let Err(blocker) = apply_serve_entry(
            &mut config,
            &dns_name,
            serve_port,
            target.local_port,
            already_owned_by_self,
        ) {
            return Ok(TailscaleShareOutcome {
                share: existing.as_ref().map(ActiveShare::to_view),
                blocker: Some(blocker),
                capabilities: self.capabilities(&snapshot),
            });
        }

        if let Err(blocker) = self
            .write_config(&endpoint, &config, &snapshot, &host_name)
            .await
        {
            core.changed(What::Read(Topic::Tailscale));
            return Ok(TailscaleShareOutcome {
                share: existing.as_ref().map(ActiveShare::to_view),
                blocker: Some(blocker),
                capabilities: self.capabilities(&snapshot),
            });
        }

        let now = sikemux_process::clock::epoch_ms();
        let private_url = format_https_url(&dns_name, serve_port);
        let share_view = {
            let mut state = self.state.locked();
            state.linux_operator_needed = false;
            self.refresh_external_funnel_ports_locked(&mut state, &config);
            let entry = state
                .active
                .entry(target.execution_id.clone())
                .or_insert_with(|| ActiveShare {
                    execution_id: target.execution_id.clone(),
                    project: target.project.clone(),
                    task_id: target.task_id.clone(),
                    label: target.label.clone(),
                    local_port: target.local_port,
                    dns_name: dns_name.clone(),
                    private_port: None,
                    private_url: None,
                    public_port: None,
                    public_url: None,
                    public_started_at: None,
                    host_blocked_hint: None,
                    updated_at: now,
                });
            entry.project = target.project.clone();
            entry.task_id = target.task_id.clone();
            entry.label = target.label.clone();
            entry.local_port = target.local_port;
            entry.dns_name = dns_name.clone();
            entry.private_port = Some(serve_port);
            entry.private_url = Some(private_url);
            entry.updated_at = now;
            entry.to_view()
        };

        notify_share_changed(core, &target.project);
        spawn_host_probe(
            core,
            target.execution_id,
            target.local_port,
            dns_name,
            false,
        );

        Ok(TailscaleShareOutcome {
            share: Some(share_view),
            blocker: None,
            capabilities: self.capabilities(&snapshot),
        })
    }

    /// Stops BOTH private Serve and public Funnel links for `execution_id`.
    pub(crate) async fn stop_share(
        &self,
        core: &Core,
        endpoint: Option<Endpoint>,
        snapshot: StatusSnapshot,
        params: TailscaleShareStopParams,
    ) -> CoreResult<TailscaleShareStopResult> {
        let _guard = self.ops_lock.lock().await;
        let removed = self.state.locked().active.remove(&params.execution_id);
        let Some(share) = removed else {
            return Ok(TailscaleShareStopResult { stopped: false });
        };

        if let Some(endpoint) = endpoint {
            let host_name = host_label(&snapshot);
            if let Ok(mut config) = self.read_config(&endpoint, &snapshot, &host_name).await {
                let bindings = share.owned_bindings();
                if remove_all_owned(&mut config, &bindings) {
                    let _ = self
                        .write_config(&endpoint, &config, &snapshot, &host_name)
                        .await;
                }
                let mut state = self.state.locked();
                self.refresh_external_funnel_ports_locked(&mut state, &config);
            }
        }

        notify_share_changed(core, &share.project);
        Ok(TailscaleShareStopResult { stopped: true })
    }

    /// Starts a public Tailscale Funnel link on one of `[443, 8443, 10000]` (human-only RPC).
    pub(crate) async fn start_funnel(
        &self,
        core: &Core,
        endpoint: Option<Endpoint>,
        snapshot: StatusSnapshot,
        params: TailscaleFunnelStartParams,
    ) -> CoreResult<TailscaleShareOutcome> {
        if params.acknowledge_cert_log {
            self.acknowledge_cert_log(core, &snapshot);
        }

        let Some((endpoint, dns_name, host_name)) = self.check_ready(&snapshot, endpoint, true)
        else {
            let blocker = self.preflight_blocker(&snapshot, true);
            return Ok(TailscaleShareOutcome {
                share: None,
                blocker: Some(blocker),
                capabilities: self.capabilities(&snapshot),
            });
        };

        let existing = self
            .state
            .locked()
            .active
            .get(&params.execution_id)
            .cloned();
        let port_override = params
            .port
            .or_else(|| existing.as_ref().map(|s| s.local_port));
        let target = resolve_running_process(core, &params.execution_id, port_override)?;

        let _guard = self.ops_lock.lock().await;
        let existing = self
            .state
            .locked()
            .active
            .get(&target.execution_id)
            .cloned();

        // Idempotent if this process already has an active public Funnel on the same local port.
        if let Some(share) = &existing {
            if share.public_port.is_some() && share.local_port == target.local_port {
                return Ok(TailscaleShareOutcome {
                    share: Some(share.to_view()),
                    blocker: None,
                    capabilities: self.capabilities(&snapshot),
                });
            }
        }

        let mut config = match self.read_config(&endpoint, &snapshot, &host_name).await {
            Ok(cfg) => cfg,
            Err(blocker) => {
                core.changed(What::Read(Topic::Tailscale));
                return Ok(TailscaleShareOutcome {
                    share: existing.as_ref().map(ActiveShare::to_view),
                    blocker: Some(blocker),
                    capabilities: self.capabilities(&snapshot),
                });
            }
        };

        let reserved_by_others: BTreeSet<u16> = {
            let state = self.state.locked();
            state
                .active
                .values()
                .filter(|s| s.execution_id != target.execution_id)
                .filter_map(|s| s.public_port)
                .collect()
        };

        let reusable_port = existing.as_ref().and_then(|s| s.private_port);
        let (funnel_port, already_owned_by_self) =
            if let Some(existing_pub) = existing.as_ref().and_then(|s| s.public_port) {
                (existing_pub, true)
            } else {
                match allocate_funnel_port(&config, &reserved_by_others, reusable_port) {
                    Ok(port) => (port, reusable_port == Some(port)),
                    Err(blocker) => {
                        let mut state = self.state.locked();
                        self.refresh_external_funnel_ports_locked(&mut state, &config);
                        drop(state);
                        core.changed(What::Read(Topic::Tailscale));
                        return Ok(TailscaleShareOutcome {
                            share: existing.as_ref().map(ActiveShare::to_view),
                            blocker: Some(blocker),
                            capabilities: self.capabilities(&snapshot),
                        });
                    }
                }
            };

        if let Err(blocker) = apply_funnel_entry(
            &mut config,
            &dns_name,
            funnel_port,
            target.local_port,
            already_owned_by_self,
        ) {
            return Ok(TailscaleShareOutcome {
                share: existing.as_ref().map(ActiveShare::to_view),
                blocker: Some(blocker),
                capabilities: self.capabilities(&snapshot),
            });
        }

        if let Err(blocker) = self
            .write_config(&endpoint, &config, &snapshot, &host_name)
            .await
        {
            core.changed(What::Read(Topic::Tailscale));
            return Ok(TailscaleShareOutcome {
                share: existing.as_ref().map(ActiveShare::to_view),
                blocker: Some(blocker),
                capabilities: self.capabilities(&snapshot),
            });
        }

        let now = sikemux_process::clock::epoch_ms();
        let public_url = format_https_url(&dns_name, funnel_port);
        let share_view = {
            let mut state = self.state.locked();
            state.linux_operator_needed = false;
            self.refresh_external_funnel_ports_locked(&mut state, &config);
            let entry = state
                .active
                .entry(target.execution_id.clone())
                .or_insert_with(|| ActiveShare {
                    execution_id: target.execution_id.clone(),
                    project: target.project.clone(),
                    task_id: target.task_id.clone(),
                    label: target.label.clone(),
                    local_port: target.local_port,
                    dns_name: dns_name.clone(),
                    private_port: None,
                    private_url: None,
                    public_port: None,
                    public_url: None,
                    public_started_at: None,
                    host_blocked_hint: None,
                    updated_at: now,
                });
            entry.project = target.project.clone();
            entry.task_id = target.task_id.clone();
            entry.label = target.label.clone();
            entry.local_port = target.local_port;
            entry.dns_name = dns_name.clone();
            entry.public_port = Some(funnel_port);
            entry.public_url = Some(public_url);
            entry.public_started_at = Some(now);
            entry.updated_at = now;
            entry.to_view()
        };

        notify_share_changed(core, &target.project);
        spawn_host_probe(
            core,
            target.execution_id,
            target.local_port,
            dns_name,
            false,
        );

        Ok(TailscaleShareOutcome {
            share: Some(share_view),
            blocker: None,
            capabilities: self.capabilities(&snapshot),
        })
    }

    /// Stops ONLY the public Funnel link for `execution_id`, keeping any private Serve link intact.
    pub(crate) async fn stop_funnel(
        &self,
        core: &Core,
        endpoint: Option<Endpoint>,
        snapshot: StatusSnapshot,
        params: TailscaleFunnelStopParams,
    ) -> CoreResult<TailscaleShareOutcome> {
        let _guard = self.ops_lock.lock().await;
        let existing = self
            .state
            .locked()
            .active
            .get(&params.execution_id)
            .cloned();
        let Some(share) = existing else {
            return Ok(TailscaleShareOutcome {
                share: None,
                blocker: None,
                capabilities: self.capabilities(&snapshot),
            });
        };
        let Some(pub_port) = share.public_port else {
            return Ok(TailscaleShareOutcome {
                share: Some(share.to_view()),
                blocker: None,
                capabilities: self.capabilities(&snapshot),
            });
        };

        let keep_serve = share.private_port == Some(pub_port);
        if let Some(endpoint) = endpoint {
            let host_name = host_label(&snapshot);
            if let Ok(mut config) = self.read_config(&endpoint, &snapshot, &host_name).await {
                let binding = OwnedBinding {
                    dns_name: share.dns_name.clone(),
                    port: pub_port,
                };
                if remove_owned_binding(&mut config, &binding, true, keep_serve) {
                    let _ = self
                        .write_config(&endpoint, &config, &snapshot, &host_name)
                        .await;
                }
                let mut state = self.state.locked();
                self.refresh_external_funnel_ports_locked(&mut state, &config);
            }
        }

        let now = sikemux_process::clock::epoch_ms();
        let updated = {
            let mut state = self.state.locked();
            if share.private_port.is_some() {
                if let Some(entry) = state.active.get_mut(&params.execution_id) {
                    entry.public_port = None;
                    entry.public_url = None;
                    entry.public_started_at = None;
                    entry.updated_at = now;
                    Some(entry.to_view())
                } else {
                    None
                }
            } else {
                state.active.remove(&params.execution_id);
                None
            }
        };

        notify_share_changed(core, &share.project);
        Ok(TailscaleShareOutcome {
            share: updated,
            blocker: None,
            capabilities: self.capabilities(&snapshot),
        })
    }

    /// Called right before `stop_run(previous)` during a process restart.
    /// Immediately closes any public Funnel link (NEVER carried across restarts) and preserves
    /// private Serve intent to be re-attached once `new_execution_id` launches.
    pub(crate) async fn prepare_restart(
        &self,
        core: &Core,
        endpoint: Option<Endpoint>,
        snapshot: StatusSnapshot,
        previous_execution_id: &str,
        new_execution_id: &str,
    ) {
        let _guard = self.ops_lock.lock().await;
        let existing = {
            let mut state = self.state.locked();
            let Some(share) = state.active.remove(previous_execution_id) else {
                return;
            };
            state
                .restarting_previous
                .insert(previous_execution_id.to_owned());
            share
        };

        // Always close public Funnel immediately on restart — NEVER auto-reopen Funnel.
        if let Some(pub_port) = existing.public_port {
            let keep_serve = existing.private_port == Some(pub_port);
            if let Some(endpoint) = &endpoint {
                let host_name = host_label(&snapshot);
                if let Ok(mut config) = self.read_config(endpoint, &snapshot, &host_name).await {
                    let binding = OwnedBinding {
                        dns_name: existing.dns_name.clone(),
                        port: pub_port,
                    };
                    if remove_owned_binding(&mut config, &binding, true, keep_serve) {
                        let _ = self
                            .write_config(endpoint, &config, &snapshot, &host_name)
                            .await;
                    }
                    let mut state = self.state.locked();
                    self.refresh_external_funnel_ports_locked(&mut state, &config);
                }
            }
        }

        if let Some(priv_port) = existing.private_port {
            self.state.locked().pending_restarts.insert(
                new_execution_id.to_owned(),
                PendingRestart {
                    previous_execution_id: previous_execution_id.to_owned(),
                    project: existing.project.clone(),
                    task_id: existing.task_id.clone(),
                    label: existing.label.clone(),
                    local_port: existing.local_port,
                    dns_name: existing.dns_name,
                    private_port: priv_port,
                },
            );
        }

        notify_share_changed(core, &existing.project);
    }

    /// Re-attaches ONLY the private Serve link to `new_execution_id` after a successful restart.
    pub(crate) async fn finish_restart(
        &self,
        core: &Core,
        endpoint: Option<Endpoint>,
        snapshot: StatusSnapshot,
        new_execution_id: &str,
        preview_url: Option<&str>,
    ) {
        let _guard = self.ops_lock.lock().await;
        let pending = {
            let mut state = self.state.locked();
            let Some(pending) = state.pending_restarts.remove(new_execution_id) else {
                return;
            };
            state
                .restarting_previous
                .remove(&pending.previous_execution_id);
            pending
        };

        let new_local_port = preview_url
            .and_then(parse_localhost_port)
            .unwrap_or(pending.local_port);
        let new_serve_port = new_local_port;
        let dns_name = snapshot
            .self_dns_name
            .clone()
            .unwrap_or_else(|| pending.dns_name.clone());

        let Some(endpoint) = endpoint else {
            return;
        };
        let host_name = host_label(&snapshot);
        let Ok(mut config) = self.read_config(&endpoint, &snapshot, &host_name).await else {
            return;
        };

        if new_serve_port != pending.private_port {
            let old_binding = OwnedBinding {
                dns_name: pending.dns_name.clone(),
                port: pending.private_port,
            };
            remove_owned_binding(&mut config, &old_binding, false, false);
        }

        let already_owned = new_serve_port == pending.private_port && dns_name == pending.dns_name;
        if apply_serve_entry(
            &mut config,
            &dns_name,
            new_serve_port,
            new_local_port,
            already_owned,
        )
        .is_err()
        {
            return;
        }

        if self
            .write_config(&endpoint, &config, &snapshot, &host_name)
            .await
            .is_err()
        {
            return;
        }

        let now = sikemux_process::clock::epoch_ms();
        let private_url = format_https_url(&dns_name, new_serve_port);
        {
            let mut state = self.state.locked();
            self.refresh_external_funnel_ports_locked(&mut state, &config);
            state.active.insert(
                new_execution_id.to_owned(),
                ActiveShare {
                    execution_id: new_execution_id.to_owned(),
                    project: pending.project.clone(),
                    task_id: pending.task_id,
                    label: pending.label,
                    local_port: new_local_port,
                    dns_name: dns_name.clone(),
                    private_port: Some(new_serve_port),
                    private_url: Some(private_url),
                    public_port: None,
                    public_url: None,
                    public_started_at: None,
                    host_blocked_hint: None,
                    updated_at: now,
                },
            );
        }

        notify_share_changed(core, &pending.project);
        spawn_host_probe(
            core,
            new_execution_id.to_owned(),
            new_local_port,
            dns_name,
            true,
        );
    }

    /// Cleans up a pending private Serve binding if a restarted process failed to launch.
    pub(crate) async fn cancel_restart(
        &self,
        core: &Core,
        endpoint: Option<Endpoint>,
        snapshot: StatusSnapshot,
        new_execution_id: &str,
    ) {
        let _guard = self.ops_lock.lock().await;
        let pending = {
            let mut state = self.state.locked();
            let Some(pending) = state.pending_restarts.remove(new_execution_id) else {
                return;
            };
            state
                .restarting_previous
                .remove(&pending.previous_execution_id);
            pending
        };

        if let Some(endpoint) = endpoint {
            let host_name = host_label(&snapshot);
            if let Ok(mut config) = self.read_config(&endpoint, &snapshot, &host_name).await {
                let binding = OwnedBinding {
                    dns_name: pending.dns_name,
                    port: pending.private_port,
                };
                if remove_owned_binding(&mut config, &binding, true, false) {
                    let _ = self
                        .write_config(&endpoint, &config, &snapshot, &host_name)
                        .await;
                }
                let mut state = self.state.locked();
                self.refresh_external_funnel_ports_locked(&mut state, &config);
            }
        }

        notify_share_changed(core, &pending.project);
    }

    /// Closes both Serve and Funnel links when a process stops, exits, or crashes, and records
    /// a structured notice so clients can show the "sharing stopped" toast.
    pub(crate) async fn on_process_ended(
        &self,
        core: &Core,
        endpoint: Option<Endpoint>,
        snapshot: StatusSnapshot,
        execution_id: &str,
        label_override: Option<&str>,
    ) {
        {
            let mut state = self.state.locked();
            if state.restarting_previous.remove(execution_id) {
                return;
            }
            if !state.active.contains_key(execution_id) {
                return;
            }
        }

        let _guard = self.ops_lock.lock().await;
        let removed = self.state.locked().active.remove(execution_id);
        let Some(share) = removed else {
            return;
        };

        if let Some(endpoint) = endpoint {
            let host_name = host_label(&snapshot);
            if let Ok(mut config) = self.read_config(&endpoint, &snapshot, &host_name).await {
                let bindings = share.owned_bindings();
                if remove_all_owned(&mut config, &bindings) {
                    let _ = self
                        .write_config(&endpoint, &config, &snapshot, &host_name)
                        .await;
                }
                let mut state = self.state.locked();
                self.refresh_external_funnel_ports_locked(&mut state, &config);
            }
        }

        let label = label_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&share.label)
            .to_owned();
        let now = sikemux_process::clock::epoch_ms();
        {
            let mut state = self.state.locked();
            let id = state.next_notice_id;
            state.next_notice_id = state.next_notice_id.saturating_add(1);
            state.stopped_notices.push_back(StoppedShareNotice {
                id,
                execution_id: share.execution_id,
                project: share.project.clone(),
                label: label.clone(),
                message: format!("{label} stopped. Its links are closed."),
                stopped_at: now,
            });
            while state.stopped_notices.len() > MAX_STOPPED_NOTICES {
                state.stopped_notices.pop_front();
            }
        }

        notify_share_changed(core, &share.project);
    }

    /// Removes every Sikemux-owned Serve/Funnel entry from `serve-config` when the core shuts down,
    /// preserving all pre-existing external entries untouched.
    pub(crate) async fn shutdown_cleanup(
        &self,
        endpoint: Option<Endpoint>,
        snapshot: StatusSnapshot,
    ) {
        let _guard = self.ops_lock.lock().await;
        let bindings: Vec<OwnedBinding> = {
            let mut state = self.state.locked();
            let mut all = BTreeSet::new();
            for share in state.active.values() {
                for binding in share.owned_bindings() {
                    all.insert(binding);
                }
            }
            for pending in state.pending_restarts.values() {
                all.insert(OwnedBinding {
                    dns_name: pending.dns_name.clone(),
                    port: pending.private_port,
                });
            }
            state.active.clear();
            state.pending_restarts.clear();
            state.restarting_previous.clear();
            all.into_iter().collect()
        };

        if bindings.is_empty() {
            return;
        }
        let Some(endpoint) = endpoint else {
            return;
        };
        let host_name = host_label(&snapshot);
        if let Ok(mut config) = self.read_config(&endpoint, &snapshot, &host_name).await {
            if remove_all_owned(&mut config, &bindings) {
                let _ = self
                    .write_config(&endpoint, &config, &snapshot, &host_name)
                    .await;
            }
        }
    }

    /// Records the result of the non-blocking Vite 403 `allowedHosts` probe if the share is still active.
    pub(crate) fn record_host_blocked_hint(
        &self,
        core: &Core,
        execution_id: &str,
        local_port: u16,
        dns_name: &str,
        hint: Option<HostBlockedHint>,
    ) {
        let project = {
            let mut state = self.state.locked();
            let Some(share) = state.active.get_mut(execution_id) else {
                return;
            };
            if share.local_port != local_port || share.dns_name != dns_name {
                return;
            }
            if share.host_blocked_hint == hint {
                return;
            }
            share.host_blocked_hint = hint;
            share.updated_at = sikemux_process::clock::epoch_ms();
            share.project.clone()
        };
        notify_share_changed(core, &project);
    }

    /// Refreshes external Funnel port occupancy from Tailscale LocalAPI without mutating config.
    pub(crate) async fn sync_external_funnel_ports(&self, endpoint: &Endpoint) {
        let Ok(bytes) = localapi::fetch_serve_config(endpoint).await else {
            return;
        };
        let Ok(config) = parse_serve_config(&bytes) else {
            return;
        };
        let mut state = self.state.locked();
        self.refresh_external_funnel_ports_locked(&mut state, &config);
    }

    fn refresh_external_funnel_ports_locked(&self, state: &mut ShareState, config: &ServeConfig) {
        let owned_public: BTreeSet<u16> = state
            .active
            .values()
            .filter_map(|s| s.public_port)
            .collect();
        let mut external = BTreeSet::new();
        for port in FUNNEL_PORTS {
            if owned_public.contains(&port) {
                continue;
            }
            let port_key = port.to_string();
            let used = config.tcp.contains_key(&port_key)
                || config.web.keys().any(|k| k.ends_with(&format!(":{port}")))
                || config
                    .allow_funnel
                    .iter()
                    .any(|(k, &v)| v && k.ends_with(&format!(":{port}")));
            if used {
                external.insert(port);
            }
        }
        state.external_funnel_ports = external;
    }

    fn check_ready(
        &self,
        snapshot: &StatusSnapshot,
        endpoint: Option<Endpoint>,
        require_funnel: bool,
    ) -> Option<(Endpoint, String, String)> {
        if snapshot.state != TailscaleState::Connected {
            return None;
        }
        let endpoint = endpoint?;
        let dns_name = snapshot.self_dns_name.clone()?;
        if !snapshot.https_enabled {
            return None;
        }
        if require_funnel && !snapshot.funnel_capable {
            return None;
        }
        if !self.state.locked().persisted.cert_log_acknowledged {
            return None;
        }
        let host_name = host_label(snapshot);
        Some((endpoint, dns_name, host_name))
    }

    fn preflight_blocker(&self, snapshot: &StatusSnapshot, require_funnel: bool) -> ShareBlocker {
        let host_name = host_label(snapshot);
        if snapshot.state != TailscaleState::Connected || snapshot.self_dns_name.is_none() {
            return tailscale_unavailable_blocker(
                "Connect Tailscale on this host to share local dev servers.",
            );
        }
        if !snapshot.https_enabled {
            return https_disabled_blocker(&host_name);
        }
        if require_funnel && !snapshot.funnel_capable {
            return funnel_not_approved_blocker();
        }
        if !self.state.locked().persisted.cert_log_acknowledged {
            return cert_log_notice_blocker(&host_name);
        }
        tailscale_unavailable_blocker("Tailscale LocalAPI endpoint is not reachable.")
    }

    async fn read_config(
        &self,
        endpoint: &Endpoint,
        snapshot: &StatusSnapshot,
        host_name: &str,
    ) -> Result<ServeConfig, ShareBlocker> {
        let bytes = localapi::fetch_serve_config(endpoint)
            .await
            .map_err(|err| self.handle_localapi_error(err, snapshot, host_name))?;
        parse_serve_config(&bytes).map_err(|err| {
            tailscale_unavailable_blocker(&format!("Could not parse Tailscale serve-config: {err}"))
        })
    }

    async fn write_config(
        &self,
        endpoint: &Endpoint,
        config: &ServeConfig,
        snapshot: &StatusSnapshot,
        host_name: &str,
    ) -> Result<(), ShareBlocker> {
        let body = serde_json::to_vec(config).map_err(|err| {
            tailscale_unavailable_blocker(&format!(
                "Could not serialize Tailscale serve-config: {err}"
            ))
        })?;
        localapi::post_serve_config(endpoint, &body)
            .await
            .map_err(|err| self.handle_localapi_error(err, snapshot, host_name))
    }

    fn handle_localapi_error(
        &self,
        err: LocalApiError,
        snapshot: &StatusSnapshot,
        host_name: &str,
    ) -> ShareBlocker {
        let blocker = classify_localapi_error(&err, host_name, is_linux_host(snapshot));
        if blocker.kind == sikemux_view::tailscale::ShareBlockerKind::LinuxOperatorNeeded {
            self.state.locked().linux_operator_needed = true;
        }
        blocker
    }
}

struct ProcessTarget {
    execution_id: String,
    project: String,
    task_id: String,
    label: String,
    local_port: u16,
}

fn resolve_running_process(
    core: &Core,
    execution_id: &str,
    port_override: Option<u16>,
) -> CoreResult<ProcessTarget> {
    let run = core
        .harness()
        .all_runs()
        .into_iter()
        .find(|run| run.execution_id == execution_id)
        .ok_or_else(|| CoreError::from("Process not found."))?;
    if !run.status.is_active() {
        return Err(CoreError::from("Process is not running."));
    }

    let local_port = port_override
        .filter(|&p| p > 0)
        .or_else(|| listening_port_for_execution(core, execution_id))
        .or_else(|| run.preview_url.as_deref().and_then(parse_localhost_port))
        .ok_or_else(|| {
            CoreError::from(
                "No listening localhost port found for this process. Pass a port or wait for the server to listen.",
            )
        })?;

    let label = run
        .label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&run.task_id)
        .to_owned();

    Ok(ProcessTarget {
        execution_id: run.execution_id,
        project: run.project,
        task_id: run.task_id,
        label,
        local_port,
    })
}

fn listening_port_for_execution(core: &Core, execution_id: &str) -> Option<u16> {
    crate::server::ports::listening_now(core)
        .into_iter()
        .find_map(|entry| match entry.owner {
            PortOwner::Task {
                execution_id: ref owner_exec,
                ..
            } if owner_exec == execution_id && entry.port > 0 => Some(entry.port),
            _ => None,
        })
}

pub(crate) fn parse_localhost_port(url: &str) -> Option<u16> {
    let without_scheme = url
        .trim()
        .strip_prefix("http://")
        .or_else(|| url.trim().strip_prefix("https://"))?;
    let authority = without_scheme.split('/').next()?;
    let port_str = if let Some(rest) = authority.strip_prefix('[') {
        rest.split_once("]:")?.1
    } else {
        authority.rsplit_once(':')?.1
    };
    let port = port_str.parse::<u16>().ok()?;
    (port > 0).then_some(port)
}

fn host_label(snapshot: &StatusSnapshot) -> String {
    if let Some(name) = &snapshot.self_host_name {
        return name.clone();
    }
    if let Some(dns) = &snapshot.self_dns_name {
        if let Some(first) = dns.split('.').next().filter(|s| !s.is_empty()) {
            return first.to_owned();
        }
    }
    "this host".to_owned()
}

fn is_linux_host(snapshot: &StatusSnapshot) -> bool {
    snapshot
        .self_os
        .as_deref()
        .map(|os| os.eq_ignore_ascii_case("linux"))
        .unwrap_or(cfg!(target_os = "linux"))
}

fn notify_share_changed(core: &Core, project: &str) {
    core.changed(What::Read(Topic::Tailscale));
    core.changed(What::ReadIn(Topic::Tasks, Some(project), None));
}

fn spawn_host_probe(
    core: &Core,
    execution_id: String,
    local_port: u16,
    dns_name: String,
    after_restart: bool,
) {
    let Some(core_arc) = core.arc() else {
        return;
    };
    core.spawn(async move {
        if after_restart {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        let hint = probe::probe_host_blocked(local_port, &dns_name).await;
        core_arc.tailscale().record_host_blocked_hint(
            &core_arc,
            &execution_id,
            local_port,
            &dns_name,
            hint,
        );
    });
}
