//! Runtime auth discovery (`GET /v1/auth/config`), API URL validation, and Mac PKCE authorize
//! URL construction for both Clerk and self-hosted direct OIDC servers.

use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sikemux_client::accounts::config::{PushConfig, ServerId};
use sikemux_wire::accounts::protocol::Network;
use url::Url;

const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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

impl OidcProviderKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Microsoft => "microsoft",
            Self::Google => "google",
            Self::Okta => "okta",
            Self::AwsIdc => "aws_idc",
            Self::Keycloak => "keycloak",
            Self::Oidc => "oidc",
        }
    }
}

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac_client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorize_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac_authorize_url: Option<String>,
    #[serde(default)]
    pub scopes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OidcAuthConfig {
    #[serde(default = "default_oidc_kind")]
    pub provider_kind: OidcProviderKind,
    #[serde(default = "default_oidc_label")]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pkce_required: Option<bool>,
}

fn default_oidc_kind() -> OidcProviderKind {
    OidcProviderKind::Oidc
}

fn default_oidc_label() -> String {
    "Single Sign-On".to_owned()
}

/// Optional metadata fields carried alongside `AuthConfig` variants.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthConfigMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_url: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<Network>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push: Option<PushConfig>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AuthConfigWire {
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    auth_mode: Option<String>,
    api_origin: String,
    app_origin: String,
    #[serde(default)]
    clerk: Option<ClerkAuthConfig>,
    #[serde(default)]
    oidc: Option<OidcAuthConfig>,
    #[serde(default)]
    policy_public_key: Option<String>,
    #[serde(default)]
    policy_key_id: Option<String>,
    #[serde(default)]
    join_public_key: Option<String>,
    #[serde(default)]
    join_key_id: Option<String>,
    #[serde(flatten)]
    meta: AuthConfigMeta,
}

/// Response shape of `GET /v1/auth/config` supporting both legacy `provider`
/// and Phase 1A `authMode` wire encodings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "provider", rename_all = "lowercase")]
pub enum AuthConfig {
    Clerk {
        #[serde(rename = "apiOrigin")]
        api_origin: String,
        #[serde(rename = "appOrigin")]
        app_origin: String,
        #[serde(default)]
        clerk: ClerkAuthConfig,
        #[serde(
            default,
            rename = "policyPublicKey",
            skip_serializing_if = "Option::is_none"
        )]
        policy_public_key: Option<String>,
        #[serde(
            default,
            rename = "policyKeyId",
            skip_serializing_if = "Option::is_none"
        )]
        policy_key_id: Option<String>,
        #[serde(
            default,
            rename = "joinPublicKey",
            skip_serializing_if = "Option::is_none"
        )]
        join_public_key: Option<String>,
        #[serde(default, rename = "joinKeyId", skip_serializing_if = "Option::is_none")]
        join_key_id: Option<String>,
        #[serde(flatten)]
        meta: AuthConfigMeta,
    },
    Oidc {
        #[serde(rename = "apiOrigin")]
        api_origin: String,
        #[serde(rename = "appOrigin")]
        app_origin: String,
        oidc: OidcAuthConfig,
        #[serde(
            default,
            rename = "policyPublicKey",
            skip_serializing_if = "Option::is_none"
        )]
        policy_public_key: Option<String>,
        #[serde(
            default,
            rename = "policyKeyId",
            skip_serializing_if = "Option::is_none"
        )]
        policy_key_id: Option<String>,
        #[serde(
            default,
            rename = "joinPublicKey",
            skip_serializing_if = "Option::is_none"
        )]
        join_public_key: Option<String>,
        #[serde(default, rename = "joinKeyId", skip_serializing_if = "Option::is_none")]
        join_key_id: Option<String>,
        #[serde(flatten)]
        meta: AuthConfigMeta,
    },
}

