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
use sikemux_accounts::ServerId;
use sikemux_process::sync::Locked;
use tokio::task::JoinHandle;

use super::account::api::{as_host, host_request};
use super::triggers::{self, HookDelivery};
use super::{Core, CoreError, CoreResult};
use crate::accounts::hooks::{
    Hook, HookAdd, HookClientMessage, HookCloseCode, HookDelivery as Received, HookDone, HookHello,
    HookMethod, HookPong, HookRole, HookServerMessage,
};
use crate::accounts::live::{parse_rfc3339, socket_url};
use crate::accounts::socket::{self, Closed, Failures, Frame, Socket};

/// A webhook just added, and where senders post, its secret at the end of that address.
pub(crate) struct AddedHook {
    pub hook_id: String,
    pub url: String,
}

#[derive(Default)]
pub(crate) struct Hooks {
    links: Mutex<HashMap<ServerId, LinkState>>,
}

#[derive(Default)]
struct LinkState {
    running: bool,
    /// Asked for while running, so a connection the server just closed as idle is made again.
    again: bool,
    task: Option<JoinHandle<()>>,
}

pub(crate) async fn register_hook(core: &Arc<Core>) -> CoreResult<AddedHook> {
    let mut secret = [0u8; 32];
    SystemRandom::new()
        .fill(&mut secret)
        .map_err(|_| CoreError::from("could not make a webhook's secret"))?;
    let token = hex::encode(secret);
    let add = HookAdd { token };
    let hook: Hook = as_host(
        core,
        Method::POST,
        "/v1/hooks",
        Some(serde_json::to_value(add)?),
    )
    .await?;
    connect(core);
    Ok(AddedHook {
        hook_id: hook.id,
        url: hook.url,
    })
}

/// Takes one of this host's webhooks away, with the requests the server still holds for it.
pub(crate) async fn remove_hook(core: &Core, hook_id: &str) -> CoreResult<()> {
    let is_id = hook_id.len() == 32
        && hook_id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !is_id {
        return Err(CoreError::from("that is not one of this host's webhooks"));
    }
    host_request(core, Method::DELETE, &format!("/v1/hooks/{hook_id}"), None).await?;
    Ok(())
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
    link.task = Some(tokio::spawn(run(Arc::downgrade(core), server, url)));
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

/// The request as the triggers take it.
fn delivery(received: Received) -> Result<HookDelivery, String> {
    let body = STANDARD
        .decode(&received.body)
        .map_err(|_| "its body is not base64")?;
    Ok(HookDelivery {
        hook_id: received.hook,
        delivery_id: received.id,
        received_at: parse_rfc3339(&received.received_at).ok_or("its time is not readable")?,
        method: match received.method {
            HookMethod::Post => "POST",
            HookMethod::Put => "PUT",
            HookMethod::Patch => "PATCH",
            HookMethod::Unknown => return Err("its method is not one this build knows".into()),
        }
        .to_owned(),
        headers: received
            .headers
            .into_iter()
            .map(|header| (header.name, header.value))
            .collect(),
        query: received.query,
        body,
    })
}

#[cfg(test)]
pub(crate) fn handle_for_test(core: &Arc<Core>, received: Received) -> bool {
    handle(core, received)
}

/// Whether the request is done with: taken by the triggers, or one that never could be.
fn handle(core: &Arc<Core>, received: Received) -> bool {
    let id = received.id.clone();
    let delivery = match delivery(received) {
        Ok(delivery) => delivery,
        Err(error) => {
            eprintln!("sikemux core: dropped a webhook's request {id}, as {error}");
            return true;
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

async fn session(core: &Arc<Core>, server: &ServerContext, url: &str) -> Ended {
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
    let hello = HookClientMessage::Hello(HookHello {
        role: HookRole::Host,
        key,
        signature,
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
                let handled = handle(core, delivered.delivery);
                send(
                    &mut socket,
                    &HookClientMessage::Done(HookDone { id, handled }),
                )
                .await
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
