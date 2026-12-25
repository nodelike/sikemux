//! Local Tailscale discovery (`status` + `watch-ipn-bus`) and linked-host tailnet ID matching.
//! Without Tailscale installed or running, everything stays silent and returns `NotFound`.

pub(crate) mod localapi;
pub(crate) mod status;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sikemux_process::sync::Locked;
use sikemux_view::changed::Topic;
use sikemux_view::tailscale::{LinkedTailnetPeer, TailnetPeer, TailscaleState, TailscaleView};
use tokio::sync::Notify;

use crate::server::changed::{ChangedCore, What};
use crate::server::kept::Kept;
use crate::server::part::Part;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::Core;

use localapi::{DiscoveryPaths, Endpoint};
use status::StatusSnapshot;

const HOST_TAILNET_IDS_FILE: &str = "host-tailnet-ids.json";

#[derive(Clone, Copy, Debug)]
pub(crate) struct WatchTimings {
    pub(crate) retry_steps: [Duration; 3],
    pub(crate) coalesce: Duration,
    pub(crate) fallback_refresh: Duration,
}

impl Default for WatchTimings {
    fn default() -> Self {
        Self {
            retry_steps: [
                Duration::from_secs(5),
                Duration::from_secs(15),
                Duration::from_secs(30),
            ],
            coalesce: Duration::from_millis(200),
            fallback_refresh: Duration::from_secs(60),
        }
    }
}

pub(crate) struct Tailscale {
    snapshot: Mutex<StatusSnapshot>,
    endpoint: Mutex<Option<Endpoint>>,
    /// Linked Sikemux host key -> stable Tailscale node ID exchanged over the host link.
    host_tailnet_ids: Mutex<BTreeMap<String, String>>,
    host_tailnet_ids_kept: Kept,
    wake: Notify,
}

