//! Parser for Tailscale LocalAPI `/localapi/v0/status` responses.
//! Unknown fields are ignored and user logins or emails are never extracted.

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;

use serde::Deserialize;
use sikemux_view::tailscale::{TailnetPeer, TailscaleState};

/// Parsed snapshot from `/localapi/v0/status`, before matching against linked hosts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StatusSnapshot {
    pub(crate) state: TailscaleState,
    pub(crate) tailnet: Option<String>,
    pub(crate) own_node_id: Option<String>,
    pub(crate) own_ips: Vec<IpAddr>,
    /// Internal Tailscale numeric user ID for same-user `whois` verification. Never exposed in views or logs.
    pub(crate) own_user_id: Option<i64>,
    /// This host's MagicDNS name without trailing dot (e.g. `studio.tail1234.ts.net`).
    pub(crate) self_dns_name: Option<String>,
    /// Short host name for this host (e.g. `studio`).
    pub(crate) self_host_name: Option<String>,
    /// Normalized OS for this host (`"linux"` or `"macos"`).
    pub(crate) self_os: Option<String>,
    /// True when `CertDomains` in `/localapi/v0/status` contains at least one DNS domain.
    pub(crate) https_enabled: bool,
    /// True when `Self.Capabilities` or `Self.CapMap` includes Tailscale's Funnel capability.
    pub(crate) funnel_capable: bool,
    /// RFC3339 timestamp when this node's Tailscale key expires, or `None` when key expiry is disabled.
    pub(crate) self_key_expiry: Option<String>,
    /// True when Tailscale explicitly reports this node's key as expired.
    pub(crate) self_key_expired: bool,
    pub(crate) peers: Vec<TailnetPeer>,
    /// Tailscale node ID -> parsed tailnet IPs for all peers (including mobile devices).
    pub(crate) peer_ips: HashMap<String, Vec<IpAddr>>,
}

impl StatusSnapshot {
    pub(crate) fn not_found() -> Self {
        Self::default()
    }
}

