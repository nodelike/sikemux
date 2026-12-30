//! Listening for devices: the endpoint, its relays, and the network the accounts server describes.
//! Each `ServerContext` in `ServerRegistry` runs its own isolated `iroh::Endpoint` bound
//! exclusively to that server's `RelayMap` (zero fallback to `relay.sikemux.com` for non-Cloud
//! servers).

use super::*;
use crate::server::changed::{ChangedCore, What};
use crate::server::registry::{migrate_legacy_remote_file, ServerContext};
use crate::server::remote_state::RemoteParts;
use crate::server::serving::ServeCore;
use crate::server::serving::ServeParts;
use sikemux_view::device::ServerReach;

/// Loads the core's keys and devices for every configured server in `ServerRegistry`, listens on
/// each enabled server's isolated `iroh::Endpoint`, and connects each signed-in server's live
/// WebSocket.
pub async fn start(
    core: &Arc<Core>,
    socket: &Path,
    direct_only: bool,
    secret_store: bool,
    accounts_api: Option<String>,
) {
    core.servers()
        .init_runtime(socket.to_owned(), direct_only, secret_store);

    let servers = core.servers().list();
    let primary_id = core.servers().primary().server_id.clone();

    for server in servers {
        let is_primary = server.server_id == primary_id;
        let effective_api = if is_primary {
            accounts_api.clone()
        } else {
            accounts_api.as_ref().map(|_| server.api_origin())
        };
        start_server(
            core,
            &server,
            socket,
            direct_only,
            secret_store,
            effective_api,
        )
        .await;
    }

    crate::server::share::restore(core);
}

/// Loads one `ServerContext`'s isolated `HostKey`, `remote.json`, relays, live WS, and network
/// watcher. Safe to call both on startup and when adding a new server dynamically at runtime.
pub async fn start_server(
    core: &Arc<Core>,
    server: &Arc<ServerContext>,
    socket: &Path,
    direct_only: bool,
    secret_store: bool,
    accounts_api: Option<String>,
) {
    if server.remote.loaded() {
        return;
    }

    let is_primary = server.is_primary();
    let path = match &server.remote_path {
        Some(path) => {
            if is_primary {
                migrate_legacy_remote_file(socket, path);
            }
            path.clone()
        }
        None => {
            if is_primary {
                file_path(socket)
            } else {
                let mut name = socket.as_os_str().to_os_string();
                name.push(format!(".{}.remote.json", server.server_id));
                PathBuf::from(name)
            }
        }
    };

    let loading = path.clone();
    let socket_owned = socket.to_owned();
    let server_id = server.server_id.clone();
    let loaded = blocking(move || {
        let keeper = Keeper::for_server(&socket_owned, &server_id, secret_store)?;
        let (stored, key, trusted) = load(&keeper, &loading)?;
        Ok((stored, key, trusted, keeper, read_held(&loading)))
    })
    .await;
    let (stored, key, trusted, keeper, held) = match loaded {
        Ok(loaded) => loaded,
        Err(error) => {
            eprintln!(
                "sikemux core: remote access for {} is unavailable, {} did not load: {error}",
                server.server_id,
                path.display()
            );
            return;
        }
    };

    let enabled = stored.enabled;
    let signed_in = stored.owner.is_some();
    let initial_relays = network::usable_relays_for_server(
        &server.server_id,
        stored
            .network
            .as_ref()
            .map(|n| n.relays.clone())
            .unwrap_or_default(),
    );
    {
        let mut inner = server.remote.inner.locked();
        inner.server_id = server.server_id.clone();
        inner.relays = initial_relays;
        inner.path = Some(path);
        inner.keeper = Some(keeper);
        inner.bound = key.account.clone();
        inner.kept = (trusted.clone(), key.account);
        inner.written = trusted;
        inner.direct_only = direct_only;
        inner.never_too_old = cfg!(debug_assertions);
        inner.secret = Some(key.secret);
        inner.retired = key.retired;
        inner.stored = stored;
        inner.held = held;
        inner.accounts_api = accounts_api;
    }

    if signed_in {
        server.set_reach(ServerReach::Connecting, None);
        if !server.is_cloud() {
            let core_refresh = core.clone();
            let server_refresh = server.clone();
            sikemux_base::runtime::spawn_task(async move {
                crate::server::account::refresh_auth_config_on(&core_refresh, &server_refresh)
                    .await;
            });
        }
    } else {
        server.set_reach(ServerReach::SignedOut, None);
    }

    ensure_live_on(core, server);
    leave_with_retired_key_on(core, server);
    if enabled {
        if let Err(error) = listen_on(core, server).await {
            eprintln!(
                "sikemux core: remote access for {} did not start: {error}",
                server.server_id
            );
        }
    }
    watch_network_on(core, server);
}

