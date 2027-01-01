//! Cross-host visibility for Space blobs stored with `space(action: "blob_put")`.
//!
//! When an agent on a linked host stores a blob, it is pushed to the team's lead host and project
//! home so they can read it immediately even if the writer's host later goes away. Any `blob_get`
//! miss also pulls the missing content-addressed blob on demand from reachable linked hosts,
//! verifying its SHA-256 and size before caching it locally.

use std::collections::HashSet;
use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tempfile::NamedTempFile;
use tokio::task::JoinSet;

use crate::server::connection::blocking;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::space::blobs;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

use super::calls::{self as asks, params_of, HostAsk, PulledFile};
use super::link::{Answer, Received, Refusal};
use super::{ask, pull, route};

const SYNC_WAIT: Duration = Duration::from_secs(10);
const FETCH_WAIT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct KeepSpaceBlobParams {
    pub id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PullSpaceBlobParams {
    pub id: String,
}

/// Pushes a blob just stored here to the team's lead host and the project's home host, if any.
pub(crate) async fn sync_put(core: &Arc<Core>, agent_id: Option<&str>, project: &str, id: &str) {
    if core.servers().all_links().is_empty() || !blobs::is_sha256(id) {
        return;
    }
    let targets = sync_targets(core, agent_id, project);
    if targets.is_empty() {
        return;
    }
    let core_source = core.clone();
    let id_owned = id.to_owned();
    let Ok(source) = blocking(move || blob_file_for_send(&core_source, &id_owned)).await else {
        return;
    };
    let source = Arc::new(source);
    let params = params_of::<asks::KeepSpaceBlob>(&KeepSpaceBlobParams { id: id.to_owned() });
    let mut sends = JoinSet::new();
    for host in targets {
        let (core, params, source) = (core.clone(), params.clone(), source.clone());
        sends.spawn(async move {
            let result = ask(
                &core,
                &host,
                asks::KeepSpaceBlob::METHOD,
                params,
                Some(source.path()),
                SYNC_WAIT,
            )
            .await;
            if let Err(error) = result {
                eprintln!(
                    "sikemux core: could not sync space blob to host {}: {error}",
                    super::name_of(&core, &host)
                );
            }
        });
    }
    while sends.join_next().await.is_some() {}
}

/// Verifies and stores a Space blob pushed by a linked host.
pub(super) async fn keep_here(
    core: &Arc<Core>,
    _host: &str,
    params: KeepSpaceBlobParams,
    body: Option<Received>,
) -> Answer {
    if !blobs::is_sha256(&params.id) {
        return Err("blob id must be 64 lowercase hex characters".into());
    }
    let body = body.ok_or_else(|| "keepSpaceBlob requires a blob body".to_owned())?;
    let worker = core.clone();
    let expected = params.id;
    blocking(move || {
        worker
            .space()
            .blobs()
            .put_verified_file(&expected, body.path())
            .map_err(crate::server::CoreError::from)?;
        Ok(())
    })
    .await
    .map_err(|error| error.to_string())?;
    Ok(Value::Null)
}

/// Returns a locally kept Space blob for a linked host's `PullSpaceBlob`.
pub(super) async fn pull_here(
    core: &Arc<Core>,
    params: PullSpaceBlobParams,
) -> Result<PulledFile, Refusal> {
    if !blobs::is_sha256(&params.id) {
        return Err(Refusal::from("blob id must be 64 lowercase hex characters"));
    }
    let worker = core.clone();
    let id = params.id;
    blocking(move || blob_file_for_send(&worker, &id))
        .await
        .map_err(|error| Refusal::from(error.to_string()))
}

/// Fetches a missing Space blob by sha256 from reachable linked hosts, verifies it, and caches it
/// locally. Returns whether it was found and stored.
pub(crate) async fn fetch_from_linked_hosts(core: &Arc<Core>, id: &str) -> bool {
    if !blobs::is_sha256(id) {
        return false;
    }
    let hosts: Vec<String> = core
        .servers()
        .all_links()
        .into_iter()
        .filter(|link| core.hosts().reachable(&link.id))
        .map(|link| link.id)
        .collect();
    if hosts.is_empty() {
        return false;
    }
    let params = params_of::<asks::PullSpaceBlob>(&PullSpaceBlobParams { id: id.to_owned() });
    let mut pulls = JoinSet::new();
    for host in hosts {
        let (core, params) = (core.clone(), params.clone());
        pulls.spawn(async move {
            tokio::time::timeout(
                FETCH_WAIT,
                pull(&core, &host, asks::PullSpaceBlob::METHOD, params),
            )
            .await
            .ok()?
            .ok()
        });
    }
    let until = tokio::time::Instant::now() + FETCH_WAIT;
    while let Ok(Some(done)) = tokio::time::timeout_at(until, pulls.join_next()).await {
        let Ok(Some(body)) = done else {
            continue;
        };
        let worker = core.clone();
        let expected = id.to_owned();
        let stored = blocking(move || {
            worker
                .space()
                .blobs()
                .put_verified_file(&expected, body.path())
                .map_err(crate::server::CoreError::from)
        })
        .await
        .is_ok();
        if stored {
            pulls.abort_all();
            return true;
        }
    }
    pulls.abort_all();
    false
}

fn blob_file_for_send(core: &Core, id: &str) -> crate::server::CoreResult<PulledFile> {
    let pool = core.space().blobs();
    if let Some(path) = pool.local_path(id) {
        return Ok(PulledFile::Path(path));
    }
    let bytes = pool
        .get_bytes(id, None)
        .map_err(crate::server::CoreError::from)?;
    let mut temp = NamedTempFile::new().map_err(|error| {
        crate::server::CoreError::from(format!("could not stage blob: {error}"))
    })?;
    temp.write_all(&bytes)
        .and_then(|()| temp.flush())
        .map_err(|error| {
            crate::server::CoreError::from(format!("could not stage blob: {error}"))
        })?;
    Ok(PulledFile::Temp(temp))
}

fn sync_targets(core: &Core, agent_id: Option<&str>, project: &str) -> Vec<String> {
    let mut targets = HashSet::new();
    if let Some(host) = agent_id.and_then(|agent| route::lead_host(core, agent)) {
        targets.insert(host);
    }
    if !project.is_empty() {
        if let Some(info) = core
            .workspaces()
            .projects()
            .into_iter()
            .find(|info| core.workspaces().project_of(&info.path) == project)
        {
            if let Some(home) = core.hosts().copies.home_of(core, &info) {
                targets.insert(home.host);
            }
        }
    }
    targets
        .into_iter()
        .filter(|host| core.servers().find_link(host).is_some())
        .collect()
}

#[cfg(test)]
#[path = "space_blobs_tests.rs"]
mod tests;
