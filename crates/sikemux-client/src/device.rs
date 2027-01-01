//! A device on the network, known by its key: the phone, or the desktop app
//! reaching hosts other than its own. It joins hosts with tickets from the
//! account and opens sessions with the hosts that let it in.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use iroh::address_lookup::MemoryLookup;
use iroh::endpoint::{presets, Connection};
use iroh::{Endpoint, EndpointAddr, PublicKey, RelayMode, RelayUrl, SecretKey, TransportAddr};
use serde::{Deserialize, Serialize};
use sikemux_wire::accounts::protocol::Relay;
use sikemux_wire::protocol::{CallId, Event, StreamId, WindowCall};

use crate::accounts::config::ServerId;
use crate::accounts::network;
use crate::client::{ClientError, CoreClient, EventSink};
use crate::join::{JoinError, JoinHello, JoinReply};
use crate::lan;
use crate::remote;

/// Long enough to find a host through a relay on a slow network; past it the
/// host shows as unreachable and the caller tries again.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// If a dial stalls past this with no live sessions or joins on the endpoint,
/// the device renews the endpoint and tries again from a fresh socket.
const REDIAL_TIMEOUT: Duration = Duration::from_secs(6);
/// Minimum interval between automatic endpoint renewals so multiple dead hosts
/// cannot thrash binds back-to-back.
const MIN_RENEW_GAP: Duration = Duration::from_secs(10);
/// Cap how long callers wait for an old endpoint to close; the close task itself
/// keeps running in the background so iroh still finishes tearing down its relay actor.
const CLOSE_TIMEOUT: Duration = Duration::from_millis(200);
/// Maximum direct addresses remembered per host across endpoint renewals and restarts.
const MAX_DIRECT_ADDRS: usize = 8;
/// Maximum hosts kept in the persisted direct address cache.
const MAX_DIRECT_HOSTS: usize = 64;
const DIRECT_CACHE_VERSION: u32 = 1;
const LAN_PROBE_COLD: Duration = Duration::from_millis(60);
const LAN_PROBE_WARM: Duration = Duration::from_millis(120);

#[derive(Default)]
struct ServerDirectCache {
    entries: HashMap<PublicKey, Vec<SocketAddr>>,
    order: Vec<PublicKey>,
    path: Option<PathBuf>,
}

#[derive(Default)]
struct DirectCacheState {
    by_server: HashMap<ServerId, ServerDirectCache>,
}

#[derive(Serialize, Deserialize)]
struct StoredDirectCache {
    version: u32,
    hosts: Vec<(String, Vec<SocketAddr>)>,
}

static DIRECT_SAVE_PENDING: AtomicBool = AtomicBool::new(false);

/// Process-wide cache of last-seen direct IP addresses per `(ServerId, PublicKey)`,
/// optionally persisted to disk per server so peer addresses never leak across servers.
fn direct_cache() -> &'static Mutex<DirectCacheState> {
    static CACHE: OnceLock<Mutex<DirectCacheState>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(DirectCacheState::default()))
}

struct Online {
    endpoint: Endpoint,
    lookup: MemoryLookup,
    relays: Vec<Relay>,
    generation: u64,
    reached: HashSet<PublicKey>,
    /// Live sessions currently open on `endpoint`, keyed by `Connection::stable_id` so
    /// closing can release synchronously without holding strong `Connection` handles.
    open_connections: HashSet<usize>,
    /// In-flight join handshakes waiting for host approval on `endpoint`.
    joins_in_flight: usize,
    /// Last time automatic renewal replaced the endpoint.
    last_renewed: Option<Instant>,
    /// Taken off the network; it comes back only as a new device.
    closed: bool,
}

impl Online {
    fn has_live_work(&self) -> bool {
        !self.open_connections.is_empty() || self.joins_in_flight > 0
    }
}

struct JoinGuard {
    online: Arc<Mutex<Online>>,
    generation: u64,
}

impl JoinGuard {
    fn enter(online: &Arc<Mutex<Online>>, generation: u64) -> Self {
        {
            let mut guard = lock_online(online);
            if guard.generation == generation {
                guard.joins_in_flight += 1;
            }
        }
        Self {
            online: online.clone(),
            generation,
        }
    }
}

impl Drop for JoinGuard {
    fn drop(&mut self) {
        let mut guard = lock_online(&self.online);
        if guard.generation == self.generation {
            guard.joins_in_flight = guard.joins_in_flight.saturating_sub(1);
        }
    }
}

struct TrackedSink {
    inner: Arc<dyn EventSink>,
    online: Arc<Mutex<Online>>,
    generation: u64,
    stable_id: Mutex<Option<usize>>,
    released: AtomicBool,
    closed_notify: Arc<tokio::sync::Notify>,
}