/// Reads the network now and every few hours while the host is signed in or waiting to leave
/// its account on the primary server.
pub fn watch_network(core: &Arc<Core>) {
    watch_network_on(core, &core.servers().primary());
}

/// Reads `/v1/network` on `server` using that server's isolated TLS/HTTP client.
pub fn watch_network_on(core: &Arc<Core>, server: &Arc<ServerContext>) {
    let mut inner = server.remote.inner.locked();
    if inner.accounts_api.is_none() {
        return;
    }
    if inner.direct_only || inner.network.is_some() {
        return;
    }
    let refresh = server.remote.refresh.clone();
    let weak_core = Arc::downgrade(core);
    let server_ctx = server.clone();
    inner.network = Some(sikemux_base::runtime::spawn_task(async move {
        loop {
            let Some(used) = weak_core.upgrade().map(|_| uses_network_on(&server_ctx)) else {
                return;
            };
            if !used {
                refresh.notified().await;
                continue;
            }
            let base = server_ctx.remote.inner.locked().accounts_api.clone();
            let Some(base) = base else {
                refresh.notified().await;
                continue;
            };
            let fetched = fetch_network_on(&server_ctx, &base).await;
            let Some(core) = weak_core.upgrade() else {
                return;
            };
            let wait = match fetched {
                Some((network, flags_off)) => {
                    apply_network_on(&core, &server_ctx, network).await;
                    if let Some(off) = flags_off {
                        apply_flags_off_on(&core, &server_ctx, off).await;
                    }
                    NETWORK_REFRESH
                }
                None => NETWORK_RETRY,
            };
            drop(core);
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = refresh.notified() => {}
            }
        }
    }));
}

fn uses_network_on(server: &ServerContext) -> bool {
    server.remote.inner.locked().stored.want() != Want::Stop
}

/// The part of the network only the core reads, which the phone's copy of it leaves out.
#[derive(serde::Deserialize)]
struct Switched {
    flags: crate::accounts::protocol::Flags,
}

async fn fetch_network_on(
    server: &ServerContext,
    base: &str,
) -> Option<(Network, Option<Vec<String>>)> {
    let url = format!("{}/v1/network", base.trim_end_matches('/'));
    let response = server
        .http_client()
        .ok()?
        .get(url)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .ok()?;
    let bytes = response.bytes().await.ok()?;
    let network = sikemux_base::json::from_slice::<Network>(&bytes).ok()?;
    let flags_off = sikemux_base::json::from_slice::<Switched>(&bytes)
        .ok()
        .map(|switched| switched.flags.off);
    Some((network, flags_off))
}

/// Keeps the features switched off on `server`, and shows the account again when they change.
async fn apply_flags_off_on(core: &Arc<Core>, server: &Arc<ServerContext>, off: Vec<String>) {
    if server.remote.flags_off() == off {
        return;
    }
    let saved = server.remote.change(|stored| {
        stored.flags_off = off;
        Ok(())
    });
    if let Err(error) = saved {
        eprintln!("sikemux core: could not save the features switched off: {error}");
    }
    crate::server::account::show_on(core, server).await;
}

/// The network came back or changed, or the computer woke: everything that waits
/// on the network across ALL configured servers tries again now.
pub async fn network_back(core: &Arc<Core>) {
    for server in core.servers().list() {
        let endpoint = server
            .remote
            .inner
            .locked()
            .running
            .as_ref()
            .map(|running| running.endpoint.clone());
        if let Some(endpoint) = endpoint {
            endpoint.network_change().await;
        }
        server.remote.refresh.notify_one();
        ensure_live_on(core, &server);
    }
    crate::server::account::wake_policy_renewal(core, true);
    (core.remote_above().hosts_retry_now)(core);
    (core.remote_above().page_shares_retry_now)(core);
    (core.remote_above().triggers_wake)(core);
    crate::server::share::network_back(core);
}

