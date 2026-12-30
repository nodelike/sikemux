//! This host's webhooks: addresses on the accounts server that reach it wherever it is. The
//! server holds what senders post until the host takes it over `/v1/hooks/live`, a connection
//! that runs while the host has a webhook and comes back whenever it drops.

use crate::server::parts::Parts;
use crate::server::registry::ServerContext;
use crate::server::remote_state::RemoteParts;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use reqwest::Method;
use serde::Deserialize;
use sikemux_accounts::ServerId;
use sikemux_crypto::hook_seal::{open_hook_payload, HookSealContext, HookSealKeyPair};
use sikemux_process::sync::Locked;
use tokio::task::JoinHandle;

use super::account::api::{as_host_on, host_request_on};
use super::triggers::{self, HookDelivery};
use super::{Core, CoreError, CoreResult};
use crate::accounts::hooks::{
    Hook, HookAdd, HookClientMessage, HookCloseCode, HookDelivery as Received, HookDone,
    HookHeader, HookHello, HookMethod, HookPong, HookRole, HookServerMessage, TriggerDone,
};
use crate::accounts::live::{parse_rfc3339, socket_url};
use crate::accounts::socket::{self, Closed, Failures, Frame, Socket};

/// A webhook just added, and where senders post, its secret at the end of that address.
pub(crate) struct AddedHook {
    pub hook_id: String,
    pub url: String,
}

/// Parameters for registering a scope-owned, edge-sealed webhook.
#[allow(dead_code)]
pub(crate) struct ScopeHookRegistration {
    pub scope_id: String,
    pub trigger_id: Option<String>,
    pub seal_pubkey_id: Option<String>,
    pub seal_pubkey: Option<String>,
    pub required_capabilities: Vec<String>,
    pub ttl_seconds: Option<i64>,
}

#[derive(Default)]
pub(crate) struct Hooks {
    links: Mutex<HashMap<ServerId, LinkState>>,
    scope_ids: Mutex<Vec<String>>,
    capabilities: Mutex<Vec<String>>,
    priority: Mutex<Option<i64>>,
    seal_keys: Mutex<HashMap<(String, String), Arc<HookSealKeyPair>>>,
}

#[derive(Default)]
struct LinkState {
    running: bool,
    /// Asked for while running, so a connection the server just closed as idle is made again.
    again: bool,
    task: Option<JoinHandle<()>>,
}

#[allow(dead_code)]
pub(crate) fn set_scope_subscriptions(core: &Core, scopes: Vec<String>) {
    *core.hooks().scope_ids.locked() = scopes;
}

pub(crate) fn add_scope_subscription(core: &Core, scope_id: impl Into<String>) {
    let scope_id = scope_id.into();
    let mut scopes = core.hooks().scope_ids.locked();
    if !scopes.contains(&scope_id) {
        scopes.push(scope_id);
    }
}

pub(crate) fn remove_scope_subscription(core: &Core, scope_id: &str) {
    core.hooks()
        .scope_ids
        .locked()
        .retain(|existing| existing != scope_id);
}

#[allow(dead_code)]
pub(crate) fn set_capabilities(core: &Core, capabilities: Vec<String>) {
    *core.hooks().capabilities.locked() = capabilities;
}

pub(crate) fn host_capabilities(core: &Core) -> Vec<String> {
    let mut caps = core.hooks().capabilities.locked().clone();
    for repo_cap in super::triggers::repo_path::local_repo_capabilities(core) {
        if caps.len() >= 128 {
            break;
        }
        if !caps.iter().any(|existing| existing == &repo_cap) {
            caps.push(repo_cap);
        }
    }
    caps.truncate(128);
    caps
}

#[allow(dead_code)]
pub(crate) fn set_priority(core: &Core, priority: Option<i64>) {
    *core.hooks().priority.locked() = priority;
}

#[allow(dead_code)]
pub(crate) fn register_scope_seal_key(
    core: &Core,
    scope_id: impl Into<String>,
    seal_pubkey_id: impl Into<String>,
    keypair: Arc<HookSealKeyPair>,
) {
    core.hooks()
        .seal_keys
        .locked()
        .insert((scope_id.into(), seal_pubkey_id.into()), keypair);
}

fn find_scope_seal_key(
    core: &Core,
    scope_id: &str,
    seal_pubkey_id: &str,
) -> Option<Arc<HookSealKeyPair>> {
    let keys = core.hooks().seal_keys.locked();
    if let Some(kp) = keys.get(&(scope_id.to_owned(), seal_pubkey_id.to_owned())) {
        return Some(kp.clone());
    }
    // Single-key fallback when a scope has one loaded seal keypair.
    let mut matches = keys
        .iter()
        .filter(|((scope, _), _)| scope == scope_id)
        .map(|(_, kp)| kp);
    let first = matches.next()?;
    if matches.next().is_none() {
        return Some(first.clone());
    }
    None
}