impl TrackedSink {
    fn track(&self, id: usize) {
        if let Ok(mut slot) = self.stable_id.lock() {
            *slot = Some(id);
        }
        self.released.store(false, Ordering::Release);
    }

    fn release(&self) {
        if self.released.swap(true, Ordering::AcqRel) {
            return;
        }
        let id = self.stable_id.lock().ok().and_then(|mut slot| slot.take());
        if let Some(id) = id {
            let mut guard = lock_online(&self.online);
            if guard.generation == self.generation {
                guard.open_connections.remove(&id);
            }
        }
        self.closed_notify.notify_waiters();
    }
}

impl EventSink for TrackedSink {
    fn grid(&self, stream: StreamId, frame: &[u8]) {
        self.inner.grid(stream, frame);
    }

    fn event(&self, event: Event) {
        self.inner.event(event);
    }

    fn device_view(&self, view_json: &str) {
        self.inner.device_view(view_json);
    }

    fn chat_event(&self, agent_id: &str, seq: u64, changes_json: &str) -> bool {
        self.inner.chat_event(agent_id, seq, changes_json)
    }

    fn window_call(&self, call_id: CallId, call: WindowCall) {
        self.inner.window_call(call_id, call);
    }

    fn closed(&self) {
        self.release();
        self.inner.closed();
    }
}

impl Drop for TrackedSink {
    fn drop(&mut self) {
        self.release();
    }
}

fn lock_online(online: &Mutex<Online>) -> std::sync::MutexGuard<'_, Online> {
    online
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Closes `endpoint` in a detached task that runs to completion, while only
/// waiting up to `CLOSE_TIMEOUT` before letting the caller move on.
async fn close_bounded(endpoint: Endpoint) {
    let task = tokio::spawn(async move {
        endpoint.close().await;
    });
    let _ = tokio::time::timeout(CLOSE_TIMEOUT, task).await;
}

pub struct Device {
    server_id: ServerId,
    key: SecretKey,
    online: Arc<Mutex<Online>>,
    renewing: tokio::sync::Mutex<()>,
}

/// The relays to use for Cloud / legacy callers, or the built-in one when none
/// of `relays` is usable. Never iroh's public relays: no host listens there.
pub fn usable(relays: Vec<Relay>) -> Vec<Relay> {
    network::usable_relays_for_server(&ServerId::cloud(), relays)
}

/// The relays to use for `server_id`. Non-Cloud servers NEVER fall back to
/// `DEFAULT_RELAY` (structural zero-egress guarantee).
pub fn usable_for_server(server_id: &ServerId, relays: Vec<Relay>) -> Vec<Relay> {
    network::usable_relays_for_server(server_id, relays)
}

/// A host listens on one of the relays, so the device offers iroh all of them.
pub fn host_addr(host: PublicKey, relays: &[Relay]) -> EndpointAddr {
    relays
        .iter()
        .filter_map(|relay| relay.url.parse::<RelayUrl>().ok())
        .fold(EndpointAddr::new(host), EndpointAddr::with_relay_url)
}

/// A device finds a host through the relay the host listens on and never
/// publishes its own addresses: no host dials a device.
async fn bind(
    key: SecretKey,
    relays: &[Relay],
    lookup: MemoryLookup,
) -> Result<Endpoint, ClientError> {
    Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Custom(network::relay_map(relays)))
        .address_lookup(lookup)
        .secret_key(key)
        .bind()
        .await
        .map_err(|error| ClientError::Handshake(error.to_string()))
}

/// This device's signature, in hex, over the text that registers it with the
/// account `user_id`, for the accounts server's challenge `nonce`.
pub fn sign_registration(
    key: &SecretKey,
    nonce: &str,
    user_id: &str,
) -> Result<String, &'static str> {
    crate::accounts::check_registration(nonce, user_id)?;
    let message = crate::accounts::registration_message(nonce, user_id, &key.public().to_string());
    Ok(hex::encode(key.sign(message.as_bytes()).to_bytes()))
}

/// Why a dial failed: `Stalled` means a fresh endpoint may reach the host.
enum Dial {
    Final(ClientError),
    Stalled(ClientError),
}

impl Dial {
    fn error(self) -> ClientError {
        match self {
            Dial::Final(error) | Dial::Stalled(error) => error,
        }
    }
}

impl Device {
    /// Comes online as `key` on Sikemux Cloud, reaching hosts through `relays`, best first.
    pub async fn bind(key: SecretKey, relays: Vec<Relay>) -> Result<Self, ClientError> {
        Self::bind_for_server(ServerId::cloud(), key, relays).await
    }

