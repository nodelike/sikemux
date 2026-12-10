//! Cross-host Browser Home selection, `browser.*` RPC forwarding, and loopback port
//! tunneling over `sikemux/link/1` (ADR 0015 + Decision #512).
//!
//! When an agent runs on a headless host (e.g. a Linux server without an open desk window),
//! its `browser.*` tool calls route E2EE over iroh QUIC to the active Browser Home host.
//! Any loopback URL (`localhost:<port>` / `127.0.0.1:<port>` / `[::1]:<port>`) opens a
//! reverse loopback listener on the Browser Home that tunnels TCP back over the same link.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;
use sikemux_view::device::HostKind;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

use crate::cli::protocol::HarnessRequest;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::serving::ServeParts;
use crate::server::Core;
use sikemux_wire::protocol::WindowCall;

use super::calls::{self as asks, params_of, HostAsk};
use super::link::{self, Answer, Incoming, Refusal};
use super::{ask, name_of, ASK_WAIT};

const BROWSER_CALL_WAIT: Duration = Duration::from_secs(75);
const PORT_CONNECT_WAIT: Duration = Duration::from_secs(5);
const TUNNEL_IDLE_MS: u64 = 30 * 60_000;
const MAX_TUNNELS_PER_HOST: usize = 32;
const MAX_SCRIPT_URLS: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BrowserHome {
    Local,
    Remote {
        host_id: String,
        host_name: String,
        os: String,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct BrowserCallParams {
    pub method: String,
    pub params: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub project: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct BrowserTunnelParams {
    pub port: u16,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PortForwardParams {
    pub port: u16,
}

struct ListenerEntry {
    local_port: u16,
    last_used: Arc<AtomicU64>,
    stop: Option<oneshot::Sender<()>>,
}

#[derive(Clone, Copy)]
struct CachedTunnel {
    conn_id: usize,
    remote_local_port: u16,
}

#[derive(Default)]
pub(crate) struct BrowserTunnels {
    /// Reverse listeners opened on this Browser Home for `(peer_host_id, peer_port)`.
    listeners: Mutex<HashMap<(String, u16), ListenerEntry>>,
    /// Cached tunnel ports requested by this headless host on `(home_host_id, local_port)`.
    outbound: Mutex<HashMap<(String, u16), CachedTunnel>>,
}

impl BrowserTunnels {
    pub(crate) fn forget(&self, host: &str) {
        let mut listeners = self.listeners.locked();
        let keys: Vec<(String, u16)> = listeners
            .keys()
            .filter(|(peer, _)| peer == host)
            .cloned()
            .collect();
        for key in keys {
            if let Some(mut entry) = listeners.remove(&key) {
                if let Some(stop) = entry.stop.take() {
                    let _ = stop.send(());
                }
            }
        }
        drop(listeners);
        self.outbound.locked().retain(|(home, _), _| home != host);
    }

    pub(crate) fn close_all(&self) {
        let mut listeners = self.listeners.locked();
        for (_, mut entry) in listeners.drain() {
            if let Some(stop) = entry.stop.take() {
                let _ = stop.send(());
            }
        }
        drop(listeners);
        self.outbound.locked().clear();
    }
}

/// Resolves the active Browser Home for this host: local when its desk window is open,
/// else the highest-ranked connected linked host advertising `browser_home`.
pub(crate) fn active(core: &Core) -> Option<BrowserHome> {
    if core.window().is_open() {
        return Some(BrowserHome::Local);
    }
    remote_home(core).map(|(host_id, host_name, os)| BrowserHome::Remote {
        host_id,
        host_name,
        os,
    })
}

/// Best connected linked host currently serving as a Browser Home, if any.
pub(crate) fn remote_home(core: &Core) -> Option<(String, String, String)> {
    type HomeRank = (u8, u8, u8, u32, String);
    type HomeInfo = (String, String, String);
    let mut best: Option<(HomeRank, HomeInfo)> = None;
    for link in core.remote().links() {
        if !core.hosts().is_connected(&link.id) {
            continue;
        }
        let Some(status) = core.hosts().machines.get(&link.id) else {
            continue;
        };
        if !(status.browser_home || status.has_capability("browser")) {
            continue;
        }
        let kind_rank = match status.kind.or(link.kind).unwrap_or_default() {
            HostKind::Laptop => 0,
            HostKind::Server => 1,
        };
        let os_rank = match status.os.as_str() {
            "macos" => 0,
            "windows" => 1,
            _ => 2,
        };
        let pressure_rank = status.pressure.max_level() as u8;
        let key = (
            kind_rank,
            os_rank,
            pressure_rank,
            status.active_agents,
            link.id.clone(),
        );
        if best.as_ref().is_none_or(|(best_key, _)| key < *best_key) {
            best = Some((key, (link.id, link.name, status.os)));
        }
    }
    best.map(|(_, value)| value)
}

/// Forwards a `browser.*` tool request from this headless host to the active remote Browser Home,
/// tunneling any loopback dev-server ports automatically.
pub(crate) async fn forward_browser(
    core: &Arc<Core>,
    mut request: HarnessRequest,
) -> Result<Value, String> {
    let Some((home_id, home_name, _)) = remote_home(core) else {
        return Err(
            "no browser home is reachable: open Sikemux on this computer or connect a linked host with an open desk window"
                .into(),
        );
    };

    rewrite_request_loopback(core, &home_id, &mut request).await?;

    let params = params_of::<asks::BrowserCall>(&BrowserCallParams {
        method: request.method,
        params: request.params,
        agent_id: request.agent_id,
        project: request.project,
    });
    ask(
        core,
        &home_id,
        asks::BrowserCall::METHOD,
        params,
        None,
        BROWSER_CALL_WAIT,
    )
    .await
    .map_err(|error| format!("browser home {home_name}: {error}"))
}

async fn rewrite_request_loopback(
    core: &Arc<Core>,
    home_id: &str,
    request: &mut HarnessRequest,
) -> Result<(), String> {
    if request.method == "browser.navigate" {
        if let Some(url) = request.params.get("url").and_then(Value::as_str) {
            if let Some(rewritten) = rewrite_single_url(core, home_id, url).await? {
                if let Value::Object(map) = &mut request.params {
                    map.insert("url".to_owned(), Value::String(rewritten));
                }
            }
        }
    } else if request.method == "browser.drive" {
        if let Some(script) = request.params.get("script").and_then(Value::as_str) {
            if let Some(rewritten) = rewrite_script_urls(core, home_id, script).await? {
                if let Value::Object(map) = &mut request.params {
                    map.insert("script".to_owned(), Value::String(rewritten));
                }
            }
        }
    }
    Ok(())
}

struct LoopbackSpan {
    host_start: usize,
    authority_end: usize,
    port: u16,
}

fn find_loopback_authority(url: &str) -> Option<LoopbackSpan> {
    let lower = url.to_ascii_lowercase();
    let (scheme_len, default_port) = if lower.starts_with("http://") {
        (7, 80u16)
    } else if lower.starts_with("https://") {
        (8, 443u16)
    } else {
        return None;
    };
    let rest = url.get(scheme_len..)?;
    let authority_rel_end = rest
        .find([
            '/', '?', '#', '"', '\'', '`', ' ', '\n', '\r', '\t', ')', '}',
        ])
        .unwrap_or(rest.len());
    let authority = rest.get(..authority_rel_end)?;
    if authority.contains('@') {
        return None;
    }
    let (host, port_str) = if let Some(after_bracket) = authority.strip_prefix('[') {
        let close = after_bracket.find(']')?;
        let host = after_bracket.get(..close)?;
        let tail = after_bracket.get(close + 1..)?;
        let port = match tail {
            "" => None,
            s => Some(s.strip_prefix(':')?),
        };
        (host, port)
    } else {
        match authority.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        }
    };
    let is_loopback =
        host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1";
    if !is_loopback {
        return None;
    }
    let port = match port_str {
        Some(raw) => raw.parse::<u16>().ok().filter(|p| *p > 0)?,
        None => default_port,
    };
    Some(LoopbackSpan {
        host_start: scheme_len,
        authority_end: scheme_len + authority_rel_end,
        port,
    })
}

async fn rewrite_single_url(
    core: &Arc<Core>,
    home_id: &str,
    url: &str,
) -> Result<Option<String>, String> {
    let Some(span) = find_loopback_authority(url) else {
        return Ok(None);
    };
    let tunnel_port = ensure_outbound_tunnel(core, home_id, span.port).await?;
    let mut out = String::with_capacity(url.len() + 8);
    out.push_str(url.get(..span.host_start).unwrap_or_default());
    out.push_str(&format!("127.0.0.1:{tunnel_port}"));
    out.push_str(url.get(span.authority_end..).unwrap_or_default());
    Ok(Some(out))
}

async fn rewrite_script_urls(
    core: &Arc<Core>,
    home_id: &str,
    script: &str,
) -> Result<Option<String>, String> {
    let mut ports = Vec::new();
    let mut search_from = 0usize;
    while search_from < script.len() && ports.len() < MAX_SCRIPT_URLS {
        let slice = script.get(search_from..).unwrap_or_default();
        let next_http = slice.find("http://");
        let next_https = slice.find("https://");
        let rel = match (next_http, next_https) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => break,
        };
        let abs = search_from + rel;
        if let Some(span) = find_loopback_authority(script.get(abs..).unwrap_or_default()) {
            ports.push((abs + span.host_start, abs + span.authority_end, span.port));
            search_from = abs + span.authority_end;
        } else {
            search_from = abs + 7;
        }
    }
    if ports.is_empty() {
        return Ok(None);
    }
    let mut mapped: HashMap<u16, u16> = HashMap::new();
    for &(_, _, port) in &ports {
        if let std::collections::hash_map::Entry::Vacant(slot) = mapped.entry(port) {
            let local_port = ensure_outbound_tunnel(core, home_id, port).await?;
            slot.insert(local_port);
        }
    }
    let mut out = String::with_capacity(script.len() + ports.len() * 8);
    let mut cursor = 0usize;
    for (start, end, port) in ports {
        out.push_str(script.get(cursor..start).unwrap_or_default());
        if let Some(&local_port) = mapped.get(&port) {
            out.push_str(&format!("127.0.0.1:{local_port}"));
        }
        cursor = end;
    }
    out.push_str(script.get(cursor..).unwrap_or_default());
    Ok(Some(out))
}

async fn ensure_outbound_tunnel(
    core: &Arc<Core>,
    home_id: &str,
    local_port: u16,
) -> Result<u16, String> {
    let conn = core
        .hosts()
        .connected(home_id)
        .ok_or_else(|| format!("browser home {} is not connected", name_of(core, home_id)))?;
    let conn_id = conn.stable_id();
    if let Some(cached) = core
        .hosts()
        .browser_tunnels
        .outbound
        .locked()
        .get(&(home_id.to_owned(), local_port))
        .copied()
    {
        if cached.conn_id == conn_id {
            return Ok(cached.remote_local_port);
        }
    }
    let params = params_of::<asks::BrowserTunnel>(&BrowserTunnelParams { port: local_port });
    let answer = ask(
        core,
        home_id,
        asks::BrowserTunnel::METHOD,
        params,
        None,
        ASK_WAIT,
    )
    .await
    .map_err(|error| {
        format!("could not open localhost:{local_port} tunnel on browser home: {error}")
    })?;
    let remote_local_port = answer
        .get("localPort")
        .and_then(Value::as_u64)
        .and_then(|p| u16::try_from(p).ok())
        .filter(|p| *p > 0)
        .ok_or_else(|| "browser home returned no tunnel port".to_owned())?;
    core.hosts().browser_tunnels.outbound.locked().insert(
        (home_id.to_owned(), local_port),
        CachedTunnel {
            conn_id,
            remote_local_port,
        },
    );
    Ok(remote_local_port)
}

/// Runs a `browser.*` tool call sent by linked host `from_host` on this Browser Home's desk.
pub(super) async fn call_here(
    core: &Arc<Core>,
    from_host: &str,
    mut params: BrowserCallParams,
) -> Answer {
    if !params.method.starts_with("browser.") {
        return Err("only browser.* calls may route to a browser home".into());
    }
    if !core.window().is_open() {
        return Err("this host's desk window is closed, so it cannot serve as browser home".into());
    }
    if let Value::Object(map) = &mut params.params {
        if matches!(params.method.as_str(), "browser.drive" | "browser.upload") {
            map.insert("uploadFrom".to_owned(), json!([]));
        }
    }
    let host_tag = from_host.get(..12).unwrap_or(from_host);
    let scoped_agent = params
        .agent_id
        .as_deref()
        .map(|id| format!("remote:{host_tag}:{id}"));
    let pinned = scoped_agent.as_deref();
    let request = HarnessRequest {
        id: super::call_id(),
        project: params.project,
        agent_id: scoped_agent.clone(),
        method: params.method.clone(),
        params: params.params,
    };
    let call = core
        .window()
        .call(
            WindowCall::Harness {
                request: serde_json::to_value(&request).map_err(|error| error.to_string())?,
            },
            "use the browser",
            false,
            pinned,
        )
        .map_err(|error| error.to_string())?;
    match tokio::time::timeout(BROWSER_CALL_WAIT, call.answer).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err("Sikemux's window closed before answering the browser call".into()),
        Err(_) => {
            core.window().forget(call.id);
            Err(format!(
                "browser home timed out answering {}",
                params.method
            ))
        }
    }
}

/// Opens (or reuses) a loopback TCP listener on this Browser Home that forwards connections
/// to `127.0.0.1:<params.port>` on linked host `from_host` over `sikemux/link/1`.
pub(super) async fn open_tunnel_here(
    core: &Arc<Core>,
    from_host: &str,
    params: BrowserTunnelParams,
) -> Answer {
    if params.port == 0 {
        return Err("tunnel port must be non-zero".into());
    }
    let key = (from_host.to_owned(), params.port);
    {
        let mut listeners = core.hosts().browser_tunnels.listeners.locked();
        if let Some(existing) = listeners.get(&key) {
            existing.last_used.store(epoch_ms(), Ordering::Relaxed);
            return Ok(json!({ "localPort": existing.local_port }));
        }
        let host_count = listeners.keys().filter(|(h, _)| h == from_host).count();
        if host_count >= MAX_TUNNELS_PER_HOST {
            let oldest = listeners
                .iter()
                .filter(|((h, _), _)| h == from_host)
                .min_by_key(|(_, entry)| entry.last_used.load(Ordering::Relaxed))
                .map(|(k, _)| k.clone());
            if let Some(old_key) = oldest {
                if let Some(mut old) = listeners.remove(&old_key) {
                    if let Some(stop) = old.stop.take() {
                        let _ = stop.send(());
                    }
                }
            }
        }
    }

    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|error| format!("could not bind loopback tunnel listener: {error}"))?;
    let local_port = listener
        .local_addr()
        .map_err(|error| format!("could not read loopback tunnel port: {error}"))?
        .port();
    let last_used = Arc::new(AtomicU64::new(epoch_ms()));
    let (stop_tx, mut stop_rx) = oneshot::channel();
    {
        let mut listeners = core.hosts().browser_tunnels.listeners.locked();
        if let Some(existing) = listeners.get(&key) {
            existing.last_used.store(epoch_ms(), Ordering::Relaxed);
            return Ok(json!({ "localPort": existing.local_port }));
        }
        listeners.insert(
            key.clone(),
            ListenerEntry {
                local_port,
                last_used: last_used.clone(),
                stop: Some(stop_tx),
            },
        );
    }

    let core_bg = core.clone();
    let peer_host = from_host.to_owned();
    let remote_port = params.port;
    tokio::spawn(async move {
        let mut idle_tick = tokio::time::interval(Duration::from_secs(60));
        idle_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        idle_tick.tick().await;
        loop {
            tokio::select! {
                _ = &mut stop_rx => break,
                _ = idle_tick.tick() => {
                    let idle = epoch_ms().saturating_sub(last_used.load(Ordering::Relaxed));
                    if idle >= TUNNEL_IDLE_MS || !core_bg.hosts().is_connected(&peer_host) {
                        break;
                    }
                }
                accepted = listener.accept() => {
                    let Ok((tcp, _)) = accepted else {
                        break;
                    };
                    last_used.store(epoch_ms(), Ordering::Relaxed);
                    let core_conn = core_bg.clone();
                    let peer = peer_host.clone();
                    tokio::spawn(async move {
                        pump_outbound_tunnel(&core_conn, &peer, remote_port, tcp).await;
                    });
                }
            }
        }
        core_bg
            .hosts()
            .browser_tunnels
            .listeners
            .locked()
            .remove(&key);
    });

    Ok(json!({ "localPort": local_port }))
}