pub(crate) async fn register_hook(core: &Arc<Core>) -> CoreResult<AddedHook> {
    let server = super::shares::default_personal_server(core);
    register_hook_on(core, &server).await
}

pub(crate) async fn register_hook_on(
    core: &Arc<Core>,
    server: &Arc<ServerContext>,
) -> CoreResult<AddedHook> {
    let mut secret = [0u8; 32];
    SystemRandom::new()
        .fill(&mut secret)
        .map_err(|_| CoreError::from("could not make a webhook's secret"))?;
    let token = hex::encode(secret);
    let add = HookAdd {
        token,
        scope_id: None,
        trigger_id: None,
        seal_pubkey_id: None,
        seal_pubkey: None,
        required_capabilities: None,
        ttl_seconds: None,
    };
    let hook: Hook = as_host_on(
        core,
        server,
        Method::POST,
        "/v1/hooks",
        Some(serde_json::to_value(add)?),
    )
    .await?;
    connect_on(core, server.clone());
    Ok(AddedHook {
        hook_id: hook.id,
        url: hook.url,
    })
}

#[allow(dead_code)]
pub(crate) async fn register_scope_hook(
    core: &Arc<Core>,
    reg: ScopeHookRegistration,
) -> CoreResult<AddedHook> {
    let scope_id = reg.scope_id;
    let server = super::shares::server_for_scope(core, &scope_id)
        .ok_or_else(|| CoreError::from("no connected server owns that webhook scope"))?;
    let mut secret = [0u8; 32];
    SystemRandom::new()
        .fill(&mut secret)
        .map_err(|_| CoreError::from("could not make a webhook's secret"))?;
    let token = hex::encode(secret);
    let add = HookAdd {
        token,
        scope_id: Some(scope_id.clone()),
        trigger_id: reg.trigger_id,
        seal_pubkey_id: reg.seal_pubkey_id,
        seal_pubkey: reg.seal_pubkey,
        required_capabilities: (!reg.required_capabilities.is_empty())
            .then_some(reg.required_capabilities),
        ttl_seconds: reg.ttl_seconds,
    };
    let hook: Hook = as_host_on(
        core,
        &server,
        Method::POST,
        "/v1/hooks",
        Some(serde_json::to_value(add)?),
    )
    .await?;
    add_scope_subscription(core, scope_id);
    connect_on(core, server);
    Ok(AddedHook {
        hook_id: hook.id,
        url: hook.url,
    })
}

/// Takes one of this host's webhooks away, with the requests the server still holds for it.
pub(crate) async fn remove_hook(core: &Core, hook_id: &str) -> CoreResult<()> {
    let server = super::shares::default_personal_server(core);
    remove_hook_on(core, &server, hook_id).await
}

pub(crate) async fn remove_hook_on(
    core: &Core,
    server: &ServerContext,
    hook_id: &str,
) -> CoreResult<()> {
    let is_id = hook_id.len() == 32
        && hook_id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !is_id {
        return Err(CoreError::from("that is not one of this host's webhooks"));
    }
    host_request_on(
        core,
        server,
        Method::DELETE,
        &format!("/v1/hooks/{hook_id}"),
        None,
    )
    .await?;
    Ok(())
}

/// Returns the subscribed `scope_ids` belonging strictly to `server` for `HookHello`.
pub(crate) fn scopes_for_server(core: &Core, server: &ServerContext) -> Vec<String> {
    core.hooks()
        .scope_ids
        .locked()
        .iter()
        .filter(|scope| super::shares::scope_belongs_to_server(core, scope, server))
        .cloned()
        .collect()
}

/// Makes sure the connection runs while each signed-in server has this host connected.
pub(crate) fn connect(core: &Arc<Core>) {
    for server in core.servers().list() {
        connect_on(core, server);
    }
}

/// Makes sure the `/v1/hooks/live` connection runs for one specific `server`.
pub(crate) fn connect_on(core: &Arc<Core>, server: Arc<ServerContext>) {
    let Some(base) = server.remote.signed_in_api() else {
        return;
    };
    let mut links = core.hooks().links.locked();
    let link = links.entry(server.server_id.clone()).or_default();
    if link.running {
        link.again = true;
        return;
    }
    link.running = true;
    link.again = false;
    let url = socket_url(&base, "/v1/hooks/live");
    link.task = Some(sikemux_base::runtime::spawn_task(run(
        Arc::downgrade(core),
        server,
        url,
    )));
}

