//! Linking two hosts. One asks the account for a join ticket naming the other
//! host and itself, as a phone does, and hands it over in a `join` ask. The
//! other host checks the ticket itself and links, or asks its person first
//! while they asked to approve each new host. From then on both keep the other
//! as linked.

use crate::server::parts::Parts;
use crate::server::remote_state::RemoteParts;
use std::sync::Arc;
use std::time::Duration;

use iroh::endpoint::Connection;
use serde::Deserialize;
use serde_json::{json, Value};
use sikemux_process::clock::epoch_ms;
use tokio::sync::Semaphore;

use sikemux_client::join::APPROVAL_TIMEOUT;
use sikemux_wire::accounts::protocol::JoinTicket;
use sikemux_wire::protocol::PendingDevice;

use super::super::join::{clean, NAME_LIMIT, PLATFORM_LIMIT};
use super::super::registry::ServerContext;
use super::super::remote::{
    self, answer_to_on, ask_person_on, Answer, Asking, Joining, RemotePairing, StoredLink,
};
use super::super::{Core, CoreError, CoreResult};
use super::{addresses_of, adopt_on, dial_on, introduction, link};

const STEP: Duration = Duration::from_secs(15);
/// Time for the other host to read the answer before the connection closes.
const LINGER: Duration = Duration::from_secs(2);
/// Links asked for at once. Anything past this is turned away.
static IN_PROGRESS: Semaphore = Semaphore::const_new(4);

/// What linking with another host takes: the ticket the account gave this
/// host for it, and what the account calls it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LinkParams {
    pub ticket: JoinTicket,
    pub name: String,
    #[serde(default)]
    pub platform: String,
    /// Where the other host may be reached directly, beside the relays.
    #[serde(default)]
    pub addresses: Vec<String>,
}

/// Links this host with the one `params` names, which the person chose, and answers with this
/// host's devices and links.
pub(crate) async fn link_host(core: &Arc<Core>, params: LinkParams) -> CoreResult<RemotePairing> {
    let name = clean(&params.name, NAME_LIMIT);
    let server = core
        .servers()
        .all()
        .into_iter()
        .find(|s| s.remote.core_id().as_ref() == Some(&params.ticket.phone))
        .ok_or_else(|| CoreError::from("that ticket is for another host"))?;
    server.remote.approve_host(&params.ticket.host)?;
    if let Linking::Declined = link_with_on(core, &server, params).await? {
        return Err(format!("{name} did not allow the link").into());
    }
    Ok(remote::pairing_on(core, &server))
}