    /// Comes online as `key` bound strictly to `server_id`'s relays and direct-address cache.
    /// Non-Cloud servers refuse to bind if no usable private relay is configured.
    pub async fn bind_for_server(
        server_id: ServerId,
        key: SecretKey,
        relays: Vec<Relay>,
    ) -> Result<Self, ClientError> {
        let relays = usable_for_server(&server_id, relays);
        if !server_id.is_cloud() && relays.is_empty() {
            return Err(ClientError::Handshake(
                "no usable relays configured for self-hosted server".into(),
            ));
        }
        let lookup = seeded_lookup_for(&server_id);
        let endpoint = bind(key.clone(), &relays, lookup.clone()).await?;
        Ok(Self::on_endpoint_with_lookup(
            server_id, key, endpoint, lookup, relays,
        ))
    }

    /// A device on an endpoint already bound, such as one on loopback only.
    pub fn on_endpoint(key: SecretKey, endpoint: Endpoint, relays: Vec<Relay>) -> Self {
        Self::on_endpoint_with_lookup(
            ServerId::cloud(),
            key,
            endpoint,
            MemoryLookup::new(),
            relays,
        )
    }

    pub fn on_endpoint_for_server(
        server_id: ServerId,
        key: SecretKey,
        endpoint: Endpoint,
        relays: Vec<Relay>,
    ) -> Self {
        Self::on_endpoint_with_lookup(server_id, key, endpoint, MemoryLookup::new(), relays)
    }

    fn on_endpoint_with_lookup(
        server_id: ServerId,
        key: SecretKey,
        endpoint: Endpoint,
        lookup: MemoryLookup,
        relays: Vec<Relay>,
    ) -> Self {
        Self {
            server_id,
            key,
            online: Arc::new(Mutex::new(Online {
                endpoint,
                lookup,
                relays,
                generation: 0,
                reached: HashSet::new(),
                open_connections: HashSet::new(),
                joins_in_flight: 0,
                last_renewed: None,
                closed: false,
            })),
            renewing: tokio::sync::Mutex::new(()),
        }
    }

    pub fn server_id(&self) -> &ServerId {
        &self.server_id
    }

    /// The key hosts and the accounts server know this device by.
    pub fn id(&self) -> String {
        self.key.public().to_string()
    }