impl Tailscale {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        let host_tailnet_ids_kept = Kept::new(data_dir, HOST_TAILNET_IDS_FILE);
        Self {
            snapshot: Mutex::new(StatusSnapshot::not_found()),
            endpoint: Mutex::new(None),
            host_tailnet_ids: Mutex::new(host_tailnet_ids_kept.load()),
            host_tailnet_ids_kept,
            wake: Notify::new(),
        }
    }

    /// Stable Tailscale node ID of this host when connected, exchanged only over host links.
    pub(crate) fn own_node_id(&self) -> Option<String> {
        self.snapshot.locked().own_node_id.clone()
    }

    pub(crate) fn is_connected(&self) -> bool {
        self.snapshot.locked().state == TailscaleState::Connected
    }

    pub(crate) fn own_ips(&self) -> Vec<IpAddr> {
        let snapshot = self.snapshot.locked();
        if snapshot.state != TailscaleState::Connected {
            return Vec::new();
        }
        snapshot.own_ips.clone()
    }

    /// Tailnet IPs this host may bind when `Tailnet only` is enabled.
    /// Empty unless Tailscale is connected and its own numeric user ID is known for `whois` checks.
    pub(crate) fn bind_ips(&self) -> Vec<IpAddr> {
        let snapshot = self.snapshot.locked();
        if snapshot.state != TailscaleState::Connected || snapshot.own_user_id.is_none() {
            return Vec::new();
        }
        snapshot.own_ips.clone()
    }

    /// Known tailnet IPs across this tailnet (peers + self) when connected.
    pub(crate) fn known_peer_ips(&self) -> Vec<IpAddr> {
        let snapshot = self.snapshot.locked();
        if snapshot.state != TailscaleState::Connected {
            return Vec::new();
        }
        let mut out = Vec::new();
        for &ip in &snapshot.own_ips {
            if !out.contains(&ip) {
                out.push(ip);
            }
        }
        for ips in snapshot.peer_ips.values() {
            for &ip in ips {
                if !out.contains(&ip) {
                    out.push(ip);
                }
            }
        }
        out
    }

    /// Known tailnet IPs for a linked Sikemux host, resolved via its exchanged Tailscale node ID.
    pub(crate) fn peer_ips_for_host(&self, host_id: &str) -> Vec<IpAddr> {
        let node_id = {
            let map = self.host_tailnet_ids.locked();
            map.get(host_id).cloned()
        };
        let Some(node_id) = node_id else {
            return Vec::new();
        };
        let snapshot = self.snapshot.locked();
        if snapshot.state != TailscaleState::Connected {
            return Vec::new();
        }
        snapshot.peer_ips.get(&node_id).cloned().unwrap_or_default()
    }

    pub(crate) fn set_endpoint(&self, endpoint: Option<Endpoint>) {
        *self.endpoint.locked() = endpoint;
    }

    /// Verifies via LocalAPI `whois` that `remote_addr` belongs to the same Tailscale user as this host.
    /// Fails closed whenever Tailscale is unavailable, `remote_addr` is not a tailnet IP, or `whois` disagrees.
    pub(crate) async fn verify_same_user(&self, remote_addr: SocketAddr) -> Result<(), String> {
        let endpoint = self
            .endpoint
            .locked()
            .clone()
            .ok_or_else(|| "Tailscale is not connected on this host".to_owned())?;
        self.verify_same_user_with(&endpoint, remote_addr).await
    }

    pub(crate) async fn verify_same_user_with(
        &self,
        endpoint: &Endpoint,
        remote_addr: SocketAddr,
    ) -> Result<(), String> {
        if !status::is_tailnet_ip(remote_addr.ip()) {
            return Err("This host only accepts connections over Tailscale".to_owned());
        }
        let own_user_id = {
            let snapshot = self.snapshot.locked();
            if snapshot.state != TailscaleState::Connected {
                return Err("Tailscale is not connected on this host".to_owned());
            }
            snapshot.own_user_id
        }
        .ok_or_else(|| "Tailscale user identity is unavailable on this host".to_owned())?;

        let bytes = localapi::fetch_whois(endpoint, remote_addr)
            .await
            .map_err(|_| "Tailscale could not verify this device".to_owned())?;
        let peer_user_id = status::parse_whois_user_id(&bytes)
            .map_err(|_| "Tailscale returned an unreadable whois reply".to_owned())?
            .ok_or_else(|| "Tailscale did not report a user for this device".to_owned())?;

        if peer_user_id != own_user_id {
            return Err("Only your own Tailscale devices can reach this host".to_owned());
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn host_tailnet_id(&self, host_id: &str) -> Option<String> {
        self.host_tailnet_ids.locked().get(host_id).cloned()
    }

    /// Records or clears the Tailscale node ID reported by linked host `host_id`.
    pub(crate) fn note_host_tailnet_id(
        &self,
        core: &Core,
        host_id: &str,
        tailnet_id: Option<String>,
        clear_if_none: bool,
    ) -> bool {
        let cleaned = tailnet_id.and_then(|value| {
            let trimmed = value.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        });
        let changed = {
            let mut map = self.host_tailnet_ids.locked();
            let changed = match cleaned {
                Some(id) => {
                    let already_same = map.get(host_id).map(String::as_str) == Some(id.as_str())
                        && !map
                            .iter()
                            .any(|(other, val)| other != host_id && val == &id);
                    if already_same {
                        false
                    } else {
                        map.retain(|other, val| other == host_id || val != &id);
                        map.insert(host_id.to_owned(), id);
                        true
                    }
                }
                None if clear_if_none => map.remove(host_id).is_some(),
                None => false,
            };
            if changed {
                self.host_tailnet_ids_kept.save_soon(&*map);
            }
            changed
        };
        if changed {
            core.changed(What::Read(Topic::Tailscale));
        }
        changed
    }

    /// Drops the persisted Tailscale node ID when `host_id` is unlinked.
    pub(crate) fn forget_host(&self, core: &Core, host_id: &str) {
        let removed = {
            let mut map = self.host_tailnet_ids.locked();
            let removed = map.remove(host_id).is_some();
            if removed {
                self.host_tailnet_ids_kept.save_soon(&*map);
            }
            removed
        };
        if removed {
            core.changed(What::Read(Topic::Tailscale));
        }
    }

    pub(crate) fn apply_snapshot(&self, core: &Core, snapshot: StatusSnapshot) -> bool {
        let (changed, broadcast_own, sync_listener) = {
            let mut current = self.snapshot.locked();
            if *current == snapshot {
                return false;
            }
            let own_changed =
                current.own_node_id != snapshot.own_node_id || current.own_ips != snapshot.own_ips;
            let bind_changed = current.state != snapshot.state
                || current.own_ips != snapshot.own_ips
                || current.own_user_id != snapshot.own_user_id;
            let new_own = own_changed.then(|| snapshot.own_node_id.clone());
            *current = snapshot;
            (true, new_own, bind_changed)
        };
        if let Some(own_id) = broadcast_own {
            crate::server::hosts::machine::broadcast_tailnet_id(core, own_id);
        }
        if sync_listener && core.remote().tailnet_only() {
            if let Some(core_arc) = core.arc() {
                if tokio::runtime::Handle::try_current().is_ok() {
                    tokio::spawn(async move {
                        crate::server::remote::sync_tailnet_listener(&core_arc).await;
                    });
                }
            }
        }
        if changed {
            core.changed(What::Read(Topic::Tailscale));
        }
        changed
    }

    pub(crate) fn view(&self, core: &Core) -> TailscaleView {
        let snapshot = self.snapshot.locked().clone();
        let host_tailnet_ids = self.host_tailnet_ids.locked().clone();
        let linked_ids: HashSet<String> = core
            .remote()
            .links()
            .into_iter()
            .map(|link| link.id)
            .collect();
        build_view(&snapshot, &linked_ids, &host_tailnet_ids)
    }
}

pub(crate) fn view(core: &Core) -> TailscaleView {
    core.tailscale().view(core)
}

/// Partitions discovered tailnet peers into unlinked peers and matched linked Sikemux hosts.
pub(crate) fn build_view(
    snapshot: &StatusSnapshot,
    linked_ids: &HashSet<String>,
    host_tailnet_ids: &BTreeMap<String, String>,
) -> TailscaleView {
    if snapshot.state != TailscaleState::Connected {
        return TailscaleView {
            state: snapshot.state,
            tailnet: None,
            peers: Vec::new(),
            linked: Vec::new(),
        };
    }

    let tailnet_to_host: HashMap<&str, &str> = host_tailnet_ids
        .iter()
        .filter(|(host_id, _)| linked_ids.contains(host_id.as_str()))
        .map(|(host_id, tailnet_id)| (tailnet_id.as_str(), host_id.as_str()))
        .collect();

    let mut peers = Vec::new();
    let mut linked = Vec::new();
    for peer in &snapshot.peers {
        if let Some(&host_id) = tailnet_to_host.get(peer.id.as_str()) {
            linked.push(LinkedTailnetPeer {
                host_id: host_id.to_owned(),
                id: peer.id.clone(),
                name: peer.name.clone(),
                dns_name: peer.dns_name.clone(),
                os: peer.os.clone(),
                online: peer.online,
            });
        } else {
            peers.push(TailnetPeer {
                id: peer.id.clone(),
                name: peer.name.clone(),
                dns_name: peer.dns_name.clone(),
                os: peer.os.clone(),
                online: peer.online,
            });
        }
    }

    TailscaleView {
        state: snapshot.state,
        tailnet: snapshot.tailnet.clone(),
        peers,
        linked,
    }
}

async fn probe_endpoint(endpoint: &Endpoint) -> Option<StatusSnapshot> {
    let bytes = localapi::fetch_status(endpoint).await.ok()?;
    status::parse_status(&bytes).ok()
}

pub(crate) async fn watch_loop(core: Arc<Core>) {
    watch_loop_with(core, DiscoveryPaths::system(), WatchTimings::default()).await;
}

pub(crate) async fn watch_loop_with(core: Arc<Core>, paths: DiscoveryPaths, timings: WatchTimings) {
    let mut retry_index = 0usize;
    loop {
        let endpoints = localapi::discover_endpoints(&paths);
        let mut found = None;
        for endpoint in endpoints {
            if let Some(snapshot) = probe_endpoint(&endpoint).await {
                found = Some((endpoint, snapshot));
                break;
            }
        }

        let Some((endpoint, snapshot)) = found else {
            core.tailscale().set_endpoint(None);
            core.tailscale()
                .apply_snapshot(&core, StatusSnapshot::not_found());
            let delay = timings
                .retry_steps
                .get(retry_index)
                .or_else(|| timings.retry_steps.last())
                .copied()
                .unwrap_or(Duration::from_secs(30));
            retry_index = retry_index.saturating_add(1);
            tokio::select! {
                () = tokio::time::sleep(delay) => {}
                () = core.tailscale().wake.notified() => {}
            }
            continue;
        };

        retry_index = 0;
        core.tailscale().set_endpoint(Some(endpoint.clone()));
        core.tailscale().apply_snapshot(&core, snapshot);

        let Ok(mut bus) = localapi::open_watch_bus(&endpoint).await else {
            let delay = timings.retry_steps[0];
            tokio::select! {
                () = tokio::time::sleep(delay) => {}
                () = core.tailscale().wake.notified() => {}
            }
            continue;
        };

        let mut refresh_sleep = std::pin::pin!(tokio::time::sleep(timings.fallback_refresh));
        'bus: loop {
            let mut event_fut = std::pin::pin!(bus.next_event());
            loop {
                tokio::select! {
                    res = &mut event_fut => {
                        match res {
                            Ok(true) => {
                                if !timings.coalesce.is_zero() {
                                    tokio::time::sleep(timings.coalesce).await;
                                }
                                match probe_endpoint(&endpoint).await {
                                    Some(snapshot) => {
                                        core.tailscale().apply_snapshot(&core, snapshot);
                                    }
                                    None => break 'bus,
                                }
                                refresh_sleep
                                    .as_mut()
                                    .reset(tokio::time::Instant::now() + timings.fallback_refresh);
                                continue 'bus;
                            }
                            Ok(false) | Err(_) => break 'bus,
                        }
                    }
                    () = &mut refresh_sleep => {
                        match probe_endpoint(&endpoint).await {
                            Some(snapshot) => {
                                core.tailscale().apply_snapshot(&core, snapshot);
                            }
                            None => break 'bus,
                        }
                        refresh_sleep
                            .as_mut()
                            .reset(tokio::time::Instant::now() + timings.fallback_refresh);
                    }
                    () = core.tailscale().wake.notified() => {
                        match probe_endpoint(&endpoint).await {
                            Some(snapshot) => {
                                core.tailscale().apply_snapshot(&core, snapshot);
                            }
                            None => break 'bus,
                        }
                        refresh_sleep
                            .as_mut()
                            .reset(tokio::time::Instant::now() + timings.fallback_refresh);
                    }
                }
            }
        }
    }
}

impl Part for Tailscale {
    fn start(&self, core: &Arc<Core>) -> Vec<tokio::task::JoinHandle<()>> {
        vec![tokio::spawn(watch_loop(core.clone()))]
    }

    fn flush(&self) {
        self.host_tailnet_ids_kept.flush();
    }

    fn flush_until(&self, deadline: Instant) -> bool {
        self.host_tailnet_ids_kept.flush_until(deadline)
    }
}
