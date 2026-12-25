//! Cross-org federation registry, v2 peer ticket minting, and E2EE 72h dead-drop mailbox HTTP
//! client. The account server signals `federation.changed` and `dead_drop.ready` on `/v1/live`,
//! and the host also reconciles both on every `Link::Live` reconnect.

use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use sikemux_accounts::peer::{DeadDropEnvelope, PeerTicketV2};

use super::api::{as_host_on, host_send_any_on, Upload};
use super::{folder_for, kept};
use crate::accounts::protocol::ApiError;
use crate::accounts::ServerId;
use crate::server::registry::ServerContext;
use crate::server::remote_state::RemoteParts;
use crate::server::{Core, CoreError, CoreResult};

const FILE: &str = "federations.json";
const FEDERATIONS_PATH: &str = "/v1/account/federations";
const TICKET_V2_PATH: &str = "/v1/account/peer-tickets/v2";
const DEAD_DROPS_PATH: &str = "/v1/account/dead-drops";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FederationHost {
    pub member_id: String,
    #[serde(default)]
    pub member_name: String,
    pub host_key: String,
    #[serde(default)]
    pub online: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FederationRecord {
    pub federation_id: String,
    pub status: String,
    #[serde(default)]
    pub allowed_caps: Vec<String>,
    #[serde(default)]
    pub revocation_epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_daily_wakes: Option<u32>,
    pub local_org_id: String,
    #[serde(default)]
    pub local_org_name: String,
    #[serde(default)]
    pub local_project_binding: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_project_id: Option<String>,
    #[serde(default)]
    pub local_label: String,
    pub peer_org_id: String,
    #[serde(default)]
    pub peer_org_name: String,
    #[serde(default)]
    pub peer_project_binding: String,
    #[serde(default)]
    pub peer_project_scope: String,
    #[serde(default)]
    pub peer_label: String,
    #[serde(default)]
    pub peer_hosts: Vec<FederationHost>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_id: Option<ServerId>,
}

impl FederationRecord {
    pub fn is_active(&self) -> bool {
        self.status.eq_ignore_ascii_case("active")
    }

    pub fn allows_cap(&self, cap: &str) -> bool {
        self.allowed_caps.iter().any(|c| c == cap)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FederationList {
    #[serde(default)]
    pub federations: Vec<FederationRecord>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerTicketV2Request {
    pub from_org: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_org: Option<String>,
    pub to: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub federation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub caps: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_secs: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeadDropPostRequest {
    pub envelope: DeadDropEnvelope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket: Option<PeerTicketV2>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_org: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_org: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub federation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeadDropPostResponse {
    #[serde(default)]
    pub queued: bool,
    #[serde(default)]
    pub duplicate: bool,
    pub message_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeadDropPostOutcome {
    Queued(DeadDropPostResponse),
    Conflict(String),
    QuotaExceeded(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeadDropListResponse {
    #[serde(default)]
    pub envelopes: Vec<DeadDropEnvelope>,
    #[serde(default)]
    pub has_more: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeadDropAckResponse {
    #[serde(default)]
    pub acknowledged: bool,
    #[serde(default)]
    pub deleted: bool,
    pub message_id: String,
}

fn canonicalize_list(server: &ServerContext, mut list: FederationList) -> FederationList {
    for record in &mut list.federations {
        record.local_org_id = server.canonical_org_id(&record.local_org_id);
        record.server_id = Some(server.server_id.clone());
    }
    list
}

/// Reads the last cached federation list for `server` from disk.
pub async fn read_on(core: &Core, server: &ServerContext) -> Option<FederationList> {
    let (owner, dir) = (server.remote.owner()?, folder_for(core, server)?);
    kept::read::<FederationList>(&dir, FILE, &owner)
        .await
        .map(|list| canonicalize_list(server, list))
}

/// Reads and merges cached federations across all configured servers.
pub async fn read_all(core: &Core) -> Option<FederationList> {
    let mut merged = Vec::new();
    let mut heard_any = false;
    for server in core.servers().list() {
        if let Some(list) = read_on(core, &server).await {
            heard_any = true;
            merged.extend(list.federations);
        }
    }
    heard_any.then_some(FederationList {
        federations: merged,
    })
}

/// Fetches `GET /v1/account/federations` on `server` and persists it in the server's account folder.
pub async fn refresh_on(core: &Core, server: &ServerContext) -> Option<FederationList> {
    kept::refresh_on::<FederationList>(core, server, FEDERATIONS_PATH, FILE)
        .await
        .map(|list| canonicalize_list(server, list))
}

/// Refreshes federations across all signed-in servers.
pub async fn refresh_all(core: &Core) -> Option<FederationList> {
    let mut merged = Vec::new();
    let mut heard_any = false;
    for server in core.servers().list() {
        if server.remote.owner().is_none() {
            continue;
        }
        if let Some(list) = refresh_on(core, &server).await {
            heard_any = true;
            merged.extend(list.federations);
        }
    }
    heard_any.then_some(FederationList {
        federations: merged,
    })
}

/// Mints a `PeerTicketV2` from `server` for a server-local `request`.
pub async fn ticket_v2_on(
    core: &Core,
    server: &ServerContext,
    request: &PeerTicketV2Request,
) -> CoreResult<PeerTicketV2> {
    let body = serde_json::to_value(request)?;
    as_host_on(core, server, Method::POST, TICKET_V2_PATH, Some(body)).await
}

/// Mints a `PeerTicketV2`, routing strictly to the server owning `request.from_org`.
pub async fn ticket_v2(core: &Core, request: &PeerTicketV2Request) -> CoreResult<PeerTicketV2> {
    let (server, raw_from_org) = core
        .servers()
        .for_org_str(&request.from_org)
        .ok_or_else(|| CoreError::from("no connected server owns that organization"))?;
    let raw_to_org = match &request.to_org {
        Some(to_org) if to_org == &request.from_org => Some(raw_from_org.clone()),
        Some(to_org) => Some(
            core.servers()
                .for_org_str(to_org)
                .map(|(_, raw)| raw)
                .unwrap_or_else(|| to_org.clone()),
        ),
        None => None,
    };
    let outbound = PeerTicketV2Request {
        from_org: raw_from_org,
        to_org: raw_to_org,
        to: request.to.clone(),
        federation_id: request.federation_id.clone(),
        project_scope: request.project_scope.clone(),
        project_id: request.project_id.clone(),
        caps: request.caps.clone(),
        ttl_secs: request.ttl_secs,
    };
    ticket_v2_on(core, &server, &outbound).await
}

async fn refused(response: reqwest::Response) -> String {
    let status = response.status();
    let said = response.text().await.unwrap_or_default();
    if let Ok(parsed) = serde_json::from_str::<ApiError>(&said) {
        return parsed.error.message;
    }
    format!("the accounts server answered {status}: {said}")
}

/// Uploads an E2EE dead-drop envelope to `POST /v1/account/dead-drops` on `server`.
pub async fn post_dead_drop_on(
    server: &ServerContext,
    request: &DeadDropPostRequest,
) -> CoreResult<DeadDropPostOutcome> {
    let body = Upload {
        bytes: serde_json::to_vec(request)?,
        content_type: "application/json".into(),
        headers: Vec::new(),
    };
    let response = host_send_any_on(server, Method::POST, DEAD_DROPS_PATH, Some(body)).await?;
    let status = response.status();
    if status.is_success() {
        let bytes = response.bytes().await.map_err(|error| {
            CoreError::unreachable("the accounts server's dead-drop response broke off", &error)
        })?;
        let parsed = serde_json::from_slice::<serde_json::Value>(&bytes)
            .and_then(serde_json::from_value::<DeadDropPostResponse>)
            .map_err(|error| {
                CoreError::from(format!(
                    "the accounts server's dead-drop response could not be read: {error}"
                ))
            })?;
        return Ok(DeadDropPostOutcome::Queued(parsed));
    }
    if status == StatusCode::CONFLICT {
        return Ok(DeadDropPostOutcome::Conflict(refused(response).await));
    }
    if status == StatusCode::TOO_MANY_REQUESTS {
        return Ok(DeadDropPostOutcome::QuotaExceeded(refused(response).await));
    }
    Err(CoreError::from(refused(response).await))
}

/// Lists pending dead-drop envelopes for this host from `GET /v1/account/dead-drops`.
/// Returns an empty list on `404` so hosts connected to MIT/non-EE servers stay quiet.
pub async fn list_dead_drops_on(
    server: &ServerContext,
    limit: usize,
    scope_id: Option<&str>,
) -> CoreResult<DeadDropListResponse> {
    let clamped = limit.clamp(1, 100);
    let path = {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.append_pair("limit", &clamped.to_string());
        if let Some(scope) = scope_id.filter(|s| !s.is_empty()) {
            query.append_pair("scopeId", scope);
        }
        format!("{DEAD_DROPS_PATH}?{}", query.finish())
    };
    let response = host_send_any_on(server, Method::GET, &path, None).await?;
    let status = response.status();
    if status == StatusCode::NOT_FOUND {
        return Ok(DeadDropListResponse::default());
    }
    if !status.is_success() {
        return Err(CoreError::from(refused(response).await));
    }
    let bytes = response.bytes().await.map_err(|error| {
        CoreError::unreachable("the accounts server's dead-drop list broke off", &error)
    })?;
    serde_json::from_slice::<serde_json::Value>(&bytes)
        .and_then(serde_json::from_value::<DeadDropListResponse>)
        .map_err(|error| {
            CoreError::from(format!(
                "the accounts server's dead-drop list could not be read: {error}"
            ))
        })
}

fn encode_path_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for byte in segment.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'_' | b'.' | b'~') {
            out.push(*byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "%{byte:02X}");
        }
    }
    out
}

/// Acknowledges and deletes a processed dead-drop message via `DELETE /v1/account/dead-drops/:id`.
pub async fn ack_dead_drop_on(
    server: &ServerContext,
    message_id: &str,
) -> CoreResult<DeadDropAckResponse> {
    let encoded = encode_path_segment(message_id);
    let path = format!("{DEAD_DROPS_PATH}/{encoded}");
    let response = host_send_any_on(server, Method::DELETE, &path, None).await?;
    let status = response.status();
    if status == StatusCode::NOT_FOUND {
        return Ok(DeadDropAckResponse {
            acknowledged: true,
            deleted: false,
            message_id: message_id.to_owned(),
        });
    }
    if !status.is_success() {
        return Err(CoreError::from(refused(response).await));
    }
    let bytes = response.bytes().await.map_err(|error| {
        CoreError::unreachable("the accounts server's dead-drop ack broke off", &error)
    })?;
    serde_json::from_slice::<serde_json::Value>(&bytes)
        .and_then(serde_json::from_value::<DeadDropAckResponse>)
        .map_err(|error| {
            CoreError::from(format!(
                "the accounts server's dead-drop ack could not be read: {error}"
            ))
        })
}