impl<'de> Deserialize<'de> for AuthConfig {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = AuthConfigWire::deserialize(deserializer)?;
        let mode = wire
            .auth_mode
            .as_deref()
            .or(wire.provider.as_deref())
            .map(|s| s.trim().to_ascii_lowercase());
        match mode.as_deref() {
            Some("clerk") => Ok(Self::Clerk {
                api_origin: wire.api_origin,
                app_origin: wire.app_origin,
                clerk: wire.clerk.unwrap_or_default(),
                policy_public_key: wire.policy_public_key,
                policy_key_id: wire.policy_key_id,
                join_public_key: wire.join_public_key,
                join_key_id: wire.join_key_id,
                meta: wire.meta,
            }),
            Some("oidc") => {
                let oidc = wire
                    .oidc
                    .ok_or_else(|| serde::de::Error::missing_field("oidc"))?;
                Ok(Self::Oidc {
                    api_origin: wire.api_origin,
                    app_origin: wire.app_origin,
                    oidc,
                    policy_public_key: wire.policy_public_key,
                    policy_key_id: wire.policy_key_id,
                    join_public_key: wire.join_public_key,
                    join_key_id: wire.join_key_id,
                    meta: wire.meta,
                })
            }
            Some(other) => Err(serde::de::Error::custom(format!(
                "unsupported auth mode: {other}"
            ))),
            None => Err(serde::de::Error::missing_field("authMode")),
        }
    }
}

impl AuthConfig {
    pub fn provider_name(&self) -> &'static str {
        match self {
            Self::Clerk { .. } => "clerk",
            Self::Oidc { .. } => "oidc",
        }
    }

    pub fn api_origin(&self) -> &str {
        match self {
            Self::Clerk { api_origin, .. } | Self::Oidc { api_origin, .. } => api_origin,
        }
    }

    pub fn app_origin(&self) -> &str {
        match self {
            Self::Clerk { app_origin, .. } | Self::Oidc { app_origin, .. } => app_origin,
        }
    }

    pub fn server_id(&self) -> Result<ServerId, String> {
        ServerId::from_origin(self.api_origin()).map_err(|error| error.to_string())
    }

    pub fn meta(&self) -> &AuthConfigMeta {
        match self {
            Self::Clerk { meta, .. } | Self::Oidc { meta, .. } => meta,
        }
    }

    pub fn server_name(&self) -> Option<&str> {
        self.meta()
            .server_name
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
    }

    pub fn icon_url(&self) -> Option<&str> {
        self.meta()
            .icon_url
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
    }

    pub fn allowed_domains(&self) -> &[String] {
        &self.meta().allowed_domains
    }

    pub fn network(&self) -> Option<&Network> {
        self.meta().network.as_ref()
    }

    pub fn push(&self) -> Option<&PushConfig> {
        self.meta().push.as_ref()
    }

    pub fn features(&self) -> &[String] {
        &self.meta().features
    }

    pub fn oidc_provider_kind(&self) -> Option<&'static str> {
        match self {
            Self::Clerk { .. } => None,
            Self::Oidc { oidc, .. } => Some(oidc.provider_kind.as_str()),
        }
    }

    pub fn provider_label(&self) -> Option<&str> {
        match self {
            Self::Clerk { .. } => None,
            Self::Oidc { oidc, .. } => Some(oidc.label.as_str()),
        }
    }

    pub fn policy_public_key(&self) -> Option<&str> {
        match self {
            Self::Clerk {
                policy_public_key, ..
            }
            | Self::Oidc {
                policy_public_key, ..
            } => policy_public_key
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty()),
        }
    }

    pub fn policy_key_id(&self) -> Option<&str> {
        match self {
            Self::Clerk { policy_key_id, .. } | Self::Oidc { policy_key_id, .. } => policy_key_id
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty()),
        }
    }

    pub fn join_public_key(&self) -> Option<&str> {
        match self {
            Self::Clerk {
                join_public_key, ..
            }
            | Self::Oidc {
                join_public_key, ..
            } => join_public_key
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty()),
        }
    }

    pub fn join_key_id(&self) -> Option<&str> {
        match self {
            Self::Clerk { join_key_id, .. } | Self::Oidc { join_key_id, .. } => join_key_id
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty()),
        }
    }
}