pub fn stop_network(core: &Core) {
    for server in core.servers().list() {
        stop_network_on(&server);
    }
}

pub fn stop_network_on(server: &ServerContext) {
    if let Some(task) = server.remote.inner.locked().network.take() {
        task.abort();
    }
}

/// Moves the primary listening endpoint onto the network's relays.
pub async fn apply_network(core: &Arc<Core>, fetched: Network) {
    apply_network_on(core, &core.servers().primary(), fetched).await;
}

/// Moves `server`'s listening endpoint onto `fetched`'s relays (zero fallback to Cloud relays
/// for non-Cloud servers), and turns remote access and the account off while this build is older
/// than that server allows.
pub async fn apply_network_on(core: &Arc<Core>, server: &Arc<ServerContext>, fetched: Network) {
    let relays = network::usable_relays(&fetched);
    let version = &core.build().version;
    let (moved, endpoint, required, was_required, should_start_listening) = {
        let mut inner = server.remote.inner.locked();
        let required = if inner.never_too_old {
            None
        } else {
            network::too_old(
                version,
                crate::server::host::minimum_version(&fetched.minimum_versions),
            )
            .map(|minimum| UpdateRequired {
                current: version.clone(),
                minimum,
            })
        };
        let was_empty = inner.relays.is_empty();
        let moved = match &relays {
            Some(relays) if *relays != inner.relays => {
                let changes = network::relay_changes(&inner.relays, relays);
                inner.relays = relays.clone();
                Some(changes)
            }
            _ => None,
        };
        let was_required = std::mem::replace(&mut inner.update_required, required.clone());
        let endpoint = inner
            .running
            .as_ref()
            .map(|running| running.endpoint.clone());
        let should_start_listening = was_empty
            && !inner.relays.is_empty()
            && inner.stored.enabled
            && !inner.stored.tailnet_only
            && endpoint.is_none();
        (
            moved,
            endpoint,
            required,
            was_required,
            should_start_listening,
        )
    };
    if relays.is_some() {
        let saved = server.remote.change(|stored| {
            if stored.network.as_ref() != Some(&fetched) {
                stored.network = Some(fetched);
            }
            Ok(())
        });
        if let Err(error) = saved {
            eprintln!("sikemux core: could not save the network: {error}");
        }
    }
    if !server.remote.tailnet_only() {
        if let (Some((removed, added)), Some(endpoint)) = (moved, endpoint) {
            for config in added {
                endpoint.insert_relay(config.url.clone(), config).await;
            }
            for url in &removed {
                endpoint.remove_relay(url).await;
            }
        }
    }
    if should_start_listening && required.is_none() {
        if let Err(error) = listen_on(core, server).await {
            eprintln!(
                "sikemux core: remote access for {} did not start after relay update: {error}",
                server.server_id
            );
        }
    }
    match (&was_required, &required) {
        (None, Some(required)) => {
            eprintln!(
                "sikemux core: this build ({}) is older than {}, the oldest {} works with; remote access and the account are off until Sikemux updates",
                required.current, required.minimum, server.server_id
            );
            stop_on(core, server).await;
            stop_live_on(server);
            (core.remote_above().check_updates_soon)(core);
        }
        (Some(_), None) => {
            ensure_live_on(core, server);
            if server.remote.is_enabled() {
                if let Err(error) = listen_on(core, server).await {
                    eprintln!(
                        "sikemux core: remote access for {} did not start: {error}",
                        server.server_id
                    );
                }
            }
        }
        _ => {}
    }
    if was_required != required {
        if server.is_primary() {
            announce(core);
        } else {
            core.changed(What::Read(Topic::Account));
        }
    }
}

pub fn update_first(required: &UpdateRequired) -> CoreError {
    CoreError::from(format!(
        "update Sikemux first: this version ({}) is older than {}, the oldest the accounts server works with",
        required.current, required.minimum
    ))
}

pub async fn listen(core: &Arc<Core>) -> CoreResult<()> {
    listen_on(core, &core.servers().primary()).await
}

