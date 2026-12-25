//! Cross-host Browser Home selection, `browser.*` RPC forwarding, and loopback port
//! tunneling over `sikemux/link/1` (ADR 0015 + Decision #512).
//!
//! When an agent runs on a headless host (e.g. a Linux server without an open desk window),
//! its `browser.*` tool calls route E2EE over iroh QUIC to the active Browser Home host.
//! Any loopback URL (`localhost:<port>` / `127.0.0.1:<port>` / `[::1]:<port>`) opens a
//! reverse loopback listener on the Browser Home that tunnels TCP back over the same link.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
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
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;
use sikemux_wire::protocol::WindowCall;

use super::calls::{self as asks, params_of, HostAsk};
use super::link::{self, Answer, Incoming, Received, Refusal};
use super::team::Role as ForeignRole;
use super::{ask, name_of, route, ASK_WAIT};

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

/// Read-only Browser Mesh summary for `sikemux host doctor` and post-install smoke checks.
pub(crate) fn status_json(core: &Core) -> Value {
    let links = core.remote().links();
    let linked_hosts = links.len();
    let connected_hosts = links
        .iter()
        .filter(|link| core.hosts().is_connected(&link.id))
        .count();
    match active(core) {
        Some(BrowserHome::Local) => json!({
            "available": true,
            "mode": "local",
            "linkedHosts": linked_hosts,
            "connectedHosts": connected_hosts,
        }),
        Some(BrowserHome::Remote { host_name, os, .. }) => json!({
            "available": true,
            "mode": "remote",
            "hostName": host_name,
            "os": os,
            "linkedHosts": linked_hosts,
            "connectedHosts": connected_hosts,
        }),
        None => json!({
            "available": false,
            "mode": "none",
            "linkedHosts": linked_hosts,
            "connectedHosts": connected_hosts,
        }),
    }
}

/// Scopes a remote worker's agent id for Browser Home tab ownership without colliding across hosts.
pub(crate) fn remote_browser_agent_id(from_host: &str, agent_id: &str) -> String {
    let host_tag = from_host.get(..12).unwrap_or(from_host);
    format!("remote:{host_tag}:{agent_id}")
}

/// Extracts the underlying worker agent id from a Browser Home remote tab scope.
pub(crate) fn unwrap_remote_agent_id(agent_id: &str) -> &str {
    agent_id
        .strip_prefix("remote:")
        .and_then(|rest| rest.split_once(':').map(|(_, id)| id))
        .filter(|id| !id.is_empty())
        .unwrap_or(agent_id)
}

/// Best connected linked host currently serving as a Browser Home for `agent_id`.
/// Prefers the spawning lead's host when it can serve browser calls so remote workers
/// always land on the person's active desk browser instead of an unrelated idle peer.
pub(crate) fn remote_home_for(
    core: &Core,
    agent_id: Option<&str>,
) -> Option<(String, String, String)> {
    if let Some(id) = agent_id {
        if let Some(lead_host) = route::lead_host(core, id) {
            if core.hosts().is_connected(&lead_host) {
                if let (Some(link), Some(status)) = (
                    core.remote().link(&lead_host),
                    core.hosts().machines.get(&lead_host),
                ) {
                    if status.browser_home || status.has_capability("browser") {
                        return Some((link.id, link.name, status.os));
                    }
                }
            }
        }
    }
    remote_home(core)
}