/// Validates and normalizes an accounts server base URL (`https://...`, or `http://` for
/// loopback addresses only).
pub fn validate_api_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("Server URL cannot be empty.".to_owned());
    }
    let parsed = Url::parse(trimmed).map_err(|_| "Enter a valid server URL.".to_owned())?;
    let host = parsed
        .host_str()
        .ok_or_else(|| "Server URL must include a host.".to_owned())?;
    let is_loopback = matches!(host, "127.0.0.1" | "localhost" | "[::1]" | "::1");
    match parsed.scheme() {
        "https" => {}
        "http" if is_loopback => {}
        "http" => {
            return Err("Custom server URLs must use https:// (except localhost).".to_owned());
        }
        _ => {
            return Err("Server URL must start with https://.".to_owned());
        }
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Server URL must not contain credentials.".to_owned());
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("Server URL must not include a query string or fragment.".to_owned());
    }
    let path = parsed.path().trim_end_matches('/');
    if !path.is_empty() {
        return Err("Server URL must be an origin without a path.".to_owned());
    }
    let mut normalized = format!("{}://{}", parsed.scheme(), host);
    if let Some(port) = parsed.port() {
        normalized.push(':');
        normalized.push_str(&port.to_string());
    }
    Ok(normalized)
}

/// Fetches `GET <api_base>/v1/auth/config` from the configured accounts server.
pub async fn fetch_auth_config(api_base: &str) -> Result<AuthConfig, String> {
    let client = crate::client()?;
    fetch_auth_config_with_client(api_base, &client).await
}

/// Fetches `GET <api_base>/v1/auth/config` using an optional per-server CA bundle.
pub async fn fetch_auth_config_for(
    api_base: &str,
    extra_ca_certs: Option<&Path>,
) -> Result<AuthConfig, String> {
    let client = crate::client_for(extra_ca_certs)?;
    fetch_auth_config_with_client(api_base, &client).await
}

/// Fetches `GET <api_base>/v1/auth/config` with `Cache-Control: no-cache` (and no `If-None-Match`)
/// so forced key-rotation / `UnknownKey` recovery bypasses proxy/CDN caching of stale metadata.
pub async fn fetch_auth_config_fresh_for(
    api_base: &str,
    extra_ca_certs: Option<&Path>,
) -> Result<AuthConfig, String> {
    let client = crate::client_for(extra_ca_certs)?;
    fetch_auth_config_with_client_fresh(api_base, &client).await
}

/// Fetches `GET <api_base>/v1/auth/config` using the supplied HTTP client.
pub async fn fetch_auth_config_with_client(
    api_base: &str,
    client: &reqwest::Client,
) -> Result<AuthConfig, String> {
    fetch_auth_config_with_client_opts(api_base, client, false).await
}

/// Fetches `GET <api_base>/v1/auth/config` with `Cache-Control: no-cache` using the supplied client.
pub async fn fetch_auth_config_with_client_fresh(
    api_base: &str,
    client: &reqwest::Client,
) -> Result<AuthConfig, String> {
    fetch_auth_config_with_client_opts(api_base, client, true).await
}

async fn fetch_auth_config_with_client_opts(
    api_base: &str,
    client: &reqwest::Client,
    no_cache: bool,
) -> Result<AuthConfig, String> {
    let url = format!("{}/v1/auth/config", api_base.trim_end_matches('/'));
    let mut request = client
        .get(&url)
        .header(reqwest::header::ACCEPT, "application/json")
        .timeout(DISCOVERY_TIMEOUT);
    if no_cache {
        request = request.header(reqwest::header::CACHE_CONTROL, "no-cache");
    }
    let response = request
        .send()
        .await
        .map_err(|error| format!("Could not reach {url}: {error}"))?;
    if !response.status().is_success() {
        return Err(crate::refusal(response).await);
    }
    sikemux_base::json::response_json::<AuthConfig>(response)
        .await
        .map_err(|error| format!("The server returned an unreadable auth config: {error}"))
}