/// Binds an isolated `iroh::Endpoint` exclusively for `server` using its own Ed25519 host key
/// and `RelayMap`. For non-Cloud servers, refuses to bind with an empty relay set (zero fallback
/// to `relay.sikemux.com`). When `tailnet_only` is enabled, binds only the host's Tailscale
/// interface addresses with relays and LAN discovery disabled.
pub async fn listen_on(core: &Arc<Core>, server: &Arc<ServerContext>) -> CoreResult<()> {
    let (secret, direct_only, tailnet_only, relays) = {
        let inner = server.remote.inner.locked();
        if let Some(required) = &inner.update_required {
            return Err(update_first(required));
        }
        if inner.running.is_some() {
            return Ok(());
        }
        let secret = inner
            .secret
            .clone()
            .ok_or_else(|| CoreError::from("remote access has no key"))?;
        (
            secret,
            inner.direct_only,
            inner.stored.tailnet_only,
            inner.relays.clone(),
        )
    };
    if !direct_only && !tailnet_only && !server.is_cloud() && relays.is_empty() {
        server.set_reach(
            ServerReach::Unreachable,
            Some("no private relay configured for self-hosted server".into()),
        );
        return Err(CoreError::from(
            "no private relay configured for self-hosted server (refusing Cloud relay fallback)",
        ));
    }
    let alpns = vec![
        CORE_ALPN.to_vec(),
        JOIN_ALPN.to_vec(),
        super::LINK_ALPN.to_vec(),
        sikemux_wire::look::LOOK_ALPN.to_vec(),
        sikemux_accounts::peer::PEER_ALPN.to_vec(),
    ];
    let endpoint = if direct_only {
        Endpoint::builder(presets::Minimal)
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .map_err(|error| CoreError::from(error.to_string()))?
            .secret_key(secret)
            .alpns(alpns)
            .bind()
            .await
            .map_err(|error| CoreError::from(format!("remote access did not start: {error}")))?
    } else if tailnet_only {
        let bind_ips = (core.remote_above().tailscale_bind_ips)(core);
        if bind_ips.is_empty() {
            return Err(CoreError::from(
                "Tailscale must be connected to listen in Tailnet only mode",
            ));
        }
        bind_tailnet_endpoint(secret, alpns, &bind_ips).await?
    } else {
        Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Custom(network::relay_map(&relays)))
            .secret_key(secret)
            .alpns(alpns)
            .bind()
            .await
            .map_err(|error| CoreError::from(format!("remote access did not start: {error}")))?
    };
    let accept = sikemux_base::runtime::spawn_task(accept_on(
        core.clone(),
        server.clone(),
        endpoint.clone(),
    ));
    let lan_responder = (!direct_only && !tailnet_only)
        .then(|| sikemux_client::lan::spawn_responder(endpoint.clone()))
        .flatten();
    let mut inner = server.remote.inner.locked();
    if inner.running.is_some() {
        accept.abort();
        if let Some(lan) = lan_responder {
            lan.abort();
        }
        return Ok(());
    }
    inner.running = Some(Running {
        endpoint,
        accept,
        lan_responder,
    });
    drop(inner);
    if server.is_primary() {
        (core.remote_above().hosts_wake)(core);
    }
    Ok(())
}

async fn bind_tailnet_endpoint(
    secret: SecretKey,
    alpns: Vec<Vec<u8>>,
    bind_ips: &[std::net::IpAddr],
) -> CoreResult<Endpoint> {
    async fn bind_with(
        ips: &[std::net::IpAddr],
        secret: SecretKey,
        alpns: Vec<Vec<u8>>,
    ) -> CoreResult<Endpoint> {
        let mut builder = Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Disabled)
            .clear_ip_transports();
        for &ip in ips {
            builder = builder
                .bind_addr(std::net::SocketAddr::new(ip, 0))
                .map_err(|error| CoreError::from(error.to_string()))?;
        }
        builder
            .secret_key(secret)
            .alpns(alpns)
            .bind()
            .await
            .map_err(|error| CoreError::from(format!("remote access did not start: {error}")))
    }

    match bind_with(bind_ips, secret.clone(), alpns.clone()).await {
        Ok(endpoint) => Ok(endpoint),
        Err(first_error) => {
            let v4_only: Vec<std::net::IpAddr> =
                bind_ips.iter().copied().filter(|ip| ip.is_ipv4()).collect();
            if !v4_only.is_empty() && v4_only.len() < bind_ips.len() {
                bind_with(&v4_only, secret, alpns).await
            } else {
                Err(first_error)
            }
        }
    }
}

