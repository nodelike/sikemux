//! Which projects the account's teammates share with its orgs, and from which host, kept in the
//! account folder. The account says shares.changed or orgs.changed when it changes, and the host
//! reads it again then and each time its live connection comes back.

use reqwest::{Method, StatusCode};

use super::api::{as_host_on, host_request_on, host_send_any_on, Upload};
use super::{folder_for, kept};
use crate::accounts::protocol::{
    ApiError, OrgRepoRequest, OrgRepoRequestCreate, PeerTicket, PeerTicketRequest, ShareMove,
    ShareRegistration, ShareRegistry, ShareRemoval, ShareRename,
};
use crate::server::registry::ServerContext;
use crate::server::remote_state::RemoteParts;
use crate::server::{Core, CoreError, CoreResult};

const FILE: &str = "shares.json";
const PATH: &str = "/v1/account/shares";

fn canonicalize_registry(server: &ServerContext, mut registry: ShareRegistry) -> ShareRegistry {
    for list in &mut registry.orgs {
        list.org = server.canonical_org_id(&list.org);
    }
    registry
}

/// The registry of a single `server` as it last answered (with canonical `OrgRef` IDs).
pub async fn read_on(core: &Core, server: &ServerContext) -> Option<ShareRegistry> {
    let (owner, dir) = (server.remote.owner()?, folder_for(core, server)?);
    kept::read::<ShareRegistry>(&dir, FILE, &owner)
        .await
        .map(|registry| canonicalize_registry(server, registry))
}

/// Merged share registry across all configured servers; none while no server has answered.
pub async fn read_all(core: &Core) -> Option<ShareRegistry> {
    let mut merged = Vec::new();
    let mut heard_any = false;
    for server in core.servers().list() {
        if let Some(registry) = read_on(core, &server).await {
            heard_any = true;
            merged.extend(registry.orgs);
        }
    }
    heard_any.then_some(ShareRegistry { orgs: merged })
}

/// The unified registry across all connected servers; none while signed out or not answered yet.
pub async fn read(core: &Core) -> Option<ShareRegistry> {
    read_all(core).await
}

/// Reads the registry again from one `server`, answering it only if the server answered.
pub async fn refresh_on(core: &Core, server: &ServerContext) -> Option<ShareRegistry> {
    kept::refresh_on::<ShareRegistry>(core, server, PATH, FILE)
        .await
        .map(|registry| canonicalize_registry(server, registry))
}

/// Refreshes the share registry across all signed-in servers and returns the merged result.
pub async fn refresh_all(core: &Core) -> Option<ShareRegistry> {
    let mut merged = Vec::new();
    let mut heard_any = false;
    for server in core.servers().list() {
        if server.remote.owner().is_none() {
            continue;
        }
        if let Some(registry) = refresh_on(core, &server).await {
            heard_any = true;
            merged.extend(registry.orgs);
        }
    }
    heard_any.then_some(ShareRegistry { orgs: merged })
}

/// Reads the registry again from all signed-in servers.
pub async fn refresh(core: &Core) -> Option<ShareRegistry> {
    refresh_all(core).await
}

/// Shares `project` with `org` from `host`, or moves it there. Routes strictly to the owning
/// server for `registration.org` (zero cross-server fallback).
pub async fn register(core: &Core, registration: &ShareRegistration) -> CoreResult<()> {
    let (server, raw_org) = core
        .servers()
        .for_org_str(&registration.org)
        .ok_or_else(|| CoreError::from("no connected server owns that organization"))?;
    let outbound = ShareRegistration {
        org: raw_org.into_inner(),
        project: registration.project.clone(),
        host: registration.host.clone(),
        repo: registration.repo.clone(),
        project_id: registration.project_id.clone(),
    };
    let mut tries = 0;
    loop {
        tries += 1;
        let response = send_on(&server, Method::PUT, PATH, &outbound).await?;
        let status = response.status();
        if status.is_success() {
            if server.account.pending_approval_reason().is_some() {
                server.account.clear_pending_approval();
                super::show_on(core, &server).await;
            }
            return Ok(());
        }
        if status != StatusCode::CONFLICT || tries == 2 {
            return Err(refused_on(core, &server, response).await);
        }
    }
}

/// Moves a share to the project's home. The account refuses when the share is gone.
pub async fn move_share(core: &Core, share: &ShareMove) -> CoreResult<()> {
    let (server, raw_org) = core
        .servers()
        .for_org_str(&share.org)
        .ok_or_else(|| CoreError::from("no connected server owns that organization"))?;
    let outbound = ShareMove {
        org: raw_org.into_inner(),
        project: share.project.clone(),
        host: share.host.clone(),
    };
    let body = serde_json::to_value(&outbound)?;
    host_request_on(
        core,
        &server,
        Method::POST,
        &format!("{PATH}/move"),
        Some(body),
    )
    .await?;
    Ok(())
}

/// What the account did with a renamed project's share.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Renamed {
    Moved,
    /// The account shares the old name with no org.
    Nothing,
    /// Another of the person's hosts holds the share; it moves it once it sees the rename.
    HeldElsewhere,
}

