//! Hosts on the same account linked with each other, so an agent on one can
//! start agents on another and work with them as with its own. Every host on
//! an account links with every other, as a phone joins one: with a ticket from
//! the account (ADR 0018). Removing a host from the account unlinks it.
//!
//! Linked hosts ask each other things over one iroh connection, which either
//! may open and both use. What must arrive, such as messages and reports,
//! waits in an outbox while the other host is out of reach and goes when it is
//! back.

pub(crate) mod account;
pub(crate) mod admitted;
pub(crate) mod browser_mesh;
mod calls;
pub mod chat_move;
mod chief_copy;
pub(crate) mod code;
pub(crate) mod copies;
pub mod install;
mod join;
pub mod lease;
mod link;
mod listed;
pub(crate) mod machine;
pub(crate) mod mirror;
pub mod open;
mod outbox;
pub(crate) mod pages;
pub(crate) mod peers;
pub(crate) mod place;
pub(crate) mod probe;
mod receipts;
pub(crate) mod record;
pub(crate) mod rehome;
pub(crate) mod reopen;
pub(crate) mod route;
pub(crate) mod search;
pub(crate) mod space_blobs;
pub(crate) mod spawn;
pub(crate) mod team;
pub mod transfer;
pub(crate) mod vault_mesh;
pub(crate) mod workspace_sync;

use crate::server::board_state::BoardParts;
use crate::server::changed::ChangedCore;
use crate::server::changed::What;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::serving::ServeParts;
pub use sikemux_calls::hosts::LinkedHost;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::endpoint::Connection;
use iroh::{EndpointAddr, RelayUrl, TransportAddr};
use serde::Serialize;
use serde_json::{json, Value};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::host_stats::ConnectionPath;
use tokio::sync::Semaphore;

use super::changed::Topic;
use super::kept::Kept;
use super::remote::{self, StoredLink};
use super::wake::{sooner, Wake};
use super::{Core, CoreError, CoreResult};
use crate::backoff::Backoff;
use calls::HostAsk;

pub use install::{AliasParams as HostAliasParams, SetUpWork, SetupEnded, SetupRow};
pub(crate) use join::link_host;
pub(crate) use link::{Failed, LINK_ALPN};
pub(crate) use listed::{rows, rows_for_peer};
pub use listed::{HostRow, Reach as HostReach};
pub(crate) use outbox::Sending;
pub use probe::{Found as HostFound, Unanswered as HostUnanswered};
pub(crate) use receipts::Stands;

const DIAL_WAIT: Duration = Duration::from_secs(15);
const ASK_WAIT: Duration = Duration::from_secs(30);
/// How long a lane waits to go again after its post could not go.
const RETRY_MS: u64 = 15_000;
/// How long a post that carries a file to a host too old to fetch it may take.
const BODY_WAIT: Duration = Duration::from_secs(15 * 60);
/// How long a file being fetched may go without a byte before it is given up.
const STALL: Duration = Duration::from_secs(60);
/// The code a host closes a second connection to the same host with.
const DUPLICATE: u32 = 3;
/// Two connections this close together were dialed by both hosts at once.
const DIALED_AT_ONCE_MS: u64 = 10_000;
/// How a host refuses an ask it does not know, as older hosts do.
const UNKNOWN_ASK: &str = "this host does not know ";
const STABLE_CONNECTION_MS: u64 = 60_000;
const FLAP_GRACE_MS: u64 = 20_000;
const FLAP_REDIAL: Backoff = Backoff {
    first: Duration::from_secs(1),
    cap: Duration::from_secs(4),
};
const AWAY_REDIAL: Backoff = Backoff {
    first: Duration::from_secs(5),
    cap: Duration::from_secs(5 * 60),
};
/// How a linked host is tried again when only its projects are wanted, while the window is open.
const REDIAL_FOR_COPIES: Backoff = Backoff {
    first: Duration::from_secs(30),
    cap: Duration::from_secs(15 * 60),
};
/// How long a host that runs workers may be out of reach before their leads
/// hear of it.
const OUT_OF_REACH_MS: u64 = 2 * 60_000;
/// Asks one linked host may have this host answer at once.
const MAX_ANSWERING: usize = 32;
const MAX_ADDRESSES: usize = 8;
const INSTALLED_FILE: &str = "host-installed-from.json";

/// A linked host out of reach, and when to try it again.
struct Down {
    since: u64,
    retry_at: u64,
    /// Dials in a row that failed.
    failures: u32,
    /// Fast-retry grace window after a stable link drops.
    flap_until: Option<u64>,
    /// Why the last of them failed.
    last: Option<DialFailure>,
    /// Its workers' leads were told it is out of reach.
    told: bool,
}

#[derive(Default)]
struct State {
    connections: HashMap<String, Connection>,
    /// Which server's endpoint owns each cached host connection (for per-server halt eviction).
    connection_servers: HashMap<String, String>,
    dialing: HashSet<String>,
    /// The lanes of each host being sent now.
    flushing: HashSet<(String, String)>,
    /// The lanes of each host that wait to be sent again until then, after a post could not go.
    held: HashMap<(String, String), u64>,
    down: HashMap<String, Down>,
    /// When each agent's teammates elsewhere last heard it did other work.
    worked: HashMap<String, u64>,
    /// When the connection kept to each host was taken.
    adopted: HashMap<String, u64>,
    /// When this host last heard from each linked host.
    last_heard: HashMap<String, u64>,
    /// Workers whose start is being asked after, so one asks at a time.
    settling: HashSet<String>,
    /// Hosts back in reach whose teammates here were told they were away, until each says
    /// which of its agents still run.
    told_away: HashSet<String>,
}

pub(crate) struct Hosts {
    state: Mutex<State>,
    pub(crate) outbox: outbox::Outbox,
    receipts: receipts::Receipts,
    pub(crate) team: team::Team,
    /// Agents on the other hosts that are on no team here, heard of while this core runs.
    pub(crate) peers: peers::Peers,
    /// What the other hosts hold of the account's projects.
    pub(crate) copies: copies::Copies,
    /// How big each linked host is, by its key.
    pub(crate) machines: machine::Machines,
    /// In-flight spawns per host (30 s TTL) so parallel bursts fan out across peers.
    pub(crate) pending_dispatches: place::PendingDispatches,
    /// Serializes placement candidate read + pending-dispatch reservation.
    pub(crate) placement_lock: Mutex<()>,
    /// Active reverse loopback tunnels and outbound mappings for cross-host browser routing.
    pub(crate) browser_tunnels: browser_mesh::BrowserTunnels,
    /// Sticky tab and agent browser target pins preventing split-brain across mesh/headless transitions.
    pub(crate) browser_routes: browser_mesh::BrowserRoutes,
    /// Tries hosts out of reach again and tells leads when one stays away.
    pub(crate) wake: Wake,
    /// Links with the account's other hosts, when it may have one not linked.
    pub(crate) relink: Wake,
    pub(super) linking: AtomicBool,
    /// A client lists the hosts, so every linked one is kept in reach to say
    /// how it is reached.
    listed: AtomicBool,
    /// The SSH host each host was installed on from here, by its key.
    installed: Mutex<BTreeMap<String, String>>,
    installed_kept: Kept,
    /// What is being done to SSH hosts from here, by alias, until it ends well.
    setups: Mutex<HashMap<String, install::Setup>>,
    /// What each SSH host was found to run when last asked, by alias.
    probes: Mutex<probe::Probes>,
    /// What each host an agent's teammates run on was last told this host shows of it, by
    /// that host's key and the agent's id.
    pub(crate) rows_told: Mutex<HashMap<(String, String), team::Said>>,
    /// Tells them the rows that changed.
    pub(crate) rows: Wake,
    /// Changed rows are gathering to be told.
    rows_due: AtomicBool,
}

