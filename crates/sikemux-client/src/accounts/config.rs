//! Unified server identity (`ServerId`) and `GET /v1/auth/config` discovery DTOs
//! shared across desktop and mobile clients.

use std::fmt;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use url::Url;

use super::protocol::Network;

/// Canonical API origin of Sikemux Cloud.
pub const CLOUD_API_ORIGIN: &str = "https://api.sikemux.com";

/// Reserved [`ServerId`] for Sikemux Cloud.
pub const CLOUD_SERVER_ID: &str = "cloud";

/// Errors returned when deriving a [`ServerId`] from a server API origin.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ServerIdError {
    #[error("server origin cannot be empty")]
    Empty,
    #[error("server origin is not a valid URL")]
    InvalidUrl,
    #[error("server origin must include a host")]
    MissingHost,
    #[error("server origin must use https:// (except localhost)")]
    InsecureScheme,
    #[error("server origin must not contain credentials")]
    ContainsCredentials,
    #[error("server origin must not include a path, query, or fragment")]
    UnexpectedComponents,
}

/// Stable identifier for a Sikemux server derived from its canonical API origin.
///
/// Sikemux Cloud (`https://api.sikemux.com`) always maps to `"cloud"`. Every
/// other server maps deterministically to `"srv_<16 lowercase hex chars>"`
/// computed from `SHA-256(canonical_origin)`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ServerId(String);

impl ServerId {
    pub fn cloud() -> Self {
        Self(CLOUD_SERVER_ID.to_owned())
    }

    pub fn from_origin(raw: &str) -> Result<Self, ServerIdError> {
        let canonical = canonical_origin(raw)?;
        if canonical == CLOUD_API_ORIGIN {
            return Ok(Self::cloud());
        }
        let digest = Sha256::digest(canonical.as_bytes());
        let prefix = digest.get(..8).unwrap_or(&[]);
        Ok(Self(format!("srv_{}", hex::encode(prefix))))
    }

    pub fn is_cloud(&self) -> bool {
        self.0 == CLOUD_SERVER_ID
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for ServerId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for ServerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Normalizes a server API origin to lowercase `scheme://host[:port]` with
/// default ports (`:443` / `:80`) and trailing slashes stripped.
pub fn canonical_origin(raw: &str) -> Result<String, ServerIdError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ServerIdError::Empty);
    }
    let parsed = Url::parse(trimmed).map_err(|_| ServerIdError::InvalidUrl)?;
    let host = parsed.host_str().ok_or(ServerIdError::MissingHost)?;
    let is_loopback = matches!(host, "127.0.0.1" | "localhost" | "[::1]" | "::1");
    match parsed.scheme() {
        "https" => {}
        "http" if is_loopback => {}
        _ => return Err(ServerIdError::InsecureScheme),
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ServerIdError::ContainsCredentials);
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(ServerIdError::UnexpectedComponents);
    }
    if !matches!(parsed.path(), "" | "/") {
        return Err(ServerIdError::UnexpectedComponents);
    }
    let mut origin = format!("{}://{}", parsed.scheme(), host);
    if let Some(port) = parsed.port() {
        origin.push(':');
        origin.push_str(&port.to_string());
    }
    Ok(origin)
}

/// Authentication provider mode advertised by `GET /v1/auth/config`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuthMode {
    Clerk,
    Oidc,
    #[serde(other)]
    Unknown,
}

/// Upstream OIDC identity provider family for branded sign-in buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OidcProviderKind {
    Microsoft,
    Google,
    Okta,
    AwsIdc,
    Keycloak,
    #[serde(other)]
    Oidc,
}

/// Mobile push delivery strategy advertised by a server.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PushMode {
    Cloud,
    None,
    BlindProxy,
    #[serde(other)]
    Unknown,
}

/// Push capability metadata from `GET /v1/auth/config`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushConfig {
    pub mode: PushMode,
    #[serde(default)]
    pub relay_allowed: bool,
}

/// Public Clerk sign-in configuration returned when `authMode` is `clerk`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClerkAuthConfig {
    #[serde(default)]
    pub issuer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frontend_api: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publishable_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign_in_url: Option<String>,
    #[serde(default)]
    pub mac_client_id: String,
    #[serde(default)]
    pub authorize_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac_authorize_url: Option<String>,
    #[serde(default)]
    pub scopes: Vec<String>,
}

/// Public direct OIDC SSO configuration returned when `authMode` is `oidc`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OidcAuthConfig {
    pub provider_kind: OidcProviderKind,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issuer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorization_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_endpoint: Option<String>,
    #[serde(default)]
    pub scopes: Vec<String>,
    pub authorize_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exchange_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac_exchange_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mobile_exchange_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logout_url: Option<String>,
    #[serde(default)]
    pub pkce_required: bool,
}

/// Public discovery payload served by `GET /v1/auth/config` on both Cloud and
/// self-hosted Sikemux servers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<AuthMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_mode: Option<AuthMode>,
    pub api_origin: String,
    pub app_origin: String,
    #[serde(default)]
    pub allowed_domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clerk: Option<ClerkAuthConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oidc: Option<OidcAuthConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<Network>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push: Option<PushConfig>,
    #[serde(default)]
    pub features: Vec<String>,
}

impl AuthConfig {
    /// Returns the effective authentication mode, preferring `authMode` and
    /// falling back to the legacy `provider` field.
    pub fn effective_auth_mode(&self) -> AuthMode {
        self.auth_mode
            .or(self.provider)
            .unwrap_or(AuthMode::Unknown)
    }