/// Moves the account's share of a renamed project to its new name across signed-in servers.
pub async fn rename_share(core: &Core, rename: &ShareRename) -> CoreResult<Renamed> {
    let mut outcome = Renamed::Nothing;
    let mut last_error: Option<CoreError> = None;
    for server in core.servers().list() {
        if server.remote.owner().is_none() {
            continue;
        }
        match send_on(&server, Method::POST, &format!("{PATH}/rename"), rename).await {
            Ok(response) => match response.status() {
                status if status.is_success() => {
                    if server.account.pending_approval_reason().is_some() {
                        server.account.clear_pending_approval();
                        super::show_on(core, &server).await;
                    }
                    return Ok(Renamed::Moved);
                }
                StatusCode::CONFLICT => {}
                StatusCode::FORBIDDEN => {
                    let said = response.text().await.unwrap_or_default();
                    if let Some(reason) =
                        crate::accounts::auth_config::device_pending_approval_reason(
                            StatusCode::FORBIDDEN.as_u16(),
                            &said,
                        )
                    {
                        server.account.set_pending_approval(Some(reason.clone()));
                        server.set_reach(
                            sikemux_view::device::ServerReach::PendingApproval,
                            Some(reason.clone()),
                        );
                        super::show_on(core, &server).await;
                        last_error = Some(reason.into());
                    } else {
                        outcome = Renamed::HeldElsewhere;
                    }
                }
                _ => last_error = Some(refused_on(core, &server, response).await),
            },
            Err(error) => last_error = Some(error),
        }
    }
    if outcome == Renamed::HeldElsewhere {
        return Ok(Renamed::HeldElsewhere);
    }
    if let Some(error) = last_error {
        return Err(error);
    }
    Ok(Renamed::Nothing)
}

async fn send_on(
    server: &ServerContext,
    method: Method,
    path: &str,
    body: &impl serde::Serialize,
) -> CoreResult<reqwest::Response> {
    let body = Upload {
        bytes: serde_json::to_vec(body)?,
        content_type: "application/json".into(),
        headers: Vec::new(),
    };
    host_send_any_on(server, method, path, Some(body)).await
}

async fn refused_on(core: &Core, server: &ServerContext, response: reqwest::Response) -> CoreError {
    let status = response.status();
    let said = response.text().await.unwrap_or_default();
    if let Some(reason) =
        crate::accounts::auth_config::device_pending_approval_reason(status.as_u16(), &said)
    {
        server.account.set_pending_approval(Some(reason.clone()));
        server.set_reach(
            sikemux_view::device::ServerReach::PendingApproval,
            Some(reason.clone()),
        );
        super::show_on(core, server).await;
        return reason.into();
    }
    if let Ok(parsed) = sikemux_base::json::from_str::<ApiError>(&said) {
        return parsed.error.message.into();
    }
    format!("the accounts server answered {status}: {said}").into()
}

/// Submits a repository address to an org's admins for allowlist approval.
pub async fn request_repo_approval(
    core: &Core,
    org: &str,
    target: &str,
) -> CoreResult<OrgRepoRequest> {
    let (server, raw_org) = core
        .servers()
        .for_org_str(org)
        .ok_or_else(|| CoreError::from("no connected server owns that organization"))?;
    let path = format!("/v1/orgs/{}/repo-requests", raw_org.as_str());
    let body = OrgRepoRequestCreate {
        target: target.to_owned(),
    };
    let response = send_on(&server, Method::POST, &path, &body).await?;
    if !response.status().is_success() {
        return Err(refused_on(core, &server, response).await);
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|error| format!("the accounts server answer could not be read: {error}"))?;
    serde_json::from_slice::<serde_json::Value>(&bytes)
        .and_then(serde_json::from_value::<OrgRepoRequest>)
        .map_err(|error| format!("the accounts server answer could not be read: {error}").into())
}

/// Stops sharing `project` with `org`, whether or not it was shared.
pub async fn remove(core: &Core, removal: &ShareRemoval) -> CoreResult<()> {
    let (server, raw_org) = core
        .servers()
        .for_org_str(&removal.org)
        .ok_or_else(|| CoreError::from("no connected server owns that organization"))?;
    let outbound = ShareRemoval {
        org: raw_org.into_inner(),
        project: removal.project.clone(),
    };
    let body = serde_json::to_value(&outbound)?;
    host_request_on(
        core,
        &server,
        Method::POST,
        &format!("{PATH}/remove"),
        Some(body),
    )
    .await?;
    Ok(())
}

/// The server's word, good for a few minutes, that this host belongs to a member of the org, for
/// the teammate's host that shares a project with it. Routes strictly to the owning server.
pub async fn ticket(core: &Core, request: &PeerTicketRequest) -> CoreResult<PeerTicket> {
    let (server, raw_org) = core
        .servers()
        .for_org_str(&request.org)
        .ok_or_else(|| CoreError::from("no connected server owns that organization"))?;
    let outbound = PeerTicketRequest {
        org: raw_org.into_inner(),
        host: request.host.clone(),
    };
    ticket_on(core, &server, &outbound).await
}

/// Fetches a peer ticket directly from `server` for a server-local `request`.
pub async fn ticket_on(
    core: &Core,
    server: &ServerContext,
    request: &PeerTicketRequest,
) -> CoreResult<PeerTicket> {
    let body = serde_json::to_value(request)?;
    as_host_on(
        core,
        server,
        Method::POST,
        "/v1/account/peer-tickets",
        Some(body),
    )
    .await
}
