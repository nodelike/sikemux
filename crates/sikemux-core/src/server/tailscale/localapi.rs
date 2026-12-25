//! Minimal zero-dependency HTTP/1.1 client for Tailscale LocalAPI (`status` and `watch-ipn-bus`)
//! over Unix sockets (Linux and open-source macOS `tailscaled`) and loopback TCP with
//! `sameuserproof` Basic auth (standalone macOS Tailscale app).

use std::collections::HashSet;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use base64::Engine;
use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, ReadBuf,
};
use tokio::net::TcpStream;
#[cfg(unix)]
use tokio::net::UnixStream;

const STATUS_PATH: &str = "/localapi/v0/status";
const WHOIS_PATH_PREFIX: &str = "/localapi/v0/whois?addr=";
const SERVE_CONFIG_PATH: &str = "/localapi/v0/serve-config";
// NotifyInitialState (1 << 1): receives initial state and subsequent state/netmap changes
// without engine traffic spam or deprecated flags.
const WATCH_BUS_PATH: &str = "/localapi/v0/watch-ipn-bus?mask=2";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_STATUS_BYTES: usize = 16 * 1024 * 1024;
const MAX_ERROR_BODY_BYTES: usize = 8 * 1024;
const MAX_CHUNK_LINE_BYTES: usize = 4 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiscoveryPaths {
    pub(crate) unix_sockets: Vec<PathBuf>,
    pub(crate) standalone_dir: Option<PathBuf>,
}

impl DiscoveryPaths {
    /// A test kit's core finds only the tailnet its kit stands in, never this machine's own.
    #[cfg(feature = "host-addresses-file")]
    pub(crate) fn system() -> Self {
        Self {
            unix_sockets: Vec::new(),
            standalone_dir: sikemux_process::paths::config_dir()
                .map(|dir| dir.join("dev/tailscale")),
        }
    }

