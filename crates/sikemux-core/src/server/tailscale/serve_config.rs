//! Pure Tailscale `ipn.ServeConfig` JSON representation, ownership-preserving merge/remove,
//! and Funnel port allocation (`[443, 8443, 10000]`).
//!
//! External entries and unknown fields at every level are preserved verbatim via
//! `#[serde(flatten)]` so Sikemux never modifies or deletes user-configured Serve/Funnel rules.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use sikemux_view::tailscale::{
    ShareBlocker, ShareBlockerKind, LINUX_OPERATOR_COMMAND, MAX_FUNNEL_PORTS,
};

use super::localapi::LocalApiError;

/// The only TCP ports Tailscale permits for public Funnel. Never attempt any other port.
pub(crate) const FUNNEL_PORTS: [u16; 3] = [443, 8443, 10000];

pub(crate) const TAILSCALE_HTTPS_ADMIN_URL: &str = "https://login.tailscale.com/admin/dns";
pub(crate) const TAILSCALE_FUNNEL_ADMIN_URL: &str = "https://login.tailscale.com/admin/acls";

fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// Lossless serde model of Tailscale's `ipn.ServeConfig`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct ServeConfig {
    #[serde(
        rename = "TCP",
        default,
        deserialize_with = "deserialize_null_default",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub(crate) tcp: BTreeMap<String, TcpPortHandler>,
    #[serde(
        rename = "Web",
        default,
        deserialize_with = "deserialize_null_default",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub(crate) web: BTreeMap<String, WebServerConfig>,
    #[serde(
        rename = "AllowFunnel",
        default,
        deserialize_with = "deserialize_null_default",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub(crate) allow_funnel: BTreeMap<String, bool>,
    #[serde(flatten)]
    pub(crate) extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct TcpPortHandler {
    #[serde(rename = "HTTPS", default, skip_serializing_if = "Option::is_none")]
    pub(crate) https: Option<bool>,
    #[serde(rename = "HTTP", default, skip_serializing_if = "Option::is_none")]
    pub(crate) http: Option<bool>,
    #[serde(
        rename = "TCPForward",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) tcp_forward: Option<String>,
    #[serde(flatten)]
    pub(crate) extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct WebServerConfig {
    #[serde(
        rename = "Handlers",
        default,
        deserialize_with = "deserialize_null_default",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub(crate) handlers: BTreeMap<String, HttpHandler>,
    #[serde(flatten)]
    pub(crate) extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct HttpHandler {
    #[serde(rename = "Proxy", default, skip_serializing_if = "Option::is_none")]
    pub(crate) proxy: Option<String>,
    #[serde(flatten)]
    pub(crate) extra: BTreeMap<String, Value>,
}

/// One Serve or Funnel binding owned by this Sikemux core instance.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct OwnedBinding {
    pub(crate) dns_name: String,
    pub(crate) port: u16,
}

impl OwnedBinding {
    pub(crate) fn host_port(&self) -> String {
        host_port_key(&self.dns_name, self.port)
    }

    pub(crate) fn port_key(&self) -> String {
        self.port.to_string()
    }
}

/// Parses a `/localapi/v0/serve-config` JSON payload, treating empty body or `null` as empty config.
pub(crate) fn parse_serve_config(bytes: &[u8]) -> Result<ServeConfig, serde_json::Error> {
    let trimmed = std::str::from_utf8(bytes).map(str::trim).unwrap_or("");
    if trimmed.is_empty() || trimmed == "null" {
        return Ok(ServeConfig::default());
    }
    sikemux_base::json::from_slice(bytes)
}

pub(crate) fn host_port_key(dns_name: &str, port: u16) -> String {
    format!("{dns_name}:{port}")
}

pub(crate) fn format_https_url(dns_name: &str, port: u16) -> String {
    if port == 443 {
        format!("https://{dns_name}")
    } else {
        format!("https://{dns_name}:{port}")
    }
}

fn port_from_host_port(key: &str) -> Option<u16> {
    let (_, port_str) = key.rsplit_once(':')?;
    port_str.parse::<u16>().ok()
}

/// Returns true if `config` already has any entry (TCP, Web, or enabled AllowFunnel) on `port`.
fn config_uses_port(config: &ServeConfig, port: u16) -> bool {
    let port_key = port.to_string();
    if config.tcp.contains_key(&port_key) {
        return true;
    }
    if config
        .web
        .keys()
        .any(|key| port_from_host_port(key) == Some(port))
    {
        return true;
    }
    config
        .allow_funnel
        .iter()
        .any(|(key, &allowed)| allowed && port_from_host_port(key) == Some(port))
}

