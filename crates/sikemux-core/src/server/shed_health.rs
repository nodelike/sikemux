//! Self-hosted Org Shed `/healthz` and `/readyz` HTTP probe listener and graceful drain routine.

use std::sync::Arc;

use serde_json::json;
use sikemux_process::clock::epoch_ms;
use sikemux_view::device::ShedDrainState;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::server::board_state::BoardParts;
use crate::server::changed::{ChangedCore, What};
use crate::server::parts::{PartCore, Parts};
use crate::server::remote_state::RemoteParts;
use crate::server::Core;

/// Transitions an Org Shed into `Draining`, interrupts active runs with a structured drain reason,
/// flushes durable state, releases all leases held by this Shed, and transitions to `Standby`.
pub fn begin_shed_drain(core: &Core) -> ShedDrainSummary {
    let now = epoch_ms();
    core.host_mode().set_drain_state(ShedDrainState::Draining);
    core.changed(What::ViewNow);

    let interrupted_runs = core
        .boards()
        .runs
        .interrupt_active_for_drain("shed_drain", now);

    let mut seen_hosts = std::collections::HashSet::new();
    let released_leases: usize = core
        .servers()
        .all()
        .into_iter()
        .filter_map(|server| server.remote.core_id())
        .filter(|host_id| seen_hosts.insert(host_id.clone()))
        .map(|host_id| core.leases().release_all_for_host(&host_id, now))
        .sum();

    core.flush_parts();
    core.host_mode().set_drain_state(ShedDrainState::Standby);
    core.changed(What::ViewNow);

    ShedDrainSummary {
        interrupted_runs,
        released_leases,
        drain_state: ShedDrainState::Standby,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShedDrainSummary {
    pub interrupted_runs: usize,
    pub released_leases: usize,
    pub drain_state: ShedDrainState,
}

/// Runs a lightweight HTTP/1.1 probe listener serving `GET /healthz` and `GET /readyz`.
pub async fn serve(core: Arc<Core>, bind_addr: String) {
    let listener = match TcpListener::bind(&bind_addr).await {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("sikemux shed: failed to bind health listener on {bind_addr}: {error}");
            return;
        }
    };
    eprintln!("sikemux shed: health probes listening on http://{bind_addr} (/healthz, /readyz)");
    loop {
        let Ok((mut stream, _)) = listener.accept().await else {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            continue;
        };
        let core = core.clone();
        sikemux_base::runtime::spawn_task(async move {
            let mut buf = [0u8; 1024];
            let Ok(read) = stream.read(&mut buf).await else {
                return;
            };
            if read == 0 {
                return;
            }
            let request = String::from_utf8_lossy(buf.get(..read).unwrap_or_default());
            let path = request
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .unwrap_or("/");
            let (status, body) = response_for(&core, path);
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(reply.as_bytes()).await;
            let _ = stream.shutdown().await;
        });
    }
}

pub(crate) fn response_for(core: &Core, path: &str) -> (&'static str, String) {
    let now = epoch_ms();
    let mode = core.host_mode().mode().as_str();
    let meta = core.host_mode().shed_meta();
    let drain_state = core
        .host_mode()
        .drain_state()
        .unwrap_or(ShedDrainState::Active);
    let mut seen_hosts = std::collections::HashSet::new();
    let active_leases: u32 = core
        .servers()
        .all()
        .into_iter()
        .filter_map(|server| server.remote.core_id())
        .filter(|host_id| seen_hosts.insert(host_id.clone()))
        .map(|host_id| core.leases().active_count_for_host(&host_id, now))
        .sum();
    response_for_state(mode, meta, drain_state, active_leases, path)
}

fn response_for_state(
    mode: &str,
    meta: Option<sikemux_view::device::ShedMeta>,
    drain_state: ShedDrainState,
    active_leases: u32,
    path: &str,
) -> (&'static str, String) {
    match path {
        "/healthz" => (
            "200 OK",
            json!({
                "ok": true,
                "mode": mode,
                "shed": meta,
                "activeLeases": active_leases,
            })
            .to_string(),
        ),
        "/readyz" => {
            let ready = drain_state == ShedDrainState::Active;
            let status = if ready {
                "200 OK"
            } else {
                "503 Service Unavailable"
            };
            (
                status,
                json!({
                    "ready": ready,
                    "drainState": drain_state,
                    "activeLeases": active_leases,
                })
                .to_string(),
            )
        }
        _ => ("404 Not Found", json!({ "error": "not found" }).to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sikemux_view::device::ShedMeta;

    #[test]
    fn healthz_and_readyz_reflect_shed_drain_transitions() {
        let meta = ShedMeta {
            shed_id: "shed-1".to_owned(),
            org_id: "org-1".to_owned(),
            org_name: "Acme".to_owned(),
            always_on: true,
            drain_state: ShedDrainState::Active,
            policy_version: Some(1),
        };

        let (status, body) = response_for_state(
            "org-shed",
            Some(meta.clone()),
            ShedDrainState::Active,
            2,
            "/healthz",
        );
        assert_eq!(status, "200 OK");
        assert!(body.contains("\"ok\":true"));
        assert!(body.contains("\"activeLeases\":2"));

        let (status, body) = response_for_state(
            "org-shed",
            Some(meta.clone()),
            ShedDrainState::Active,
            2,
            "/readyz",
        );
        assert_eq!(status, "200 OK");
        assert!(body.contains("\"ready\":true"));

        let (status, body) = response_for_state(
            "org-shed",
            Some(meta.clone()),
            ShedDrainState::Draining,
            1,
            "/readyz",
        );
        assert_eq!(status, "503 Service Unavailable");
        assert!(body.contains("\"ready\":false"));

        let (status, body) = response_for_state(
            "org-shed",
            Some(meta),
            ShedDrainState::Standby,
            0,
            "/readyz",
        );
        assert_eq!(status, "503 Service Unavailable");
        assert!(body.contains("\"ready\":false"));

        let (status, _) =
            response_for_state("org-shed", None, ShedDrainState::Active, 0, "/unknown");
        assert_eq!(status, "404 Not Found");
    }
}