impl Hosts {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        let installed_kept = Kept::new(data_dir, INSTALLED_FILE);
        Self {
            state: Mutex::new(State::default()),
            outbox: outbox::Outbox::new(data_dir),
            receipts: receipts::Receipts::new(data_dir),
            team: team::Team::new(data_dir),
            peers: peers::Peers::default(),
            copies: copies::Copies::new(data_dir),
            machines: machine::Machines::default(),
            pending_dispatches: place::PendingDispatches::default(),
            placement_lock: Mutex::new(()),
            browser_tunnels: browser_mesh::BrowserTunnels::default(),
            browser_routes: browser_mesh::BrowserRoutes::default(),
            wake: Wake::default(),
            relink: Wake::default(),
            linking: AtomicBool::new(false),
            listed: AtomicBool::new(false),
            installed: Mutex::new(installed_kept.load()),
            installed_kept,
            setups: Mutex::default(),
            probes: Mutex::default(),
            rows_told: Mutex::default(),
            rows: Wake::default(),
            rows_due: AtomicBool::new(false),
        }
    }

    /// Takes the SSH hosts the app noted hosts were installed on from here,
    /// keeping any the core noted itself.
    pub(crate) fn carry_installed_from(&self, carried: BTreeMap<String, String>) {
        if carried.is_empty() {
            return;
        }
        let save = {
            let mut installed = self.installed.locked();
            for (key, alias) in carried {
                installed.entry(key).or_insert(alias);
            }
            self.installed_kept.prepare(&*installed)
        };
        if let Some(save) = save {
            save.write_blocking();
        }
    }

    /// Whether the teammates here of `host`'s agents were told it was out of reach, since it
    /// last said which of them still run.
    pub(crate) fn take_told_away(&self, host: &str) -> bool {
        self.state.locked().told_away.remove(host)
    }

    fn reach(&self, host: &str) -> listed::Reach {
        let state = self.state.locked();
        if state
            .connections
            .get(host)
            .is_some_and(|conn| conn.close_reason().is_none())
        {
            listed::Reach::Connected
        } else if state.down.get(host).is_some_and(|down| down.failures > 0) {
            listed::Reach::Away
        } else {
            listed::Reach::Connecting
        }
    }

    fn connected(&self, host: &str) -> Option<Connection> {
        let mut state = self.state.locked();
        let conn = state.connections.get(host)?.clone();
        if conn.close_reason().is_some() {
            state.connections.remove(host);
            state.connection_servers.remove(host);
            return None;
        }
        Some(conn)
    }

    fn evict_connection(&self, host: &str, stable_id: usize) -> bool {
        let mut state = self.state.locked();
        let matches = state
            .connections
            .get(host)
            .is_some_and(|conn| conn.stable_id() == stable_id);
        if matches {
            state.connections.remove(host);
            state.connection_servers.remove(host);
            state.last_heard.insert(host.to_owned(), epoch_ms());
        }
        matches
    }

    pub(crate) fn is_connected(&self, host: &str) -> bool {
        self.state
            .locked()
            .connections
            .get(host)
            .is_some_and(|conn| conn.close_reason().is_none())
    }

    pub(crate) fn last_heard(&self, host: &str) -> Option<u64> {
        self.state.locked().last_heard.get(host).copied()
    }

    pub(crate) fn note_heard(&self, host: &str) {
        self.state
            .locked()
            .last_heard
            .insert(host.to_owned(), epoch_ms());
    }

    /// Whether `host` is reachable, as far as this host knows: connected, or
    /// not yet found out of reach.
    pub(crate) fn reachable(&self, host: &str) -> bool {
        let state = self.state.locked();
        state
            .connections
            .get(host)
            .is_some_and(|conn| conn.close_reason().is_none())
            || !state.down.contains_key(host)
    }

    /// Since when `host` has been out of reach, while it has failed to answer.
    pub(crate) fn away_since(&self, host: &str) -> Option<u64> {
        let state = self.state.locked();
        if state
            .connections
            .get(host)
            .is_some_and(|conn| conn.close_reason().is_none())
        {
            return None;
        }
        (state.down.get(host))
            .filter(|down| down.failures > 0)
            .map(|down| down.since)
    }

    /// Whether `host` has been out of reach long enough that its agents' teammates here hear of it.
    pub(crate) fn long_away(&self, host: &str) -> bool {
        self.away_since(host)
            .is_some_and(|since| epoch_ms().saturating_sub(since) >= OUT_OF_REACH_MS)
    }

    /// The linked hosts that failed to answer for `for_ms` or longer, each with since when.
    pub(crate) fn out_of_reach(&self, for_ms: u64) -> Vec<(String, u64)> {
        let now = epoch_ms();
        let state = self.state.locked();
        state
            .down
            .iter()
            .filter(|(host, down)| {
                down.failures > 0
                    && now.saturating_sub(down.since) >= for_ms
                    && !state.connections.contains_key(*host)
            })
            .map(|(host, down)| (host.clone(), down.since))
            .collect()
    }

    /// Whether it is time to tell an agent's teammates elsewhere that it did
    /// other work, noting that they are told now.
    pub(crate) fn worked_due(&self, agent_id: &str, every_ms: u64) -> bool {
        let now = epoch_ms();
        let mut state = self.state.locked();
        state
            .worked
            .retain(|_, at| now.saturating_sub(*at) < every_ms);
        if state.worked.contains_key(agent_id) {
            return false;
        }
        state.worked.insert(agent_id.to_owned(), now);
        true
    }

    /// Holds what waits in `lane` for `host` for `for_ms` before it is sent again.
    fn hold(&self, host: &str, lane: &str, for_ms: u64) {
        let until = epoch_ms() + for_ms;
        (self.state.locked().held).insert((host.to_owned(), lane.to_owned()), until);
        self.wake.at(until);
    }

    /// The network came back: dials every host out of reach and sends what waits now,
    /// rather than after the backoff its failures while offline built up.
    pub(crate) fn retry_now(&self) {
        let mut state = self.state.locked();
        for down in state.down.values_mut() {
            if down.last != Some(DialFailure::NotLinked) {
                down.retry_at = 0;
                down.failures = 0;
            }
        }
        state.held.clear();
        drop(state);
        self.wake.now();
    }

    /// Retries `host` immediately if it is currently away in backoff.
    pub(crate) fn retry_host_now(&self, host: &str) {
        let mut state = self.state.locked();
        if state
            .connections
            .get(host)
            .is_some_and(|conn| conn.close_reason().is_none())
            || state.dialing.contains(host)
        {
            return;
        }
        if let Some(down) = state.down.get_mut(host) {
            if down.last == Some(DialFailure::NotLinked) {
                return;
            }
            down.retry_at = 0;
            down.failures = 0;
        }
        state.held.retain(|(held, _), _| held != host);
        drop(state);
        self.wake.now();
    }

    fn note_down(&self, host: &str, was_stable: bool) {
        let now = epoch_ms();
        let flap_until = was_stable.then_some(now + FLAP_GRACE_MS);
        self.state
            .locked()
            .down
            .entry(host.to_owned())
            .and_modify(|down| {
                if flap_until.is_some() {
                    down.flap_until = flap_until;
                }
            })
            .or_insert(Down {
                since: now,
                retry_at: now,
                failures: 0,
                flap_until,
                last: None,
                told: false,
            });
        self.wake.now();
    }

    /// How this host last fared reaching `host`, for a diagnosis of why it is out of reach.
    pub(crate) fn dial_state(&self, host: &str, known_tailnet_ips: &[IpAddr]) -> DialState {
        let state = self.state.locked();
        if let Some(connection) = state
            .connections
            .get(host)
            .filter(|conn| conn.close_reason().is_none())
        {
            let paths = connection.paths();
            let selected = paths.iter().find(|path| path.is_selected());
            let selected_relay = selected.as_ref().is_some_and(|path| path.is_relay());
            let remote_ip = selected
                .and_then(|path| match path.remote_addr() {
                    TransportAddr::Ip(addr) => Some(addr.ip()),
                    _ => None,
                })
                .or_else(|| {
                    (!selected_relay).then(|| {
                        paths.iter().find_map(|path| match path.remote_addr() {
                            TransportAddr::Ip(addr) => Some(addr.ip()),
                            _ => None,
                        })
                    })?
                });
            let path = classify_path(selected_relay, remote_ip, known_tailnet_ips);
            return DialState::Connected { path };
        }
        match state.down.get(host) {
            Some(down) => DialState::Down {
                since: down.since,
                failures: down.failures,
                last: down.last,
            },
            None => DialState::Unknown,
        }
    }
}

fn all_links(core: &Core) -> Vec<StoredLink> {
    let mut seen = HashSet::new();
    let mut links = Vec::new();
    for server in core.servers().list() {
        for link in server.remote.links() {
            if seen.insert(link.id.clone()) {
                links.push(link);
            }
        }
    }
    links
}

pub(crate) fn views(core: &Core) -> Vec<LinkedHost> {
    let team = core.hosts().team.all();
    all_links(core)
        .into_iter()
        .map(|link| {
            let kind = link.kind.unwrap_or_default();
            LinkedHost {
                connected: core.hosts().connected(&link.id).is_some(),
                agents: team.iter().filter(|agent| agent.host == link.id).count(),
                id: link.id,
                name: link.name,
                platform: link.platform,
                kind,
                linked_at: link.linked_at,
                last_seen: link.last_seen,
            }
        })
        .collect()
}