/// Stops listening on `server` and drops its endpoint handle for the caller to close.
pub fn halt_on(core: &Core, server: &ServerContext) -> Option<Endpoint> {
    let running = {
        let mut inner = server.remote.inner.locked();
        inner.pending.clear();
        inner.running.take()
    };
    core.close_device_clients_on(server.server_id.as_str(), None);
    let any_listening = core
        .servers()
        .list()
        .into_iter()
        .any(|other| other.remote.endpoint().is_some());
    if !any_listening {
        (core.remote_above().hosts_halt)(core);
    } else {
        for link in server.remote.links() {
            let active_elsewhere = core.servers().list().into_iter().any(|other| {
                other.server_id != server.server_id
                    && other.remote.endpoint().is_some()
                    && other.remote.link(&link.id).is_some()
            });
            if !active_elsewhere {
                (core.remote_above().hosts_halt_host)(core, &link.id);
            }
        }
    }
    running.map(|running| {
        running.accept.abort();
        if let Some(lan) = running.lan_responder {
            lan.abort();
        }
        running.endpoint
    })
}

/// Stops listening on all servers and drops device connections, returning the primary endpoint.
pub fn halt(core: &Core) -> Option<Endpoint> {
    let primary_id = core.servers().primary().server_id.clone();
    let mut primary_ep = None;
    for server in core.servers().list() {
        let ep = halt_on(core, &server);
        if server.server_id == primary_id {
            primary_ep = ep;
        } else if let Some(ep) = ep {
            sikemux_base::runtime::spawn_task(async move { ep.close().await });
        }
    }
    primary_ep
}

pub async fn stop_on(core: &Core, server: &ServerContext) {
    if let Some(endpoint) = halt_on(core, server) {
        endpoint.close().await;
    }
}

pub async fn stop(core: &Core) {
    for server in core.servers().list() {
        stop_on(core, &server).await;
    }
}

/// Completely tears down a removed `ServerContext` (aborts live WS and network watcher, closes its
/// `iroh::Endpoint`, removes its Ed25519 host key from the keychain/file, clears its partitioned
/// direct address cache, and deletes its `remote.json`) without touching any other server.
pub async fn teardown_server(core: &Core, server: &Arc<ServerContext>) {
    stop_live_on(server);
    stop_network_on(server);
    stop_on(core, server).await;
    sikemux_client::device::clear_direct_cache_for(&server.server_id);
    let (keeper, remote_path) = {
        let mut inner = server.remote.inner.locked();
        inner.secret = None;
        inner.retired = None;
        inner.stored.owner = None;
        inner.stored.enabled = false;
        (inner.keeper.take(), inner.path.take())
    };
    if let Some(keeper) = keeper {
        let _ = blocking(move || keeper.remove()).await;
    }
    if let Some(path) = remote_path {
        let _ = tokio::fs::remove_file(path).await;
    }
}

/// Stops a detached `ServerContext`'s in-memory tasks and endpoint without wiping shared
/// keychain, direct-cache, or disk state (used when the same `server_id` was re-added concurrently).
pub async fn stop_detached_server(core: &Core, server: &Arc<ServerContext>) {
    stop_live_on(server);
    stop_network_on(server);
    stop_on(core, server).await;
    let mut inner = server.remote.inner.locked();
    inner.secret = None;
    inner.retired = None;
    inner.stored.owner = None;
    inner.stored.enabled = false;
    inner.keeper = None;
    inner.path = None;
}

pub async fn set_enabled(core: &Arc<Core>, enabled: bool) -> CoreResult<RemoteStatus> {
    if enabled && core.remote().inner.locked().stored.owner.is_none() {
        return Err(SIGNED_OUT.into());
    }
    if let Some(required) = core
        .remote()
        .inner
        .locked()
        .update_required
        .as_ref()
        .filter(|_| enabled)
    {
        return Err(update_first(required));
    }
    core.remote().change(|stored| {
        stored.enabled = enabled;
        Ok(())
    })?;
    if enabled {
        if let Err(error) = listen(core).await {
            core.remote().change(|stored| {
                stored.enabled = false;
                Ok(())
            })?;
            return Err(error);
        }
    } else {
        stop_on(core, &core.servers().primary()).await;
    }
    Ok(announce(core))
}

