//! Parser for Tailscale LocalAPI `/localapi/v0/status` responses.
//! Unknown fields are ignored and user logins or emails are never extracted.

use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use sikemux_view::tailscale::{TailnetPeer, TailscaleState};

/// Parsed snapshot from `/localapi/v0/status`, before matching against linked hosts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StatusSnapshot {
    pub(crate) state: TailscaleState,
    pub(crate) tailnet: Option<String>,
    pub(crate) own_node_id: Option<String>,
    pub(crate) peers: Vec<TailnetPeer>,
}

impl StatusSnapshot {
    pub(crate) fn not_found() -> Self {
        Self::default()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawStatus {
    #[serde(default)]
    backend_state: Option<String>,
    #[serde(default)]
    current_tailnet: Option<RawTailnet>,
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
}

/// Parses a `/localapi/v0/status` JSON body into a normalized snapshot.
pub(crate) fn parse_status(bytes: &[u8]) -> Result<StatusSnapshot, serde_json::Error> {
    let raw: RawStatus = serde_json::from_slice(bytes)?;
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
            tailnet: None,
            own_node_id: None,
            peers: Vec::new(),
        });
    }

    let own_node_id = raw
        .self_node
        .as_ref()
        .and_then(|node| non_empty(node.id.as_deref()));
    let self_dns = raw
        .self_node
        .as_ref()
        .and_then(|node| node.dns_name.as_deref());
    let tailnet = extract_tailnet_name(
        raw.current_tailnet
            .as_ref()
            .and_then(|tailnet| tailnet.magic_dns_suffix.as_deref()),
        self_dns,
    );

    let mut seen_ids = HashSet::new();
    let mut peers = Vec::new();
    if let Some(raw_peers) = raw.peer {
        for peer in raw_peers.into_values() {
            let Some(id) = non_empty(peer.id.as_deref()) else {
                continue;
            };
            if own_node_id.as_deref() == Some(id.as_str()) {
                continue;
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

    peers.sort_by(|a, b| {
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
        peers,
    })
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