/// Allocates the first available Funnel port strictly from `[443, 8443, 10000]`.
///
/// A port is considered unavailable if it is already occupied in `config` (by an external entry
/// or another Sikemux share) or already claimed in `reserved_by_others`. If `reusable_port`
/// matches this process's own private Serve port and no other Funnel port is free, it may be
/// reused and upgraded to allow Funnel.
pub(crate) fn allocate_funnel_port(
    config: &ServeConfig,
    reserved_by_others: &BTreeSet<u16>,
    reusable_port: Option<u16>,
) -> Result<u16, ShareBlocker> {
    // First pass: prefer a completely free Funnel port so private Serve and Funnel stay disjoint.
    for port in FUNNEL_PORTS {
        if reserved_by_others.contains(&port) {
            continue;
        }
        if !config_uses_port(config, port) {
            return Ok(port);
        }
    }

    // Second pass: if this exact process already owns a private Serve binding on a Funnel port
    // and that port is not already publicly funneled, allow promoting it.
    if let Some(port) = reusable_port.filter(|p| FUNNEL_PORTS.contains(p)) {
        if !reserved_by_others.contains(&port) {
            let already_funneled = config
                .allow_funnel
                .iter()
                .any(|(key, &allowed)| allowed && port_from_host_port(key) == Some(port));
            if !already_funneled {
                return Ok(port);
            }
        }
    }

    Err(funnel_ports_exhausted_blocker())
}

/// Inserts or updates a Sikemux-owned private Serve entry in `config`.
/// Never overwrites an external entry on `serve_port`.
pub(crate) fn apply_serve_entry(
    config: &mut ServeConfig,
    dns_name: &str,
    serve_port: u16,
    local_port: u16,
    already_owned_by_self: bool,
) -> Result<(), ShareBlocker> {
    if !already_owned_by_self && config_uses_port(config, serve_port) {
        return Err(port_conflict_blocker(serve_port));
    }

    let port_key = serve_port.to_string();
    let web_key = host_port_key(dns_name, serve_port);

    config.tcp.insert(
        port_key,
        TcpPortHandler {
            https: Some(true),
            http: None,
            tcp_forward: None,
            extra: BTreeMap::new(),
        },
    );

    let web_entry = config.web.entry(web_key).or_default();
    web_entry.handlers.insert(
        "/".to_owned(),
        HttpHandler {
            proxy: Some(format!("http://127.0.0.1:{local_port}")),
            extra: BTreeMap::new(),
        },
    );

    Ok(())
}

/// Inserts or updates a Sikemux-owned public Funnel entry in `config`.
/// Enforces that `funnel_port` is strictly in `[443, 8443, 10000]` and never overwrites
/// an external entry.
pub(crate) fn apply_funnel_entry(
    config: &mut ServeConfig,
    dns_name: &str,
    funnel_port: u16,
    local_port: u16,
    already_owned_by_self: bool,
) -> Result<(), ShareBlocker> {
    if !FUNNEL_PORTS.contains(&funnel_port) {
        return Err(funnel_ports_exhausted_blocker());
    }
    apply_serve_entry(
        config,
        dns_name,
        funnel_port,
        local_port,
        already_owned_by_self,
    )?;
    config
        .allow_funnel
        .insert(host_port_key(dns_name, funnel_port), true);
    Ok(())
}

/// Removes ONLY a Sikemux-owned binding from `config`, preserving all external entries.
/// If `keep_serve_handler` is true, only removes the `AllowFunnel` flag and leaves TCP/Web intact.
pub(crate) fn remove_owned_binding(
    config: &mut ServeConfig,
    binding: &OwnedBinding,
    remove_funnel_flag: bool,
    keep_serve_handler: bool,
) -> bool {
    let mut changed = false;
    let web_key = binding.host_port();
    let port_key = binding.port_key();

    if remove_funnel_flag && config.allow_funnel.remove(&web_key).is_some() {
        changed = true;
    }

    if keep_serve_handler {
        return changed;
    }

    if let Some(web_entry) = config.web.get_mut(&web_key) {
        if web_entry.handlers.remove("/").is_some() {
            changed = true;
        }
        if web_entry.handlers.is_empty() && web_entry.extra.is_empty() {
            config.web.remove(&web_key);
        }
    }

    // Remove TCP handler only when no other Web handler still references this port.
    let still_referenced = config
        .web
        .keys()
        .any(|key| port_from_host_port(key) == Some(binding.port));
    if !still_referenced && config.tcp.remove(&port_key).is_some() {
        changed = true;
    }

    changed
}

/// Removes all Sikemux-owned bindings from `config` (used during shutdown cleanup).
pub(crate) fn remove_all_owned(config: &mut ServeConfig, bindings: &[OwnedBinding]) -> bool {
    let mut changed = false;
    for binding in bindings {
        if remove_owned_binding(config, binding, true, false) {
            changed = true;
        }
    }
    changed
}