async fn pump_outbound_tunnel(core: &Core, peer_host: &str, remote_port: u16, tcp: TcpStream) {
    let Some(connection) = core.hosts().connected(peer_host) else {
        return;
    };
    let params = params_of::<asks::PortForward>(&PortForwardParams { port: remote_port });
    let Ok((send, recv)) = link::open_stream(
        &connection,
        asks::PortForward::METHOD,
        params,
        PORT_CONNECT_WAIT,
    )
    .await
    else {
        return;
    };
    pump_duplex(tcp, send, recv).await;
}

/// Answers an incoming `portForward` stream from a linked Browser Home by connecting to
/// `127.0.0.1:<port>` on this host and pumping raw bytes over the QUIC stream.
pub(super) async fn serve_port_forward(
    core: &Arc<Core>,
    from_host: &str,
    incoming: Incoming,
    params: Value,
) {
    if core.remote().link(from_host).is_none() {
        incoming
            .reply(Err(Refusal::not_linked(
                super::not_linked(core, from_host).to_string(),
            )))
            .await;
        return;
    }
    let Ok(parsed) = serde_json::from_value::<PortForwardParams>(params) else {
        incoming
            .reply(Err("unreadable portForward params".into()))
            .await;
        return;
    };
    if parsed.port == 0 {
        incoming.reply(Err("port must be non-zero".into())).await;
        return;
    }
    let tcp = match tokio::time::timeout(
        PORT_CONNECT_WAIT,
        TcpStream::connect(("127.0.0.1", parsed.port)),
    )
    .await
    {
        Ok(Ok(stream)) => stream,
        Ok(Err(error)) => {
            incoming
                .reply(Err(format!(
                    "localhost:{} refused connection: {error}",
                    parsed.port
                )
                .into()))
                .await;
            return;
        }
        Err(_) => {
            incoming
                .reply(Err(format!(
                    "localhost:{} timed out connecting",
                    parsed.port
                )
                .into()))
                .await;
            return;
        }
    };
    let Ok((send, recv)) = incoming.reply_stream().await else {
        return;
    };
    pump_duplex(tcp, send, recv).await;
}

async fn pump_duplex(
    mut tcp: TcpStream,
    mut send: iroh::endpoint::SendStream,
    mut recv: iroh::endpoint::RecvStream,
) {
    let (mut tcp_read, mut tcp_write) = tcp.split();
    let to_quic = async {
        let _ = tokio::io::copy(&mut tcp_read, &mut send).await;
        let _ = send.finish();
    };
    let to_tcp = async {
        let _ = tokio::io::copy(&mut recv, &mut tcp_write).await;
        let _ = tokio::io::AsyncWriteExt::shutdown(&mut tcp_write).await;
    };
    tokio::join!(to_quic, to_tcp);
}
