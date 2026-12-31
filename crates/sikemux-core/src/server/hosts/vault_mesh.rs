//! Cross-host Vault RPC routing over `sikemux/link/1`.
//!
//! When a worker runs on a headless remote host without an open desk window, its
//! `vault.list`, `vault.fill`, and `vault.request` tool calls route to its spawning
//! lead's host so the worker sees the person's Vault metadata, blind-fills directly
//! into the lead's Browser Home window, and opens native Vault cards on the lead's desk.
//! Plaintext secrets never cross the host link.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::cli::protocol::HarnessRequest;
use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use crate::server::Core;

use super::browser_mesh::remote_browser_agent_id;
use super::calls::{self as asks, params_of, HostAsk};
use super::link::Answer;
use super::team::Role as ForeignRole;
use super::{ask, route};

const VAULT_CALL_WAIT: Duration = Duration::from_secs(75);
const REMOTE_FILE_PATH_ERROR: &str =
    "filePath cannot be uploaded from a remote host; ask the person to attach the document in the Vault card instead";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct VaultCallParams {
    pub method: String,
    pub params: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead_id: Option<String>,
    #[serde(default)]
    pub project: String,
}

/// Resolves the connected lead host that owns the Vault for `agent_id`, if any.
pub(crate) fn remote_home_for(
    core: &Core,
    agent_id: Option<&str>,
) -> Option<(String, String, Option<String>)> {
    if core.host_mode().is_org_shed() {
        return None;
    }
    let id = agent_id?;
    let (lead_host, lead_id) = route::lead_remote(core, id)?;
    if !core.hosts().is_connected(&lead_host) {
        return None;
    }
    let link = core.servers().find_link(&lead_host)?;
    Some((link.id, link.name, Some(lead_id)))
}

pub(crate) fn is_unsupported_vault_call(error: &str) -> bool {
    error.contains("does not know vaultCall")
}

/// Forwards a `vault.*` tool request from a headless remote worker to its lead's host.
pub(crate) async fn forward_vault(
    core: &Arc<Core>,
    request: HarnessRequest,
) -> Result<Value, String> {
    if request.method == "vault.request" && has_file_path(&request.params) {
        return Err(REMOTE_FILE_PATH_ERROR.into());
    }
    let Some((home_id, home_name, lead_id)) = remote_home_for(core, request.agent_id.as_deref())
    else {
        return Err("no connected lead host is reachable for vault access".into());
    };
    let params = params_of::<asks::VaultCall>(&VaultCallParams {
        method: request.method,
        params: request.params,
        agent_id: request.agent_id,
        lead_id,
        project: request.project,
    });
    ask(
        core,
        &home_id,
        asks::VaultCall::METHOD,
        params,
        None,
        VAULT_CALL_WAIT,
    )
    .await
    .map_err(|error| format!("vault host {home_name}: {error}"))
}

fn has_file_path(params: &Value) -> bool {
    params.get("filePath").is_some_and(|value| !value.is_null())
}

fn authorize_remote_caller(
    core: &Core,
    from_host: &str,
    agent_id: Option<&str>,
    lead_id: Option<&str>,
) -> Result<(String, Option<String>), String> {
    let raw_id = agent_id
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| "vault call requires the calling agent's id".to_owned())?;

    if let Some(foreign) = core.hosts().team.get(raw_id) {
        if foreign.host == from_host && foreign.role == ForeignRole::Worker {
            return Ok((raw_id.to_owned(), Some(foreign.project)));
        }
    }

    if let Some(lead) = lead_id.map(str::trim).filter(|id| !id.is_empty()) {
        if let Some(worker) = core.hosts().team.on(from_host).into_iter().find(|foreign| {
            foreign.role == ForeignRole::Worker && foreign.parent.as_deref() == Some(lead)
        }) {
            return Ok((raw_id.to_owned(), Some(worker.project)));
        }
    }

    Err("agent is not a team worker for this host".into())
}

enum VaultOp {
    List,
    Fill,
    Request,
    Read,
}

/// Runs a `vault.*` tool call sent by a linked worker host on this lead host without
/// ever returning plaintext secrets over the link.
pub(super) async fn call_here(
    core: &Arc<Core>,
    from_host: &str,
    params: VaultCallParams,
) -> Answer {
    if core.host_mode().is_org_shed() {
        return Err("org shed hosts do not serve remote Vault Mesh calls".into());
    }
    let op = match params.method.as_str() {
        "vault.list" => VaultOp::List,
        "vault.fill" => VaultOp::Fill,
        "vault.request" => VaultOp::Request,
        "vault.read" => VaultOp::Read,
        _ => {
            return Err(
                "only vault.list, vault.fill, vault.request, and vault.read may route over host links"
                    .into(),
            );
        }
    };

    let (raw_agent_id, local_project) = authorize_remote_caller(
        core,
        from_host,
        params.agent_id.as_deref(),
        params.lead_id.as_deref(),
    )?;
    let project = local_project.unwrap_or(params.project);

    match op {
        VaultOp::List => {
            let request = HarnessRequest {
                id: super::call_id(),
                project,
                agent_id: Some(raw_agent_id),
                method: params.method,
                params: params.params,
            };
            crate::server::agent_vault::tool_list(core, &request)
        }
        VaultOp::Fill => {
            // Scope agent_id identically to browser_mesh::call_here so blind-fill targets the
            // remote worker's own browser tab on this host's Browser Home window.
            let request = HarnessRequest {
                id: super::call_id(),
                project,
                agent_id: Some(remote_browser_agent_id(from_host, &raw_agent_id)),
                method: params.method,
                params: params.params,
            };
            crate::server::agent_vault::tool_fill_local(core, request).await
        }
        VaultOp::Request => {
            if has_file_path(&params.params) {
                return Err(REMOTE_FILE_PATH_ERROR.into());
            }
            let request = HarnessRequest {
                id: super::call_id(),
                project,
                agent_id: Some(raw_agent_id),
                method: params.method,
                params: params.params,
            };
            crate::server::agent_vault::tool_request_local(core, &request).await
        }
        VaultOp::Read => {
            let request = HarnessRequest {
                id: super::call_id(),
                project,
                agent_id: Some(raw_agent_id),
                method: params.method,
                params: params.params,
            };
            crate::server::agent_vault::tool_read_local(core, &request).await
        }
    }
}