/// How asking another host to link ended, short of failing.
pub(super) enum Linking {
    Linked,
    /// The person there turned it down.
    Declined,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Hello {
    ticket: JoinTicket,
    #[serde(default)]
    name: String,
    #[serde(default)]
    platform: String,
    #[serde(default)]
    kind: Option<sikemux_view::device::HostKind>,
    #[serde(default)]
    addresses: Value,
    #[serde(default)]
    tailnet_id: Option<String>,
}

pub(super) async fn link_with_on(
    core: &Arc<Core>,
    server: &Arc<ServerContext>,
    params: LinkParams,
) -> CoreResult<Linking> {
    let own = server
        .remote
        .core_id()
        .ok_or_else(|| CoreError::from("this host's key has not loaded"))?;
    let ticket = params.ticket;
    if ticket.phone != own {
        return Err("that ticket is for another host".into());
    }
    if ticket.host == own {
        return Err("a host cannot link with itself".into());
    }
    let name = clean(&params.name, NAME_LIMIT);
    let addresses = addresses_of(&json!(params.addresses));
    let (connection, server_id) = dial_on(core, server, &ticket.host, &addresses)
        .await
        .map_err(|error| CoreError::from(format!("{name} is out of reach: {error}")))?;
    let mut hello = introduction(core);
    let ticket_value = serde_json::to_value(&ticket)?;
    if let Some(fields) = hello.as_object_mut() {
        fields.insert("ticket".into(), ticket_value);
    }
    let reply = link::ask(
        &connection,
        "join",
        hello,
        None,
        APPROVAL_TIMEOUT + STEP,
        None,
    )
    .await
    .map_err(|error| CoreError::from(format!("{name} did not link: {error}")))?;
    match reply.get("result").and_then(Value::as_str) {
        Some("allowed") => {}
        Some("denied") if reply.get("declined").and_then(Value::as_bool) == Some(true) => {
            return Ok(Linking::Declined)
        }
        Some("denied") => return Err(format!("{name} did not allow the link").into()),
        _ => {
            return Err(format!(
                "{name} refused the link: {}",
                reply
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("no reason given")
            )
            .into())
        }
    }
    let mut known = addresses_of(reply.get("addresses").unwrap_or(&Value::Null));
    known.extend(addresses);
    known.dedup();
    let platform = match clean(&params.platform, PLATFORM_LIMIT) {
        platform if platform.is_empty() => clean(
            reply
                .get("platform")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            PLATFORM_LIMIT,
        ),
        platform => platform,
    };
    let kind = reply
        .get("kind")
        .cloned()
        .and_then(|value| serde_json::from_value(value).ok());
    let tailnet_id = reply
        .get("tailnetId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let link = StoredLink {
        id: ticket.host.clone(),
        name: if name.is_empty() {
            clean(
                reply.get("name").and_then(Value::as_str).unwrap_or("Host"),
                NAME_LIMIT,
            )
        } else {
            name
        },
        platform,
        kind,
        linked_at: epoch_ms(),
        last_seen: Some(epoch_ms()),
        addresses: known,
    };
    server.remote.add_link(link, remote::AdmittedBy::ThisHost)?;
    core.tailscale()
        .note_host_tailnet_id(core, &ticket.host, tailnet_id, false);
    adopt_on(core, &ticket.host, connection, Some(&server_id));
    remote::announce_on(core, server);
    Ok(Linking::Linked)
}

async fn finish(incoming: link::Incoming, connection: &Connection, answer: Value) {
    incoming.reply(Ok(answer)).await;
    let _ = tokio::time::timeout(LINGER, connection.closed()).await;
}

/// A host not linked with this one asks to be on `server`. A `join` with a good ticket
/// from `server`'s account links them, or waits for the person while
/// they asked to approve each new host.
pub(super) async fn answer(
    core: Arc<Core>,
    server: Arc<crate::server::registry::ServerContext>,
    connection: Connection,
) {
    let Ok(_slot) = IN_PROGRESS.try_acquire() else {
        connection.close(0u32.into(), b"busy");
        return;
    };
    let host = connection.remote_id().to_string();
    let Ok(Some(Ok(incoming))) = tokio::time::timeout(STEP, link::next(&connection)).await else {
        connection.close(link::NOT_LINKED.into(), b"not linked");
        return;
    };
    if incoming.method != "join" {
        incoming
            .reply(Err(link::Refusal::not_linked(
                "this host is not linked with yours",
            )))
            .await;
        connection.close(link::NOT_LINKED.into(), b"not linked");
        return;
    }
    let Ok(hello) = serde_json::from_value::<Hello>(incoming.params.clone()) else {
        let refused = json!({ "result": "refused", "reason": "unreadable" });
        finish(incoming, &connection, refused).await;
        return;
    };
    if let Err(refusal) = server.remote.check_join(&hello.ticket, &host) {
        if matches!(refusal, sikemux_corekit::join::Refusal::UnknownKey) {
            sikemux_remote::server::account::trigger_auth_config_refresh_on_unknown_key(
                &core, &server,
            );
        }
        eprintln!(
            "sikemux core: refused a link from {}: {}",
            host.get(..8).unwrap_or(&host),
            refusal.reason()
        );
        let refused = json!({ "result": "refused", "reason": refusal.reason() });
        finish(incoming, &connection, refused).await;
        return;
    }
    if server.remote.tailnet_only() {
        if let Err(reason) =
            (core.remote_above().tailscale_check_peer)(core.clone(), connection.clone()).await
        {
            eprintln!(
                "sikemux core: refused a tailnet-only link from {}: {reason}",
                host.get(..8).unwrap_or(&host)
            );
            let refused = json!({ "result": "refused", "reason": reason });
            finish(incoming, &connection, refused).await;
            return;
        }
    }
    let name = clean(&hello.name, NAME_LIMIT);
    let platform = clean(&hello.platform, PLATFORM_LIMIT);
    let addresses = addresses_of(&hello.addresses);
    if !server.remote.admits(&host, Joining::Host) {
        let request = PendingDevice {
            id: uuid::Uuid::new_v4().to_string(),
            device_id: host.clone(),
            name,
            platform,
            from_account: true,
            expires_at: epoch_ms() + APPROVAL_TIMEOUT.as_millis() as u64,
        };
        // The person may answer after the other host gave up waiting; the
        // link is kept, and either host uses it the next time.
        let asking = Asking::Linking {
            addresses,
            kind: hello.kind,
        };
        let asked = ask_person_on(
            &core,
            &server,
            request,
            hello.ticket.account.clone(),
            asking,
        );
        match answer_to_on(&core, &server, asked).await {
            Answer::Allowed(_) => {}
            Answer::Denied => {
                let declined = json!({ "result": "denied", "declined": true });
                finish(incoming, &connection, declined).await;
                return;
            }
            _ => {
                finish(incoming, &connection, json!({ "result": "denied" })).await;
                return;
            }
        }
    } else {
        let link = StoredLink {
            id: host.clone(),
            name: if name.is_empty() { "Host".into() } else { name },
            platform,
            kind: hello.kind,
            linked_at: epoch_ms(),
            last_seen: Some(epoch_ms()),
            addresses,
        };
        if let Err(error) = server.remote.add_link(link, remote::AdmittedBy::Ticket) {
            let refused = json!({ "result": "refused", "reason": error.to_string() });
            finish(incoming, &connection, refused).await;
            return;
        }
        remote::announce_on(&core, &server);
    }
    core.tailscale()
        .note_host_tailnet_id(&core, &host, hello.tailnet_id, false);
    let mut reply = introduction(&core);
    if let Some(fields) = reply.as_object_mut() {
        fields.insert("result".into(), "allowed".into());
    }
    incoming.reply(Ok(reply)).await;
    adopt_on(&core, &host, connection, Some(server.server_id.as_str()));
    // The account's name for the new host replaces the one it gave itself.
    core.hosts().relink.now();
}
