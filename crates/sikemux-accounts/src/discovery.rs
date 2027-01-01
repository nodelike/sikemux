//! Server discovery helpers: email-domain DNS TXT (`_sikemux.<domain>`) +
//! `https://<domain>/.well-known/sikemux-server.json`, direct URL discovery, and
//! `sikemux://server?url=...` deep-link parsing.

use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sikemux_client::accounts::config::{canonical_origin, ServerId, CLOUD_API_ORIGIN};
use tokio::net::UdpSocket;
use url::{Host, Url};

use crate::auth_config::{fetch_auth_config_for, validate_api_url, AuthConfig};

const WELL_KNOWN_TIMEOUT: Duration = Duration::from_secs(3);
const DNS_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_WELL_KNOWN_BYTES: usize = 64 * 1024;

const CONSUMER_EMAIL_DOMAINS: &[&str] = &[
    "gmail.com",
    "googlemail.com",
    "icloud.com",
    "me.com",
    "mac.com",
    "outlook.com",
    "hotmail.com",
    "live.com",
    "yahoo.com",
    "proton.me",
    "protonmail.com",
    "fastmail.com",
    "hey.com",
    "aol.com",
    "zoho.com",
    "gmx.com",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscoverySource {
    CloudDefault,
    DirectUrl,
    DeepLink,
    DnsTxt,
    WellKnown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredServer {
    pub server_id: ServerId,
    pub api_origin: String,
    pub app_origin: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon_url: Option<String>,
    pub auth_config: AuthConfig,
    pub source: DiscoverySource,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WellKnownServer {
    version: u32,
    api_origin: String,
}

/// Returns true when `domain` is a known consumer email domain that should go
/// directly to Sikemux Cloud without making external discovery queries.
pub fn is_consumer_email_domain(domain: &str) -> bool {
    let normalized = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    CONSUMER_EMAIL_DOMAINS.contains(&normalized.as_str())
}

/// Extracts and validates the domain part of an email address (or accepts a bare domain).
pub fn extract_email_domain(input: &str) -> Result<String, String> {
    let trimmed = input.trim().trim_end_matches('.');
    let raw_domain = match trimmed.rsplit_once('@') {
        Some((local, domain)) => {
            if local.trim().is_empty() {
                return Err("Enter a valid email address or company domain.".to_owned());
            }
            domain.trim()
        }
        None => trimmed,
    };
    let domain = raw_domain.to_ascii_lowercase();
    if domain.is_empty()
        || !domain.contains('.')
        || domain.len() > 253
        || domain.starts_with('.')
        || domain.ends_with('.')
        || domain.contains("..")
        || domain.parse::<IpAddr>().is_ok()
        || !domain
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    {
        return Err("Enter a valid email address or company domain.".to_owned());
    }
    Ok(domain)
}

/// Validates an origin discovered from DNS TXT or `.well-known/sikemux-server.json`.
/// Rejects HTTP, raw IP literals (including cloud metadata and loopback), credentials,
/// and non-root paths to prevent SSRF / DNS-hijack pivot attacks.
pub fn validate_discovered_origin(raw: &str) -> Result<String, String> {
    let normalized = validate_api_url(raw)?;
    let parsed =
        Url::parse(&normalized).map_err(|_| "Discovered server URL is invalid.".to_owned())?;
    if parsed.scheme() != "https" {
        return Err("Discovered server origin must use https://.".to_owned());
    }
    match parsed.host() {
        Some(Host::Domain(host)) => {
            let lower = host.to_ascii_lowercase();
            if lower == "localhost"
                || lower.ends_with(".localhost")
                || lower == "metadata.google.internal"
                || !lower.contains('.')
            {
                return Err("Discovered server host is not a valid domain.".to_owned());
            }
            Ok(normalized)
        }
        _ => Err("Discovered server origin must use a DNS hostname, not an IP address.".to_owned()),
    }
}

/// Parsed `sikemux://join[?server=<origin>]#<token>` deep link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JoinDeepLink {
    pub token: String,
    pub server: Option<String>,
}

/// Reason a `sikemux://join` deep link was rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JoinDeepLinkError {
    InvalidToken,
    InvalidServer(String),
}

impl std::fmt::Display for JoinDeepLinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidToken => f.write_str("Org invite link has an invalid invite token."),
            Self::InvalidServer(detail) => {
                write!(f, "Org invite link has an invalid server URL: {detail}")
            }
        }
    }
}