    /// This device's signature over the text that registers it with the
    /// account `user_id`, for the accounts server's challenge `nonce`.
    pub fn sign_registration(&self, nonce: &str, user_id: &str) -> Result<String, &'static str> {
        sign_registration(&self.key, nonce, user_id)
    }

    /// Where `host` is found: every relay this device is on plus any direct IP
    /// addresses last seen for that host on this server, so reconnects race direct and relay at once.
    pub fn addr(&self, host: PublicKey) -> EndpointAddr {
        let mut addr = {
            let online = self.lock();
            host_addr(host, &online.relays)
        };
        for ip in remembered_direct_for(&self.server_id, host) {
            addr = addr.with_ip_addr(ip);
        }
        addr
    }

    /// Hands the host the ticket names the hello, and waits while the person
    /// there decides. An allowed device is paired with the host.
    pub async fn join(&self, host: PublicKey, hello: &JoinHello) -> Result<JoinReply, JoinError> {
        self.join_at(self.addr(host), hello).await
    }

    /// Like [`Self::join`], at an address known some other way.
    pub async fn join_at(
        &self,
        addr: EndpointAddr,
        hello: &JoinHello,
    ) -> Result<JoinReply, JoinError> {
        let (endpoint, generation) = self
            .endpoint()
            .map_err(|error| JoinError::Connection(error.to_string()))?;
        let _guard = JoinGuard::enter(&self.online, generation);
        crate::join::join(&endpoint, addr, hello).await
    }

    /// Opens a session with a host this device paired with. Closing the
    /// connection ends the session at once.
    ///
    /// When no other host has a live session or in-flight join on this endpoint,
    /// a stalled dial renews the endpoint and retries from a fresh socket so a
    /// stale or Doze-reclaimed bind recovers quickly without cutting live hosts.
    pub async fn connect(
        &self,
        host: PublicKey,
        sink: Arc<dyn EventSink>,
    ) -> Result<(CoreClient, Connection), ClientError> {
        self.connect_to(self.addr(host), sink).await
    }

    /// Like [`Self::connect`], at an address known some other way.
    pub async fn connect_to(
        &self,
        mut addr: EndpointAddr,
        sink: Arc<dyn EventSink>,
    ) -> Result<(CoreClient, Connection), ClientError> {
        let host = addr.id;
        let (endpoint, lookup, generation, has_live) = {
            let online = self.lock();
            if online.closed {
                return Err(ClientError::Offline);
            }
            (
                online.endpoint.clone(),
                online.lookup.clone(),
                online.generation,
                online.has_live_work(),
            )
        };
        if addr.relay_urls().next().is_some() {
            if addr.ip_addrs().next().is_none() {
                let discovered = lan::probe(host, LAN_PROBE_COLD).await;
                if !discovered.is_empty() {
                    remember_direct_for(&self.server_id, host, discovered.iter().copied());
                    seed_lookup_host(&lookup, host, &discovered);
                    for ip in discovered {
                        addr = addr.with_ip_addr(ip);
                    }
                }
            } else {
                let lookup_bg = lookup.clone();
                let server_id = self.server_id.clone();
                tokio::spawn(async move {
                    let discovered = lan::probe(host, LAN_PROBE_WARM).await;
                    if !discovered.is_empty() {
                        remember_direct_for(&server_id, host, discovered.iter().copied());
                        seed_lookup_host(&lookup_bg, host, &discovered);
                    }
                });
            }
        }
        let first_wait = if has_live {
            CONNECT_TIMEOUT
        } else {
            REDIAL_TIMEOUT
        };
        let stalled = match self
            .dial(addr.clone(), endpoint, generation, sink.clone(), first_wait)
            .await
        {
            Ok(opened) => return Ok(opened),
            Err(Dial::Final(error)) => return Err(error),
            Err(Dial::Stalled(error)) => error,
        };
        let (mut endpoint, mut now) = self.endpoint()?;
        if now == generation {
            if has_live {
                return Err(stalled);
            }
            let _ = self.replace_endpoint(Some(generation), false, None).await;
            (endpoint, now) = self.endpoint()?;
        }
        if now == generation {
            return Err(stalled);
        }
        let mut retry_addr = addr;
        for ip in remembered_direct_for(&self.server_id, host) {
            retry_addr = retry_addr.with_ip_addr(ip);
        }
        self.dial(retry_addr, endpoint, now, sink, CONNECT_TIMEOUT)
            .await
            .map_err(Dial::error)
    }

    /// Notifies the underlying endpoint that the OS network changed (required on
    /// Android where native code cannot observe netlink/sysfs route changes).
    pub async fn network_changed(&self) {
        let Ok((endpoint, _)) = self.endpoint() else {
            return;
        };
        endpoint.network_change().await;
    }

    /// Binds a fresh endpoint on the same key using `relays` when provided, swaps
    /// it in, and closes the retired endpoint in the background (waiting up to 200ms),
    /// keeping remembered direct host addresses for the next dial. Refuses to swap if
    /// a live session or join is active on the endpoint.
    pub async fn refresh(&self, relays: Option<Vec<Relay>>) {
        self.replace_endpoint(None, false, relays).await;
    }

    /// Marks `connection` closed synchronously so an immediate `refresh()` does
    /// not race the async reader task's `closed()` callback.
    pub fn note_closed(&self, connection: &Connection) {
        self.lock().open_connections.remove(&connection.stable_id());
    }

    /// Takes the device off the network. Open connections end with it.
    pub async fn close(&self) {
        let endpoint = {
            let mut online = self.lock();
            online.closed = true;
            online.endpoint.clone()
        };
        close_bounded(endpoint).await;
    }

    async fn dial(
        &self,
        addr: EndpointAddr,
        endpoint: Endpoint,
        generation: u64,
        sink: Arc<dyn EventSink>,
        wait: Duration,
    ) -> Result<(CoreClient, Connection), Dial> {
        let host = addr.id;
        let closed_notify = Arc::new(tokio::sync::Notify::new());
        let tracked = Arc::new(TrackedSink {
            inner: sink,
            online: self.online.clone(),
            generation,
            stable_id: Mutex::new(None),
            released: AtomicBool::new(true),
            closed_notify: closed_notify.clone(),
        });
        let opened =
            match tokio::time::timeout(wait, remote::open_with(&endpoint, addr, tracked.clone()))
                .await
            {
                Ok(Ok(opened)) => opened,
                Ok(Err(
                    error @ (ClientError::Core(_)
                    | ClientError::Refused { .. }
                    | ClientError::VersionMismatch { .. }
                    | ClientError::NotPaired),
                )) => return Err(Dial::Final(error)),
                Ok(Err(error)) => return Err(Dial::Stalled(error)),
                Err(_) => return Err(Dial::Stalled(ClientError::TimedOut)),
            };
        {
            let mut online = self.lock();
            if online.generation == generation {
                let id = opened.1.stable_id();
                online.reached.insert(host);
                online.open_connections.insert(id);
                tracked.track(id);
            }
        }
        record_connection_paths(&self.server_id, host, &opened.1);
        watch_direct_paths(
            self.server_id.clone(),
            host,
            opened.1.clone(),
            closed_notify,
        );
        Ok(opened)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Online> {
        lock_online(&self.online)
    }

    pub fn is_closed(&self) -> bool {
        self.lock().closed
    }

    /// How many times the endpoint was renewed.
    pub fn generation(&self) -> u64 {
        self.lock().generation
    }

    /// The endpoint in use, and how many times it was renewed.
    pub fn endpoint(&self) -> Result<(Endpoint, u64), ClientError> {
        let online = self.lock();
        if online.closed {
            return Err(ClientError::Offline);
        }
        Ok((online.endpoint.clone(), online.generation))
    }

    /// Renews the endpoint if `host` had been reached before and `generation` is still current.
    pub async fn renew_after_failing(&self, host: PublicKey, generation: u64) {
        let should_renew = {
            let online = self.lock();
            !online.closed && online.generation == generation && online.reached.contains(&host)
        };
        if should_renew {
            self.replace_endpoint(Some(generation), true, None).await;
        }
    }

    /// Binds a fresh endpoint on the same key, swaps it in, and only then
    /// closes the retired endpoint in a detached task (waiting up to 200ms).
    async fn replace_endpoint(
        &self,
        expected_generation: Option<u64>,
        allow_with_live: bool,
        new_relays: Option<Vec<Relay>>,
    ) -> bool {
        let lookup = seeded_lookup_for(&self.server_id);
        let next_lookup = lookup.clone();
        self.replace_endpoint_with(
            expected_generation,
            allow_with_live,
            new_relays,
            move |key, relays| async move { bind(key, &relays, next_lookup).await },
            Some(lookup),
        )
        .await
    }

    async fn replace_endpoint_with<F, Fut>(
        &self,
        expected_generation: Option<u64>,
        allow_with_live: bool,
        new_relays: Option<Vec<Relay>>,
        make_endpoint: F,
        new_lookup: Option<MemoryLookup>,
    ) -> bool
    where
        F: FnOnce(SecretKey, Vec<Relay>) -> Fut,
        Fut: std::future::Future<Output = Result<Endpoint, ClientError>>,
    {
        let _renewing = self.renewing.lock().await;
        let relays = {
            let online = self.lock();
            if online.closed
                || expected_generation.is_some_and(|g| online.generation != g)
                || (!allow_with_live && online.has_live_work())
                || (expected_generation.is_some()
                    && !allow_with_live
                    && online
                        .last_renewed
                        .is_some_and(|at| at.elapsed() < MIN_RENEW_GAP))
            {
                return false;
            }
            let candidate = new_relays
                .filter(|list| !list.is_empty())
                .map(|list| usable_for_server(&self.server_id, list))
                .filter(|list| !list.is_empty())
                .unwrap_or_else(|| online.relays.clone());
            if !self.server_id.is_cloud() && candidate.is_empty() {
                return false;
            }
            candidate
        };
        let Ok(fresh) = make_endpoint(self.key.clone(), relays.clone()).await else {
            return false;
        };
        let retired = {
            let mut online = self.lock();
            if online.closed
                || expected_generation.is_some_and(|g| online.generation != g)
                || (!allow_with_live && online.has_live_work())
            {
                drop(online);
                tokio::spawn(async move {
                    fresh.close().await;
                });
                return false;
            }
            online.generation += 1;
            online.reached.clear();
            online.open_connections.clear();
            online.joins_in_flight = 0;
            online.last_renewed = Some(Instant::now());
            online.relays = relays;
            if let Some(lookup) = new_lookup {
                online.lookup = lookup;
            }
            std::mem::replace(&mut online.endpoint, fresh)
        };
        close_bounded(retired).await;
        true
    }
}

