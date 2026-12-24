//! Multi-server management RPC parameter and answer types (`servers.*`).

use serde::{Deserialize, Serialize};

/// Parameters for `servers.discover`: discover a server by URL, email/domain, or `sikemux://server?url=...` deep link.
/// Exactly one of `deep_link`, `url`, or `email` should be provided.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServersDiscoverParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deep_link: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_ca_certs: Option<String>,
}

/// Discovered server preview returned by `servers.discover` for user confirmation before adding/signing in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerDiscoveryPreview {
    pub server_id: String,
    pub server_name: String,
    pub api_origin: String,
    pub app_origin: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_url: Option<String>,
    pub auth_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_label: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_domains: Vec<String>,
    pub already_added: bool,
    /// `"cloud_default" | "direct_url" | "deep_link" | "dns_txt" | "well_known"`
    pub source: String,
}

/// Parameters for `servers.add`: probe `/v1/auth/config` and register a server in `ServerRegistry`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServersAddParams {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_ca_certs: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub make_primary: Option<bool>,
}

/// Parameters for `servers.sign_in`: start Clerk or OIDC PKCE sign-in for an existing `server_id`
/// or a new `url` (which is added automatically if not yet registered).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServersSignInParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_ca_certs: Option<String>,
}

/// Browser authorization URL returned by `servers.sign_in`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerSignInPage {
    pub server_id: String,
    pub url: String,
}

/// Target server selector for `servers.sign_in_finish`, `servers.sign_in_cancel`,
/// `servers.sign_out`, and `servers.remove`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerIdParams {
    pub server_id: String,
}