/// Best connected linked host currently serving as a Browser Home, if any.
pub(crate) fn remote_home(core: &Core) -> Option<(String, String, String)> {
    type HomeRank = (u8, u8, u8, u8, u8, u32, String);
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
        let open_rank = if status.browser_home { 0 } else { 1 };
        let lead_rank = if core
            .hosts()
            .team
            .on(&link.id)
            .iter()
            .any(|foreign| foreign.role == ForeignRole::Lead)
        {
            0
        } else {
            1
        };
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
            open_rank,
            lead_rank,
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
/// tunneling any loopback dev-server ports automatically and transferring local `browser.page`
/// previews as self-contained HTML over the link body channel.
pub(crate) async fn forward_browser(
    core: &Arc<Core>,
    mut request: HarnessRequest,
) -> Result<Value, String> {
    let Some((home_id, home_name, _)) = remote_home_for(core, request.agent_id.as_deref()) else {
        return Err(
            "no browser home is reachable: open Sikemux on this computer or connect a linked host with an open desk window"
                .into(),
        );
    };

    let is_page_preview = request.method == "browser.page";
    let staged_preview = if is_page_preview {
        Some(prepare_remote_page_preview(core, &request).await?)
    } else {
        None
    };

    rewrite_request_loopback(core, &home_id, &mut request).await?;

    let params = params_of::<asks::BrowserCall>(&BrowserCallParams {
        method: request.method,
        params: request.params,
        agent_id: request.agent_id,
        project: request.project,
    });
    let mut answer = ask(
        core,
        &home_id,
        asks::BrowserCall::METHOD,
        params,
        staged_preview.as_ref().map(|file| file.path()),
        BROWSER_CALL_WAIT,
    )
    .await
    .map_err(|error| format!("browser home {home_name}: {error}"))?;
    drop(staged_preview);
    if is_page_preview {
        localize_remote_preview_saved(&mut answer).await?;
    }
    Ok(answer)
}

async fn prepare_remote_page_preview(
    core: &Core,
    request: &HarnessRequest,
) -> Result<tempfile::NamedTempFile, String> {
    let raw_path = request
        .params
        .get("path")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "path is required".to_owned())?;
    let source = PathBuf::from(raw_path);
    if !source.is_absolute() {
        return Err(format!("{} is not an absolute path", source.display()));
    }
    let project = request.project.clone();
    let agent_id = request.agent_id.clone();
    let data_dir = core
        .config()
        .data_dir
        .clone()
        .or_else(sikemux_process::paths::data_dir);
    let agent_cwd = agent_id
        .as_deref()
        .and_then(|id| core.workspaces().agent(id))
        .map(|agent| agent.cwd.to_string_lossy().into_owned())
        .filter(|cwd| !cwd.is_empty() && cwd != &project);
    tokio::task::spawn_blocking(move || {
        let temp_roots = sikemux_process::files::temp_roots_with(
            &std::env::temp_dir(),
            data_dir.as_deref(),
            agent_id.as_deref(),
        );
        let mut roots = sikemux_pages::allowed_page_roots_with(&project, &source, &temp_roots);
        if let Some(cwd) = agent_cwd.as_deref() {
            for root in sikemux_pages::allowed_local_roots(cwd, None, false) {
                if !roots.contains(&root) {
                    roots.push(root);
                }
            }
        }
        let root_refs: Vec<&Path> = roots.iter().map(PathBuf::as_path).collect();
        let html = sikemux_pages::build_preview(&source, &root_refs)?;
        let mut staged = tempfile::Builder::new()
            .prefix("sikemux-page-preview-")
            .suffix(".html")
            .tempfile_in(sikemux_process::files::usable_temp_dir())
            .map_err(|error| format!("could not stage preview for transfer: {error}"))?;
        staged
            .write_all(html.as_bytes())
            .map_err(|error| format!("could not write staged preview: {error}"))?;
        staged
            .flush()
            .map_err(|error| format!("could not flush staged preview: {error}"))?;
        Ok(staged)
    })
    .await
    .map_err(|error| error.to_string())?
}