/// Configures where remembered direct host addresses are persisted across app
/// restarts for Sikemux Cloud and loads any existing entries from that file.
pub fn set_direct_cache_path(path: PathBuf) {
    set_direct_cache_path_for(&ServerId::cloud(), path);
}

/// Configures where remembered direct host addresses are persisted for `server_id`
/// and loads any existing entries from that file.
pub fn set_direct_cache_path_for(server_id: &ServerId, path: PathBuf) {
    let loaded = load_direct_cache_file(&path);
    let mut state = direct_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let guard = state.by_server.entry(server_id.clone()).or_default();
    guard.path = Some(path);
    for (host, addrs) in loaded {
        if guard.entries.contains_key(&host) {
            continue;
        }
        if guard.order.len() >= MAX_DIRECT_HOSTS {
            break;
        }
        let mut bounded = addrs;
        bounded.truncate(MAX_DIRECT_ADDRS);
        if !bounded.is_empty() {
            guard.order.push(host);
            guard.entries.insert(host, bounded);
        }
    }
}

/// Clears all in-memory direct host cache entries for `server_id` (used when removing a server).
pub fn clear_direct_cache_for(server_id: &ServerId) {
    let mut state = direct_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    state.by_server.remove(server_id);
}

fn load_direct_cache_file(path: &std::path::Path) -> Vec<(PublicKey, Vec<SocketAddr>)> {
    let Ok(bytes) = std::fs::read(path) else {
        return Vec::new();
    };
    let Ok(stored) = serde_json::from_slice::<serde_json::Value>(&bytes)
        .and_then(serde_json::from_value::<StoredDirectCache>)
    else {
        return Vec::new();
    };
    if stored.version != DIRECT_CACHE_VERSION {
        return Vec::new();
    }
    stored
        .hosts
        .into_iter()
        .filter_map(|(key, addrs)| Some((key.parse::<PublicKey>().ok()?, addrs)))
        .collect()
}

