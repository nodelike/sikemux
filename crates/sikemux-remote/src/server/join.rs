//! The host's half of joining; [`crate::join`] describes the exchange.

use crate::server::remote_state::RemoteParts;
use std::sync::Arc;
use std::time::Duration;

use iroh::endpoint::{Connection, SendStream};
use tokio::sync::Semaphore;

use crate::join::{joiner_name, Refusal};
use sikemux_client::join::{self, JoinHello, JoinReply, APPROVAL_TIMEOUT};
use sikemux_wire::protocol::{DeviceAccess, PendingDevice};

use super::remote::{self, Asking, Joining};
use super::Core;

/// A phone sends its ticket as soon as it connects, so reading one gets only
/// a moment.
const HELLO: Duration = Duration::from_secs(5);
/// Time for the phone to read the answer before the connection closes.
const LINGER: Duration = Duration::from_secs(2);
pub const NAME_LIMIT: usize = 64;
pub const PLATFORM_LIMIT: usize = 16;
pub struct Joins {
    /// Connections whose ticket is still being read. Past this, more are turned
    /// away before they cost anything.
    reading: Semaphore,
    /// Phones with a good ticket waiting for the person, who adds one at a time.
    /// Only a ticket the account issued for this host takes one of these.
    waiting: Semaphore,
}

impl Default for Joins {
    fn default() -> Self {
        Self {
            reading: Semaphore::const_new(32),
            waiting: Semaphore::const_new(4),
        }
    }
}

pub fn clean(text: &str, limit: usize) -> String {
    let kept: String = text
        .chars()
        .filter(|character| !character.is_control())
        .take(limit)
        .collect();
    kept.trim().to_owned()
}

async fn finish(writer: &mut SendStream, connection: &Connection, reply: &JoinReply) {
    let _ = join::send(writer, reply).await;
    let _ = writer.finish();
    let _ = tokio::time::timeout(LINGER, connection.closed()).await;
}

async fn refuse(writer: &mut SendStream, connection: &Connection, phone: &str, refusal: Refusal) {
    eprintln!(
        "sikemux core: refused a join ticket from {}: {}",
        phone.get(..8).unwrap_or(phone),
        refusal.reason()
    );
    let reply = JoinReply::Refused {
        reason: refusal.reason().into(),
    };
    finish(writer, connection, &reply).await;
}

pub async fn serve(core: Arc<Core>, connection: Connection) {
    let server = core.servers().primary();
    serve_on(core, server, connection).await;
}

pub async fn serve_on(
    core: Arc<Core>,
    server: Arc<crate::server::registry::ServerContext>,
    connection: Connection,
) {
    let phone = connection.remote_id().to_string();
    let (mut writer, hello) = {
        let Ok(_reading) = core.joins().reading.try_acquire() else {
            connection.close(0u32.into(), b"busy");
            return;
        };
        let read = async {
            let (writer, mut reader) = connection.accept_bi().await.ok()?;
            Some((writer, join::receive::<JoinHello>(&mut reader, HELLO).await))
        };
        let Ok(Some(read)) = tokio::time::timeout(HELLO, read).await else {
            return;
        };
        read
    };
    let Ok(hello) = hello else {
        refuse(&mut writer, &connection, &phone, Refusal::Unreadable).await;
        return;
    };
    let paired = match server.remote.check_join(&hello.ticket, &phone) {
        Err(refusal) => {
            if matches!(refusal, Refusal::UnknownKey) {
                crate::server::account::trigger_auth_config_refresh_on_unknown_key(&core, &server);
            }
            refuse(&mut writer, &connection, &phone, refusal).await;
            return;
        }
        Ok(paired) => paired,
    };
    if server.remote.tailnet_only() {
        if let Err(reason) =
            (core.remote_above().tailscale_check_peer)(core.clone(), connection.clone()).await
        {
            eprintln!(
                "sikemux core: refused a tailnet-only join from {}: {reason}",
                phone.get(..8).unwrap_or(&phone)
            );
            finish(&mut writer, &connection, &JoinReply::Refused { reason }).await;
            return;
        }
    }
    if hello.ticket.hands_only == Some(true) {
        if let Err(error) = server.remote.keep_hands_only(&phone) {
            let reply = JoinReply::Refused {
                reason: error.to_string(),
            };
            finish(&mut writer, &connection, &reply).await;
            return;
        }
    }
    if let Some(access) = paired {
        finish(&mut writer, &connection, &JoinReply::Allowed { access }).await;
        return;
    }
    let request = PendingDevice {
        id: uuid::Uuid::new_v4().to_string(),
        device_id: phone,
        name: clean(&joiner_name(&hello), NAME_LIMIT),
        platform: clean(&hello.platform, PLATFORM_LIMIT),
        from_account: true,
        expires_at: sikemux_process::clock::epoch_ms() + APPROVAL_TIMEOUT.as_millis() as u64,
    };
    if server.remote.admits(&request.device_id, Joining::Device) {
        let reply = match server.remote.admit(
            &request,
            hello.ticket.account.clone(),
            hello.ticket.via.clone(),
        ) {
            Ok(()) => JoinReply::Allowed {
                access: DeviceAccess::Full,
            },
            Err(error) => JoinReply::Refused {
                reason: error.to_string(),
            },
        };
        remote::announce_on(&core, &server);
        finish(&mut writer, &connection, &reply).await;
        return;
    }
    let Ok(_waiting) = core.joins().waiting.try_acquire() else {
        connection.close(0u32.into(), b"busy");
        return;
    };
    // The person may answer after the device gave up waiting; it is let in
    // the next time it comes.
    let asking = Asking::Device {
        via: hello.ticket.via.clone(),
    };
    let asked = remote::ask_person_on(
        &core,
        &server,
        request,
        hello.ticket.account.clone(),
        asking,
    );
    let reply = match remote::answer_to_on(&core, &server, asked).await {
        remote::Answer::Allowed(access) => JoinReply::Allowed { access },
        _ => JoinReply::Denied,
    };
    finish(&mut writer, &connection, &reply).await;
}