async fn localize_remote_preview_saved(answer: &mut Value) -> Result<(), String> {
    let Some(map) = answer.as_object_mut() else {
        return Ok(());
    };
    if !map.get("saved").is_some_and(Value::is_string) {
        return Ok(());
    }
    let Some(encoded) = map.get("data").and_then(Value::as_str).map(str::to_owned) else {
        map.remove("saved");
        return Ok(());
    };
    let local_saved = tokio::task::spawn_blocking(move || {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&encoded)
            .map_err(|error| format!("could not decode remote preview screenshot: {error}"))?;
        let path = sikemux_process::files::usable_temp_dir().join(format!(
            "sikemux-element-{}.jpg",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::write(&path, bytes)
            .map_err(|error| format!("could not write {}: {error}", path.display()))?;
        Ok::<PathBuf, String>(path)
    })
    .await
    .map_err(|error| error.to_string())??;
    map.insert("saved".to_owned(), json!(local_saved));
    Ok(())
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
    body: Option<Received>,
) -> Answer {
    if !params.method.starts_with("browser.") {
        return Err("only browser.* calls may route to a browser home".into());
    }
    if !core.window().is_open() {
        return Err("this host's desk window is closed, so it cannot serve as browser home".into());
    }
    if let Value::Object(map) = &mut params.params {
        map.remove("_prebuilt");
        if matches!(params.method.as_str(), "browser.drive" | "browser.upload") {
            map.insert("uploadFrom".to_owned(), json!([]));
        }
    }
    let is_page_preview = params.method == "browser.page";
    let _staged_preview = if is_page_preview {
        let Some(received) = body else {
            return Err("remote page preview requires transferred page content".into());
        };
        let (dir, staged_path) = stage_remote_page_preview(received).await?;
        if !params.params.is_object() {
            params.params = json!({});
        }
        if let Value::Object(map) = &mut params.params {
            map.insert("path".to_owned(), json!(staged_path));
            map.insert("_prebuilt".to_owned(), json!(true));
        }
        // Restrict Browser Home's allowed_page_roots to only the isolated staged temp folder.
        params.project = String::new();
        Some(dir)
    } else {
        drop(body);
        None
    };
    let scoped_agent = params
        .agent_id
        .as_deref()
        .map(|id| remote_browser_agent_id(from_host, id));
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
    let outcome = match tokio::time::timeout(BROWSER_CALL_WAIT, call.answer).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err("Sikemux's window closed before answering the browser call".into()),
        Err(_) => {
            core.window().forget(call.id);
            Err(format!(
                "browser home timed out answering {}",
                params.method
            ))
        }
    };
    if is_page_preview {
        if let Ok(ref value) = outcome {
            cleanup_remote_preview_saved(value);
        }
    }
    outcome
}

async fn stage_remote_page_preview(
    received: Received,
) -> Result<(tempfile::TempDir, PathBuf), String> {
    tokio::task::spawn_blocking(move || {
        let size = std::fs::metadata(received.path())
            .map_err(|_| "transferred preview file is missing".to_owned())?
            .len();
        if size > sikemux_pages::MAX_PAGE_BYTES as u64 {
            return Err(format!(
                "transferred preview page is {:.1} MiB; the limit is 15 MiB",
                size as f64 / (1024.0 * 1024.0)
            ));
        }
        let html = std::fs::read_to_string(received.path())
            .map_err(|_| "transferred preview page is not UTF-8 text".to_owned())?;
        if html.len() > sikemux_pages::MAX_PAGE_BYTES {
            return Err(format!(
                "transferred preview page is {:.1} MiB; the limit is 15 MiB",
                html.len() as f64 / (1024.0 * 1024.0)
            ));
        }
        drop(received);
        let dir = tempfile::Builder::new()
            .prefix("sikemux-remote-preview-")
            .tempdir_in(sikemux_process::files::usable_temp_dir())
            .map_err(|error| format!("could not stage remote preview: {error}"))?;
        let staged_path = dir.path().join("preview.html");
        std::fs::write(&staged_path, html.as_bytes())
            .map_err(|error| format!("could not write staged remote preview: {error}"))?;
        Ok((dir, staged_path))
    })
    .await
    .map_err(|error| error.to_string())?
}

fn cleanup_remote_preview_saved(answer: &Value) {
    let Some(raw) = answer.get("saved").and_then(Value::as_str) else {
        return;
    };
    let path = Path::new(raw);
    let is_element_shot = path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("sikemux-element-") && name.ends_with(".jpg"));
    if !is_element_shot {
        return;
    }
    let Ok(temp_root) =
        sikemux_process::files::real_path(sikemux_process::files::usable_temp_dir())
    else {
        return;
    };
    let Ok(real_saved) = sikemux_process::files::real_path(path) else {
        return;
    };
    if real_saved.parent() == Some(temp_root.as_path()) && real_saved.is_file() {
        let _ = std::fs::remove_file(&real_saved);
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

#[cfg(test)]
#[path = "browser_mesh_tests.rs"]
mod tests;