fn save_direct_cache_snapshot(path: PathBuf, stored: StoredDirectCache) {
    let Ok(bytes) = serde_json::to_vec(&stored) else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let parent = path.parent().unwrap_or_else(|| std::path::Path::new("."));
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("direct-hosts.json");
    let tmp = parent.join(format!(".{name}.{}.tmp", std::process::id()));
    if std::fs::write(&tmp, bytes).is_ok() && std::fs::rename(&tmp, &path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

fn flush_direct_cache() {
    if DIRECT_SAVE_PENDING.swap(true, Ordering::AcqRel) {
        return;
    }
    let work = || loop {
        DIRECT_SAVE_PENDING.store(false, Ordering::Release);
        let snapshots: Vec<(PathBuf, StoredDirectCache)> = {
            let state = direct_cache()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state
                .by_server
                .values()
                .filter_map(|guard| {
                    let path = guard.path.clone()?;
                    let hosts = guard
                        .order
                        .iter()
                        .filter_map(|host| {
                            let addrs = guard.entries.get(host)?;
                            Some((host.to_string(), addrs.clone()))
                        })
                        .collect();
                    Some((
                        path,
                        StoredDirectCache {
                            version: DIRECT_CACHE_VERSION,
                            hosts,
                        },
                    ))
                })
                .collect()
        };
        for (path, stored) in snapshots {
            save_direct_cache_snapshot(path, stored);
        }
        if !DIRECT_SAVE_PENDING.load(Ordering::Acquire) {
            break;
        }
    };
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn_blocking(work);
    } else {
        work();
    }
}

fn seed_lookup_host(lookup: &MemoryLookup, host: PublicKey, addrs: &[SocketAddr]) {
    if addrs.is_empty() {
        return;
    }
    let addr = addrs
        .iter()
        .copied()
        .fold(EndpointAddr::new(host), EndpointAddr::with_ip_addr);
    lookup.add_endpoint_info(addr);
}

fn seeded_lookup_for(server_id: &ServerId) -> MemoryLookup {
    let lookup = MemoryLookup::new();
    let state = direct_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(guard) = state.by_server.get(server_id) {
        for (&host, addrs) in &guard.entries {
            seed_lookup_host(&lookup, host, addrs);
        }
    }
    lookup
}

/// Returns direct socket addresses last seen for `host` on `server_id` only.
pub fn remembered_direct_for(server_id: &ServerId, host: PublicKey) -> Vec<SocketAddr> {
    direct_cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .by_server
        .get(server_id)
        .and_then(|guard| guard.entries.get(&host).cloned())
        .unwrap_or_default()
}

/// Remembers direct socket addresses for `host` on Sikemux Cloud and persists
/// them if a cache path is configured.
pub fn remember_direct(host: PublicKey, addrs: impl IntoIterator<Item = SocketAddr>) {
    remember_direct_for(&ServerId::cloud(), host, addrs);
}

fn is_tailnet_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let [a, b, _, _] = v4.octets();
            a == 100 && (b & 0b1100_0000) == 64
        }
        std::net::IpAddr::V6(v6) => {
            let seg = v6.segments();
            seg[0] == 0xfd7a && seg[1] == 0x115c && seg[2] == 0xa1e0
        }
    }
}