/// Tears down any active `/v1/hooks/live` socket for `server_id`.
pub(crate) fn disconnect_server(core: &Core, server_id: &ServerId) {
    let mut links = core.hooks().links.locked();
    if let Some(mut link) = links.remove(server_id) {
        if let Some(task) = link.task.take() {
            task.abort();
        }
    }
}

enum Ended {
    /// The host has no webhooks, or is no longer on an account.
    Done,
    Retry {
        hint: Option<Duration>,
        was_open: bool,
    },
}

async fn run(core: Weak<Core>, server: Arc<ServerContext>, url: String) {
    let mut failures = Failures::default();
    loop {
        let ended = match core.upgrade() {
            Some(core) => session(&core, &server, &url).await,
            None => return,
        };
        match ended {
            Ended::Done => {
                let Some(core) = core.upgrade() else {
                    return;
                };
                let mut links = core.hooks().links.locked();
                let Some(link) = links.get_mut(&server.server_id) else {
                    return;
                };
                if !link.again {
                    link.running = false;
                    link.task = None;
                    return;
                }
                link.again = false;
            }
            Ended::Retry { hint, was_open } => {
                tokio::time::sleep(failures.wait(hint, was_open)).await;
            }
        }
    }
}

async fn send(socket: &mut Socket, message: &HookClientMessage) -> bool {
    socket::send(socket, message).await
}

#[derive(Deserialize)]
struct SealedHookPayload {
    method: HookMethod,
    #[serde(default)]
    headers: Vec<HookHeader>,
    #[serde(default)]
    query: String,
    #[serde(default)]
    body: String,
}

enum DeliveryError {
    /// Permanent payload error: drop and ACK so it does not spin forever.
    Drop(String),
    /// Transient host-local condition (e.g. scope seal key not loaded on this host): NACK so
    /// another capable host in the scope can claim the lease.
    Retry(String),
}

fn hook_method_name(method: HookMethod) -> Result<&'static str, DeliveryError> {
    match method {
        HookMethod::Post => Ok("POST"),
        HookMethod::Put => Ok("PUT"),
        HookMethod::Patch => Ok("PATCH"),
        HookMethod::Unknown => Err(DeliveryError::Drop(
            "its method is not one this build knows".into(),
        )),
    }
}

/// The request as the triggers take it. Unseals `sealed_payload` locally when present.
fn delivery(core: &Core, received: Received) -> Result<HookDelivery, DeliveryError> {
    let received_at = parse_rfc3339(&received.received_at)
        .ok_or_else(|| DeliveryError::Drop("its time is not readable".into()))?;
    let scope_id = received.scope_id;

    let (method, headers, query, body_b64) = if let Some(sealed) = received.sealed_payload {
        let scope = scope_id.as_deref().unwrap_or("legacy");
        let pubkey_id = received.seal_pubkey_id.as_deref().unwrap_or("v1");
        let Some(keypair) = find_scope_seal_key(core, scope, pubkey_id) else {
            return Err(DeliveryError::Retry(format!(
                "scope seal key ({scope}, {pubkey_id}) is not loaded on this host"
            )));
        };
        let ctx = HookSealContext {
            hook_id: &received.hook,
            scope_id: scope,
            seal_pubkey_id: pubkey_id,
        };
        let plain = open_hook_payload(&sealed, &keypair, &ctx).ok_or_else(|| {
            DeliveryError::Drop("failed to unseal its edge-encrypted payload".into())
        })?;
        let parsed: SealedHookPayload = sikemux_base::json::from_slice(&plain)
            .map_err(|_| DeliveryError::Drop("its unsealed payload is not valid JSON".into()))?;
        (
            hook_method_name(parsed.method)?,
            parsed.headers,
            parsed.query,
            parsed.body,
        )
    } else {
        (
            hook_method_name(received.method)?,
            received.headers,
            received.query,
            received.body,
        )
    };

    let body = STANDARD
        .decode(&body_b64)
        .map_err(|_| DeliveryError::Drop("its body is not base64".into()))?;
    Ok(HookDelivery {
        hook_id: received.hook,
        delivery_id: received.id,
        received_at,
        method: method.to_owned(),
        headers: headers
            .into_iter()
            .map(|header| (header.name, header.value))
            .collect(),
        query,
        body,
        scope_id,
    })
}

#[cfg(test)]
pub(crate) fn handle_for_test(core: &Arc<Core>, received: Received) -> bool {
    handle(core, received)
}

