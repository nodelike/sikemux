//! Reaching a core from another machine. Each side is known by an iroh key:
//! the core accepts only the keys it paired with, and a device dials the
//! core's key, so neither can be impersonated.

use std::sync::Arc;

use iroh::endpoint::{
    ConnectOptions, Connection, ConnectionError, OutgoingZeroRttConnection, RecvStream, SendStream,
    VarInt, ZeroRttStatus,
};
use iroh::{Endpoint, EndpointAddr};
use tokio::sync::mpsc;

use crate::client::{device_hello_frame, ClientError, ClientEvent, CoreClient, EventSink};

pub use iroh::{PublicKey, SecretKey};

pub const CORE_ALPN: &[u8] = b"sikemux/core/1";
/// The code a core closes a connection with when it does not know the device.
pub const NOT_PAIRED: u32 = 1;

pub async fn connect_with(
    endpoint: &Endpoint,
    core: impl Into<EndpointAddr>,
    sink: Arc<dyn EventSink>,
) -> Result<CoreClient, ClientError> {
    open_with(endpoint, core, sink)
        .await
        .map(|(client, _)| client)
}

async fn open_1rtt_streams(
    connection: &Connection,
    sink: Arc<dyn EventSink>,
) -> Result<CoreClient, ClientError> {
    let (send, recv) = connection
        .open_bi()
        .await
        .map_err(|error| ClientError::Handshake(error.to_string()))?;
    CoreClient::connect_device_streams(recv, send, sink).await
}

/// Sends only the strictly idempotent `Hello` frame during QUIC 0-RTT so
/// replay cannot trigger any state mutation on the core.
async fn open_0rtt_hello(
    zrtt: &OutgoingZeroRttConnection,
) -> Result<(SendStream, RecvStream), ClientError> {
    let hello = device_hello_frame()?;
    let (mut send, recv) = zrtt
        .open_bi()
        .await
        .map_err(|error| ClientError::Handshake(error.to_string()))?;
    send.write_all(&hello)
        .await
        .map_err(|error| ClientError::Handshake(error.to_string()))?;
    Ok((send, recv))
}

fn map_close_error(reason: Option<ConnectionError>, error: ClientError) -> ClientError {
    match reason {
        Some(ConnectionError::ApplicationClosed(close))
            if close.error_code == VarInt::from_u32(NOT_PAIRED) =>
        {
            ClientError::NotPaired
        }
        _ => error,
    }
}

fn finish_open(
    connection: Connection,
    opened: Result<CoreClient, ClientError>,
) -> Result<(CoreClient, Connection), ClientError> {
    match opened {
        Ok(client) => Ok((client, connection)),
        Err(error) => Err(map_close_error(connection.close_reason(), error)),
    }
}

/// Like [`connect_with`], with the connection under the session, which ends
/// it at once when closed. The session otherwise lasts as long as a request
/// still waits on it.
pub async fn open_with(
    endpoint: &Endpoint,
    core: impl Into<EndpointAddr>,
    sink: Arc<dyn EventSink>,
) -> Result<(CoreClient, Connection), ClientError> {
    let connecting = endpoint
        .connect_with_opts(core, CORE_ALPN, ConnectOptions::new())
        .await
        .map_err(|error| ClientError::Handshake(error.to_string()))?;
    match connecting.into_0rtt() {
        Ok(zrtt) => {
            let early = open_0rtt_hello(&zrtt).await;
            let status = match zrtt.handshake_completed().await {
                Ok(status) => status,
                Err(error) => {
                    return Err(map_close_error(
                        zrtt.close_reason(),
                        ClientError::Handshake(error.to_string()),
                    ));
                }
            };
            let (connection, early) = match status {
                ZeroRttStatus::Accepted(connection) => (connection, early.ok()),
                ZeroRttStatus::Rejected(connection) => {
                    // A stream opened after the 1-RTT handshake finished is already
                    // live on `connection`; dropping it sends FIN and makes the core
                    // close the connection before the fallback stream completes.
                    let live = early.ok().filter(|(_, recv)| !recv.is_0rtt());
                    (connection, live)
                }
            };
            let opened = match early {
                Some((send, recv)) => CoreClient::finish_device_handshake(recv, send, sink).await,
                None => open_1rtt_streams(&connection, sink).await,
            };
            finish_open(connection, opened)
        }
        Err(connecting) => {
            let connection = connecting
                .await
                .map_err(|error| ClientError::Handshake(error.to_string()))?;
            let opened = open_1rtt_streams(&connection, sink).await;
            finish_open(connection, opened)
        }
    }
}

pub async fn connect(
    endpoint: &Endpoint,
    core: impl Into<EndpointAddr>,
) -> Result<(CoreClient, mpsc::UnboundedReceiver<ClientEvent>), ClientError> {
    let (events, event_queue) = mpsc::unbounded_channel();
    let client = connect_with(endpoint, core, Arc::new(crate::client::ChannelSink(events))).await?;
    Ok((client, event_queue))
}