fn direct_addr_tier(ip: std::net::IpAddr) -> u8 {
    match ip {
        std::net::IpAddr::V4(_) if is_tailnet_ip(ip) => 0,
        std::net::IpAddr::V6(_) if is_tailnet_ip(ip) => 1,
        _ => 2,
    }
}

/// Remembers direct socket addresses for `host` strictly under `server_id`.
/// Tailscale addresses are ranked ahead of transient LAN/STUN addresses so
/// direct tailnet routes survive cache truncation when relays are unreachable.
pub fn remember_direct_for(
    server_id: &ServerId,
    host: PublicKey,
    addrs: impl IntoIterator<Item = SocketAddr>,
) {
    let changed = {
        let mut state = direct_cache()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let guard = state.by_server.entry(server_id.clone()).or_default();
        let prev = guard.entries.get(&host).cloned();
        let list = guard.entries.entry(host).or_default();
        for addr in addrs {
            if let Some(pos) = list.iter().position(|existing| *existing == addr) {
                list.remove(pos);
            }
            list.insert(0, addr);
        }
        list.sort_by_key(|addr| direct_addr_tier(addr.ip()));
        if list.len() > MAX_DIRECT_ADDRS {
            list.truncate(MAX_DIRECT_ADDRS);
        }
        let updated = list.clone();
        if updated.is_empty() {
            guard.entries.remove(&host);
            return;
        }
        if let Some(pos) = guard.order.iter().position(|existing| *existing == host) {
            guard.order.remove(pos);
        }
        guard.order.insert(0, host);
        while guard.order.len() > MAX_DIRECT_HOSTS {
            if let Some(evicted) = guard.order.pop() {
                guard.entries.remove(&evicted);
            }
        }
        guard.path.is_some() && prev.as_deref() != Some(updated.as_slice())
    };
    if changed {
        flush_direct_cache();
    }
}

fn record_connection_paths(server_id: &ServerId, host: PublicKey, connection: &Connection) {
    let ips: Vec<SocketAddr> = connection
        .paths()
        .iter()
        .filter_map(|path| match path.remote_addr() {
            TransportAddr::Ip(ip) => Some(*ip),
            _ => None,
        })
        .collect();
    if !ips.is_empty() {
        remember_direct_for(server_id, host, ips);
    }
}