/// Switches per-host `Tailnet only` mode on or off, rebinding the primary listener immediately
/// when remote access is enabled.
pub async fn set_tailnet_only(
    core: &Arc<Core>,
    setting: TailnetOnlySetting,
) -> CoreResult<RemoteStatus> {
    let server = core.servers().primary();
    let (previous, enabled, direct_only) = {
        let inner = server.remote.inner.locked();
        (
            inner.stored.tailnet_only,
            inner.stored.enabled,
            inner.direct_only,
        )
    };
    if setting.tailnet_only && !direct_only {
        let bind_ips = (core.remote_above().tailscale_bind_ips)(core);
        if bind_ips.is_empty() {
            return Err(CoreError::from(
                "Connect Tailscale on this host before turning on Tailnet only",
            ));
        }
    }
    if previous == setting.tailnet_only {
        return Ok(core.remote().status());
    }
    core.remote().change(|stored| {
        stored.tailnet_only = setting.tailnet_only;
        Ok(())
    })?;
    if enabled {
        stop_on(core, &server).await;
        if let Err(error) = listen_on(core, &server).await {
            let _ = core.remote().change(|stored| {
                stored.tailnet_only = previous;
                Ok(())
            });
            let _ = listen_on(core, &server).await;
            return Err(error);
        }
    }
    Ok(announce(core))
}

/// Keeps the primary listener aligned with Tailscale's live state while `Tailnet only` is on.
/// Fails closed (stops listening) if Tailscale disconnects, and rebinds if tailnet IPs appear or change.
pub async fn sync_tailnet_listener(core: &Arc<Core>) {
    let server = core.servers().primary();
    let (tailnet_only, enabled, direct_only, bound_ips) = {
        let inner = server.remote.inner.locked();
        let bound_ips: Vec<std::net::IpAddr> = inner
            .running
            .as_ref()
            .map(|running| {
                running
                    .endpoint
                    .bound_sockets()
                    .into_iter()
                    .map(|addr| addr.ip())
                    .collect()
            })
            .unwrap_or_default();
        (
            inner.stored.tailnet_only,
            inner.stored.enabled,
            inner.direct_only,
            bound_ips,
        )
    };
    if !tailnet_only || !enabled || direct_only {
        return;
    }
    let desired = (core.remote_above().tailscale_bind_ips)(core);
    if desired.is_empty() {
        if !bound_ips.is_empty() {
            stop_on(core, &server).await;
            announce(core);
        }
        return;
    }
    let still_valid = !bound_ips.is_empty()
        && bound_ips.iter().all(|ip| desired.contains(ip))
        && desired
            .iter()
            .find(|ip| ip.is_ipv4())
            .is_none_or(|v4| bound_ips.contains(v4));
    if still_valid {
        return;
    }
    stop_on(core, &server).await;
    if let Err(error) = listen_on(core, &server).await {
        eprintln!("sikemux core: tailnet-only listener did not rebind: {error}");
    }
    announce(core);
}

/// Boxed because a client it serves can turn remote access on, which starts
/// this loop.
pub fn accept(core: Arc<Core>, endpoint: Endpoint) -> Pin<Box<dyn Future<Output = ()> + Send>> {
    let server = core.servers().primary();
    accept_on(core, server, endpoint)
}

pub fn accept_on(
    core: Arc<Core>,
    server: Arc<ServerContext>,
    endpoint: Endpoint,
) -> Pin<Box<dyn Future<Output = ()> + Send>> {
    Box::pin(async move {
        while let Some(incoming) = endpoint.accept().await {
            sikemux_base::runtime::spawn_task(serve_device_on(
                core.clone(),
                server.clone(),
                incoming,
            ));
        }
    })
}

pub async fn serve_device(core: Arc<Core>, incoming: Incoming) {
    let server = core.servers().primary();
    serve_device_on(core, server, incoming).await;
}