/// Builds the browser sign-in authorize URL for the Mac loopback PKCE flow.
pub fn mac_authorize_url(
    config: &AuthConfig,
    redirect_uri: &str,
    state: &str,
    challenge: &str,
    fallback_clerk_origin: &str,
    fallback_clerk_client_id: &str,
    fallback_clerk_scopes: &str,
) -> Result<String, String> {
    match config {
        AuthConfig::Clerk { clerk, .. } => {
            let base = clerk
                .mac_authorize_url
                .as_deref()
                .or(clerk.authorize_url.as_deref())
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    let origin = if clerk.issuer.trim().is_empty() {
                        fallback_clerk_origin
                    } else {
                        clerk.issuer.as_str()
                    };
                    format!("{}/oauth/authorize", origin.trim_end_matches('/'))
                });
            let mut parsed = Url::parse(&base)
                .map_err(|_| "Clerk authorize URL in /v1/auth/config is invalid.".to_owned())?;
            let client_id = clerk
                .mac_client_id
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or(fallback_clerk_client_id);
            let scope = if clerk.scopes.is_empty() {
                fallback_clerk_scopes.to_owned()
            } else {
                clerk.scopes.join(" ")
            };
            parsed
                .query_pairs_mut()
                .append_pair("client_id", client_id)
                .append_pair("response_type", "code")
                .append_pair("redirect_uri", redirect_uri)
                .append_pair("scope", &scope)
                .append_pair("state", state)
                .append_pair("code_challenge", challenge)
                .append_pair("code_challenge_method", "S256");
            Ok(parsed.into())
        }
        AuthConfig::Oidc {
            api_origin, oidc, ..
        } => {
            let raw = oidc.authorize_url.trim();
            if raw.is_empty() {
                return Err("OIDC authorizeUrl is missing from /v1/auth/config.".to_owned());
            }
            let base = if raw.starts_with('/') {
                format!("{}{raw}", api_origin.trim_end_matches('/'))
            } else {
                raw.to_owned()
            };
            let mut parsed = Url::parse(&base)
                .map_err(|_| "OIDC authorizeUrl in /v1/auth/config is invalid.".to_owned())?;
            parsed
                .query_pairs_mut()
                .append_pair("flow", "mac")
                .append_pair("redirect_uri", redirect_uri)
                .append_pair("state", state)
                .append_pair("code_challenge", challenge)
                .append_pair("code_challenge_method", "S256");
            Ok(parsed.into())
        }
    }
}