fn watch_direct_paths(
    server_id: ServerId,
    host: PublicKey,
    connection: Connection,
    closed_notify: Arc<tokio::sync::Notify>,
) {
    tokio::spawn(async move {
        for wait in [Duration::from_secs(1), Duration::from_secs(4)] {
            tokio::select! {
                _ = connection.closed() => return,
                _ = closed_notify.notified() => return,
                _ = tokio::time::sleep(wait) => record_connection_paths(&server_id, host, &connection),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn relay(url: &str) -> Relay {
        Relay {
            url: url.into(),
            region: String::new(),
            quic_port: None,
        }
    }

    #[test]
    fn hosts_are_dialled_through_every_usable_relay_and_never_none() {
        let host = SecretKey::generate().public();
        let addr = host_addr(
            host,
            &usable(vec![
                relay("https://sg.relay.example/"),
                relay("not a url"),
                relay("https://eu.relay.example/"),
            ]),
        );
        let mut urls: Vec<_> = addr.relay_urls().map(ToString::to_string).collect();
        urls.sort();
        assert_eq!(
            urls,
            vec!["https://eu.relay.example/", "https://sg.relay.example/"]
        );

        let fallback = host_addr(host, &usable(vec![relay("not a url")]));
        assert_eq!(fallback.relay_urls().count(), 1);
    }

    async fn loopback_endpoint(key: SecretKey) -> Endpoint {
        Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Disabled)
            .secret_key(key)
            .bind()
            .await
            .expect("bind loopback endpoint")
    }

    #[tokio::test]
    async fn failed_replace_endpoint_keeps_existing_endpoint_open() {
        let key = SecretKey::generate();
        let initial = loopback_endpoint(key.clone()).await;
        let device = Device::on_endpoint(key, initial.clone(), usable(Vec::new()));

        let replaced = device
            .replace_endpoint_with(
                None,
                true,
                None,
                |_, _| async { Err(ClientError::Handshake("simulated bind failure".into())) },
                None,
            )
            .await;

        assert!(!replaced);
        assert_eq!(device.generation(), 0);
        let (current, generation) = device.endpoint().expect("endpoint still online");
        assert_eq!(generation, 0);
        assert!(
            !current.is_closed(),
            "existing endpoint must stay open when fresh bind fails"
        );
        assert!(!initial.is_closed());
        device.close().await;
    }

    #[tokio::test]
    async fn successful_replace_endpoint_swaps_in_fresh_before_closing_retired() {
        let key = SecretKey::generate();
        let initial = loopback_endpoint(key.clone()).await;
        let device = Device::on_endpoint(key.clone(), initial.clone(), usable(Vec::new()));

        let replaced = device
            .replace_endpoint_with(
                Some(0),
                true,
                None,
                |key, _| async move { Ok(loopback_endpoint(key).await) },
                None,
            )
            .await;

        assert!(replaced);
        assert_eq!(device.generation(), 1);
        let (current, generation) = device.endpoint().expect("fresh endpoint online");
        assert_eq!(generation, 1);
        assert!(!current.is_closed(), "fresh endpoint must be open");
        assert!(
            initial.is_closed(),
            "retired endpoint should close after swap"
        );
        device.close().await;
    }

    #[tokio::test]
    async fn replace_endpoint_aborts_if_live_work_arrives_during_bind() {
        let key = SecretKey::generate();
        let initial = loopback_endpoint(key.clone()).await;
        let device = Arc::new(Device::on_endpoint(
            key.clone(),
            initial.clone(),
            usable(Vec::new()),
        ));

        let device_for_bind = device.clone();
        let replaced = device
            .replace_endpoint_with(
                Some(0),
                false,
                None,
                |key, _| async move {
                    let fresh = loopback_endpoint(key).await;
                    device_for_bind.lock().joins_in_flight += 1;
                    Ok(fresh)
                },
                None,
            )
            .await;

        assert!(!replaced);
        assert_eq!(device.generation(), 0);
        assert!(
            !initial.is_closed(),
            "existing endpoint with live work must stay open"
        );
        device.close().await;
    }

    #[test]
    fn self_hosted_server_never_falls_back_to_cloud_relay() {
        let ee = ServerId::from_origin("https://sikemux.fernhill.example").unwrap();
        assert!(usable_for_server(&ee, Vec::new()).is_empty());
        assert!(usable_for_server(&ee, vec![relay("not a url")]).is_empty());

        let cloud = ServerId::cloud();
        let cloud_relays = usable_for_server(&cloud, Vec::new());
        assert_eq!(cloud_relays.len(), 1);
        assert_eq!(cloud_relays[0].url, network::DEFAULT_RELAY);

        let private = usable_for_server(&ee, vec![relay("https://relay.fernhill.example/")]);
        assert_eq!(private.len(), 1);
        assert_eq!(private[0].url, "https://relay.fernhill.example/");
    }

    #[test]
    fn direct_cache_is_strictly_partitioned_by_server_id() {
        let host = SecretKey::generate().public();
        let server_a = ServerId::from_origin("https://a.fernhill.example").unwrap();
        let server_b = ServerId::from_origin("https://b.oakline.example").unwrap();
        let ip_a: SocketAddr = "10.0.1.10:4001".parse().unwrap();
        let ip_b: SocketAddr = "10.0.2.20:4002".parse().unwrap();

        remember_direct_for(&server_a, host, [ip_a]);
        remember_direct_for(&server_b, host, [ip_b]);

        assert_eq!(remembered_direct_for(&server_a, host), vec![ip_a]);
        assert_eq!(remembered_direct_for(&server_b, host), vec![ip_b]);
        assert!(remembered_direct_for(&ServerId::cloud(), host).is_empty());

        clear_direct_cache_for(&server_a);
        assert!(remembered_direct_for(&server_a, host).is_empty());
        assert_eq!(remembered_direct_for(&server_b, host), vec![ip_b]);
        clear_direct_cache_for(&server_b);
    }

    #[test]
    fn remember_direct_for_keeps_tailnet_addresses_ahead_of_lan_eviction() {
        let host = SecretKey::generate().public();
        let server = ServerId::from_origin("https://tailnet-pref.fernhill.example").unwrap();
        let ts_v4: SocketAddr = "100.64.2.5:5000".parse().unwrap();
        let ts_v6: SocketAddr = "[fd7a:115c:a1e0::2]:5000".parse().unwrap();

        remember_direct_for(&server, host, [ts_v6, ts_v4]);
        let flood: Vec<SocketAddr> = (1..=10)
            .map(|i| format!("192.168.1.{i}:{}", 5000 + i).parse().unwrap())
            .collect();
        remember_direct_for(&server, host, flood);

        let kept = remembered_direct_for(&server, host);
        assert_eq!(kept.len(), MAX_DIRECT_ADDRS);
        assert_eq!(kept[0], ts_v4);
        assert_eq!(kept[1], ts_v6);
        clear_direct_cache_for(&server);
    }
}