/// Classifies a Tailscale LocalAPI error into a structured Core-owned blocker when applicable.
pub(crate) fn classify_localapi_error(
    err: &LocalApiError,
    host_name: &str,
    is_linux: bool,
) -> ShareBlocker {
    match err {
        LocalApiError::Io(io_err)
            if is_linux && io_err.kind() == std::io::ErrorKind::PermissionDenied =>
        {
            linux_operator_blocker(host_name)
        }
        LocalApiError::HttpStatus { status, body } => {
            let lower = body.to_ascii_lowercase();
            if is_linux
                && (*status == 403
                    || lower.contains("access denied")
                    || lower.contains("serve config denied")
                    || lower.contains("operator"))
            {
                return linux_operator_blocker(host_name);
            }
            if lower.contains("funnel")
                && (lower.contains("not allowed")
                    || lower.contains("not enabled")
                    || lower.contains("denied")
                    || lower.contains("capability")
                    || lower.contains("permission")
                    || lower.contains("node attr"))
            {
                return funnel_not_approved_blocker();
            }
            if (lower.contains("https") || lower.contains("cert"))
                && (lower.contains("not enabled")
                    || lower.contains("disabled")
                    || lower.contains("enable https"))
            {
                return https_disabled_blocker(host_name);
            }
            ShareBlocker {
                kind: ShareBlockerKind::TailscaleUnavailable,
                title: "Tailscale could not update sharing".to_owned(),
                detail: if body.trim().is_empty() {
                    format!("Tailscale returned HTTP {status}.")
                } else {
                    body.trim().chars().take(240).collect()
                },
                command: None,
                action_url: None,
            }
        }
        LocalApiError::Timeout | LocalApiError::Io(_) | LocalApiError::Protocol(_) => {
            tailscale_unavailable_blocker(&err.to_string())
        }
    }
}

pub(crate) fn https_disabled_blocker(host_name: &str) -> ShareBlocker {
    let label = if host_name.trim().is_empty() {
        "this host"
    } else {
        host_name.trim()
    };
    ShareBlocker {
        kind: ShareBlockerKind::HttpsDisabled,
        title: "Turn on HTTPS in Tailscale".to_owned(),
        detail: format!(
            "One switch, once for your tailnet. This host’s name, {label}, will be listed in public certificate logs."
        ),
        command: None,
        action_url: Some(TAILSCALE_HTTPS_ADMIN_URL.to_owned()),
    }
}

pub(crate) fn cert_log_notice_blocker(host_name: &str) -> ShareBlocker {
    let label = if host_name.trim().is_empty() {
        "This host"
    } else {
        host_name.trim()
    };
    ShareBlocker {
        kind: ShareBlockerKind::CertLogNotice,
        title: format!("{label} will be listed publicly"),
        detail: "Its name goes in public certificate logs. The page stays on your tailnet."
            .to_owned(),
        command: None,
        action_url: None,
    }
}

pub(crate) fn funnel_not_approved_blocker() -> ShareBlocker {
    ShareBlocker {
        kind: ShareBlockerKind::FunnelNotApproved,
        title: "Allow public links in Tailscale".to_owned(),
        detail: "Your tailnet blocks them today. Tailscale asks you to approve Funnel, once."
            .to_owned(),
        command: None,
        action_url: Some(TAILSCALE_FUNNEL_ADMIN_URL.to_owned()),
    }
}

pub(crate) fn linux_operator_blocker(host_name: &str) -> ShareBlocker {
    let label = if host_name.trim().is_empty() {
        "This host"
    } else {
        host_name.trim()
    };
    ShareBlocker {
        kind: ShareBlockerKind::LinuxOperatorNeeded,
        title: format!("{label} needs permission"),
        detail: "Run this on it once.".to_owned(),
        command: Some(LINUX_OPERATOR_COMMAND.to_owned()),
        action_url: None,
    }
}

pub(crate) fn funnel_ports_exhausted_blocker() -> ShareBlocker {
    ShareBlocker {
        kind: ShareBlockerKind::FunnelPortsExhausted,
        title: "All public link ports are in use".to_owned(),
        detail: format!(
            "Tailscale allows at most {MAX_FUNNEL_PORTS} concurrent public Funnel links per host (ports 443, 8443, and 10000). End an existing public link to share another."
        ),
        command: None,
        action_url: None,
    }
}

pub(crate) fn port_conflict_blocker(port: u16) -> ShareBlocker {
    ShareBlocker {
        kind: ShareBlockerKind::PortConflict,
        title: format!("Port {port} is already served in Tailscale"),
        detail: format!(
            "Tailscale already has another Serve entry on port {port}. Sikemux will not overwrite existing Tailscale entries."
        ),
        command: None,
        action_url: None,
    }
}

pub(crate) fn tailscale_unavailable_blocker(detail: &str) -> ShareBlocker {
    ShareBlocker {
        kind: ShareBlockerKind::TailscaleUnavailable,
        title: "Tailscale is not connected".to_owned(),
        detail: detail.to_owned(),
        command: None,
        action_url: None,
    }
}