impl std::error::Error for JoinDeepLinkError {}

/// Whether `token` matches Sikemux's 43-char base64url org invite token format.
pub fn valid_invite_token(token: &str) -> bool {
    token.len() == 43
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// Parses and validates a `sikemux://join[?server=<origin>]#<token>` (or `?token=`) deep link.
///
/// Returns `Ok(None)` when `uri` is not a `sikemux://join` (or `sikemux-dev://join`) link.
/// Rejects malformed or insecure `?server=` parameters with `Err` rather than silently dropping
/// them and falling back to Sikemux Cloud.
pub fn parse_join_deep_link(uri: &str) -> Result<Option<JoinDeepLink>, JoinDeepLinkError> {
    let Ok(parsed) = Url::parse(uri.trim()) else {
        return Ok(None);
    };
    let scheme_ok = parsed.scheme().eq_ignore_ascii_case("sikemux")
        || parsed.scheme().eq_ignore_ascii_case("sikemux-dev");
    let host_ok = parsed
        .host_str()
        .is_some_and(|host| host.eq_ignore_ascii_case("join"));
    if !scheme_ok || !host_ok {
        return Ok(None);
    }

    let mut server: Option<String> = None;
    let mut query_token: Option<String> = None;
    for (key, value) in parsed.query_pairs() {
        if key == "server" {
            let canonical = canonical_origin(&value)
                .map_err(|err| JoinDeepLinkError::InvalidServer(err.to_string()))?;
            if let Some(existing) = &server {
                if *existing != canonical {
                    return Err(JoinDeepLinkError::InvalidServer(
                        "conflicting server parameters".to_owned(),
                    ));
                }
            } else {
                server = Some(canonical);
            }
        } else if key == "token" && query_token.is_none() {
            query_token = Some(value.into_owned());
        }
    }

    let raw_token = parsed
        .fragment()
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .or(query_token)
        .ok_or(JoinDeepLinkError::InvalidToken)?;
    if !valid_invite_token(&raw_token) {
        return Err(JoinDeepLinkError::InvalidToken);
    }

    Ok(Some(JoinDeepLink {
        token: raw_token,
        server,
    }))
}

/// Parses and validates a `sikemux://server?url=<percent-encoded-origin>` deep link.
/// Never auto-adds the server; callers must display a confirmation preview first.
pub fn parse_server_deep_link(uri: &str) -> Result<String, String> {
    let parsed =
        Url::parse(uri.trim()).map_err(|_| "Server deep link is not a valid URI.".to_owned())?;
    if !parsed.scheme().eq_ignore_ascii_case("sikemux") {
        return Err("Server deep link must use the sikemux:// scheme.".to_owned());
    }
    let host = parsed.host_str().unwrap_or_default();
    if !host.eq_ignore_ascii_case("server") {
        return Err("Unsupported sikemux:// deep link target.".to_owned());
    }
    let target = parsed
        .query_pairs()
        .find(|(k, _)| k == "url")
        .map(|(_, v)| v.into_owned())
        .ok_or_else(|| "Server deep link is missing the `url` query parameter.".to_owned())?;
    validate_api_url(&target)
}

/// Parses a `_sikemux.<domain>` TXT record value (`v=sikemux1 url=https://...`).
pub fn parse_sikemux_txt_record(record: &str) -> Option<String> {
    let mut version_ok = false;
    let mut url_value = None;
    for token in record.split_whitespace() {
        let Some((key, value)) = token.split_once('=') else {
            continue;
        };
        if key.eq_ignore_ascii_case("v") && value.eq_ignore_ascii_case("sikemux1") {
            version_ok = true;
        } else if key.eq_ignore_ascii_case("url") {
            url_value = Some(value.trim_matches('"').to_owned());
        }
    }
    if !version_ok {
        return None;
    }
    validate_discovered_origin(&url_value?).ok()
}

/// Discovers a server directly from a user-supplied URL (`GET <url>/v1/auth/config`).
pub async fn discover_by_url(
    raw_url: &str,
    extra_ca_certs: Option<&Path>,
) -> Result<DiscoveredServer, String> {
    discover_from_origin(raw_url, extra_ca_certs, DiscoverySource::DirectUrl).await
}

/// Discovers a server from a `sikemux://server?url=...` deep link for user confirmation.
pub async fn discover_by_deep_link(
    uri: &str,
    extra_ca_certs: Option<&Path>,
) -> Result<DiscoveredServer, String> {
    let origin = parse_server_deep_link(uri)?;
    discover_from_origin(&origin, extra_ca_certs, DiscoverySource::DeepLink).await
}

async fn discover_from_origin(
    raw_url: &str,
    extra_ca_certs: Option<&Path>,
    source: DiscoverySource,
) -> Result<DiscoveredServer, String> {
    let normalized = validate_api_url(raw_url)?;
    let auth_config = fetch_auth_config_for(&normalized, extra_ca_certs).await?;
    let api_origin =
        canonical_origin(auth_config.api_origin()).unwrap_or_else(|_| normalized.clone());
    let server_id = ServerId::from_origin(&api_origin).map_err(|e| e.to_string())?;
    let app_origin = auth_config.app_origin().to_owned();
    let server_name = auth_config.server_name().map(str::to_owned);
    let icon_url = auth_config.icon_url().map(str::to_owned);
    Ok(DiscoveredServer {
        server_id,
        api_origin,
        app_origin,
        server_name,
        icon_url,
        auth_config,
        source,
    })
}

/// Discovers a server from an email address or company domain.
///
/// 1. Consumer email domains skip discovery and resolve to Sikemux Cloud immediately.
/// 2. Corporate domains query `_sikemux.<domain>` DNS TXT and
///    `https://<domain>/.well-known/sikemux-server.json` in parallel (3s timeout,
///    DNS TXT takes precedence).
/// 3. If a self-hosted server is discovered, fetches `/v1/auth/config` and enforces
///    bidirectional domain verification (`auth_config.allowedDomains` contains the domain).
/// 4. If neither discovery source advertises a self-hosted server, resolves to Cloud.
pub async fn discover_by_email(
    email_or_domain: &str,
    extra_ca_certs: Option<&Path>,
) -> Result<DiscoveredServer, String> {
    let domain = extract_email_domain(email_or_domain)?;
    if is_consumer_email_domain(&domain) {
        return discover_cloud_default(extra_ca_certs).await;
    }

    let (txt_origin, well_known_origin) = tokio::join!(
        lookup_dns_txt(&domain),
        fetch_well_known(&domain, extra_ca_certs),
    );

    let (origin, source) = match (txt_origin, well_known_origin) {
        (Some(url), _) => (url, DiscoverySource::DnsTxt),
        (None, Some(url)) => (url, DiscoverySource::WellKnown),
        (None, None) => return discover_cloud_default(extra_ca_certs).await,
    };

    let discovered = discover_from_origin(&origin, extra_ca_certs, source).await?;
    if !discovered.server_id.is_cloud() {
        let allowed = discovered
            .auth_config
            .allowed_domains()
            .iter()
            .any(|d| d.trim().trim_end_matches('.').eq_ignore_ascii_case(&domain));
        if !allowed {
            return Err(format!(
                "Server at {} does not authorize domain {domain} in allowedDomains.",
                discovered.api_origin
            ));
        }
    }
    Ok(discovered)
}

async fn discover_cloud_default(extra_ca_certs: Option<&Path>) -> Result<DiscoveredServer, String> {
    let api_base = crate::default_api_base();
    let cloud_origin = if cfg!(debug_assertions) {
        api_base
    } else {
        CLOUD_API_ORIGIN
    };
    discover_from_origin(cloud_origin, extra_ca_certs, DiscoverySource::CloudDefault).await
}

/// Fetches `https://<domain>/.well-known/sikemux-server.json` with strict SSRF guards:
/// 3s timeout, no HTTP redirects, 64 KiB cap, and HTTPS hostname validation.
pub async fn fetch_well_known(domain: &str, extra_ca_certs: Option<&Path>) -> Option<String> {
    let url = format!("https://{domain}/.well-known/sikemux-server.json");
    fetch_well_known_url(&url, extra_ca_certs).await
}

async fn fetch_well_known_url(url: &str, extra_ca_certs: Option<&Path>) -> Option<String> {
    let client = crate::client_for_with_redirect(
        extra_ca_certs,
        reqwest::redirect::Policy::none(),
        WELL_KNOWN_TIMEOUT,
    )
    .ok()?;
    let response = client
        .get(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    if response
        .content_length()
        .is_some_and(|len| len as usize > MAX_WELL_KNOWN_BYTES)
    {
        return None;
    }
    let bytes = response.bytes().await.ok()?;
    if bytes.len() > MAX_WELL_KNOWN_BYTES {
        return None;
    }
    let parsed: WellKnownServer = sikemux_base::json::from_slice(&bytes).ok()?;
    if parsed.version != 1 {
        return None;
    }
    validate_discovered_origin(&parsed.api_origin).ok()
}

/// Looks up `_sikemux.<domain>` TXT records via system nameservers (`/etc/resolv.conf`,
/// plus `/usr/bin/dig` fallback on macOS for split-horizon corporate VPN resolvers).
pub async fn lookup_dns_txt(domain: &str) -> Option<String> {
    let query_name = format!("_sikemux.{domain}");
    for server in system_nameservers() {
        if let Ok(records) = lookup_dns_txt_at(&query_name, server).await {
            for record in records {
                if let Some(origin) = parse_sikemux_txt_record(&record) {
                    return Some(origin);
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(origin) = lookup_dns_txt_macos_dig(&query_name).await {
            return Some(origin);
        }
    }
    None
}

#[cfg(target_os = "macos")]
async fn lookup_dns_txt_macos_dig(query_name: &str) -> Option<String> {
    let output = tokio::time::timeout(
        DNS_TIMEOUT,
        sikemux_process::user_environment::command("/usr/bin/dig")
            .into_async()
            .args(["+short", "+time=2", "+tries=1", "TXT", query_name])
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    for line in stdout.lines() {
        // dig prints multi-segment TXT records as `"part1" "part2"`.
        let joined = line
            .split('"')
            .enumerate()
            .filter(|(i, _)| i % 2 == 1)
            .map(|(_, chunk)| chunk)
            .collect::<String>();
        let candidate = if joined.is_empty() {
            line.trim()
        } else {
            &joined
        };
        if let Some(origin) = parse_sikemux_txt_record(candidate) {
            return Some(origin);
        }
    }
    None
}

fn system_nameservers() -> Vec<SocketAddr> {
    let Ok(contents) = std::fs::read_to_string("/etc/resolv.conf") else {
        return Vec::new();
    };
    contents
        .lines()
        .filter_map(|line| {
            let line = line.split('#').next()?.trim();
            let mut parts = line.split_whitespace();
            if parts.next()? != "nameserver" {
                return None;
            }
            let ip: IpAddr = parts.next()?.parse().ok()?;
            Some(SocketAddr::new(ip, 53))
        })
        .take(3)
        .collect()
}

/// Sends a single RFC 1035 DNS TXT query over UDP to `server` and returns decoded TXT strings.
pub async fn lookup_dns_txt_at(name: &str, server: SocketAddr) -> Result<Vec<String>, String> {
    let tx_id: u16 = 0x51a7;
    let query = build_txt_query(name, tx_id)?;
    let bind_addr: SocketAddr = if server.is_ipv4() {
        SocketAddr::from((std::net::Ipv4Addr::UNSPECIFIED, 0))
    } else {
        SocketAddr::from((std::net::Ipv6Addr::UNSPECIFIED, 0))
    };
    let socket = UdpSocket::bind(bind_addr)
        .await
        .map_err(|e| format!("dns bind failed: {e}"))?;
    socket
        .connect(server)
        .await
        .map_err(|e| format!("dns connect failed: {e}"))?;
    socket
        .send(&query)
        .await
        .map_err(|e| format!("dns send failed: {e}"))?;
    let mut buf = [0u8; 4096];
    let n = tokio::time::timeout(DNS_TIMEOUT, socket.recv(&mut buf))
        .await
        .map_err(|_| "dns query timed out".to_owned())?
        .map_err(|e| format!("dns recv failed: {e}"))?;
    let slice = buf
        .get(..n)
        .ok_or_else(|| "dns recv length out of bounds".to_owned())?;
    parse_txt_response(slice, tx_id)
}

/// Builds a standard RFC 1035 DNS query packet for `name` (IN TXT, RD=1).
pub fn build_txt_query(name: &str, tx_id: u16) -> Result<Vec<u8>, String> {
    let mut pkt = Vec::with_capacity(64);
    pkt.extend_from_slice(&tx_id.to_be_bytes());
    pkt.extend_from_slice(&0x0100u16.to_be_bytes()); // standard query, recursion desired
    pkt.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT = 1
    pkt.extend_from_slice(&0u16.to_be_bytes()); // ANCOUNT
    pkt.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT
    pkt.extend_from_slice(&0u16.to_be_bytes()); // ARCOUNT
    for label in name.trim_end_matches('.').split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err("invalid DNS label".to_owned());
        }
        pkt.push(label.len() as u8);
        pkt.extend_from_slice(label.as_bytes());
    }
    pkt.push(0); // root label
    pkt.extend_from_slice(&16u16.to_be_bytes()); // QTYPE = TXT
    pkt.extend_from_slice(&1u16.to_be_bytes()); // QCLASS = IN
    Ok(pkt)
}

fn read_be_u16(packet: &[u8], offset: usize) -> Option<u16> {
    let hi = *packet.get(offset)?;
    let lo = *packet.get(offset.checked_add(1)?)?;
    Some(u16::from_be_bytes([hi, lo]))
}

/// Parses TXT answer records from an RFC 1035 DNS response packet.
pub fn parse_txt_response(packet: &[u8], expected_tx_id: u16) -> Result<Vec<String>, String> {
    if packet.len() < 12 {
        return Err("truncated DNS header".to_owned());
    }
    let tx_id = read_be_u16(packet, 0).ok_or_else(|| "truncated DNS header".to_owned())?;
    if tx_id != expected_tx_id {
        return Err("DNS transaction ID mismatch".to_owned());
    }
    let flags = read_be_u16(packet, 2).ok_or_else(|| "truncated DNS header".to_owned())?;
    if (flags & 0x8000) == 0 || (flags & 0x000F) != 0 {
        return Ok(Vec::new());
    }
    let qdcount = read_be_u16(packet, 4).ok_or_else(|| "truncated DNS header".to_owned())? as usize;
    let ancount = read_be_u16(packet, 6).ok_or_else(|| "truncated DNS header".to_owned())? as usize;
    let mut pos = 12usize;
    for _ in 0..qdcount {
        pos = skip_dns_name(packet, pos)?;
        if pos + 4 > packet.len() {
            return Err("truncated DNS question".to_owned());
        }
        pos += 4;
    }
    let mut records = Vec::new();
    for _ in 0..ancount {
        pos = skip_dns_name(packet, pos)?;
        if pos + 10 > packet.len() {
            return Err("truncated DNS answer header".to_owned());
        }
        let rtype =
            read_be_u16(packet, pos).ok_or_else(|| "truncated DNS answer header".to_owned())?;
        let rclass =
            read_be_u16(packet, pos + 2).ok_or_else(|| "truncated DNS answer header".to_owned())?;
        let rdlength = read_be_u16(packet, pos + 8)
            .ok_or_else(|| "truncated DNS answer header".to_owned())?
            as usize;
        pos += 10;
        let rdata_end = pos
            .checked_add(rdlength)
            .ok_or_else(|| "truncated DNS rdata".to_owned())?;
        let rdata = packet
            .get(pos..rdata_end)
            .ok_or_else(|| "truncated DNS rdata".to_owned())?;
        pos = rdata_end;
        if rtype == 16 && rclass == 1 {
            let mut rpos = 0usize;
            let mut joined = Vec::new();
            while rpos < rdata.len() {
                let len = *rdata
                    .get(rpos)
                    .ok_or_else(|| "truncated DNS TXT chunk".to_owned())?
                    as usize;
                rpos += 1;
                let chunk_end = rpos
                    .checked_add(len)
                    .ok_or_else(|| "truncated DNS TXT chunk".to_owned())?;
                let chunk = rdata
                    .get(rpos..chunk_end)
                    .ok_or_else(|| "truncated DNS TXT chunk".to_owned())?;
                joined.extend_from_slice(chunk);
                rpos = chunk_end;
            }
            if let Ok(text) = String::from_utf8(joined) {
                records.push(text);
            }
        }
    }
    Ok(records)
}

fn skip_dns_name(packet: &[u8], mut pos: usize) -> Result<usize, String> {
    let mut jumps = 0u8;
    loop {
        let len = *packet
            .get(pos)
            .ok_or_else(|| "truncated DNS name".to_owned())?;
        if len == 0 {
            return Ok(pos + 1);
        }
        if (len & 0xC0) == 0xC0 {
            if pos + 1 >= packet.len() {
                return Err("truncated DNS compression pointer".to_owned());
            }
            return Ok(pos + 2);
        }
        if (len & 0xC0) != 0 {
            return Err("invalid DNS label header".to_owned());
        }
        pos += 1 + (len as usize);
        jumps = jumps.saturating_add(1);
        if jumps > 128 {
            return Err("DNS name too long".to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consumer_email_domains_bypass_enterprise_discovery() {
        assert!(is_consumer_email_domain("gmail.com"));
        assert!(is_consumer_email_domain("GMAIL.COM."));
        assert!(is_consumer_email_domain("icloud.com"));
        assert!(is_consumer_email_domain("proton.me"));
        assert!(!is_consumer_email_domain("fernhill.example"));
        assert!(!is_consumer_email_domain("acme.example"));
    }

    #[test]
    fn extracts_domains_and_rejects_malformed_inputs() {
        assert_eq!(
            extract_email_domain("alice@Fernhill.example").unwrap(),
            "fernhill.example"
        );
        assert_eq!(
            extract_email_domain("acme.example").unwrap(),
            "acme.example"
        );
        assert!(extract_email_domain("@fernhill.example").is_err());
        assert!(extract_email_domain("127.0.0.1").is_err());
        assert!(extract_email_domain("notadomain").is_err());
    }

    #[test]
    fn validates_discovered_origins_and_blocks_ssrf_targets() {
        assert_eq!(
            validate_discovered_origin("https://sikemux.fernhill.example/").unwrap(),
            "https://sikemux.fernhill.example"
        );
        assert!(validate_discovered_origin("http://127.0.0.1:4000").is_err());
        assert!(validate_discovered_origin("https://169.254.169.254").is_err());
        assert!(validate_discovered_origin("https://10.0.0.1").is_err());
        assert!(validate_discovered_origin("https://localhost").is_err());
        assert!(validate_discovered_origin("https://metadata.google.internal").is_err());
        assert!(validate_discovered_origin("https://sikemux.fernhill.example/v1").is_err());
    }

    #[test]
    fn parses_server_deep_links_strictly() {
        assert_eq!(
            parse_server_deep_link("sikemux://server?url=https%3A%2F%2Fsikemux.fernhill.example")
                .unwrap(),
            "https://sikemux.fernhill.example"
        );
        assert!(parse_server_deep_link("https://sikemux.fernhill.example").is_err());
        assert!(parse_server_deep_link("sikemux://other?url=https%3A%2F%2Fa.example").is_err());
        assert!(parse_server_deep_link("sikemux://server?url=http%3A%2F%2Fevil.example").is_err());
    }

    #[test]
    fn parses_join_deep_links_and_validates_server_origin_strictly() {
        let token = "a".repeat(43);

        // Cloud / legacy link without ?server=
        let cloud = parse_join_deep_link(&format!("sikemux://join#{token}"))
            .unwrap()
            .expect("join link");
        assert_eq!(cloud.token, token);
        assert_eq!(cloud.server, None);

        // Self-hosted HTTPS with normalization (case, default port, trailing slash)
        let ee = parse_join_deep_link(&format!(
            "sikemux://join?server=HTTPS%3A%2F%2FAPP.SIKEMUX.SWISHX.COM%3A443%2F#{token}"
        ))
        .unwrap()
        .expect("self-hosted join link");
        assert_eq!(ee.token, token);
        assert_eq!(ee.server.as_deref(), Some("https://app.sikemux.swishx.com"));

        // Loopback dev server via sikemux-dev:// and ?token=
        let local = parse_join_deep_link(&format!(
            "sikemux-dev://join?server=http%3A%2F%2F127.0.0.1%3A8787&token={token}"
        ))
        .unwrap()
        .expect("local join link");
        assert_eq!(local.token, token);
        assert_eq!(local.server.as_deref(), Some("http://127.0.0.1:8787"));

        // Non-join links return Ok(None)
        assert_eq!(
            parse_join_deep_link("sikemux://server?url=https%3A%2F%2Fapp.sikemux.swishx.com")
                .unwrap(),
            None
        );
        assert_eq!(
            parse_join_deep_link(&format!("https://app.sikemux.swishx.com/join#{token}")).unwrap(),
            None
        );

        // Malicious or invalid ?server= MUST error, never fall back to server=None
        for bad_server in [
            "http%3A%2F%2Fapp.sikemux.swishx.com",
            "javascript%3Aalert(1)",
            "file%3A%2F%2F%2Fetc%2Fpasswd",
            "https%3A%2F%2Fuser%3Apass%40app.sikemux.swishx.com",
            "https%3A%2F%2Fapp.sikemux.swishx.com%2Fv1%2Forgs",
            "https%3A%2F%2Fapp.sikemux.swishx.com%3Ffoo%3Dbar",
            "",
        ] {
            let link = format!("sikemux://join?server={bad_server}#{token}");
            assert!(
                matches!(
                    parse_join_deep_link(&link),
                    Err(JoinDeepLinkError::InvalidServer(_))
                ),
                "expected InvalidServer for {link}"
            );
        }

        // Conflicting duplicate ?server= params rejected
        assert!(matches!(
            parse_join_deep_link(&format!(
                "sikemux://join?server=https%3A%2F%2Fa.example&server=https%3A%2F%2Fb.example#{token}"
            )),
            Err(JoinDeepLinkError::InvalidServer(_))
        ));

        // Invalid token rejected
        assert!(matches!(
            parse_join_deep_link("sikemux://join#short"),
            Err(JoinDeepLinkError::InvalidToken)
        ));
    }

    #[test]
    fn parses_sikemux_dns_txt_records() {
        assert_eq!(
            parse_sikemux_txt_record("v=sikemux1 url=https://sikemux.fernhill.example"),
            Some("https://sikemux.fernhill.example".to_owned())
        );
        assert_eq!(
            parse_sikemux_txt_record("v=sikemux2 url=https://sikemux.fernhill.example"),
            None
        );
        assert_eq!(
            parse_sikemux_txt_record("v=sikemux1 url=https://169.254.169.254"),
            None
        );
    }

    #[tokio::test]
    async fn dns_txt_query_round_trips_against_local_udp_mock() {
        let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = server.local_addr().unwrap();
        let responder = tokio::spawn(async move {
            let mut req = [0u8; 512];
            let (n, peer) = server.recv_from(&mut req).await.unwrap();
            let req = &req[..n];
            let txt = b"v=sikemux1 url=https://sikemux.fernhill.example";
            let mut resp = Vec::new();
            resp.extend_from_slice(&req[0..2]); // tx_id
            resp.extend_from_slice(&0x8180u16.to_be_bytes()); // standard response, NOERROR
            resp.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT
            resp.extend_from_slice(&1u16.to_be_bytes()); // ANCOUNT
            resp.extend_from_slice(&0u16.to_be_bytes());
            resp.extend_from_slice(&0u16.to_be_bytes());
            resp.extend_from_slice(&req[12..]); // question section
            resp.extend_from_slice(&[0xC0, 0x0C]); // compression pointer to question name
            resp.extend_from_slice(&16u16.to_be_bytes()); // TXT
            resp.extend_from_slice(&1u16.to_be_bytes()); // IN
            resp.extend_from_slice(&60u32.to_be_bytes()); // TTL
            resp.extend_from_slice(&((txt.len() + 1) as u16).to_be_bytes());
            resp.push(txt.len() as u8);
            resp.extend_from_slice(txt);
            server.send_to(&resp, peer).await.unwrap();
        });

        let records = lookup_dns_txt_at("_sikemux.fernhill.example", addr)
            .await
            .expect("dns txt response");
        responder.await.unwrap();
        assert_eq!(
            records,
            vec!["v=sikemux1 url=https://sikemux.fernhill.example".to_owned()]
        );
        assert_eq!(
            parse_sikemux_txt_record(&records[0]),
            Some("https://sikemux.fernhill.example".to_owned())
        );
    }
}