/// Checks whether a server response body indicates that this host is waiting for an org admin
/// to approve it (`error.code == "device_pending_approval"`).
pub fn device_pending_approval_reason(status: u16, body: &str) -> Option<String> {
    if status != 403 && status != 202 {
        return None;
    }
    let parsed: serde_json::Value = serde_json::from_str(body).ok()?;
    let error = parsed.get("error").unwrap_or(&parsed);
    let code = error.get("code")?.as_str()?;
    if code != "device_pending_approval" {
        return None;
    }
    let message = error
        .get("message")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .unwrap_or("This device is waiting for an organization admin to approve it.");
    Some(message.to_owned())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[test]
    fn parses_clerk_auth_config_and_builds_pkce_url() {
        let json = r#"{
            "provider": "clerk",
            "apiOrigin": "https://api.sikemux.com",
            "appOrigin": "https://app.sikemux.com",
            "clerk": {
                "issuer": "https://clerk.sikemux.com",
                "publishableKey": "pk_live_abc",
                "macClientId": "mac_client_1",
                "authorizeUrl": "https://clerk.sikemux.com/oauth/authorize",
                "scopes": ["profile", "email"]
            }
        }"#;
        let parsed: AuthConfig = serde_json::from_str(json).expect("clerk config");
        assert_eq!(parsed.provider_name(), "clerk");
        assert_eq!(parsed.app_origin(), "https://app.sikemux.com");

        let url = mac_authorize_url(
            &parsed,
            "http://127.0.0.1:41234/callback",
            "state-123",
            "challenge-abc",
            "https://fallback.example",
            "fallback_id",
            "email profile",
        )
        .expect("authorize url");
        let parsed_url = Url::parse(&url).unwrap();
        let params: HashMap<_, _> = parsed_url.query_pairs().into_owned().collect();
        assert_eq!(
            parsed_url.origin().ascii_serialization(),
            "https://clerk.sikemux.com"
        );
        assert_eq!(parsed_url.path(), "/oauth/authorize");
        assert_eq!(params["client_id"], "mac_client_1");
        assert_eq!(params["scope"], "profile email");
        assert_eq!(params["redirect_uri"], "http://127.0.0.1:41234/callback");
        assert_eq!(params["code_challenge"], "challenge-abc");
        assert_eq!(params["code_challenge_method"], "S256");
        assert_eq!(params["state"], "state-123");
    }

    #[test]
    fn parses_oidc_auth_config_and_builds_bff_mac_url() {
        let json = r#"{
            "provider": "oidc",
            "apiOrigin": "https://sikemux.acme.internal",
            "appOrigin": "https://app.sikemux.acme.internal",
            "oidc": {
                "providerKind": "microsoft",
                "label": "Acme Entra ID",
                "authorizeUrl": "https://sikemux.acme.internal/v1/auth/oidc/start",
                "pkceRequired": true
            }
        }"#;
        let parsed: AuthConfig = serde_json::from_str(json).expect("oidc config");
        assert_eq!(parsed.provider_name(), "oidc");
        assert_eq!(parsed.oidc_provider_kind(), Some("microsoft"));
        assert_eq!(parsed.provider_label(), Some("Acme Entra ID"));

        let url = mac_authorize_url(
            &parsed,
            "http://127.0.0.1:45555/callback",
            "state-xyz",
            "challenge-xyz",
            "https://clerk.sikemux.com",
            "clerk_id",
            "email profile",
        )
        .expect("oidc authorize url");
        let parsed_url = Url::parse(&url).unwrap();
        let params: HashMap<_, _> = parsed_url.query_pairs().into_owned().collect();
        assert_eq!(
            parsed_url.origin().ascii_serialization(),
            "https://sikemux.acme.internal"
        );
        assert_eq!(parsed_url.path(), "/v1/auth/oidc/start");
        assert_eq!(params["flow"], "mac");
        assert_eq!(params["redirect_uri"], "http://127.0.0.1:45555/callback");
        assert_eq!(params["code_challenge"], "challenge-xyz");
        assert_eq!(params["code_challenge_method"], "S256");
        assert_eq!(params["state"], "state-xyz");
        assert!(!params.contains_key("client_id"));
    }

    #[test]
    fn validates_api_urls_strictly() {
        assert_eq!(
            validate_api_url("https://api.acme.internal/").unwrap(),
            "https://api.acme.internal"
        );
        assert_eq!(
            validate_api_url("https://api.acme.internal:8443/").unwrap(),
            "https://api.acme.internal:8443"
        );
        assert_eq!(
            validate_api_url("http://127.0.0.1:4000/").unwrap(),
            "http://127.0.0.1:4000"
        );
        assert!(validate_api_url("http://api.acme.internal").is_err());
        assert!(validate_api_url("https://api.acme.internal/v1").is_err());
        assert!(validate_api_url("https://user:pass@api.acme.internal").is_err());
        assert!(validate_api_url("").is_err());
    }

    #[test]
    fn detects_device_pending_approval_error() {
        let body = r#"{"error":{"code":"device_pending_approval","message":"Waiting for Acme IT approval."}}"#;
        assert_eq!(
            device_pending_approval_reason(403, body).as_deref(),
            Some("Waiting for Acme IT approval.")
        );
        assert!(device_pending_approval_reason(401, body).is_none());
        assert!(device_pending_approval_reason(403, r#"{"error":{"code":"forbidden"}}"#).is_none());
    }

    #[test]
    fn parses_join_public_key_and_key_id_on_clerk_and_oidc() {
        let pub_hex = "ab".repeat(32);
        let oidc_json = format!(
            r#"{{
                "provider": "oidc",
                "apiOrigin": "https://sikemux.swishx.example",
                "appOrigin": "https://sikemux.swishx.example",
                "joinPublicKey": "{pub_hex}",
                "joinKeyId": "swishx-1",
                "oidc": {{
                    "providerKind": "microsoft",
                    "label": "Entra ID",
                    "authorizeUrl": "https://sikemux.swishx.example/v1/auth/oidc/start"
                }}
            }}"#
        );
        let oidc: AuthConfig = serde_json::from_str(&oidc_json).expect("oidc config");
        assert_eq!(oidc.join_public_key(), Some(pub_hex.as_str()));
        assert_eq!(oidc.join_key_id(), Some("swishx-1"));

        let clerk_json = format!(
            r#"{{
                "provider": "clerk",
                "apiOrigin": "https://api.sikemux.com",
                "appOrigin": "https://app.sikemux.com",
                "joinPublicKey": "  {pub_hex}  ",
                "joinKeyId": "  prod-1  "
            }}"#
        );
        let clerk: AuthConfig = serde_json::from_str(&clerk_json).expect("clerk config");
        assert_eq!(clerk.join_public_key(), Some(pub_hex.as_str()));
        assert_eq!(clerk.join_key_id(), Some("prod-1"));
    }

    #[tokio::test]
    async fn fetch_auth_config_fresh_sends_no_cache_while_default_stays_cache_friendly() {
        use std::sync::{Arc, Mutex};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local_addr");
        let origin = format!("http://127.0.0.1:{}", addr.port());
        let origin_resp = origin.clone();
        let pub_hex = "cd".repeat(32);
        let pub_hex_resp = pub_hex.clone();
        let captured_headers: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let captured_clone = Arc::clone(&captured_headers);

        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().await.expect("accept");
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).await.expect("read");
                let req = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
                captured_clone.lock().unwrap().push(req);
                let body = serde_json::json!({
                    "provider": "oidc",
                    "apiOrigin": origin_resp,
                    "appOrigin": origin_resp,
                    "joinPublicKey": pub_hex_resp,
                    "joinKeyId": "prod-1",
                    "oidc": {
                        "providerKind": "microsoft",
                        "label": "Entra ID",
                        "authorizeUrl": format!("{origin_resp}/v1/auth/oidc/start")
                    }
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nCache-Control: public, max-age=300\r\nETag: \"v1\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                stream.write_all(resp.as_bytes()).await.expect("write");
            }
        });

        let normal = fetch_auth_config_for(&origin, None)
            .await
            .expect("normal fetch");
        assert_eq!(normal.join_key_id(), Some("prod-1"));
        assert_eq!(normal.join_public_key(), Some(pub_hex.as_str()));

        let forced = fetch_auth_config_fresh_for(&origin, None)
            .await
            .expect("fresh fetch");
        assert_eq!(forced.join_key_id(), Some("prod-1"));
        assert_eq!(forced.join_public_key(), Some(pub_hex.as_str()));

        server.await.expect("server join");

        let headers = captured_headers.lock().unwrap();
        assert_eq!(headers.len(), 2);
        assert!(
            !headers[0].contains("cache-control: no-cache"),
            "normal periodic /v1/auth/config fetch should remain cache-friendly: {}",
            headers[0]
        );
        assert!(
            headers[1].contains("cache-control: no-cache"),
            "forced UnknownKey /v1/auth/config fetch must send Cache-Control: no-cache: {}",
            headers[1]
        );
        assert!(
            !headers[1].contains("if-none-match:"),
            "forced UnknownKey /v1/auth/config fetch must omit If-None-Match: {}",
            headers[1]
        );
    }
}
