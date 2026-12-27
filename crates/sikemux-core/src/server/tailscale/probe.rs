//! Short-timeout loopback HTTP probe that detects Vite's `403` `allowedHosts` rejection
//! for `*.ts.net` tailnet hostnames.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};
use std::time::Duration;

use sikemux_view::tailscale::HostBlockedHint;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const PROBE_TIMEOUT: Duration = Duration::from_millis(1500);
const MAX_PROBE_BYTES: usize = 16 * 1024;
const VITE_FIX_SNIPPET: &str = "server: { allowedHosts: ['.ts.net'] }";

/// Probes `127.0.0.1:<local_port>` (falling back to `[::1]:<local_port>`) with
/// `Host: <tailnet_dns_name>` and returns a structured hint when the server responds
/// with Vite's 403 `allowedHosts` block.
pub(crate) async fn probe_host_blocked(
    local_port: u16,
    tailnet_dns_name: &str,
) -> Option<HostBlockedHint> {
    tokio::time::timeout(PROBE_TIMEOUT, probe_inner(local_port, tailnet_dns_name))
        .await
        .ok()
        .flatten()
}

async fn probe_inner(local_port: u16, tailnet_dns_name: &str) -> Option<HostBlockedHint> {
    let v4 = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, local_port));
    let mut stream = match TcpStream::connect(v4).await {
        Ok(stream) => stream,
        Err(_) => {
            let v6 = SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::LOCALHOST, local_port, 0, 0));
            TcpStream::connect(v6).await.ok()?
        }
    };

    let request = format!(
        "GET / HTTP/1.1\r\nHost: {tailnet_dns_name}\r\nUser-Agent: sikemux-probe\r\nAccept: */*\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.ok()?;
    stream.flush().await.ok()?;

    let mut raw = Vec::new();
    let mut limited = stream.take(MAX_PROBE_BYTES as u64);
    let _ = limited.read_to_end(&mut raw).await;

    let (status, body) = parse_http_response(&raw)?;
    detect_vite_host_blocked(status, body, tailnet_dns_name)
}

fn parse_http_response(raw: &[u8]) -> Option<(u16, &str)> {
    let text = std::str::from_utf8(raw).ok()?;
    let (head, body) = text
        .split_once("\r\n\r\n")
        .or_else(|| text.split_once("\n\n"))?;
    let status_line = head.lines().next()?;
    let status = status_line.split_whitespace().nth(1)?.parse::<u16>().ok()?;
    Some((status, body))
}

/// Pure classifier for Vite's `403` `allowedHosts` block page.
pub(crate) fn detect_vite_host_blocked(
    status: u16,
    body: &str,
    host: &str,
) -> Option<HostBlockedHint> {
    if status != 403 {
        return None;
    }
    let lower = body.to_ascii_lowercase();
    let is_vite_host_block = lower.contains("allowedhosts")
        || (lower.contains("blocked request")
            && (lower.contains("not allowed") || lower.contains("vite")));
    if !is_vite_host_block {
        return None;
    }

    Some(HostBlockedHint {
        host: host.to_owned(),
        status_code: status,
        framework: "vite".to_owned(),
        summary: format!(
            "Vite blocked requests for {host}. Add '.ts.net' to server.allowedHosts in vite.config."
        ),
        fix_snippet: VITE_FIX_SNIPPET.to_owned(),
    })
}