    /// Derives the canonical [`ServerId`] from `apiOrigin`.
    pub fn server_id(&self) -> Result<ServerId, ServerIdError> {
        ServerId::from_origin(&self.api_origin)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_id_normalizes_cloud_and_self_hosted_origins() -> Result<(), ServerIdError> {
        let cloud = ServerId::from_origin("https://API.SIKEMUX.COM:443/")?;
        assert_eq!(cloud, ServerId::cloud());
        assert!(cloud.is_cloud());
        assert_eq!(cloud.as_str(), "cloud");

        let a = ServerId::from_origin("https://Sikemux.Acme.Example:443/")?;
        let b = ServerId::from_origin("https://sikemux.acme.example")?;
        assert_eq!(a, b);
        assert!(!a.is_cloud());
        assert!(a.as_str().starts_with("srv_"));
        assert_eq!(a.as_str().len(), 4 + 16);

        let with_port = ServerId::from_origin("https://sikemux.acme.example:8443/")?;
        assert_ne!(a, with_port);

        let local = ServerId::from_origin("http://127.0.0.1:4000/")?;
        assert!(local.as_str().starts_with("srv_"));

        assert_eq!(ServerId::from_origin(""), Err(ServerIdError::Empty));
        assert_eq!(
            ServerId::from_origin("http://sikemux.acme.example"),
            Err(ServerIdError::InsecureScheme)
        );
        assert_eq!(
            ServerId::from_origin("https://user:pass@sikemux.acme.example"),
            Err(ServerIdError::ContainsCredentials)
        );
        assert_eq!(
            ServerId::from_origin("https://sikemux.acme.example/v1"),
            Err(ServerIdError::UnexpectedComponents)
        );
        assert_eq!(
            ServerId::from_origin("https://sikemux.acme.example?a=1"),
            Err(ServerIdError::UnexpectedComponents)
        );
        Ok(())
    }

    #[test]
    fn auth_config_parses_cloud_and_oidc_protocol_fixtures(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let cloud_json =
            include_str!("../../../../server/protocol/fixtures-core/AuthConfig/clerk.json");
        let cloud: AuthConfig = serde_json::from_str(cloud_json)?;
        assert_eq!(cloud.schema_version, Some(1));
        assert_eq!(cloud.server_name.as_deref(), Some("Sikemux"));
        assert_eq!(cloud.effective_auth_mode(), AuthMode::Clerk);
        assert_eq!(cloud.server_id()?, ServerId::cloud());
        assert_eq!(
            cloud.push,
            Some(PushConfig {
                mode: PushMode::Cloud,
                relay_allowed: false,
            })
        );
        let clerk = cloud.clerk.as_ref().ok_or("missing clerk config")?;
        assert_eq!(
            clerk.frontend_api.as_deref(),
            Some("https://clerk.sikemux.com")
        );
        assert_eq!(
            clerk.mac_authorize_url.as_deref(),
            Some("https://clerk.sikemux.com/oauth/authorize")
        );
        let network = cloud.network.as_ref().ok_or("missing network")?;
        assert_eq!(
            network.relays.first().map(|relay| relay.url.as_str()),
            Some("https://relay.sikemux.com/")
        );

        let oidc_json =
            include_str!("../../../../server/protocol/fixtures-core/AuthConfig/oidc.json");
        let oidc: AuthConfig = serde_json::from_str(oidc_json)?;
        assert_eq!(oidc.schema_version, Some(1));
        assert_eq!(oidc.server_name.as_deref(), Some("Acme Corp"));
        assert_eq!(oidc.effective_auth_mode(), AuthMode::Oidc);
        assert!(!oidc.server_id()?.is_cloud());
        assert_eq!(oidc.allowed_domains, vec!["acme.example"]);
        assert_eq!(
            oidc.push,
            Some(PushConfig {
                mode: PushMode::None,
                relay_allowed: false,
            })
        );
        let oidc_cfg = oidc.oidc.as_ref().ok_or("missing oidc config")?;
        assert_eq!(oidc_cfg.provider_kind, OidcProviderKind::Microsoft);
        assert_eq!(
            oidc_cfg.mobile_exchange_url.as_deref(),
            Some("https://api.sikemux.internal/v1/auth/oidc/mobile/exchange")
        );
        Ok(())
    }

    #[test]
    fn auth_config_tolerates_legacy_and_future_enum_variants(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let legacy = r#"{
            "provider": "clerk",
            "apiOrigin": "https://api.sikemux.com",
            "appOrigin": "https://app.sikemux.com"
        }"#;
        let parsed: AuthConfig = serde_json::from_str(legacy)?;
        assert_eq!(parsed.effective_auth_mode(), AuthMode::Clerk);
        assert_eq!(parsed.schema_version, None);

        let future = r#"{
            "provider": "saml",
            "authMode": "saml",
            "apiOrigin": "https://sikemux.acme.example",
            "appOrigin": "https://sikemux.acme.example",
            "push": { "mode": "future_push", "relayAllowed": true }
        }"#;
        let parsed_future: AuthConfig = serde_json::from_str(future)?;
        assert_eq!(parsed_future.effective_auth_mode(), AuthMode::Unknown);
        assert_eq!(
            parsed_future.push,
            Some(PushConfig {
                mode: PushMode::Unknown,
                relay_allowed: true,
            })
        );
        Ok(())
    }
}