pub async fn serve_device_on(core: Arc<Core>, server: Arc<ServerContext>, incoming: Incoming) {
    let Ok(mut accepting) = incoming.accept() else {
        return;
    };
    let connection = match accepting.alpn().await {
        Ok(alpn) if alpn == CORE_ALPN => {
            // Accept 0-RTT so a returning device's idempotent Hello arrives in
            // the first flight, but wait for TLS client authentication before
            // checking pairing or sending any data back.
            let zrtt = accepting.into_0rtt();
            let Ok(connection) = zrtt.handshake_completed().await else {
                return;
            };
            connection
        }
        _ => {
            let Ok(connection) = accepting.await else {
                return;
            };
            connection
        }
    };
    if connection.alpn() == JOIN_ALPN {
        crate::server::join::serve_on(core, server, connection).await;
        return;
    }
    if connection.alpn() == super::LINK_ALPN {
        (core.remote_above().serve_link)(core.clone(), server, connection).await;
        return;
    }
    if server.remote.tailnet_only() {
        if let Err(reason) =
            (core.remote_above().tailscale_check_peer)(core.clone(), connection.clone()).await
        {
            let id = connection.remote_id().to_string();
            let short_id = id.get(..8).unwrap_or(&id);
            eprintln!("sikemux core: refused tailnet-only peer {short_id}: {reason}");
            connection.close(sikemux_client::remote::NOT_PAIRED.into(), reason.as_bytes());
            return;
        }
    }
    if connection.alpn() == sikemux_wire::look::LOOK_ALPN {
        crate::server::look::serve_on(core, server, connection).await;
        return;
    }
    if connection.alpn() == sikemux_accounts::peer::PEER_ALPN {
        (core.remote_above().serve_peer)(core.clone(), server.server_id.clone(), connection).await;
        return;
    }
    let id = connection.remote_id().to_string();
    let short_id = id.get(..8).unwrap_or(&id);
    if !server.remote.is_paired(&id) {
        connection.close(
            sikemux_client::remote::NOT_PAIRED.into(),
            b"this device is not paired with this core",
        );
        return;
    }
    let (send, recv) = match connection.accept_bi().await {
        Ok(streams) => streams,
        Err(error) => {
            eprintln!("sikemux core: device {short_id} stream failed: {error}");
            return;
        }
    };
    let connected_at = std::time::Instant::now();
    eprintln!(
        "sikemux core: device {short_id} connected on {}",
        server.server_id
    );
    server.remote.note_connected(&id, true);
    if server.is_primary() {
        (core.remote_above().hosts_device_connected)(&core, &id);
    }
    announce_on(&core, &server);
    serve_client(
        core.clone(),
        Peer::Device {
            server_id: server.server_id.as_str().to_owned(),
            id: id.clone(),
        },
        None,
        Box::new(recv),
        Box::new(send),
    )
    .await;
    let reason = connection
        .close_reason()
        .map(|why| why.to_string())
        .unwrap_or_else(|| "eof".into());
    eprintln!(
        "sikemux core: device {short_id} disconnected from {} after {}s ({reason})",
        server.server_id,
        connected_at.elapsed().as_secs()
    );
    server.remote.note_connected(&id, false);
    announce_on(&core, &server);
    if !server.remote.is_paired(&id) {
        connection.close(
            sikemux_client::remote::NOT_PAIRED.into(),
            b"this device was removed from this host",
        );
    } else {
        connection.close(0u32.into(), b"");
    }
}

impl Remote {
    pub fn endpoint(&self) -> Option<Endpoint> {
        self.inner
            .locked()
            .running
            .as_ref()
            .map(|running| running.endpoint.clone())
    }

    /// The relays this host listens on, which a linked host listens on too.
    /// None while it listens only on loopback or on its tailnet.
    pub fn relays(&self) -> Vec<Relay> {
        let inner = self.inner.locked();
        if inner.direct_only || inner.stored.tailnet_only {
            return Vec::new();
        }
        inner.relays.clone()
    }

    #[cfg(any(test, feature = "testing"))]
    pub fn listen_on_loopback(&self) {
        self.inner.locked().direct_only = true;
    }

    pub fn set_accounts_api(&self, base: &str) {
        self.inner.locked().accounts_api = Some(base.into());
        self.refresh.notify_one();
    }
}