    #[cfg(not(feature = "host-addresses-file"))]
    pub(crate) fn system() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self {
                unix_sockets: vec![PathBuf::from("/var/run/tailscale/tailscaled.sock")],
                standalone_dir: Some(PathBuf::from("/Library/Tailscale")),
            }
        }
        #[cfg(target_os = "linux")]
        {
            Self {
                unix_sockets: vec![
                    PathBuf::from("/var/run/tailscale/tailscaled.sock"),
                    PathBuf::from("/run/tailscale/tailscaled.sock"),
                ],
                standalone_dir: None,
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            Self {
                unix_sockets: Vec::new(),
                standalone_dir: None,
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Endpoint {
    #[cfg(unix)]
    Unix(PathBuf),
    Tcp {
        addr: SocketAddr,
        password: String,
    },
}

/// Discovers candidate LocalAPI endpoints from the filesystem without spawning subprocesses.
pub(crate) fn discover_endpoints(paths: &DiscoveryPaths) -> Vec<Endpoint> {
    let mut endpoints = Vec::new();
    if let Some(dir) = paths.standalone_dir.as_deref() {
        if let Some(endpoint) = discover_macos_standalone(dir) {
            endpoints.push(endpoint);
        }
    }
    #[cfg(unix)]
    {
        let mut seen = HashSet::new();
        for socket in &paths.unix_sockets {
            if std::fs::metadata(socket).is_err() {
                continue;
            }
            let key = sikemux_process::files::real_path(socket).unwrap_or_else(|_| socket.clone());
            if seen.insert(key) {
                endpoints.push(Endpoint::Unix(socket.clone()));
            }
        }
    }
    endpoints
}

/// Reads `/Library/Tailscale/ipnport` and the matching `sameuserproof-<port>` credential.
fn discover_macos_standalone(dir: &Path) -> Option<Endpoint> {
    let ipnport = dir.join("ipnport");
    let port_raw = read_link_or_file(&ipnport)?;
    let port: u16 = port_raw.trim().parse().ok()?;
    if port == 0 {
        return None;
    }
    let password = read_sameuserproof(dir, port)?;
    Some(Endpoint::Tcp {
        addr: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)),
        password,
    })
}

fn read_sameuserproof(dir: &Path, port: u16) -> Option<String> {
    let direct = dir.join(format!("sameuserproof-{port}"));
    if let Some(token) = read_file_or_link(&direct) {
        return Some(token);
    }
    let prefix = format!("sameuserproof-{port}-");
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if let Some(token) = name.strip_prefix(&prefix) {
            let trimmed = token.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn read_link_or_file(path: &Path) -> Option<String> {
    if let Ok(target) = std::fs::read_link(path) {
        if let Some(text) = target.to_str() {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    let text = std::fs::read_to_string(path).ok()?;
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn read_file_or_link(path: &Path) -> Option<String> {
    if let Ok(text) = std::fs::read_to_string(path) {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    let target = std::fs::read_link(path).ok()?;
    let text = target.to_str()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

#[derive(Debug)]
pub(crate) enum LocalApiError {
    Io(std::io::Error),
    Timeout,
    HttpStatus { status: u16, body: String },
    Protocol(&'static str),
}

impl std::fmt::Display for LocalApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(err) => write!(f, "io error: {err}"),
            Self::Timeout => f.write_str("request timed out"),
            Self::HttpStatus { status, body } if !body.trim().is_empty() => {
                write!(f, "unexpected HTTP status {status}: {}", body.trim())
            }
            Self::HttpStatus { status, .. } => write!(f, "unexpected HTTP status {status}"),
            Self::Protocol(msg) => write!(f, "protocol error: {msg}"),
        }
    }
}

impl From<std::io::Error> for LocalApiError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

enum LocalStream {
    #[cfg(unix)]
    Unix(UnixStream),
    Tcp(TcpStream),
}

impl AsyncRead for LocalStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(stream) => Pin::new(stream).poll_read(cx, buf),
            Self::Tcp(stream) => Pin::new(stream).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for LocalStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(stream) => Pin::new(stream).poll_write(cx, buf),
            Self::Tcp(stream) => Pin::new(stream).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(stream) => Pin::new(stream).poll_flush(cx),
            Self::Tcp(stream) => Pin::new(stream).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(stream) => Pin::new(stream).poll_shutdown(cx),
            Self::Tcp(stream) => Pin::new(stream).poll_shutdown(cx),
        }
    }
}

async fn connect(endpoint: &Endpoint) -> Result<LocalStream, LocalApiError> {
    match endpoint {
        #[cfg(unix)]
        Endpoint::Unix(path) => Ok(LocalStream::Unix(UnixStream::connect(path).await?)),
        Endpoint::Tcp { addr, .. } => Ok(LocalStream::Tcp(TcpStream::connect(addr).await?)),
    }
}

fn build_request(
    endpoint: &Endpoint,
    method: &str,
    path: &str,
    body: Option<&[u8]>,
    close: bool,
) -> Vec<u8> {
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: local-tailscaled.sock\r\nSec-Tailscale: localapi\r\n"
    );
    if let Endpoint::Tcp { password, .. } = endpoint {
        let encoded = base64::engine::general_purpose::STANDARD.encode(format!(":{password}"));
        req.push_str("Authorization: Basic ");
        req.push_str(&encoded);
        req.push_str("\r\n");
    }
    if let Some(body) = body {
        req.push_str("Content-Type: application/json\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    if close {
        req.push_str("Connection: close\r\n");
    }
    req.push_str("\r\n");
    let mut bytes = req.into_bytes();
    if let Some(body) = body {
        bytes.extend_from_slice(body);
    }
    bytes
}

struct ResponseHead {
    status: u16,
    chunked: bool,
    content_length: Option<usize>,
}

async fn read_response_head(
    reader: &mut BufReader<LocalStream>,
) -> Result<ResponseHead, LocalApiError> {
    let mut header_bytes = Vec::new();
    let mut line = String::new();
    loop {
        line.clear();
        let read = reader.read_line(&mut line).await?;
        if read == 0 {
            return Err(LocalApiError::Protocol(
                "unexpected eof in response headers",
            ));
        }
        header_bytes.extend_from_slice(line.as_bytes());
        if header_bytes.len() > MAX_HEADER_BYTES {
            return Err(LocalApiError::Protocol("response headers too large"));
        }
        if line == "\r\n" || line == "\n" {
            break;
        }
    }

    let text = std::str::from_utf8(&header_bytes)
        .map_err(|_| LocalApiError::Protocol("non-utf8 response headers"))?;
    let mut lines = text.lines();
    let status_line = lines
        .next()
        .ok_or(LocalApiError::Protocol("missing status line"))?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or(LocalApiError::Protocol("malformed status line"))?;

    let mut chunked = false;
    let mut content_length = None;
    for header in lines {
        let Some((name, value)) = header.split_once(':') else {
            continue;
        };
        if name.eq_ignore_ascii_case("transfer-encoding") {
            if value
                .split(',')
                .any(|part| part.trim().eq_ignore_ascii_case("chunked"))
            {
                chunked = true;
            }
        } else if name.eq_ignore_ascii_case("content-length") {
            if let Ok(len) = value.trim().parse::<usize>() {
                content_length = Some(len);
            }
        }
    }

    Ok(ResponseHead {
        status,
        chunked,
        content_length,
    })
}

async fn read_chunk_size(reader: &mut BufReader<LocalStream>) -> Result<usize, LocalApiError> {
    let mut line = String::new();
    let read = reader.read_line(&mut line).await?;
    if read == 0 {
        return Err(LocalApiError::Protocol("unexpected eof in chunk header"));
    }
    if line.len() > MAX_CHUNK_LINE_BYTES {
        return Err(LocalApiError::Protocol("chunk header too long"));
    }
    let size_str = line.split(';').next().unwrap_or("").trim();
    usize::from_str_radix(size_str, 16).map_err(|_| LocalApiError::Protocol("invalid chunk size"))
}

async fn read_chunk_crlf(reader: &mut BufReader<LocalStream>) -> Result<(), LocalApiError> {
    let mut line = String::new();
    let read = reader.read_line(&mut line).await?;
    if read == 0 || (line != "\r\n" && line != "\n") {
        return Err(LocalApiError::Protocol("missing chunk terminator"));
    }
    Ok(())
}

async fn read_bounded_body(
    reader: &mut BufReader<LocalStream>,
    head: &ResponseHead,
) -> Result<Vec<u8>, LocalApiError> {
    if head.chunked {
        let mut out = Vec::new();
        loop {
            let size = read_chunk_size(reader).await?;
            if size == 0 {
                break;
            }
            if out.len().saturating_add(size) > MAX_STATUS_BYTES {
                return Err(LocalApiError::Protocol("status body too large"));
            }
            let start = out.len();
            out.resize(start + size, 0);
            let Some(dst) = out.get_mut(start..) else {
                return Err(LocalApiError::Protocol("chunk slice out of range"));
            };
            reader.read_exact(dst).await?;
            read_chunk_crlf(reader).await?;
        }
        return Ok(out);
    }

    if let Some(len) = head.content_length {
        if len > MAX_STATUS_BYTES {
            return Err(LocalApiError::Protocol("status body too large"));
        }
        let mut out = vec![0u8; len];
        reader.read_exact(&mut out).await?;
        return Ok(out);
    }

    let mut out = Vec::new();
    let mut limited = reader.take((MAX_STATUS_BYTES + 1) as u64);
    limited.read_to_end(&mut out).await?;
    if out.len() > MAX_STATUS_BYTES {
        return Err(LocalApiError::Protocol("status body too large"));
    }
    Ok(out)
}

async fn read_error_body(reader: &mut BufReader<LocalStream>, head: &ResponseHead) -> String {
    let raw = read_bounded_body(reader, head).await.unwrap_or_default();
    let slice = raw.get(..MAX_ERROR_BODY_BYTES).unwrap_or(&raw);
    String::from_utf8_lossy(slice).into_owned()
}

/// Fetches `/localapi/v0/status` from `endpoint`.
pub(crate) async fn fetch_status(endpoint: &Endpoint) -> Result<Vec<u8>, LocalApiError> {
    fetch_get(endpoint, STATUS_PATH).await
}

/// Fetches `/localapi/v0/whois?addr=<remote>` from `endpoint`.
pub(crate) async fn fetch_whois(
    endpoint: &Endpoint,
    addr: SocketAddr,
) -> Result<Vec<u8>, LocalApiError> {
    let mut path = String::from(WHOIS_PATH_PREFIX);
    for ch in addr.to_string().chars() {
        match ch {
            ':' => path.push_str("%3A"),
            '[' => path.push_str("%5B"),
            ']' => path.push_str("%5D"),
            other => path.push(other),
        }
    }
    fetch_get(endpoint, &path).await
}

async fn fetch_get(endpoint: &Endpoint, path: &str) -> Result<Vec<u8>, LocalApiError> {
    tokio::time::timeout(REQUEST_TIMEOUT, async {
        let mut stream = connect(endpoint).await?;
        let req = build_request(endpoint, "GET", path, None, true);
        stream.write_all(&req).await?;
        stream.flush().await?;

        let mut reader = BufReader::new(stream);
        let head = read_response_head(&mut reader).await?;
        if head.status != 200 {
            let body = read_error_body(&mut reader, &head).await;
            return Err(LocalApiError::HttpStatus {
                status: head.status,
                body,
            });
        }
        read_bounded_body(&mut reader, &head).await
    })
    .await
    .map_err(|_| LocalApiError::Timeout)?
}

/// Fetches `/localapi/v0/serve-config` from `endpoint`.
pub(crate) async fn fetch_serve_config(endpoint: &Endpoint) -> Result<Vec<u8>, LocalApiError> {
    tokio::time::timeout(REQUEST_TIMEOUT, async {
        let mut stream = connect(endpoint).await?;
        let req = build_request(endpoint, "GET", SERVE_CONFIG_PATH, None, true);
        stream.write_all(&req).await?;
        stream.flush().await?;

        let mut reader = BufReader::new(stream);
        let head = read_response_head(&mut reader).await?;
        if head.status != 200 {
            let body = read_error_body(&mut reader, &head).await;
            return Err(LocalApiError::HttpStatus {
                status: head.status,
                body,
            });
        }
        read_bounded_body(&mut reader, &head).await
    })
    .await
    .map_err(|_| LocalApiError::Timeout)?
}

/// Posts a JSON `ipn.ServeConfig` payload to `/localapi/v0/serve-config` on `endpoint`.
pub(crate) async fn post_serve_config(
    endpoint: &Endpoint,
    body: &[u8],
) -> Result<(), LocalApiError> {
    tokio::time::timeout(REQUEST_TIMEOUT, async {
        let mut stream = connect(endpoint).await?;
        let req = build_request(endpoint, "POST", SERVE_CONFIG_PATH, Some(body), true);
        stream.write_all(&req).await?;
        stream.flush().await?;

        let mut reader = BufReader::new(stream);
        let head = read_response_head(&mut reader).await?;
        if !(200..300).contains(&head.status) {
            let err_body = read_error_body(&mut reader, &head).await;
            return Err(LocalApiError::HttpStatus {
                status: head.status,
                body: err_body,
            });
        }
        Ok(())
    })
    .await
    .map_err(|_| LocalApiError::Timeout)?
}

/// Streaming reader for `/localapi/v0/watch-ipn-bus`.
pub(crate) struct IpnBusStream {
    reader: BufReader<LocalStream>,
    chunked: bool,
    chunk_remaining: usize,
    chunk_eof: bool,
    saw_non_ws_in_line: bool,
    buf: [u8; 4096],
    pos: usize,
    len: usize,
}

/// Opens `/localapi/v0/watch-ipn-bus` on `endpoint`.
pub(crate) async fn open_watch_bus(endpoint: &Endpoint) -> Result<IpnBusStream, LocalApiError> {
    tokio::time::timeout(REQUEST_TIMEOUT, async {
        let mut stream = connect(endpoint).await?;
        let req = build_request(endpoint, "GET", WATCH_BUS_PATH, None, false);
        stream.write_all(&req).await?;
        stream.flush().await?;

        let mut reader = BufReader::new(stream);
        let head = read_response_head(&mut reader).await?;
        if head.status != 200 {
            let body = read_error_body(&mut reader, &head).await;
            return Err(LocalApiError::HttpStatus {
                status: head.status,
                body,
            });
        }
        Ok(IpnBusStream {
            reader,
            chunked: head.chunked,
            chunk_remaining: 0,
            chunk_eof: false,
            saw_non_ws_in_line: false,
            buf: [0u8; 4096],
            pos: 0,
            len: 0,
        })
    })
    .await
    .map_err(|_| LocalApiError::Timeout)?
}

impl IpnBusStream {
    /// Waits for the next newline-delimited JSON notification from the IPN bus without buffering
    /// entire NetMap frames in memory. Returns `Ok(false)` on clean EOF.
    pub(crate) async fn next_event(&mut self) -> Result<bool, LocalApiError> {
        loop {
            while let Some(&byte) = self.buf.get(self.pos).filter(|_| self.pos < self.len) {
                self.pos += 1;
                if byte == b'\n' {
                    if self.saw_non_ws_in_line {
                        self.saw_non_ws_in_line = false;
                        return Ok(true);
                    }
                } else if !byte.is_ascii_whitespace() {
                    self.saw_non_ws_in_line = true;
                }
            }

            let n = self.fill_body_buf().await?;
            if n == 0 {
                let had_trailing = self.saw_non_ws_in_line;
                self.saw_non_ws_in_line = false;
                return Ok(had_trailing);
            }
            self.pos = 0;
            self.len = n;
        }
    }

    async fn fill_body_buf(&mut self) -> Result<usize, LocalApiError> {
        if !self.chunked {
            return Ok(self.reader.read(&mut self.buf).await?);
        }
        if self.chunk_eof {
            return Ok(0);
        }
        if self.chunk_remaining == 0 {
            let size = read_chunk_size(&mut self.reader).await?;
            if size == 0 {
                self.chunk_eof = true;
                return Ok(0);
            }
            self.chunk_remaining = size;
        }
        let max = self.buf.len().min(self.chunk_remaining);
        let Some(dst) = self.buf.get_mut(..max) else {
            return Ok(0);
        };
        let read = self.reader.read(dst).await?;
        if read == 0 {
            return Err(LocalApiError::Protocol("unexpected eof inside chunk"));
        }
        self.chunk_remaining -= read;
        if self.chunk_remaining == 0 {
            read_chunk_crlf(&mut self.reader).await?;
        }
        Ok(read)
    }
}