/// The linked host an agent names, by the name this host gives it or its key.
pub(crate) fn find(core: &Core, wanted: &str) -> Result<StoredLink, String> {
    let links = all_links(core);
    let wanted = wanted.trim();
    let matching: Vec<&StoredLink> = links
        .iter()
        .filter(|link| link.name.eq_ignore_ascii_case(wanted) || link.id == wanted)
        .collect();
    match matching.as_slice() {
        [link] => Ok((*link).clone()),
        [] if links.is_empty() => Err(
            "This host is linked with no other; the person links a host by signing it in to their Sikemux account, and finds it on the Devices page".into(),
        ),
        [] => Err(format!(
            "No linked host is called {wanted}; the linked hosts are {}",
            links
                .iter()
                .map(|link| match core.hosts().machines.of(&link.id) {
                    Some(size) => format!("{} ({size})", link.name),
                    None => link.name.clone(),
                })
                .collect::<Vec<_>>()
                .join(", ")
        )),
        _ => Err(format!(
            "More than one linked host is called {wanted}; pass its key: {}",
            matching
                .iter()
                .map(|link| link.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

pub(crate) fn name_of(core: &Core, id: &str) -> String {
    find_link_any_server(core, id)
        .map(|link| link.name)
        .unwrap_or_else(|| id.get(..8).unwrap_or(id).to_owned())
}

pub(crate) fn classify_path(
    selected_relay: bool,
    remote_ip: Option<IpAddr>,
    known_tailnet_ips: &[IpAddr],
) -> ConnectionPath {
    if selected_relay {
        return ConnectionPath::Relayed;
    }
    let Some(ip) = remote_ip else {
        return ConnectionPath::Relayed;
    };
    if crate::server::tailscale::status::is_tailnet_ip(ip) || known_tailnet_ips.contains(&ip) {
        ConnectionPath::Tailscale
    } else {
        ConnectionPath::Direct
    }
}

fn address_tier(ip: IpAddr, peer_tailnet_ips: &[IpAddr]) -> u8 {
    let is_tailnet =
        crate::server::tailscale::status::is_tailnet_ip(ip) || peer_tailnet_ips.contains(&ip);
    match ip {
        IpAddr::V4(_) if is_tailnet => 0,
        IpAddr::V6(_) if is_tailnet => 1,
        ip if !ip.is_loopback() => 2,
        _ => 3,
    }
}

/// Orders direct socket addresses so Tailscale IPv4/IPv6 routes are always kept ahead of
/// transient LAN/bridge/loopback addresses before truncating to `MAX_ADDRESSES`.
pub(crate) fn prioritize_addresses(
    addrs: impl IntoIterator<Item = SocketAddr>,
    peer_tailnet_ips: &[IpAddr],
) -> Vec<String> {
    let mut unique: Vec<SocketAddr> = Vec::new();
    for addr in addrs {
        if !unique.contains(&addr) {
            unique.push(addr);
        }
    }
    sikemux_base::sort::by_key(&mut unique, |addr| {
        address_tier(addr.ip(), peer_tailnet_ips)
    });
    unique.truncate(MAX_ADDRESSES);
    unique.into_iter().map(|addr| addr.to_string()).collect()
}

fn synthesize_tailnet_addrs(addrs: &[SocketAddr], tailnet_ips: &[IpAddr]) -> Vec<SocketAddr> {
    let v4_port = addrs
        .iter()
        .find(|addr| addr.is_ipv4())
        .map(SocketAddr::port);
    let v6_port = addrs
        .iter()
        .find(|addr| addr.is_ipv6())
        .map(SocketAddr::port);
    let mut out = Vec::new();
    for &ip in tailnet_ips {
        if addrs.iter().any(|existing| existing.ip() == ip) {
            continue;
        }
        let port = match ip {
            IpAddr::V4(_) => v4_port,
            IpAddr::V6(_) => v6_port,
        };
        if let Some(port) = port {
            out.push(SocketAddr::new(ip, port));
        }
    }
    out
}

pub(crate) fn own_addresses(core: &Core) -> Vec<String> {
    let mut addrs: Vec<SocketAddr> = Vec::new();
    let mut bound: Vec<SocketAddr> = Vec::new();
    for server in core.servers().list() {
        let Some(endpoint) = server.remote.endpoint() else {
            continue;
        };
        addrs.extend(endpoint.addr().ip_addrs().copied());
        bound.extend(endpoint.bound_sockets());
    }
    if addrs.is_empty() && bound.is_empty() {
        return Vec::new();
    }
    let tailnet_ips = core.tailscale().own_ips();
    let synthesized = synthesize_tailnet_addrs(&bound, &tailnet_ips);
    addrs.extend(synthesized);
    prioritize_addresses(addrs, &tailnet_ips)
}

fn addresses_of(value: &Value) -> Vec<String> {
    let parsed = value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(|address| address.parse::<SocketAddr>().ok());
    prioritize_addresses(parsed, &[])
}

/// Refreshes a linked host's remembered direct addresses from its live connection paths,
/// self-reported addresses, previously remembered addresses, and LocalAPI tailnet peer IPs
/// across every server that links `host`.
pub(crate) fn remember_host_addresses(
    core: &Core,
    host: &str,
    reported: &[String],
    connection: Option<&Connection>,
) {
    let mut base_candidates: Vec<SocketAddr> = Vec::new();
    if let Some(connection) = connection {
        let paths = connection.paths();
        if let Some(selected) = paths.iter().find(|path| path.is_selected()) {
            if let TransportAddr::Ip(addr) = selected.remote_addr() {
                base_candidates.push(*addr);
            }
        }
        for path in paths.iter() {
            if let TransportAddr::Ip(addr) = path.remote_addr() {
                base_candidates.push(*addr);
            }
        }
    }
    for raw in reported {
        if let Ok(addr) = raw.parse::<SocketAddr>() {
            base_candidates.push(addr);
        }
    }
    let peer_tailnet_ips = core.tailscale().peer_ips_for_host(host);
    for server in core.servers().list() {
        let Some(link) = server.remote.link(host) else {
            continue;
        };
        let existing = link.addresses;
        let mut candidates = base_candidates.clone();
        for raw in &existing {
            if let Ok(addr) = raw.parse::<SocketAddr>() {
                candidates.push(addr);
            }
        }
        let synthesized = synthesize_tailnet_addrs(&candidates, &peer_tailnet_ips);
        candidates.extend(synthesized);

        let merged = prioritize_addresses(candidates, &peer_tailnet_ips);
        if connection.is_some() {
            server
                .remote
                .link_seen(host, (!merged.is_empty()).then_some(merged));
        } else if !merged.is_empty() && merged != existing {
            server.remote.link_seen(host, Some(merged));
        }
    }
}

pub(crate) fn addr_of(
    core: &Core,
    remote: &crate::server::remote::Remote,
    id: &str,
    addresses: &[String],
) -> Result<EndpointAddr, String> {
    let peer_tailnet_ips = core.tailscale().peer_ips_for_host(id);
    if peer_tailnet_ips.is_empty() {
        return addr_of_on(remote, id, addresses);
    }
    let mut parsed: Vec<SocketAddr> = addresses
        .iter()
        .filter_map(|address| address.parse::<SocketAddr>().ok())
        .collect();
    let synthesized = synthesize_tailnet_addrs(&parsed, &peer_tailnet_ips);
    parsed.extend(synthesized);
    let ordered = prioritize_addresses(parsed, &peer_tailnet_ips);
    addr_of_on(remote, id, &ordered)
}

pub(crate) fn addr_of_on(
    remote: &crate::server::remote::Remote,
    id: &str,
    addresses: &[String],
) -> Result<EndpointAddr, String> {
    let key: iroh::PublicKey = id
        .parse()
        .map_err(|_| "that is not a host's key".to_owned())?;
    let tailnet_only = remote.tailnet_only();
    let with_relays = remote
        .relays()
        .iter()
        .filter_map(|relay| relay.url.parse::<RelayUrl>().ok())
        .fold(EndpointAddr::new(key), EndpointAddr::with_relay_url);
    let ordered = prioritize_addresses(
        addresses
            .iter()
            .filter_map(|address| address.parse::<SocketAddr>().ok()),
        &[],
    );
    Ok(ordered
        .iter()
        .filter_map(|address| address.parse::<SocketAddr>().ok())
        .filter(|address| {
            !tailnet_only || crate::server::tailscale::status::is_tailnet_ip(address.ip())
        })
        .chain(kit_addresses(id))
        .fold(with_relays, EndpointAddr::with_ip_addr))
}

/// Where a test kit's core also dials the host `id`: the addresses the kit names for it in
/// `dev/host-addresses.json`, since test cores on one machine have no relay to meet through.
#[cfg(feature = "host-addresses-file")]
fn kit_addresses(id: &str) -> Vec<SocketAddr> {
    let Some(text) = sikemux_process::paths::config_dir()
        .and_then(|dir| std::fs::read_to_string(dir.join("dev/host-addresses.json")).ok())
    else {
        return Vec::new();
    };
    let Ok(named) = sikemux_base::json::from_str::<HashMap<String, Vec<SocketAddr>>>(&text) else {
        return Vec::new();
    };
    if !named
        .values()
        .flatten()
        .all(|address| on_this_network(address.ip()))
    {
        eprintln!("sikemux core: dev/host-addresses.json names an address off this network, so it is not used");
        return Vec::new();
    }
    named.get(id).cloned().unwrap_or_default()
}

#[cfg(not(feature = "host-addresses-file"))]
fn kit_addresses(_: &str) -> Vec<SocketAddr> {
    Vec::new()
}

#[cfg(feature = "host-addresses-file")]
fn on_this_network(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(ip) => ip.is_loopback() || ip.is_private(),
        std::net::IpAddr::V6(ip) => ip.is_loopback() || (ip.segments()[0] & 0xfe00) == 0xfc00,
    }
}

/// Why a dial to a linked host failed, as iroh says rather than as its words read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DialFailure {
    /// Remote access is off here, so this host has no endpoint to dial from.
    Off,
    /// iroh knows no address or relay for the host.
    NoAddress,
    /// Nothing answered in time: no path to the host.
    NoAnswer,
    /// The host's core answered and said this one is not linked with it.
    NotLinked,
    /// The host's core answered and closed the connection for another reason.
    Closed,
    Other,
}

/// How this host last fared reaching a linked one.
pub(crate) enum DialState {
    Connected {
        path: ConnectionPath,
    },
    Down {
        since: u64,
        failures: u32,
        last: Option<DialFailure>,
    },
    Unknown,
}

pub(crate) struct DialError {
    pub failure: DialFailure,
    message: String,
}

impl std::fmt::Display for DialError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl DialFailure {
    fn closed(close: &iroh::endpoint::ApplicationClose) -> Self {
        match close.error_code.into_inner() == u64::from(link::NOT_LINKED) {
            true => DialFailure::NotLinked,
            false => DialFailure::Closed,
        }
    }

    fn of(error: &iroh::endpoint::ConnectError) -> Self {
        use iroh::endpoint::{
            ConnectError, ConnectWithOptsError, ConnectingError, ConnectionError,
        };
        let closed = |error: &ConnectionError| match error {
            ConnectionError::TimedOut => Some(DialFailure::NoAnswer),
            ConnectionError::ApplicationClosed(close) => Some(DialFailure::closed(close)),
            _ => None,
        };
        match error {
            ConnectError::Connect {
                source: ConnectWithOptsError::NoAddress { .. },
                ..
            } => DialFailure::NoAddress,
            ConnectError::Connect {
                source: ConnectWithOptsError::EndpointClosed { .. },
                ..
            } => DialFailure::Off,
            ConnectError::Connecting {
                source: ConnectingError::ConnectionError { source, .. },
                ..
            }
            | ConnectError::Connection { source, .. } => {
                closed(source).unwrap_or(DialFailure::Other)
            }
            _ => DialFailure::Other,
        }
    }
}

const LAN_PROBE_WAIT: Duration = Duration::from_millis(120);

/// A paired device just connected over `CORE_ALPN`: if it belongs to a linked host whose
/// `LINK_ALPN` connection is sitting in away backoff, wake and redial that host right away.
pub(crate) fn device_connected(core: &Core, device_id: &str) {
    let mut woken = HashSet::new();
    for server in core.servers().list() {
        let links = server.remote.links();
        if links.is_empty() {
            continue;
        }
        let name = server.remote.device_name(device_id);
        let platform = server.remote.device_platform(device_id);
        if name.is_none() && platform.is_none() {
            continue;
        }
        let hosts = linked_hosts_for_device(&links, name.as_deref(), platform.as_deref());
        for host in hosts {
            if woken.insert(host.clone()) {
                core.hosts().retry_host_now(&host);
            }
        }
    }
}

fn linked_hosts_for_device(
    links: &[StoredLink],
    device_name: Option<&str>,
    platform: Option<&str>,
) -> Vec<String> {
    if let Some(device_name) = device_name {
        let matched: Vec<String> = links
            .iter()
            .filter(|link| {
                !link.name.is_empty()
                    && device_name
                        .rsplit_once(" on ")
                        .is_some_and(|(_, host)| host.eq_ignore_ascii_case(&link.name))
            })
            .map(|link| link.id.clone())
            .collect();
        if !matched.is_empty() {
            return matched;
        }
    }
    let desktop = platform.is_some_and(|platform| {
        matches!(
            platform.to_ascii_lowercase().as_str(),
            "macos" | "linux" | "windows"
        )
    });
    if desktop {
        links.iter().map(|link| link.id.clone()).collect()
    } else {
        Vec::new()
    }
}

async fn dial_on(
    core: &Core,
    server: &crate::server::registry::ServerContext,
    id: &str,
    addresses: &[String],
) -> Result<(Connection, String), DialError> {
    let failed = |failure, message: String| DialError { failure, message };
    let server_id = server.server_id.to_string();
    let endpoint = server.remote.endpoint().ok_or_else(|| {
        failed(
            DialFailure::Off,
            "remote access is off on this host, so it reaches no other host".into(),
        )
    })?;
    let mut addr = addr_of(core, &server.remote, id, addresses)
        .map_err(|message| failed(DialFailure::Other, message))?;
    if addr.relay_urls().next().is_some() {
        let discovered = sikemux_client::lan::probe(addr.id, LAN_PROBE_WAIT).await;
        for ip in discovered {
            addr = addr.with_ip_addr(ip);
        }
    }
    match tokio::time::timeout(DIAL_WAIT, endpoint.connect(addr, LINK_ALPN)).await {
        Ok(Ok(connection)) => Ok((connection, server_id)),
        Ok(Err(error)) => Err(failed(DialFailure::of(&error), error.to_string())),
        Err(_) => Err(failed(
            DialFailure::NoAnswer,
            "it did not answer in time".into(),
        )),
    }
}

async fn dial(
    core: &Core,
    id: &str,
    addresses: &[String],
) -> Result<(Connection, String), DialError> {
    let server = server_for_link(core, id).ok_or_else(|| DialError {
        failure: DialFailure::Other,
        message: "host is not linked on any connected server".into(),
    })?;
    dial_on(core, &server, id, addresses).await
}

fn find_link_any_server(core: &Core, host: &str) -> Option<StoredLink> {
    core.servers().find_link(host)
}

async fn dial_fresh(core: &Arc<Core>, host: &str) -> Result<Connection, Failed> {
    let link = find_link_any_server(core, host)
        .ok_or_else(|| Failed::Refused(format!("{} is no longer linked", name_of(core, host))))?;
    match dial(core, host, &link.addresses).await {
        Ok((connection, server_id)) => Ok(adopt_on(core, host, connection, Some(&server_id))),
        Err(error) => {
            core.hosts().note_down(host, false);
            changed(core);
            Err(Failed::Unreachable(format!(
                "{} is out of reach: {error}",
                link.name
            )))
        }
    }
}

/// The connection to a linked host, made now if there is none, along with whether it came from
/// the cache.
async fn acquire_connection(core: &Arc<Core>, host: &str) -> Result<(Connection, bool), Failed> {
    if let Some(connection) = core.hosts().connected(host) {
        return Ok((connection, true));
    }
    dial_fresh(core, host)
        .await
        .map(|connection| (connection, false))
}

fn is_closed_connection_error(why: &str) -> bool {
    let lower = why.to_ascii_lowercase();
    lower.contains("connection lost")
        || lower.contains("connection closed")
        || lower.contains("closed by peer")
        || lower.contains("application closed")
        || lower.contains("locally closed")
        || lower.contains("reset")
        || lower.contains("unexpected eof")
        || lower.contains("broken pipe")
}

fn is_idempotent_host_ask(method: &str) -> bool {
    matches!(
        method,
        "close"
            | "halt"
            | "read"
            | "workers"
            | "status"
            | "receipt"
            | "harnessState"
            | "tailnetId"
            | "findPageShare"
            | "search"
            | "readPage"
            | "listPages"
            | "gitStatus"
            | "pullCommits"
            | "pullPage"
            | "pullSpaceBlob"
    )
}

fn should_redial_after_error(
    from_cache: bool,
    conn_closed: bool,
    method: &str,
    id: Option<&str>,
    err: &Failed,
) -> bool {
    if !from_cache {
        return false;
    }
    match err {
        // `Failed::Unreachable` is only returned by `link::ask`/`pull` when `open_bi()` fails
        // before a single byte is written to the stream, so redialing cannot duplicate work.
        Failed::Unreachable(_) => true,
        Failed::Unknown(why) => {
            (conn_closed || is_closed_connection_error(why))
                && (id.is_some() || is_idempotent_host_ask(method))
        }
        Failed::Refused(_) | Failed::Retry(_) | Failed::NotLinked(_) => false,
    }
}

/// Asks a linked host something now, waiting at most `limit`.
pub(crate) async fn ask(
    core: &Arc<Core>,
    host: &str,
    method: &str,
    params: Value,
    body: Option<&Path>,
    limit: Duration,
) -> Result<Value, Failed> {
    asking(core, host, method, params, body, limit, None).await
}

/// A new id for a call that does work on another host, made once and passed to every
/// [`call`] that retries it.
pub(crate) fn call_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// Asks a linked host to do something once: asked again with the same `id`, it answers what
/// it answered the first time instead of doing it again.
pub(crate) async fn call(
    core: &Arc<Core>,
    host: &str,
    method: &str,
    params: Value,
    body: Option<&Path>,
    limit: Duration,
    id: &str,
) -> Result<Value, Failed> {
    asking(core, host, method, params, body, limit, Some(id)).await
}

/// Fetches the file `host` holds for a post it sent this host, for as long as its bytes keep
/// coming.
pub(crate) async fn pull(
    core: &Arc<Core>,
    host: &str,
    method: &str,
    params: Value,
) -> Result<link::Received, Failed> {
    let (connection, from_cache) = acquire_connection(core, host).await?;
    let first = link::pull(&connection, method, params.clone(), STALL).await;
    match first {
        Err(ref err)
            if should_redial_after_error(
                from_cache,
                connection.close_reason().is_some(),
                method,
                None,
                err,
            ) =>
        {
            core.hosts().evict_connection(host, connection.stable_id());
            let fresh = dial_fresh(core, host).await?;
            link::pull(&fresh, method, params, STALL).await
        }
        other => other,
    }
}

/// What became of the call `id` this host made to `host`. A host too old to keep receipts
/// refuses, as it does any ask it does not know.
pub(crate) async fn receipt(core: &Arc<Core>, host: &str, id: &str) -> Result<Stands, Failed> {
    let params = calls::params_of::<calls::Receipt>(&calls::ReceiptParams {
        call: id.to_owned(),
    });
    let answer = ask(core, host, calls::Receipt::METHOD, params, None, ASK_WAIT).await?;
    Stands::heard(&answer)
        .ok_or_else(|| Failed::Refused(format!("{} answered unreadably", name_of(core, host))))
}

async fn asking(
    core: &Arc<Core>,
    host: &str,
    method: &str,
    params: Value,
    body: Option<&Path>,
    limit: Duration,
    id: Option<&str>,
) -> Result<Value, Failed> {
    let (connection, from_cache) = acquire_connection(core, host).await?;
    let first = link::ask(&connection, method, params.clone(), body, limit, id).await;
    let answer = match first {
        Err(ref err)
            if should_redial_after_error(
                from_cache,
                connection.close_reason().is_some(),
                method,
                id,
                err,
            ) =>
        {
            core.hosts().evict_connection(host, connection.stable_id());
            match dial_fresh(core, host).await {
                Ok(fresh) => link::ask(&fresh, method, params, body, limit, id).await,
                Err(dial_err) => Err(dial_err),
            }
        }
        other => other,
    };
    if let Err(Failed::NotLinked(_)) = &answer {
        unlinked_there(core, host);
    }
    answer
}

/// `host` no longer has the link with this one, though the person there could not tell this
/// host when they removed it: this host lets it go too.
fn unlinked_there(core: &Core, host: &str) {
    let mut forgot = false;
    for server in core.servers().list() {
        forgot |= server.remote.forget_link(host);
    }
    if forgot {
        unlinked(core, host, "the person there removed the link");
    }
}

/// Sends a linked host something that must arrive, behind whatever already
/// waits for it.
pub(crate) fn post(core: &Core, host: &str, sending: Sending) {
    core.hosts().outbox.push(host, sending);
    match core.arc() {
        Some(core) if core.hosts().connected(host).is_some() => flush(&core, host),
        _ => core.hosts().wake.now(),
    }
}

/// Whether something sent to `host` now would go at once, rather than wait
/// behind what is queued for it.
pub(crate) fn goes_now(core: &Core, host: &str, about: &str) -> bool {
    core.hosts()
        .outbox
        .lanes(host)
        .iter()
        .all(|lane| lane != about)
        && core.hosts().reachable(host)
}

/// Sends what waits for `host` while it stays reachable, each lane in order and every lane at
/// once, so one post that cannot go yet holds up only those behind it in its lane.
fn flush(core: &Arc<Core>, host: &str) {
    let now = epoch_ms();
    let pending = core.hosts().outbox.lanes(host);
    let lanes: Vec<String> = {
        let mut state = core.hosts().state.locked();
        pending
            .into_iter()
            .filter(|lane| {
                let key = (host.to_owned(), lane.clone());
                let held = state.held.get(&key).is_some_and(|until| *until > now);
                !held && state.flushing.insert(key)
            })
            .collect()
    };
    for lane in lanes {
        sikemux_base::runtime::spawn_task(flush_lane(core.clone(), host.to_owned(), lane));
    }
}

async fn flush_lane(core: Arc<Core>, host: String, lane: String) {
    while let Some(post) = core.hosts().outbox.front(&host, &lane) {
        let Some(connection) = core.hosts().connected(&host) else {
            break;
        };
        let body = post.body.as_deref().filter(|_| !post.pulled);
        let limit = if body.is_some() { BODY_WAIT } else { ASK_WAIT };
        let sent = link::ask(
            &connection,
            &post.method,
            post.params.clone(),
            body,
            limit,
            post.call.as_deref(),
        )
        .await;
        match sent {
            Ok(_) => {
                core.hosts().outbox.sent(&host, post.seq).await;
                if post.method == "question" {
                    if let Some(id) = post.params.get("id").and_then(Value::as_str) {
                        super::questions::relay_arrived(&core, id);
                    }
                }
            }
            Err(Failed::Refused(why))
                if post.pulled && why == format!("{UNKNOWN_ASK}{}", post.method) =>
            {
                core.hosts()
                    .outbox
                    .carry(&host, post.seq, calls::Commits::METHOD)
                    .await;
            }
            Err(Failed::Refused(why)) => {
                if core.hosts().outbox.sent(&host, post.seq).await {
                    turned_away(&core, &host, &post, &why);
                }
            }
            Err(Failed::NotLinked(_)) => {
                unlinked_there(&core, &host);
                break;
            }
            Err(Failed::Retry(_) | Failed::Unreachable(_) | Failed::Unknown(_)) => {
                if connection.close_reason().is_some() {
                    core.hosts().evict_connection(&host, connection.stable_id());
                }
                core.hosts().hold(&host, &lane, RETRY_MS);
                break;
            }
        }
    }
    core.hosts()
        .state
        .locked()
        .flushing
        .remove(&(host.clone(), lane));
    if core.hosts().outbox.has(&host) {
        core.hosts().wake.now();
    }
}

/// `host` turned away a post that waited for it, for good: the agent that sent it hears why.
fn turned_away(core: &Core, host: &str, post: &outbox::Post, why: &str) {
    let name = name_of(core, host);
    eprintln!(
        "sikemux core: {name} turned away a {} that waited for it: {why}",
        post.method
    );
    let commits =
        [calls::Commits::METHOD, calls::CommitsReady::METHOD].contains(&post.method.as_str());
    if commits {
        if let Some(worker) = &post.from {
            core.hosts().team.tree_unsent(worker);
        }
    }
    if let (Some(asked), "answer") = (post.back.clone(), post.method.as_str()) {
        super::questions::answer_turned_away(core, host, asked, why);
    }
    let Some(from) = post.from.clone() else {
        return;
    };
    let what = match post.method.as_str() {
        "deliver" => "Your message",
        _ if commits => "Your commits",
        _ => "What you sent",
    };
    let text = format!(
        "{what} did not reach {name}: it turned it away ({why}). Nothing more will be sent of it; what you committed stays in your checkout and goes with your next report."
    );
    route::notice(core, from, text);
}

/// Takes `connection` as the one to `host`: answers what it asks over it,
/// sends what waits for it, and notices when it closes.
/// A new connection replaces the one kept, which the other host would not have dialed past
/// unless it lost it. When both hosts dialed at once, each keeps the connection the host with
/// the lower key dialed and closes the other, so they agree. Answers the connection kept.
#[cfg_attr(not(test), allow(dead_code))]
fn adopt(core: &Arc<Core>, host: &str, connection: Connection) -> Connection {
    adopt_on(core, host, connection, None)
}

fn adopt_on(
    core: &Arc<Core>,
    host: &str,
    connection: Connection,
    server_id: Option<&str>,
) -> Connection {
    core.boards().wake.now();
    let (was_down, replaced) = {
        let mut state = core.hosts().state.locked();
        let racing = (state.adopted.get(host))
            .is_some_and(|at| epoch_ms().saturating_sub(*at) < DIALED_AT_ONCE_MS);
        if let Some(kept) = state.connections.get(host).filter(|kept| {
            kept.stable_id() != connection.stable_id()
                && kept.close_reason().is_none()
                && racing
                && !replaces(core, host, kept, &connection)
        }) {
            let kept = kept.clone();
            drop(state);
            connection.close(DUPLICATE.into(), b"a connection is up already");
            return kept;
        }
        let replaced = state
            .connections
            .insert(host.to_owned(), connection.clone())
            .filter(|old| old.stable_id() != connection.stable_id());
        if let Some(server_id) = server_id {
            state
                .connection_servers
                .insert(host.to_owned(), server_id.to_owned());
        } else {
            state.connection_servers.remove(host);
        }
        state.held.retain(|(held, _), _| held != host);
        let now = epoch_ms();
        state.adopted.insert(host.to_owned(), now);
        state.last_heard.insert(host.to_owned(), now);
        let was_down = state.down.remove(host);
        if was_down.as_ref().is_some_and(|down| down.told) {
            state.told_away.insert(host.to_owned());
        }
        (was_down, replaced)
    };
    if let Some(replaced) = replaced {
        replaced.close(DUPLICATE.into(), b"replaced by a newer connection");
        let agent_ids: Vec<String> = core
            .hosts()
            .team
            .on(host)
            .into_iter()
            .map(|foreign| foreign.agent_id)
            .collect();
        core.tool_wal().mark_uncertain_for_host(host, &agent_ids);
    } else if was_down.is_some() {
        let agent_ids: Vec<String> = core
            .hosts()
            .team
            .on(host)
            .into_iter()
            .map(|foreign| foreign.agent_id)
            .collect();
        core.tool_wal().mark_uncertain_for_host(host, &agent_ids);
    }
    remember_host_addresses(core, host, &[], Some(&connection));
    {
        let core = core.clone();
        let host = host.to_owned();
        let connection = connection.clone();
        sikemux_base::runtime::spawn_task(async move {
            for wait in [Duration::from_secs(1), Duration::from_secs(4)] {
                tokio::select! {
                    _ = connection.closed() => return,
                    _ = tokio::time::sleep(wait) => {
                        remember_host_addresses(&core, &host, &[], Some(&connection));
                    }
                }
            }
        });
    }
    sikemux_base::runtime::spawn_task(answer_asks(
        core.clone(),
        host.to_owned(),
        connection.clone(),
    ));
    sikemux_base::runtime::spawn_task(until_closed(
        core.clone(),
        host.to_owned(),
        connection.clone(),
    ));
    flush(core, host);
    core.hosts().copies.reached(host);
    route::resync(core, host);
    sikemux_base::runtime::spawn_blocking(machine::refresh_tools_cache);
    core.hosts().machines.clear_host_auth_expired(host);
    machine::ask_status(core, host);
    spawn::settle_pending_on(core, host);
    route::ask_after_workers(core, host);
    if was_down.is_some_and(|down| down.told) {
        route::back_in_reach(core, host);
    }
    changed(core);
    connection
}

/// Whether `new` takes the place of `old`, a connection to `host` still up.
fn replaces(core: &Core, host: &str, old: &Connection, new: &Connection) -> bool {
    if old.side() == new.side() {
        return true;
    }
    let own = server_for_link(core, host)
        .and_then(|server| server.remote.core_id())
        .or_else(|| core.servers().any_core_id())
        .unwrap_or_default();
    let dialer = |connection: &Connection| match connection.side() {
        iroh::endpoint::Side::Client => own.as_str(),
        iroh::endpoint::Side::Server => host,
    };
    dialer(new) < dialer(old)
}

async fn answer_asks(core: Arc<Core>, host: String, connection: Connection) {
    let answering = Arc::new(Semaphore::new(MAX_ANSWERING));
    while let Some(incoming) = link::next(&connection).await {
        let Ok(incoming) = incoming else {
            continue;
        };
        core.hosts().note_heard(&host);
        let Ok(slot) = answering.clone().acquire_owned().await else {
            return;
        };
        let (core, host) = (core.clone(), host.clone());
        sikemux_base::runtime::spawn_task(async move {
            let mut incoming = incoming;
            let method = std::mem::take(&mut incoming.method);
            let params = std::mem::take(&mut incoming.params);
            if method == calls::PullCommits::METHOD
                || method == calls::PullPage::METHOD
                || method == calls::PullSpaceBlob::METHOD
            {
                match calls::pulled(&core, &host, &method, params).await {
                    Ok(pulled) => incoming.reply_body(pulled.path()).await,
                    Err(refusal) => incoming.reply(Err(refusal)).await,
                }
                drop(slot);
                return;
            }
            if method == calls::PortForward::METHOD {
                browser_mesh::serve_port_forward(&core, &host, incoming, params).await;
                drop(slot);
                return;
            }
            let body = incoming.body.take();
            let call = incoming.call.take();
            let answer = calls::answer(&core, &host, &method, params, body, call).await;
            incoming.reply(answer).await;
            drop(slot);
        });
    }
}

async fn until_closed(core: Arc<Core>, host: String, connection: Connection) {
    let closed = connection.closed().await;
    let (current, was_stable) = {
        let mut state = core.hosts().state.locked();
        let current = state
            .connections
            .get(&host)
            .is_some_and(|known| known.stable_id() == connection.stable_id());
        let was_stable = current
            && state
                .adopted
                .get(&host)
                .is_some_and(|at| epoch_ms().saturating_sub(*at) >= STABLE_CONNECTION_MS);
        if current {
            state.connections.remove(&host);
            state.connection_servers.remove(&host);
            state.last_heard.insert(host.clone(), epoch_ms());
        }
        (current, was_stable)
    };
    if current {
        core.hosts().browser_tunnels.forget(&host);
        core.hosts().browser_routes.forget_host(&host);
        core.hosts().note_down(&host, was_stable);
        if let iroh::endpoint::ConnectionError::ApplicationClosed(close) = closed {
            if DialFailure::closed(&close) == DialFailure::NotLinked {
                if let Some(down) = core.hosts().state.locked().down.get_mut(&host) {
                    down.last = Some(DialFailure::NotLinked);
                }
            }
        }
        changed(&core);
    }
}

/// A linked host opened a connection to this one on `server`.
pub(crate) async fn serve(
    core: Arc<Core>,
    server: Arc<crate::server::registry::ServerContext>,
    connection: Connection,
) {
    let host = connection.remote_id().to_string();
    if server.remote.link(&host).is_some() {
        if server.remote.tailnet_only() {
            if let Err(reason) =
                (core.remote_above().tailscale_check_peer)(core.clone(), connection.clone()).await
            {
                eprintln!(
                    "sikemux core: refused tailnet-only host link from {}: {reason}",
                    host.get(..8).unwrap_or(&host)
                );
                connection.close(link::NOT_LINKED.into(), reason.as_bytes());
                return;
            }
        }
        adopt_on(&core, &host, connection, Some(server.server_id.as_str()));
        return;
    }
    join::answer(core, server, connection).await;
}

/// The person here removed the link with `host`: the other host hears of it
/// if it can, and the agents working across the link are let go.
pub(crate) fn unlink(core: &Core, host: &str) {
    let connection = {
        let mut state = core.hosts().state.locked();
        state.connection_servers.remove(host);
        state.connections.remove(host)
    };
    unlinked(core, host, "the person removed the link");
    if let Some(connection) = connection {
        sikemux_base::runtime::spawn_task(async move {
            let _ = link::ask(
                &connection,
                "unlink",
                Value::Null,
                None,
                Duration::from_secs(5),
                None,
            )
            .await;
            connection.close(link::NOT_LINKED.into(), b"unlinked");
        });
    }
}

/// `host` is no longer linked with this one, for the reason `why`: what
/// waits for it is dropped, and the leads of workers there are told.
pub(crate) fn unlinked(core: &Core, host: &str, why: &str) {
    core.hosts().outbox.forget(host);
    core.hosts().receipts.forget(host);
    core.hosts().copies.forget(host);
    core.hosts().machines.forget(host);
    core.tailscale().forget_host(core, host);
    core.hosts().browser_tunnels.forget(host);
    core.hosts().browser_routes.forget_host(host);
    let connection = {
        let mut state = core.hosts().state.locked();
        state.down.remove(host);
        state.last_heard.remove(host);
        state.connection_servers.remove(host);
        state.connections.remove(host)
    };
    if let Some(connection) = connection {
        connection.close(link::NOT_LINKED.into(), b"unlinked");
    }
    route::host_gone(core, host, why);
    changed(core);
}

/// Remote access went off on `halted_server_id`: evict any cached connection bound to that
/// server's endpoint (even when another active server still links `host`, so the next dial
/// fails over cleanly to the remaining server's endpoint).
pub(crate) fn halt_host(core: &Core, host: &str, halted_server_id: &str) {
    let active_elsewhere = core.servers().list().into_iter().any(|other| {
        other.server_id.as_str() != halted_server_id
            && other.remote.endpoint().is_some()
            && other.remote.link(host).is_some()
    });
    let (evicted, connection) = {
        let mut state = core.hosts().state.locked();
        let belongs_to_halted = state
            .connection_servers
            .get(host)
            .is_none_or(|server_id| server_id == halted_server_id);
        if !active_elsewhere || belongs_to_halted {
            state.down.remove(host);
            state.dialing.remove(host);
            state.connection_servers.remove(host);
            (true, state.connections.remove(host))
        } else {
            (false, None)
        }
    };
    if evicted {
        core.hosts().browser_tunnels.forget(host);
        core.hosts().browser_routes.forget_host(host);
    }
    if let Some(connection) = connection {
        connection.close(0u32.into(), b"remote access is off");
    }
    if evicted && active_elsewhere {
        core.hosts().wake.now();
    }
}

/// Remote access went off: every link connection closes with it.
pub(crate) fn halt(core: &Core) {
    core.hosts().browser_tunnels.close_all();
    core.hosts().browser_routes.forget_remote();
    let connections: Vec<Connection> = {
        let mut state = core.hosts().state.locked();
        state.connection_servers.clear();
        state
            .connections
            .drain()
            .map(|(_, connection)| connection)
            .collect()
    };
    for connection in connections {
        connection.close(0u32.into(), b"remote access is off");
    }
}

/// What the link views and the agents shown with their hosts depend on
/// changed.
fn changed(core: &Core) {
    remote::announce(core);
    core.changed(What::View);
}

/// Tries hosts out of reach again while something waits for them or agents
/// work across the link, and tells leads when a host stays out of reach.
pub(crate) fn settle(core: &Arc<Core>) {
    let links = all_links(core);
    let linked: Vec<String> = links.iter().map(|link| link.id.clone()).collect();
    core.hosts().outbox.keep_only(&linked);
    if core
        .servers()
        .list()
        .into_iter()
        .all(|server| server.remote.endpoint().is_none())
    {
        let mut state = core.hosts().state.locked();
        state.down.clear();
        state.dialing.clear();
        return;
    }
    let now = epoch_ms();
    let mut next = None;
    let mut redial = Vec::new();
    let window = core.window().is_open();
    let listed = core.hosts().listed.load(Ordering::Acquire);
    // Read sibling locks before taking `hosts.state` so it stays a leaf lock and cannot deadlock
    // against `copies::home_by`.
    let link_needs: Vec<(bool, bool, bool)> = links
        .iter()
        .map(|link| {
            let has_team = core.hosts().team.has_host(&link.id);
            let needed = core.hosts().outbox.has(&link.id) || has_team || listed;
            let for_copies = window
                && (core.hosts().copies.holds(&link.id)
                    || !core.hosts().copies.heard_from(&link.id));
            (has_team, needed, for_copies)
        })
        .collect();
    let mut tell = Vec::new();
    let connected: Vec<String>;
    {
        let mut state = core.hosts().state.locked();
        state
            .connections
            .retain(|_, conn| conn.close_reason().is_none());
        state.down.retain(|host, _| linked.contains(host));
        state
            .held
            .retain(|(host, _), until| linked.contains(host) && *until > now);
        next = (state.held.values()).fold(next, |next, until| sooner(next, Some(*until)));
        connected = state.connections.keys().cloned().collect();
        for (link, &(has_team, needed, for_copies)) in links.iter().zip(&link_needs) {
            if !(needed || for_copies)
                || state.connections.contains_key(&link.id)
                || state.dialing.contains(&link.id)
            {
                continue;
            }
            let down = state.down.entry(link.id.clone()).or_insert(Down {
                since: now,
                retry_at: now,
                failures: 0,
                flap_until: None,
                last: None,
                told: false,
            });
            if down.last == Some(DialFailure::NotLinked) {
                continue;
            }
            if !down.told && has_team {
                if now >= down.since + OUT_OF_REACH_MS {
                    down.told = true;
                    tell.push(link.id.clone());
                } else {
                    next = sooner(next, Some(down.since + OUT_OF_REACH_MS));
                }
            }
            if down.retry_at <= now {
                let in_flap = down.flap_until.is_some_and(|until| now < until);
                state.dialing.insert(link.id.clone());
                let backoff = if in_flap {
                    FLAP_REDIAL
                } else if needed {
                    AWAY_REDIAL
                } else {
                    REDIAL_FOR_COPIES
                };
                redial.push((link.clone(), backoff));
            } else {
                next = sooner(next, Some(down.retry_at));
            }
        }
    }
    let flushes: Vec<String> = connected
        .into_iter()
        .filter(|host| core.hosts().outbox.has(host))
        .collect();
    for (link, backoff) in redial {
        let core = core.clone();
        sikemux_base::runtime::spawn_task(async move {
            let dialed = dial(&core, &link.id, &link.addresses).await;
            let first_failure = {
                let mut state = core.hosts().state.locked();
                state.dialing.remove(&link.id);
                match (&dialed, state.down.get_mut(&link.id)) {
                    (Err(error), Some(down)) => {
                        down.last = Some(error.failure);
                        down.failures = down.failures.saturating_add(1);
                        down.retry_at =
                            epoch_ms() + backoff.after(down.failures).as_millis() as u64;
                        down.failures == 1
                    }
                    _ => false,
                }
            };
            match dialed {
                Ok((connection, server_id)) => {
                    adopt_on(&core, &link.id, connection, Some(&server_id));
                }
                Err(_) => {
                    core.changed(What::Read(Topic::Hosts));
                    if first_failure {
                        core.changed(What::View);
                    }
                    core.hosts().wake.now();
                }
            }
        });
    }
    for host in flushes {
        flush(core, &host);
    }
    for host in tell {
        route::out_of_reach(core, &host);
    }
    if let Some(next) = next {
        core.hosts().wake.at(next);
    }
}

pub(crate) async fn freeze_peer(
    core: &Arc<Core>,
    host: &str,
    params: super::swarm_safety::HostFreezeParams,
    wait: Duration,
) -> Result<Value, String> {
    let payload = calls::params_of::<calls::FreezeSwarm>(&params);
    tokio::time::timeout(
        wait,
        ask(core, host, calls::FreezeSwarm::METHOD, payload, None, wait),
    )
    .await
    .map_err(|_| "Timed out waiting for linked host to freeze".to_owned())?
    .map_err(|error| error.to_string())
}

pub(crate) async fn unfreeze_peer(
    core: &Arc<Core>,
    host: &str,
    params: super::swarm_safety::HostUnfreezeParams,
    wait: Duration,
) -> Result<Value, String> {
    let payload = calls::params_of::<calls::UnfreezeSwarm>(&params);
    tokio::time::timeout(
        wait,
        ask(
            core,
            host,
            calls::UnfreezeSwarm::METHOD,
            payload,
            None,
            wait,
        ),
    )
    .await
    .map_err(|_| "Timed out waiting for linked host to unfreeze".to_owned())?
    .map_err(|error| error.to_string())
}

/// The JSON a host answers a link ask with, from a core result.
fn answered<T: Serialize>(result: CoreResult<T>) -> link::Answer {
    result
        .map_err(|error| error.to_string())
        .and_then(|value| serde_json::to_value(value).map_err(|error| error.to_string()))
}

/// What this host tells a host it links with about itself.
fn introduction(core: &Core) -> Value {
    let mut info = json!({
        "name": super::host::info().name,
        "platform": super::host::PLATFORM,
        "kind": super::host::kind(),
        "addresses": own_addresses(core),
    });
    if let Some(tailnet_id) = core.tailscale().own_node_id() {
        if let Some(fields) = info.as_object_mut() {
            fields.insert("tailnetId".into(), tailnet_id.into());
        }
    }
    info
}

pub(crate) fn server_for_link(
    core: &Core,
    host: &str,
) -> Option<Arc<crate::server::registry::ServerContext>> {
    let mut fallback = None;
    for server in core.servers().list() {
        if server.remote.link(host).is_some() {
            if server.remote.endpoint().is_some() {
                return Some(server);
            }
            if fallback.is_none() {
                fallback = Some(server);
            }
        }
    }
    fallback
}

fn not_linked(core: &Core, host: &str) -> CoreError {
    CoreError::from(format!(
        "{} is not linked with this host",
        name_of(core, host)
    ))
}

impl crate::server::part::Part for Hosts {
    fn start(&self, core: &Arc<Core>) -> Vec<tokio::task::JoinHandle<()>> {
        use crate::server::part::{on_wake, on_wake_debounced_on_lane};
        vec![
            on_wake(core, |core| &core.hosts().wake, settle),
            on_wake(core, |core| &core.hosts().relink, account::relink),
            on_wake_debounced_on_lane(
                core,
                |core| &core.hosts().copies.wake,
                Duration::from_millis(500),
                sikemux_process::lanes::Lane::Git,
                "hosts.copies.share",
                copies::share,
            ),
            on_wake(core, |core| &core.hosts().rows, route::tell_rows_soon),
            sikemux_base::runtime::spawn_task(machine::refresh_loop(core.clone())),
            sikemux_base::runtime::spawn_task(mirror::gc_loop(core.clone())),
        ]
    }
}

#[cfg(test)]
pub(crate) async fn loopback_link_endpoint() -> iroh::Endpoint {
    iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .clear_ip_transports()
        .bind_addr("127.0.0.1:0")
        .expect("loopback link addr")
        .alpns(vec![LINK_ALPN.to_vec()])
        .bind()
        .await
        .expect("loopback link endpoint")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::ServerCore;

    fn link(id: &str, name: &str) -> StoredLink {
        StoredLink {
            id: id.to_owned(),
            name: name.to_owned(),
            platform: "macos".to_owned(),
            kind: None,
            addresses: Vec::new(),
            linked_at: 0,
            last_seen: None,
        }
    }

    #[test]
    fn device_connected_matches_host_app_by_name_and_ignores_unrelated_phone() {
        let links = vec![link("sanctum-key", "sanctum"), link("nexus-key", "nexus")];
        assert_eq!(
            linked_hosts_for_device(&links, Some("Sikemux on sanctum"), Some("macos")),
            vec!["sanctum-key"]
        );
        assert_eq!(
            linked_hosts_for_device(&links, Some("Kishore's iPhone"), Some("ios")),
            Vec::<String>::new()
        );
        assert_eq!(
            linked_hosts_for_device(&links, Some("Sikemux"), Some("macos")),
            vec!["sanctum-key", "nexus-key"]
        );
    }

    #[test]
    fn retry_host_now_clears_away_backoff_but_keeps_not_linked() {
        let hosts = Hosts::new(None);
        {
            let mut state = hosts.state.locked();
            state.down.insert(
                "sanctum".to_owned(),
                Down {
                    since: 100,
                    retry_at: u64::MAX,
                    failures: 7,
                    flap_until: None,
                    last: Some(DialFailure::NoAnswer),
                    told: true,
                },
            );
            state.down.insert(
                "unlinked".to_owned(),
                Down {
                    since: 100,
                    retry_at: u64::MAX,
                    failures: 3,
                    flap_until: None,
                    last: Some(DialFailure::NotLinked),
                    told: false,
                },
            );
        }

        hosts.retry_host_now("sanctum");
        hosts.retry_host_now("unlinked");

        let state = hosts.state.locked();
        let sanctum = state.down.get("sanctum").expect("sanctum down entry");
        assert_eq!(sanctum.retry_at, 0);
        assert_eq!(sanctum.failures, 0);

        let unlinked = state.down.get("unlinked").expect("unlinked down entry");
        assert_eq!(unlinked.retry_at, u64::MAX);
        assert_eq!(unlinked.failures, 3);
    }

    #[test]
    fn prioritize_addresses_keeps_tailnet_first_across_truncation() {
        let mut addrs: Vec<SocketAddr> = (1..=10)
            .map(|i| format!("192.168.1.{i}:4100").parse().unwrap())
            .collect();
        addrs.push("127.0.0.1:4100".parse().unwrap());
        addrs.push("[fd7a:115c:a1e0::42]:4101".parse().unwrap());
        addrs.push("100.64.5.10:4100".parse().unwrap());

        let ordered = prioritize_addresses(addrs, &[]);
        assert_eq!(ordered.len(), MAX_ADDRESSES);
        assert_eq!(ordered[0], "100.64.5.10:4100");
        assert_eq!(ordered[1], "[fd7a:115c:a1e0::42]:4101");
        assert!(!ordered.contains(&"127.0.0.1:4100".to_owned()));
    }

    #[test]
    fn synthesize_and_remember_host_addresses_persists_tailnet_routes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let core = Core::new(
            sikemux_wire::protocol::BuildIdentity::default(),
            Some(dir.path()),
        )
        .expect("core");
        let peer_id = iroh::SecretKey::generate().public().to_string();
        core.servers()
            .primary()
            .remote
            .inner
            .locked()
            .stored
            .enabled = true;
        core.servers()
            .primary()
            .remote
            .add_link(
                StoredLink {
                    id: peer_id.clone(),
                    name: "build-box".into(),
                    platform: "linux".into(),
                    kind: None,
                    linked_at: 1,
                    last_seen: Some(1),
                    addresses: vec!["192.168.1.50:41234".into()],
                },
                crate::server::remote::AdmittedBy::ThisHost,
            )
            .expect("add link");
        let status = serde_json::json!({
            "BackendState": "Running",
            "Self": {
                "ID": "nSelf",
                "UserID": 100,
                "TailscaleIPs": ["100.64.0.1"]
            },
            "Peer": {
                "k1": {
                    "ID": "nPeerLinux",
                    "HostName": "build-box",
                    "DNSName": "build-box.tail1234.ts.net.",
                    "OS": "linux",
                    "Online": true,
                    "TailscaleIPs": ["100.64.9.2", "fd7a:115c:a1e0::9"]
                }
            }
        });
        core.tailscale().apply_snapshot(
            &core,
            crate::server::tailscale::status::parse_status(status.to_string().as_bytes())
                .expect("parse"),
        );
        core.tailscale()
            .note_host_tailnet_id(&core, &peer_id, Some("nPeerLinux".into()), false);

        remember_host_addresses(
            &core,
            &peer_id,
            &["192.168.1.50:41234".into(), "[fe80::1]:41235".into()],
            None,
        );
        let saved = core
            .servers()
            .primary()
            .remote
            .link(&peer_id)
            .expect("link")
            .addresses;
        assert_eq!(saved[0], "100.64.9.2:41234");
        assert_eq!(saved[1], "[fd7a:115c:a1e0::9]:41235");
        assert!(saved.contains(&"192.168.1.50:41234".to_owned()));
    }

    #[test]
    fn addr_of_on_filters_relays_and_non_tailnet_ips_when_tailnet_only() {
        let remote = crate::server::remote::Remote::default();
        remote.inner.locked().relays = vec![sikemux_wire::accounts::protocol::Relay {
            url: "https://relay.sikemux.com/".into(),
            region: "test".into(),
            quic_port: None,
        }];
        let peer_id = iroh::SecretKey::generate().public().to_string();
        let addrs = vec![
            "192.168.1.50:41234".into(),
            "100.64.9.2:41234".into(),
            "[fd7a:115c:a1e0::9]:41235".into(),
            "198.51.100.7:41234".into(),
        ];

        let open = addr_of_on(&remote, &peer_id, &addrs).expect("open addr");
        assert!(open.relay_urls().next().is_some());
        assert_eq!(open.ip_addrs().count(), 4);

        remote.inner.locked().stored.tailnet_only = true;
        let locked = addr_of_on(&remote, &peer_id, &addrs).expect("locked addr");
        assert_eq!(locked.relay_urls().count(), 0);
        let ips: Vec<SocketAddr> = locked.ip_addrs().copied().collect();
        assert_eq!(
            ips,
            vec![
                "100.64.9.2:41234".parse::<SocketAddr>().unwrap(),
                "[fd7a:115c:a1e0::9]:41235".parse::<SocketAddr>().unwrap(),
            ]
        );
    }

    #[test]
    fn classify_path_distinguishes_tailscale_direct_and_relayed() {
        let v4_ts: IpAddr = "100.64.1.2".parse().unwrap();
        let v6_ts: IpAddr = "fd7a:115c:a1e0::7".parse().unwrap();
        let lan: IpAddr = "192.168.1.20".parse().unwrap();
        let custom_peer: IpAddr = "10.0.0.5".parse().unwrap();

        assert_eq!(
            classify_path(true, Some(v4_ts), &[]),
            ConnectionPath::Relayed
        );
        assert_eq!(
            classify_path(false, Some(v4_ts), &[]),
            ConnectionPath::Tailscale
        );
        assert_eq!(
            classify_path(false, Some(v6_ts), &[]),
            ConnectionPath::Tailscale
        );
        assert_eq!(
            classify_path(false, Some(custom_peer), &[custom_peer]),
            ConnectionPath::Tailscale
        );
        assert_eq!(classify_path(false, Some(lan), &[]), ConnectionPath::Direct);
        assert_eq!(classify_path(false, None, &[]), ConnectionPath::Relayed);
    }

    #[test]
    fn should_redial_after_error_retries_cached_closed_idempotent_calls_once() {
        assert!(should_redial_after_error(
            true,
            false,
            "close",
            None,
            &Failed::Unreachable("connection lost".into()),
        ));
        assert!(should_redial_after_error(
            true,
            true,
            "close",
            None,
            &Failed::Unknown("connection lost".into()),
        ));
        assert!(should_redial_after_error(
            true,
            false,
            "spawn",
            Some("call-id-123"),
            &Failed::Unknown("connection lost".into()),
        ));
        assert!(
            !should_redial_after_error(
                true,
                true,
                "spawn",
                None,
                &Failed::Unknown("connection lost".into()),
            ),
            "non-idempotent ask without call id must not redial on Unknown"
        );
        assert!(
            !should_redial_after_error(
                false,
                true,
                "close",
                None,
                &Failed::Unreachable("connection lost".into()),
            ),
            "freshly dialed connection must not trigger a second redial"
        );
        assert!(!should_redial_after_error(
            true,
            true,
            "close",
            Some("call-id-123"),
            &Failed::Refused("denied".into()),
        ));
        assert!(!should_redial_after_error(
            true,
            true,
            "close",
            Some("call-id-123"),
            &Failed::NotLinked("unlinked".into()),
        ));
    }

    #[tokio::test]
    async fn dual_linked_host_failover_and_ee_address_and_device_wake() {
        use crate::server::remote;
        use sikemux_process::sync::Locked;
        use sikemux_wire::protocol::{BuildIdentity, DeviceAccess, DeviceInfo};

        let dir = tempfile::tempdir().expect("tempdir");
        let core = Core::new(BuildIdentity::default(), Some(dir.path())).expect("core");
        let cloud = core.servers().primary();
        let ee_entry = sikemux_remote::server::registry::ServerEntry::from_origin(
            "https://ee-failover.acme.internal",
            None,
            None,
            false,
        )
        .expect("ee entry");
        let ee = core
            .servers()
            .add_or_update(ee_entry, false)
            .expect("add ee server");

        let peer_ep = loopback_link_endpoint().await;
        let shared_host = peer_ep.id().to_string();
        let ee_only_host = iroh::SecretKey::from_bytes(&[73u8; 32])
            .public()
            .to_string();

        for (server, key_byte, owner) in [(&cloud, 71u8, "cloud-owner"), (&ee, 72u8, "ee-owner")] {
            let mut inner = server.remote.inner.locked();
            inner.direct_only = true;
            inner.secret = Some(iroh::SecretKey::from_bytes(&[key_byte; 32]));
            inner.stored.owner = Some(owner.into());
            inner.stored.enabled = true;
        }
        cloud
            .remote
            .add_link(
                link(&shared_host, "shared-peer"),
                remote::AdmittedBy::Ticket,
            )
            .expect("cloud link");
        ee.remote
            .add_link(
                link(&shared_host, "shared-peer"),
                remote::AdmittedBy::Ticket,
            )
            .expect("ee shared link");
        ee.remote
            .add_link(link(&ee_only_host, "ee-box"), remote::AdmittedBy::Ticket)
            .expect("ee-only link");

        // Start listeners on both Cloud and EE.
        remote::listen_on(&core, &cloud)
            .await
            .expect("listen cloud");
        remote::listen_on(&core, &ee).await.expect("listen ee");

        // Open a real loopback QUIC connection from Cloud's endpoint to peer_ep and adopt it as
        // belonging to Cloud.
        let cloud_ep = cloud.remote.endpoint().expect("cloud endpoint");
        let peer_addr = peer_ep.addr();
        let accept_task = tokio::spawn({
            let peer_ep = peer_ep.clone();
            async move {
                let incoming = peer_ep.accept().await.expect("incoming");
                incoming.await.expect("accept conn")
            }
        });
        let conn = cloud_ep
            .connect(peer_addr, LINK_ALPN)
            .await
            .expect("connect peer");
        let _accepted = accept_task.await.expect("peer accepted");
        adopt_on(&core, &shared_host, conn, Some(cloud.server_id.as_str()));
        assert!(core.hosts().is_connected(&shared_host));

        // Halting Cloud must evict the cached connection bound to Cloud's endpoint AND
        // server_for_link must fail over to EE (which is still listening).
        let halted_cloud_ep = remote::halt_on(&core, &cloud);
        assert!(
            !core.hosts().is_connected(&shared_host),
            "cached connection on halted server must be evicted even when dual-linked"
        );
        let selected = server_for_link(&core, &shared_host).expect("selected server");
        assert_eq!(
            selected.server_id, ee.server_id,
            "server_for_link must prefer the remaining listening server instead of halted primary"
        );

        // P2-1: own_addresses still reports EE's listening addresses when Cloud is halted.
        assert!(
            !own_addresses(&core).is_empty(),
            "own_addresses must include active non-primary server endpoints"
        );

        // P2-1: remember_host_addresses persists direct addresses onto EE-linked hosts.
        remember_host_addresses(&core, &ee_only_host, &["10.20.30.40:9000".into()], None);
        let saved_addrs = ee
            .remote
            .link(&ee_only_host)
            .expect("ee-only link present")
            .addresses;
        assert!(
            saved_addrs.iter().any(|addr| addr == "10.20.30.40:9000"),
            "remember_host_addresses must persist to EE server links, got: {saved_addrs:?}"
        );

        // P2-1: EE desktop device connect wakes EE-linked host out of away backoff.
        let ee_desktop_id = "desktop-ee-box";
        ee.remote
            .add_device(
                DeviceInfo {
                    id: ee_desktop_id.into(),
                    name: "Sikemux on ee-box".into(),
                    platform: "linux".into(),
                    access: DeviceAccess::Full,
                    paired_at: 1,
                    last_seen: Some(1),
                    via: None,
                },
                Some("ee-owner".into()),
                remote::AdmittedBy::Ticket,
            )
            .expect("pair ee desktop");
        core.hosts().state.locked().down.insert(
            ee_only_host.clone(),
            Down {
                since: 100,
                retry_at: u64::MAX,
                failures: 5,
                flap_until: None,
                last: Some(DialFailure::NoAnswer),
                told: true,
            },
        );
        device_connected(&core, ee_desktop_id);
        {
            let down = core.hosts().state.locked();
            let entry = down.down.get(&ee_only_host).expect("down entry");
            assert_eq!(entry.retry_at, 0);
            assert_eq!(entry.failures, 0);
        }

        let halted_ee_ep = remote::halt_on(&core, &ee);
        if let Some(ep) = halted_cloud_ep {
            ep.close().await;
        }
        if let Some(ep) = halted_ee_ep {
            ep.close().await;
        }
        peer_ep.close().await;
    }
}