/// Whether the request is done with: taken by the triggers, or one that never could be.
fn handle(core: &Arc<Core>, received: Received) -> bool {
    let id = received.id.clone();
    let delivery = match delivery(core, received) {
        Ok(delivery) => delivery,
        Err(DeliveryError::Drop(error)) => {
            eprintln!("sikemux core: dropped a webhook's request {id}, as {error}");
            return true;
        }
        Err(DeliveryError::Retry(error)) => {
            eprintln!("sikemux core: a webhook's request {id} waits for another host: {error}");
            return false;
        }
    };
    if super::codehost::ci::feeds_hook(core, &delivery.hook_id) {
        let core = core.clone();
        tokio::spawn(async move {
            let taken = super::codehost::ci::delivered(
                &core,
                &delivery.hook_id,
                &delivery.headers,
                &delivery.body,
            );
            if let Err(error) = taken.await {
                eprintln!("sikemux core: dropped a CI webhook's request {id}, as {error}");
            }
        });
        return true;
    }
    match triggers::delivered(core, delivery) {
        Ok(()) => true,
        Err(error) => {
            eprintln!("sikemux core: a webhook's request {id} waits to be tried again: {error}");
            false
        }
    }
}

async fn session(core: &Arc<Core>, server: &Arc<ServerContext>, url: &str) -> Ended {
    let retry = |hint, was_open| Ended::Retry { hint, was_open };
    let Some(mut socket) = socket::connect_with_tls(url, server.tls_config().ok()).await else {
        return retry(None, false);
    };
    let nonce = socket::challenge(&mut socket, |message| match message {
        HookServerMessage::Challenge(challenge) => Some(challenge.nonce),
        _ => None,
    });
    let Some(nonce) = nonce.await else {
        return retry(None, false);
    };
    let Some((key, signature)) = server.remote.sign_hooks(&nonce) else {
        return Ended::Done;
    };
    let scope_ids = {
        let scopes = scopes_for_server(core, server);
        (!scopes.is_empty()).then_some(scopes)
    };
    let capabilities = {
        let caps = host_capabilities(core);
        (!caps.is_empty()).then_some(caps)
    };
    let priority = *core.hooks().priority.locked();
    let hello = HookClientMessage::Hello(HookHello {
        role: HookRole::Host,
        key,
        signature,
        scope_ids,
        capabilities,
        priority,
    });
    if !send(&mut socket, &hello).await {
        return retry(None, false);
    }

    let mut open = false;
    let mut hint = None;
    let mut silence = socket::HEARTBEAT * 2;
    loop {
        let message = match socket::next_frame(&mut socket, silence).await {
            Frame::Server(message) => message,
            Frame::Other => continue,
            Frame::Closed(close) => {
                return match close
                    .code()
                    .and_then(|code| HookCloseCode::from_code(code.into()))
                {
                    Some(HookCloseCode::Idle | HookCloseCode::Unauthenticated) => Ended::Done,
                    Some(HookCloseCode::Replaced) => {
                        retry(socket::wait_after(Closed::Replaced, hint), open)
                    }
                    Some(HookCloseCode::OverLimit) => {
                        retry(socket::wait_after(Closed::OverLimit, hint), open)
                    }
                    _ => retry(hint, open),
                };
            }
        };
        let sent = match message {
            HookServerMessage::Ready(ready) => {
                open = true;
                silence = socket::silence(ready.heartbeat_ms);
                true
            }
            HookServerMessage::Delivery(delivered) => {
                let id = delivered.delivery.id.clone();
                let fencing_epoch = delivered.delivery.fencing_epoch;
                let handled = handle(core, delivered.delivery);
                send(
                    &mut socket,
                    &HookClientMessage::Done(HookDone {
                        id,
                        handled,
                        fencing_epoch,
                    }),
                )
                .await
            }
            HookServerMessage::TriggerDelivery(delivered) => {
                let id = delivered.delivery.id.clone();
                let fencing_epoch = delivered.delivery.fencing_epoch;
                let handled =
                    triggers::cloud::handle_trigger_delivery_on(core, server, delivered.delivery)
                        .await;
                send(
                    &mut socket,
                    &HookClientMessage::TriggerDone(TriggerDone {
                        id,
                        handled,
                        fencing_epoch: Some(fencing_epoch),
                    }),
                )
                .await
            }
            HookServerMessage::TriggerWaitingCapability(waiting) => {
                triggers::cloud::handle_waiting_capability(core, waiting);
                true
            }
            HookServerMessage::Ping(_) => {
                send(&mut socket, &HookClientMessage::Pong(HookPong {})).await
            }
            HookServerMessage::Bye(bye) => {
                hint = Some(socket::asked_wait(bye.reconnect_after_ms));
                true
            }
            HookServerMessage::Challenge(_) | HookServerMessage::Unknown => true,
        };
        if !sent {
            return retry(hint, open);
        }
    }
}
