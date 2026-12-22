//! Listening for devices: the endpoint, its relays, and the network the accounts server describes.

use super::*;
use crate::server::remote_state::RemoteParts;
use crate::server::serving::ServeCore;
use crate::server::serving::ServeParts;

/// Loads the core's key and devices, listens if remote access was left on,
/// and connects to the account the host is signed in to.
pub async fn start(
    core: &Arc<Core>,
    socket: &Path,
    direct_only: bool,
    secret_store: bool,
    accounts_api: Option<String>,
) {
    let path = file_path(socket);
    let loading = path.clone();
    let socket = socket.to_owned();
    let loaded = blocking(move || {
        let keeper = Keeper::new(&socket, secret_store)?;
        let (stored, key, trusted) = load(&keeper, &loading)?;
        Ok((stored, key, trusted, keeper, read_held(&loading)))
    })
    .await;
    let (stored, key, trusted, keeper, held) = match loaded {
        Ok(loaded) => loaded,
        Err(error) => {
            eprintln!(
                "sikemux core: remote access is unavailable, {} did not load: {error}",
                path.display()
            );
            return;
        }
    };
    let enabled = stored.enabled;
    {
        let mut inner = core.remote().inner.locked();
        inner.relays = stored
            .network
            .as_ref()
            .and_then(network::usable_relays)
            .unwrap_or_else(network::default_relays);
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
    ensure_live(core);
    leave_with_retired_key(core);
    crate::server::share::restore(core);
    if enabled {
        if let Err(error) = listen(core).await {
            eprintln!("sikemux core: remote access did not start: {error}");
        }
    }
    watch_network(core);
}

/// Reads the network now and every few hours while the host is signed in or waiting to leave
/// its account. Until the first answer, the host uses the last copy it saved.
pub fn watch_network(core: &Arc<Core>) {
    let mut inner = core.remote().inner.locked();
    if inner.accounts_api.is_none() {
        return;
    }
    if inner.direct_only || inner.network.is_some() {
        return;
    }
    let refresh = core.remote().refresh.clone();
    let core = Arc::downgrade(core);
    inner.network = Some(tokio::spawn(async move {
        loop {
            let Some(used) = core.upgrade().map(|core| uses_network(&core)) else {
                return;
            };
            if !used {
                refresh.notified().await;
                continue;
            }
            let Some(upgraded) = core.upgrade() else {
                return;
            };
            let base = upgraded.remote().inner.locked().accounts_api.clone();
            drop(upgraded);
            let Some(base) = base else {
                refresh.notified().await;
                continue;
            };
            let fetched = fetch_network(&base).await;
            let Some(core) = core.upgrade() else {
                return;
            };
            let wait = match fetched {
                Some((network, flags_off)) => {
                    apply_network(&core, network).await;
                    if let Some(off) = flags_off {
                        apply_flags_off(&core, off).await;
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

fn uses_network(core: &Core) -> bool {
    core.remote().inner.locked().stored.want() != Want::Stop
}

/// The part of the network only the core reads, which the phone's copy of it leaves out.
#[derive(serde::Deserialize)]
struct Switched {
    flags: crate::accounts::protocol::Flags,
}

async fn fetch_network(base: &str) -> Option<(Network, Option<Vec<String>>)> {
    let url = format!("{}/v1/network", base.trim_end_matches('/'));
    let response = crate::accounts::client()
        .ok()?
        .get(url)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .ok()?;
    let bytes = response.bytes().await.ok()?;
    let network = serde_json::from_slice::<Network>(&bytes).ok()?;
    let flags_off = serde_json::from_slice::<Switched>(&bytes)
        .ok()
        .map(|switched| switched.flags.off);
    Some((network, flags_off))
}

/// Keeps the features switched off, and shows the account again when they change, since
/// its flags follow them.
async fn apply_flags_off(core: &Arc<Core>, off: Vec<String>) {
    if core.remote().flags_off() == off {
        return;
    }
    let saved = core.remote().change(|stored| {
        stored.flags_off = off;
        Ok(())
    });
    if let Err(error) = saved {
        eprintln!("sikemux core: could not save the features switched off: {error}");
    }
    crate::server::account::show(core).await;
}

/// The network came back or changed, or the computer woke: everything that waits
/// on the network tries again now rather than sitting out its backoff.
pub async fn network_back(core: &Arc<Core>) {
    let endpoint = core
        .remote()
        .inner
        .locked()
        .running
        .as_ref()
        .map(|running| running.endpoint.clone());
    if let Some(endpoint) = endpoint {
        endpoint.network_change().await;
    }
    core.remote().refresh.notify_one();
    ensure_live(core);
    (core.remote_above().hosts_retry_now)(core);
    (core.remote_above().page_shares_retry_now)(core);
    crate::server::share::network_back(core);
}

pub fn stop_network(core: &Core) {
    if let Some(task) = core.remote().inner.locked().network.take() {
        task.abort();
    }
}

/// Moves a listening endpoint onto the network's relays, and turns remote
/// access and the account off while this build is older than the server
/// allows.
pub async fn apply_network(core: &Arc<Core>, fetched: Network) {
    let relays = network::usable_relays(&fetched);
    let version = &core.build().version;
    let (moved, endpoint, required, was_required) = {
        let mut inner = core.remote().inner.locked();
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
        (moved, endpoint, required, was_required)
    };
    if relays.is_some() {
        let saved = core.remote().change(|stored| {
            if stored.network.as_ref() != Some(&fetched) {
                stored.network = Some(fetched);
            }
            Ok(())
        });
        if let Err(error) = saved {
            eprintln!("sikemux core: could not save the network: {error}");
        }
    }
    if let (Some((removed, added)), Some(endpoint)) = (moved, endpoint) {
        for config in added {
            endpoint.insert_relay(config.url.clone(), config).await;
        }
        for url in &removed {
            endpoint.remove_relay(url).await;
        }
    }
    match (&was_required, &required) {
        (None, Some(required)) => {
            eprintln!(
                "sikemux core: this build ({}) is older than {}, the oldest the accounts server works with; remote access and the account are off until Sikemux updates",
                required.current, required.minimum
            );
            stop(core).await;
            stop_live(core);
            (core.remote_above().check_updates_soon)(core);
        }
        (Some(_), None) => {
            ensure_live(core);
            if core.remote().is_enabled() {
                if let Err(error) = listen(core).await {
                    eprintln!("sikemux core: remote access did not start: {error}");
                }
            }
        }
        _ => {}
    }
    if was_required != required {
        announce(core);
    }
}

pub fn update_first(required: &UpdateRequired) -> CoreError {
    CoreError::from(format!(
        "update Sikemux first: this version ({}) is older than {}, the oldest the accounts server works with",
        required.current, required.minimum
    ))
}

pub async fn listen(core: &Arc<Core>) -> CoreResult<()> {
    let (secret, direct_only, relays) = {
        let inner = core.remote().inner.locked();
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
        (secret, inner.direct_only, inner.relays.clone())
    };
    let builder = if direct_only {
        Endpoint::builder(presets::Minimal)
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .map_err(|error| CoreError::from(error.to_string()))?
    } else {
        Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Custom(network::relay_map(&relays)))
    };
    let endpoint = builder
        .secret_key(secret)
        .alpns(vec![
            CORE_ALPN.to_vec(),
            JOIN_ALPN.to_vec(),
            super::LINK_ALPN.to_vec(),
            sikemux_wire::look::LOOK_ALPN.to_vec(),
            sikemux_accounts::peer::PEER_ALPN.to_vec(),
        ])
        .bind()
        .await
        .map_err(|error| CoreError::from(format!("remote access did not start: {error}")))?;
    let accept = tokio::spawn(accept(core.clone(), endpoint.clone()));
    let lan_responder = (!direct_only)
        .then(|| sikemux_client::lan::spawn_responder(endpoint.clone()))
        .flatten();
    let mut inner = core.remote().inner.locked();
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
    (core.remote_above().hosts_wake)(core);
    Ok(())
}

/// Stops listening and drops every device connection, handing back the
/// endpoint for the caller to close.
pub fn halt(core: &Core) -> Option<Endpoint> {
    let running = {
        let mut inner = core.remote().inner.locked();
        inner.pending.clear();
        inner.running.take()
    };
    core.close_device_clients(None);
    (core.remote_above().hosts_halt)(core);
    running.map(|running| {
        running.accept.abort();
        if let Some(lan) = running.lan_responder {
            lan.abort();
        }
        running.endpoint
    })
}

pub async fn stop(core: &Core) {
    if let Some(endpoint) = halt(core) {
        endpoint.close().await;
    }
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
        stop(core).await;
    }
    Ok(announce(core))
}

/// Boxed because a client it serves can turn remote access on, which starts
/// this loop.
pub fn accept(core: Arc<Core>, endpoint: Endpoint) -> Pin<Box<dyn Future<Output = ()> + Send>> {
    Box::pin(async move {
        while let Some(incoming) = endpoint.accept().await {
            tokio::spawn(serve_device(core.clone(), incoming));
        }
    })
}

pub async fn serve_device(core: Arc<Core>, incoming: Incoming) {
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
        crate::server::join::serve(core, connection).await;
        return;
    }
    if connection.alpn() == sikemux_wire::look::LOOK_ALPN {
        crate::server::look::serve(core, connection).await;
        return;
    }
    if connection.alpn() == sikemux_accounts::peer::PEER_ALPN {
        (core.remote_above().serve_peer)(core.clone(), connection).await;
        return;
    }
    if connection.alpn() == super::LINK_ALPN {
        (core.remote_above().serve_link)(core.clone(), connection).await;
        return;
    }
    let id = connection.remote_id().to_string();
    let short_id = id.get(..8).unwrap_or(&id);
    if !core.remote().is_paired(&id) {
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
    eprintln!("sikemux core: device {short_id} connected");
    core.remote().note_connected(&id, true);
    (core.remote_above().hosts_device_connected)(&core, &id);
    announce(&core);
    serve_client(
        core.clone(),
        Peer::Device { id: id.clone() },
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
        "sikemux core: device {short_id} disconnected after {}s ({reason})",
        connected_at.elapsed().as_secs()
    );
    core.remote().note_connected(&id, false);
    announce(&core);
    if !core.remote().is_paired(&id) {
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
    /// None while it listens only on loopback.
    pub fn relays(&self) -> Vec<Relay> {
        let inner = self.inner.locked();
        if inner.direct_only {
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
