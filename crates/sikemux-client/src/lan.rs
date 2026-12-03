//! Lightweight same-LAN discovery for paired hosts.
//!
//! A client sends a 36-byte IPv4 link-local multicast probe naming the exact
//! host public key it wants to reach; only that host replies with a unicast
//! UDP datagram carrying its current iroh IPv4 port.
//!
//! On iOS, raw UDP multicast sockets require Apple's restricted
//! `com.apple.developer.networking.multicast` entitlement, so probing is a
//! no-op there and iOS relies on the persisted direct address cache instead.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;

use iroh::{Endpoint, PublicKey};
use tokio::task::JoinHandle;

const GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 73, 75);
const PORT: u16 = 47_381;
const PROBE_MAGIC: [u8; 4] = *b"SMX1";
const REPLY_MAGIC: [u8; 4] = *b"SMR1";
const PROBE_LEN: usize = 4 + 32;
const REPLY_LEN: usize = 4 + 32 + 2;

fn encode_probe(host: PublicKey) -> [u8; PROBE_LEN] {
    let mut packet = [0u8; PROBE_LEN];
    let (magic, key) = packet.split_at_mut(4);
    magic.copy_from_slice(&PROBE_MAGIC);
    key.copy_from_slice(host.as_bytes());
    packet
}

fn encode_reply(host: PublicKey, port: u16) -> [u8; REPLY_LEN] {
    let mut packet = [0u8; REPLY_LEN];
    let (magic, rest) = packet.split_at_mut(4);
    let (key, port_slot) = rest.split_at_mut(32);
    magic.copy_from_slice(&REPLY_MAGIC);
    key.copy_from_slice(host.as_bytes());
    port_slot.copy_from_slice(&port.to_be_bytes());
    packet
}

fn decode_probe(packet: &[u8]) -> Option<[u8; 32]> {
    if packet.len() != PROBE_LEN || packet.get(..4) != Some(&PROBE_MAGIC[..]) {
        return None;
    }
    packet.get(4..36)?.try_into().ok()
}

fn decode_reply(packet: &[u8], expected: PublicKey) -> Option<u16> {
    if packet.len() != REPLY_LEN || packet.get(..4) != Some(&REPLY_MAGIC[..]) {
        return None;
    }
    if packet.get(4..36) != Some(expected.as_bytes().as_slice()) {
        return None;
    }
    let port_bytes: [u8; 2] = packet.get(36..38)?.try_into().ok()?;
    let port = u16::from_be_bytes(port_bytes);
    (port != 0).then_some(port)
}

fn ipv4_port(endpoint: &Endpoint) -> Option<u16> {
    endpoint
        .bound_sockets()
        .into_iter()
        .find_map(|addr| match addr {
            SocketAddr::V4(v4) if v4.port() != 0 => Some(v4.port()),
            _ => None,
        })
}

/// Answers LAN discovery probes that name `endpoint`'s exact public key.
#[cfg(not(target_os = "ios"))]
pub fn spawn_responder(endpoint: Endpoint) -> Option<JoinHandle<()>> {
    use socket2::{Domain, Protocol, Socket, Type};

    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)).ok()?;
    let _ = socket.set_reuse_address(true);
    #[cfg(unix)]
    let _ = socket.set_reuse_port(true);
    socket.set_nonblocking(true).ok()?;
    let bind_addr = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, PORT);
    socket.bind(&bind_addr.into()).ok()?;
    socket
        .join_multicast_v4(&GROUP, &Ipv4Addr::UNSPECIFIED)
        .ok()?;
    let std_socket: std::net::UdpSocket = socket.into();
    let udp = tokio::net::UdpSocket::from_std(std_socket).ok()?;
    let host_key = endpoint.id();

    Some(tokio::spawn(async move {
        let mut buf = [0u8; 64];
        loop {
            let Ok((len, from)) = udp.recv_from(&mut buf).await else {
                continue;
            };
            let Some(packet) = buf.get(..len) else {
                continue;
            };
            if decode_probe(packet) != Some(*host_key.as_bytes()) {
                continue;
            }
            if let Some(port) = ipv4_port(&endpoint) {
                let reply = encode_reply(host_key, port);
                let _ = udp.send_to(&reply, from).await;
            }
        }
    }))
}

#[cfg(target_os = "ios")]
pub fn spawn_responder(_endpoint: Endpoint) -> Option<JoinHandle<()>> {
    None
}

/// Probes the local LAN for `host` and returns any discovered direct IPv4
/// socket addresses within `timeout`.
#[cfg(not(target_os = "ios"))]
pub async fn probe(host: PublicKey, timeout: Duration) -> Vec<SocketAddr> {
    let Ok(udp) = tokio::net::UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)).await
    else {
        return Vec::new();
    };
    let _ = udp.set_multicast_ttl_v4(1);
    let packet = encode_probe(host);
    let target = SocketAddrV4::new(GROUP, PORT);
    if udp.send_to(&packet, target).await.is_err() {
        return Vec::new();
    }
    let mut buf = [0u8; 64];
    let recv = tokio::time::timeout(timeout, async {
        loop {
            let Ok((len, from)) = udp.recv_from(&mut buf).await else {
                return None;
            };
            let Some(packet) = buf.get(..len) else {
                continue;
            };
            if let Some(port) = decode_reply(packet, host) {
                return Some(SocketAddr::new(from.ip(), port));
            }
        }
    })
    .await;
    match recv {
        Ok(Some(addr)) => vec![addr],
        _ => Vec::new(),
    }
}

#[cfg(target_os = "ios")]
pub async fn probe(_host: PublicKey, _timeout: Duration) -> Vec<SocketAddr> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;

    #[test]
    fn probe_and_reply_round_trip() {
        let key = SecretKey::generate().public();
        let other = SecretKey::generate().public();
        let probe = encode_probe(key);
        assert_eq!(decode_probe(&probe), Some(*key.as_bytes()));
        assert_eq!(decode_probe(&probe[..10]), None);

        let reply = encode_reply(key, 54_321);
        assert_eq!(decode_reply(&reply, key), Some(54_321));
        assert_eq!(decode_reply(&reply, other), None);
        assert_eq!(decode_reply(&encode_reply(key, 0), key), None);
    }
}