/// Returns true when `ip` falls inside Tailscale's CGNAT (`100.64.0.0/10`) or ULA (`fd7a:115c:a1e0::/48`) ranges.
pub(crate) fn is_tailnet_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, _, _] = v4.octets();
            a == 100 && (b & 0b1100_0000) == 64
        }
        IpAddr::V6(v6) => {
            let seg = v6.segments();
            seg[0] == 0xfd7a && seg[1] == 0x115c && seg[2] == 0xa1e0
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawStatus {
    #[serde(default)]
    backend_state: Option<String>,
    #[serde(default)]
    current_tailnet: Option<RawTailnet>,
    #[serde(default)]
    cert_domains: Option<Vec<String>>,
    #[serde(default, rename = "Self")]
    self_node: Option<RawPeer>,
    #[serde(default)]
    peer: Option<HashMap<String, RawPeer>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawTailnet {
    #[serde(default, rename = "MagicDNSSuffix")]
    magic_dns_suffix: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawPeer {
    #[serde(default, rename = "ID")]
    id: Option<String>,
    #[serde(default, rename = "UserID")]
    user_id: Option<i64>,
    #[serde(default)]
    host_name: Option<String>,
    #[serde(default, rename = "DNSName")]
    dns_name: Option<String>,
    #[serde(default, rename = "TailscaleIPs")]
    tailscale_ips: Option<Vec<String>>,
    #[serde(default, rename = "OS")]
    os: Option<String>,
    #[serde(default)]
    online: Option<bool>,
    #[serde(default)]
    capabilities: Option<Vec<String>>,
    #[serde(default)]
    cap_map: Option<HashMap<String, serde_json::Value>>,
    #[serde(default)]
    key_expiry: Option<String>,
    #[serde(default)]
    key_expiry_disabled: Option<bool>,
    #[serde(default)]
    expired: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawWhois {
    #[serde(default)]
    node: Option<RawWhoisNode>,
    #[serde(default)]
    user_profile: Option<RawWhoisUserProfile>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawWhoisNode {
    #[serde(default)]
    user: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawWhoisUserProfile {
    #[serde(default, rename = "ID")]
    id: Option<i64>,
}

/// Extracts only the numeric Tailscale user ID from a `/localapi/v0/whois` response.
/// Login names, emails, and display names are intentionally ignored.
pub(crate) fn parse_whois_user_id(bytes: &[u8]) -> Result<Option<i64>, serde_json::Error> {
    let raw: RawWhois = sikemux_base::json::from_slice(bytes)?;
    let Some(user_id) = raw.node.and_then(|node| node.user).filter(|id| *id > 0) else {
        return Ok(None);
    };
    if let Some(profile_id) = raw.user_profile.and_then(|profile| profile.id) {
        if profile_id != user_id {
            return Ok(None);
        }
    }
    Ok(Some(user_id))
}

/// Parses a `/localapi/v0/status` JSON body into a normalized snapshot.
pub(crate) fn parse_status(bytes: &[u8]) -> Result<StatusSnapshot, serde_json::Error> {
    let raw: RawStatus = sikemux_base::json::from_slice(bytes)?;
    let state = match raw.backend_state.as_deref() {
        Some("Running") => TailscaleState::Connected,
        Some(
            "NeedsLogin" | "NeedsMachineAuth" | "Stopped" | "NoState" | "Starting"
            | "InUseOtherUser",
        ) => TailscaleState::SignedOut,
        _ => TailscaleState::NotFound,
    };
    if state != TailscaleState::Connected {
        return Ok(StatusSnapshot {
            state,
            ..StatusSnapshot::default()
        });
    }

    let own_node_id = raw
        .self_node
        .as_ref()
        .and_then(|node| non_empty(node.id.as_deref()));
    let own_ips = raw
        .self_node
        .as_ref()
        .map(|node| parse_tailnet_ips(node.tailscale_ips.as_deref()))
        .unwrap_or_default();
    let own_user_id = raw
        .self_node
        .as_ref()
        .and_then(|node| node.user_id)
        .filter(|id| *id > 0);
    let self_dns_raw = raw
        .self_node
        .as_ref()
        .and_then(|node| node.dns_name.as_deref());
    let self_dns_name = self_dns_raw.and_then(clean_dns_domain);
    let self_host_name = raw.self_node.as_ref().and_then(|node| {
        self_dns_name
            .as_deref()
            .and_then(|dns| dns.split('.').next())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| non_empty(node.host_name.as_deref()))
    });
    let self_os = raw
        .self_node
        .as_ref()
        .and_then(|node| normalize_os(node.os.as_deref()))
        .map(str::to_owned);
    let https_enabled = raw
        .cert_domains
        .as_deref()
        .unwrap_or_default()
        .iter()
        .any(|domain| clean_dns_domain(domain).is_some());
    let funnel_capable = raw.self_node.as_ref().is_some_and(has_funnel_capability);
    let self_key_expired = raw
        .self_node
        .as_ref()
        .and_then(|node| node.expired)
        .unwrap_or(false);
    let self_key_expiry = raw.self_node.as_ref().and_then(|node| {
        if node.key_expiry_disabled == Some(true) {
            return None;
        }
        non_empty(node.key_expiry.as_deref()).filter(|ts| !ts.starts_with("0001-01-01"))
    });
    let tailnet = extract_tailnet_name(
        raw.current_tailnet
            .as_ref()
            .and_then(|tailnet| tailnet.magic_dns_suffix.as_deref()),
        self_dns_raw,
    );

    let mut seen_ids = HashSet::new();
    let mut peers = Vec::new();
    let mut peer_ips = HashMap::new();
    if let Some(raw_peers) = raw.peer {
        for peer in raw_peers.into_values() {
            let Some(id) = non_empty(peer.id.as_deref()) else {
                continue;
            };
            if own_node_id.as_deref() == Some(id.as_str()) {
                continue;
            }
            let ips = parse_tailnet_ips(peer.tailscale_ips.as_deref());
            if !ips.is_empty() {
                peer_ips.entry(id.clone()).or_insert(ips);
            }
            let Some(os) = normalize_os(peer.os.as_deref()) else {
                continue;
            };
            let magic_dns = clean_ssh_target(peer.dns_name.as_deref());
            let Some(dns_name) = magic_dns
                .clone()
                .or_else(|| {
                    peer.tailscale_ips
                        .as_deref()
                        .unwrap_or_default()
                        .iter()
                        .find_map(|ip| clean_ssh_target(Some(ip.as_str())))
                })
                .or_else(|| clean_ssh_target(peer.host_name.as_deref()))
            else {
                continue;
            };
            if !seen_ids.insert(id.clone()) {
                continue;
            }
            let name = display_name(magic_dns.as_deref(), peer.host_name.as_deref(), &dns_name);
            peers.push(TailnetPeer {
                id,
                name,
                dns_name,
                os: os.to_owned(),
                online: peer.online.unwrap_or(false),
            });
        }
    }

    sikemux_base::sort::by(&mut peers, |a, b| {
        b.online
            .cmp(&a.online)
            .then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
            .then_with(|| {
                a.dns_name
                    .to_ascii_lowercase()
                    .cmp(&b.dns_name.to_ascii_lowercase())
            })
            .then_with(|| a.id.cmp(&b.id))
    });

    Ok(StatusSnapshot {
        state,
        tailnet,
        own_node_id,
        own_ips,
        own_user_id,
        self_dns_name,
        self_host_name,
        self_os,
        https_enabled,
        funnel_capable,
        self_key_expiry,
        self_key_expired,
        peers,
        peer_ips,
    })
}

fn parse_tailnet_ips(raw: Option<&[String]>) -> Vec<IpAddr> {
    let mut out: Vec<IpAddr> = Vec::new();
    for item in raw.unwrap_or_default() {
        let Ok(ip) = item.trim().parse::<IpAddr>() else {
            continue;
        };
        if !is_tailnet_ip(ip) || out.contains(&ip) {
            continue;
        }
        out.push(ip);
    }
    sikemux_base::sort::by_key(&mut out, |ip| match ip {
        IpAddr::V4(_) => 0u8,
        IpAddr::V6(_) => 1u8,
    });
    out
}

fn has_funnel_capability(node: &RawPeer) -> bool {
    let matches_cap = |cap: &str| {
        let lower = cap.trim().to_ascii_lowercase();
        lower == "funnel"
            || lower == "https://tailscale.com/cap/funnel"
            || lower.ends_with("/cap/funnel")
    };
    if node
        .capabilities
        .as_deref()
        .unwrap_or_default()
        .iter()
        .any(|cap| matches_cap(cap))
    {
        return true;
    }
    node.cap_map
        .as_ref()
        .is_some_and(|map| map.keys().any(|cap| matches_cap(cap)))
}

fn non_empty(value: Option<&str>) -> Option<String> {
    let trimmed = value?.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn normalize_os(os: Option<&str>) -> Option<&'static str> {
    match os?.trim().to_ascii_lowercase().as_str() {
        "linux" => Some("linux"),
        "macos" | "darwin" => Some("macos"),
        _ => None,
    }
}

/// Extracts only the DNS suffix (such as `tail1234.ts.net`), rejecting anything
/// resembling an email or login address.
fn extract_tailnet_name(
    magic_dns_suffix: Option<&str>,
    self_dns_name: Option<&str>,
) -> Option<String> {
    if let Some(suffix) = magic_dns_suffix.and_then(clean_dns_domain) {
        return Some(suffix);
    }
    let self_dns = self_dns_name.and_then(clean_dns_domain)?;
    let (_, rest) = self_dns.split_once('.')?;
    clean_dns_domain(rest)
}

fn clean_dns_domain(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches('.');
    if trimmed.is_empty()
        || !trimmed.contains('.')
        || trimmed.contains('@')
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

fn clean_ssh_target(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim().trim_end_matches('.');
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    Some(trimmed.to_owned())
}

fn display_name(magic_dns: Option<&str>, host_name: Option<&str>, fallback: &str) -> String {
    if let Some(label) = magic_dns
        .and_then(|dns| dns.split('.').next())
        .filter(|s| !s.is_empty())
    {
        return label.to_owned();
    }
    if let Some(host) = non_empty(host_name) {
        return host;
    }
    fallback.to_owned()
}
