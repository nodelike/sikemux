use std::collections::BTreeSet;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use reqwest::{Client, Method};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sikemux_core::server::plugins::HostApiSigner;
use sikemux_loopback::{Callback, Endings, Finish, SIKEMUX_MARK};
use sikemux_plugin_api::store::Secrets;
use sikemux_plugin_api::StreamSink;
use url::Url;

use super::http::{send_pinned, validate_endpoint_url};

pub const CIMD_CLIENT_ID: &str = "https://sikemux.com/oauth/client-metadata.json";
pub const DEFAULT_BROKER_ORIGIN: &str = "https://api.sikemux.com";
pub const CALLBACK_PATH: &str = "/oauth/mcp/callback";
pub const REFRESH_AHEAD_SECS: u64 = 30;
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);

pub fn broker_origin(signer: Option<&dyn HostApiSigner>) -> String {
    if let Ok(env_origin) = std::env::var(sikemux_process::vars::API_URL) {
        let trimmed = env_origin.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    if let Some(signed_origin) = signer.and_then(|s| s.api_origin()) {
        let trimmed = signed_origin.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    DEFAULT_BROKER_ORIGIN.to_owned()
}

#[cfg(not(test))]
const KEYCHAIN_SERVICE: &str = if cfg!(debug_assertions) {
    "sikemux-remote-mcp-dev"
} else {
    "sikemux-remote-mcp"
};
#[cfg(test)]
const KEYCHAIN_SERVICE: &str = "sikemux-remote-mcp-test";

const SECRETS: Secrets = Secrets::new(KEYCHAIN_SERVICE);

pub const fn keychain_service() -> &'static str {
    KEYCHAIN_SERVICE
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenBundle {
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_unix: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revocation_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issuer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub broker_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub broker_origin: Option<String>,
    #[serde(default)]
    pub mode: TokenMode,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenMode {
    #[default]
    OAuth,
    Bearer,
    Open,
}

impl TokenBundle {
    pub fn bearer_only(token: String) -> Self {
        Self {
            access_token: token,
            refresh_token: None,
            expires_at_unix: None,
            scope: None,
            token_endpoint: None,
            revocation_endpoint: None,
            client_id: None,
            client_secret: None,
            resource: None,
            issuer: None,
            broker_provider: None,
            broker_origin: None,
            mode: TokenMode::Bearer,
        }
    }

    pub fn open_unauthenticated() -> Self {
        Self {
            access_token: String::new(),
            refresh_token: None,
            expires_at_unix: None,
            scope: None,
            token_endpoint: None,
            revocation_endpoint: None,
            client_id: None,
            client_secret: None,
            resource: None,
            issuer: None,
            broker_provider: None,
            broker_origin: None,
            mode: TokenMode::Open,
        }
    }

    pub fn needs_refresh(&self) -> bool {
        if self.mode != TokenMode::OAuth || self.refresh_token.is_none() {
            return false;
        }
        let Some(expires_at) = self.expires_at_unix else {
            return false;
        };
        now_unix().saturating_add(REFRESH_AHEAD_SECS) >= expires_at
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AuthChallenge {
    pub resource_metadata: Option<String>,
    pub scope: Option<String>,
    pub error: Option<String>,
    pub error_description: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ProtectedResourceMetadata {
    #[serde(default)]
    pub resource: Option<String>,
    #[serde(default)]
    pub authorization_servers: Vec<String>,
    #[serde(default)]
    pub scopes_supported: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct AuthServerMetadata {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    #[serde(default)]
    pub registration_endpoint: Option<String>,
    #[serde(default)]
    pub revocation_endpoint: Option<String>,
    #[serde(default)]
    pub scopes_supported: Vec<String>,
    #[serde(default)]
    pub code_challenge_methods_supported: Vec<String>,
    #[serde(default)]
    pub client_id_metadata_document_supported: Option<bool>,
    #[serde(default)]
    pub authorization_response_iss_parameter_supported: Option<bool>,
}

#[derive(Clone, Debug)]
pub struct Discovery {
    pub resource: String,
    pub auth_server: AuthServerMetadata,
    pub suggested_scopes: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ByoClient {
    pub client_id: String,
    pub client_secret: Option<String>,
}

#[derive(Deserialize)]
struct DcrResponse {
    client_id: String,
    #[serde(default)]
    client_secret: Option<String>,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<u64>,
    #[serde(default)]
    scope: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BrokerParam {
    key: String,
    value: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BrokerConfigResponse {
    client_id: String,
    authorization_endpoint: String,
    redirect_uri: String,
    #[serde(default)]
    default_scopes: Vec<String>,
    #[serde(default)]
    extra_auth_params: Vec<BrokerParam>,
    #[serde(default)]
    issuer: Option<String>,
    #[serde(default)]
    iss_parameter_supported: bool,
    #[serde(default)]
    send_resource: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BrokerTokensResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<u64>,
    #[serde(default)]
    scope: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoffMode {
    Mobile,
    Web,
    Poll,
}

impl HandoffMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mobile => "mobile",
            Self::Web => "web",
            Self::Poll => "poll",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "mobile" | "ios" | "android" => Some(Self::Mobile),
            "web" => Some(Self::Web),
            "poll" | "handoff" | "direct" => Some(Self::Poll),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BrokerHandoffResponse {
    handoff_id: String,
    state: String,
    poll_token: String,
    expires_in: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BrokerHandoffPollResponse {
    status: String,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    iss: Option<String>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_description: Option<String>,
}

#[derive(Clone, Debug)]
pub struct BrokerHandoffSession {
    pub provider: String,
    pub broker_origin: String,
    pub handoff_id: String,
    pub state: String,
    pub poll_token: String,
    pub code_verifier: String,
    pub redirect_uri: String,
    pub resource: String,
    pub client_id: String,
    pub issuer: Option<String>,
    pub iss_parameter_supported: bool,
    pub send_resource: bool,
    pub expires_at_unix: u64,
    pub auth_url: String,
    pub mode: HandoffMode,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HandoffPollOutcome {
    Pending,
    Ready {
        code: String,
        iss: Option<String>,
    },
    Error {
        error: String,
        error_description: Option<String>,
    },
    Expired,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectCallbackParams {
    pub code: Option<String>,
    pub state: Option<String>,
    pub iss: Option<String>,
    pub error: Option<String>,
    pub error_description: Option<String>,
}

pub fn keychain_account(server_id: &str) -> String {
    format!("mcp:{server_id}")
}

pub fn byo_secret_account(server_id: &str) -> String {
    format!("mcp-byo:{server_id}")
}

pub fn load_tokens(server_id: &str) -> Result<Option<TokenBundle>, String> {
    let account = keychain_account(server_id);
    let raw = SECRETS
        .read(&account)
        .map_err(|error| format!("Keychain read failed: {error}"))?;
    let Some(raw) = raw else {
        return Ok(None);
    };
    serde_json::from_str::<Value>(&raw)
        .and_then(serde_json::from_value)
        .map(Some)
        .map_err(|error| format!("stored credentials for {server_id} are unreadable: {error}"))
}

pub fn save_tokens(server_id: &str, bundle: &TokenBundle) -> Result<(), String> {
    let account = keychain_account(server_id);
    let serialized = serde_json::to_value(bundle)
        .and_then(|value| serde_json::to_string(&value))
        .map_err(|error| format!("failed to serialize credentials: {error}"))?;
    SECRETS
        .write(&account, &serialized)
        .map_err(|error| format!("Keychain write failed: {error}"))
}

pub fn delete_tokens(server_id: &str) -> Result<(), String> {
    let account = keychain_account(server_id);
    SECRETS
        .delete(&account)
        .map_err(|error| format!("Keychain delete failed: {error}"))
}

pub fn load_byo_client_secret(server_id: &str) -> Result<Option<String>, String> {
    let account = byo_secret_account(server_id);
    let raw = SECRETS
        .read(&account)
        .map_err(|error| format!("Keychain read failed: {error}"))?;
    Ok(raw
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty()))
}

pub fn save_byo_client_secret(server_id: &str, secret: &str) -> Result<(), String> {
    let trimmed = secret.trim();
    if trimmed.is_empty() {
        return delete_byo_client_secret(server_id);
    }
    let account = byo_secret_account(server_id);
    SECRETS
        .write(&account, trimmed)
        .map_err(|error| format!("Keychain write failed: {error}"))
}

pub fn delete_byo_client_secret(server_id: &str) -> Result<(), String> {
    let account = byo_secret_account(server_id);
    SECRETS
        .delete(&account)
        .map_err(|error| format!("Keychain delete failed: {error}"))
}

pub fn is_google_auth_endpoint(endpoint: &str) -> bool {
    let Ok(url) = Url::parse(endpoint) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    let lower = host.to_ascii_lowercase();
    lower == "accounts.google.com" || lower.ends_with(".accounts.google.com")
}

pub fn is_google_token_endpoint(endpoint: &str) -> bool {
    let Ok(url) = Url::parse(endpoint) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    let lower = host.to_ascii_lowercase();
    lower == "oauth2.googleapis.com"
        || lower == "accounts.google.com"
        || lower.ends_with(".accounts.google.com")
}

pub fn is_google_oauth(authorization_endpoint: &str, oauth_broker: Option<&str>) -> bool {
    oauth_broker.is_some_and(|provider| provider.eq_ignore_ascii_case("google"))
        || is_google_auth_endpoint(authorization_endpoint)
}

pub fn google_fallback_discovery(mcp_url: &Url, preset_scopes: &[&str]) -> Discovery {
    Discovery {
        resource: canonical_resource_uri(mcp_url),
        auth_server: AuthServerMetadata {
            issuer: "https://accounts.google.com".to_owned(),
            authorization_endpoint: "https://accounts.google.com/o/oauth2/v2/auth".to_owned(),
            token_endpoint: "https://oauth2.googleapis.com/token".to_owned(),
            registration_endpoint: None,
            revocation_endpoint: Some("https://oauth2.googleapis.com/revoke".to_owned()),
            scopes_supported: Vec::new(),
            code_challenge_methods_supported: vec!["S256".to_owned()],
            client_id_metadata_document_supported: Some(false),
            authorization_response_iss_parameter_supported: Some(true),
        },
        suggested_scopes: preset_scopes.iter().map(|s| (*s).to_owned()).collect(),
    }
}

pub fn parse_www_authenticate(header: &str) -> AuthChallenge {
    let mut challenge = AuthChallenge::default();
    let trimmed = header.trim();
    let rest = if trimmed.len() >= 6
        && trimmed
            .get(..6)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("bearer"))
    {
        trimmed.get(6..).unwrap_or_default().trim()
    } else {
        trimmed
    };

    let mut chars = rest.chars().peekable();
    while chars.peek().is_some() {
        while chars.peek().is_some_and(|c| c.is_whitespace() || *c == ',') {
            chars.next();
        }
        let mut key = String::new();
        while let Some(&c) = chars.peek() {
            if c == '=' || c.is_whitespace() || c == ',' {
                break;
            }
            key.push(c);
            chars.next();
        }
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        if chars.peek() != Some(&'=') {
            while chars.peek().is_some_and(|c| *c != ',') {
                chars.next();
            }
            continue;
        }
        chars.next();
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        let mut value = String::new();
        if chars.peek() == Some(&'"') {
            chars.next();
            while let Some(c) = chars.next() {
                if c == '\\' {
                    if let Some(escaped) = chars.next() {
                        value.push(escaped);
                    }
                } else if c == '"' {
                    break;
                } else {
                    value.push(c);
                }
            }
        } else {
            while let Some(&c) = chars.peek() {
                if c == ',' || c.is_whitespace() {
                    break;
                }
                value.push(c);
                chars.next();
            }
        }

        match key.to_ascii_lowercase().as_str() {
            "resource_metadata" if !value.is_empty() => challenge.resource_metadata = Some(value),
            "scope" if !value.is_empty() => challenge.scope = Some(value),
            "error" if !value.is_empty() => challenge.error = Some(value),
            "error_description" if !value.is_empty() => challenge.error_description = Some(value),
            _ => {}
        }
    }
    challenge
}

pub fn issuer_matches(expected: &str, actual: &str) -> bool {
    expected.trim_end_matches('/') == actual.trim_end_matches('/')
}

pub async fn discover(
    http: &Client,
    mcp_url: &Url,
    challenge: Option<&AuthChallenge>,
) -> Result<Discovery, String> {
    let prm = fetch_protected_resource_metadata(http, mcp_url, challenge).await?;
    let resource = prm
        .as_ref()
        .and_then(|meta| meta.resource.clone())
        .unwrap_or_else(|| canonical_resource_uri(mcp_url));
    let auth_server_url = prm
        .as_ref()
        .and_then(|meta| meta.authorization_servers.first().cloned())
        .unwrap_or_else(|| origin_url(mcp_url));
    let as_url = validate_endpoint_url(&auth_server_url)?;
    let auth_server = fetch_auth_server_metadata(http, &as_url).await?;

    if !auth_server.code_challenge_methods_supported.is_empty()
        && !auth_server
            .code_challenge_methods_supported
            .iter()
            .any(|method| method.eq_ignore_ascii_case("S256"))
    {
        return Err("authorization server does not support PKCE S256".into());
    }

    let mut suggested_scopes = Vec::new();
    if let Some(scope) = challenge.and_then(|c| c.scope.as_deref()) {
        for part in scope.split_whitespace() {
            suggested_scopes.push(part.to_owned());
        }
    }
    if suggested_scopes.is_empty() {
        if let Some(prm_meta) = &prm {
            suggested_scopes.extend(prm_meta.scopes_supported.iter().cloned());
        }
    }
    if suggested_scopes.is_empty() {
        suggested_scopes.extend(auth_server.scopes_supported.iter().cloned());
    }

    Ok(Discovery {
        resource,
        auth_server,
        suggested_scopes,
    })
}

async fn fetch_protected_resource_metadata(
    http: &Client,
    mcp_url: &Url,
    challenge: Option<&AuthChallenge>,
) -> Result<Option<ProtectedResourceMetadata>, String> {
    let mut candidates = Vec::new();
    if let Some(meta_url) = challenge.and_then(|c| c.resource_metadata.as_deref()) {
        candidates.push(meta_url.to_owned());
    }
    let origin = origin_url(mcp_url);
    let path = mcp_url.path().trim_end_matches('/');
    if !path.is_empty() && path != "/" {
        candidates.push(format!(
            "{origin}/.well-known/oauth-protected-resource{path}"
        ));
    }
    candidates.push(format!("{origin}/.well-known/oauth-protected-resource"));

    for candidate in candidates {
        let Ok(url) = validate_endpoint_url(&candidate) else {
            continue;
        };
        if let Ok(meta) = fetch_json::<ProtectedResourceMetadata>(http, &url).await {
            if !meta.authorization_servers.is_empty() {
                return Ok(Some(meta));
            }
        }
    }
    Ok(None)
}

async fn fetch_auth_server_metadata(
    http: &Client,
    as_url: &Url,
) -> Result<AuthServerMetadata, String> {
    let origin = origin_url(as_url);
    let path = as_url.path().trim_end_matches('/');
    let mut candidates = Vec::new();
    if !path.is_empty() && path != "/" {
        candidates.push(format!(
            "{origin}/.well-known/oauth-authorization-server{path}"
        ));
        candidates.push(format!("{origin}/.well-known/openid-configuration{path}"));
        candidates.push(format!("{origin}{path}/.well-known/openid-configuration"));
    }
    candidates.push(format!("{origin}/.well-known/oauth-authorization-server"));
    candidates.push(format!("{origin}/.well-known/openid-configuration"));

    let expected_issuer = as_url.as_str().trim_end_matches('/').to_owned();
    let mut last_error = String::new();
    for candidate in candidates {
        let Ok(url) = validate_endpoint_url(&candidate) else {
            continue;
        };
        match fetch_json::<AuthServerMetadata>(http, &url).await {
            Ok(meta) => {
                if !issuer_matches(&expected_issuer, &meta.issuer) {
                    last_error = format!(
                        "authorization server issuer mismatch: expected {expected_issuer}, got {}",
                        meta.issuer
                    );
                    continue;
                }
                let _ = validate_endpoint_url(&meta.authorization_endpoint)?;
                let _ = validate_endpoint_url(&meta.token_endpoint)?;
                return Ok(meta);
            }
            Err(error) => {
                last_error = error;
            }
        }
    }
    Err(if last_error.is_empty() {
        format!("could not discover OAuth metadata for {}", as_url)
    } else {
        format!("OAuth metadata discovery failed: {last_error}")
    })
}

async fn fetch_json<T: serde::de::DeserializeOwned>(http: &Client, url: &Url) -> Result<T, String> {
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
    let (_, response) = send_pinned(http, Method::GET, url, &headers, &[], None).await?;
    if !response.status().is_success() {
        return Err(format!("HTTP {} from {url}", response.status()));
    }
    sikemux_base::json::response_json::<T>(response)
        .await
        .map_err(|error| format!("invalid JSON from {url}: {error}"))
}

pub fn resolve_oauth_scopes(
    discovery: &Discovery,
    google_mode: bool,
    request_offline_access: bool,
    preset_scopes: &[&str],
    extra_scopes: Option<&str>,
) -> Vec<String> {
    let mut scopes = BTreeSet::new();
    if google_mode {
        for scope in preset_scopes {
            if !scope.is_empty() {
                scopes.insert((*scope).to_owned());
            }
        }
        // Keep Google product scopes from WWW-Authenticate/PRM challenges, or fall back to
        // discovery scopes when no preset defaults exist (skipping bare OIDC defaults when
        // preset scopes already specify least-privilege Google Workspace scopes).
        for scope in &discovery.suggested_scopes {
            if scope.is_empty() {
                continue;
            }
            if preset_scopes.is_empty() || scope.starts_with("https://www.googleapis.com/auth/") {
                scopes.insert(scope.clone());
            }
        }
    } else {
        for scope in &discovery.suggested_scopes {
            if !scope.is_empty() {
                scopes.insert(scope.clone());
            }
        }
        for scope in preset_scopes {
            if !scope.is_empty() {
                scopes.insert((*scope).to_owned());
            }
        }
    }
    if let Some(extra) = extra_scopes {
        for scope in extra.split_whitespace() {
            if !scope.is_empty() {
                scopes.insert(scope.to_owned());
            }
        }
    }
    if google_mode {
        // Google OAuth uses `access_type=offline` instead of the `offline_access` scope.
        scopes.remove("offline_access");
    } else if request_offline_access
        && (discovery.auth_server.scopes_supported.is_empty()
            || discovery
                .auth_server
                .scopes_supported
                .iter()
                .any(|s| s == "offline_access"))
    {
        scopes.insert("offline_access".to_owned());
    }
    scopes.into_iter().collect()
}

pub fn build_authorize_url(
    discovery: &Discovery,
    client_id: &str,
    redirect_uri: &str,
    challenge: &str,
    state: &str,
    scopes: &[String],
    google_mode: bool,
) -> Result<Url, String> {
    let mut auth_url = validate_endpoint_url(&discovery.auth_server.authorization_endpoint)?;
    {
        let mut query = auth_url.query_pairs_mut();
        query.append_pair("response_type", "code");
        query.append_pair("client_id", client_id);
        query.append_pair("redirect_uri", redirect_uri);
        query.append_pair("code_challenge", challenge);
        query.append_pair("code_challenge_method", "S256");
        query.append_pair("state", state);
        if google_mode {
            query.append_pair("access_type", "offline");
            query.append_pair("prompt", "consent");
            query.append_pair("include_granted_scopes", "true");
        } else {
            query.append_pair("resource", &discovery.resource);
        }
        if !scopes.is_empty() {
            let joined = scopes.join(" ");
            query.append_pair("scope", &joined);
        }
    }
    Ok(auth_url)
}

pub fn build_token_exchange_form(
    code: &str,
    redirect_uri: &str,
    client_id: &str,
    client_secret: Option<&str>,
    verifier: &str,
    resource: &str,
    google_mode: bool,
) -> Vec<(&'static str, String)> {
    let mut form = vec![
        ("grant_type", "authorization_code".to_owned()),
        ("code", code.to_owned()),
        ("redirect_uri", redirect_uri.to_owned()),
        ("client_id", client_id.to_owned()),
        ("code_verifier", verifier.to_owned()),
    ];
    if !google_mode {
        form.push(("resource", resource.to_owned()));
    }
    if let Some(secret) = client_secret.map(str::trim).filter(|s| !s.is_empty()) {
        form.push(("client_secret", secret.to_owned()));
    }
    form
}

pub fn build_refresh_form(
    current: &TokenBundle,
    refresh_token: &str,
    fallback_client_secret: Option<&str>,
) -> Vec<(&'static str, String)> {
    let mut form = vec![
        ("grant_type", "refresh_token".to_owned()),
        ("refresh_token", refresh_token.to_owned()),
    ];
    if let Some(client_id) = &current.client_id {
        form.push(("client_id", client_id.clone()));
    }
    let client_secret = current
        .client_secret
        .as_deref()
        .or(fallback_client_secret)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(secret) = client_secret {
        form.push(("client_secret", secret.to_owned()));
    }
    let is_google_token = current
        .token_endpoint
        .as_deref()
        .is_some_and(is_google_token_endpoint);
    if !is_google_token {
        if let Some(resource) = &current.resource {
            form.push(("resource", resource.clone()));
        }
    }
    form
}

#[allow(clippy::too_many_arguments)]
pub async fn run_browser_oauth(
    http: &Client,
    server_name: &str,
    discovery: &Discovery,
    byo: Option<&ByoClient>,
    oauth_broker: Option<&str>,
    request_offline_access: bool,
    preset_scopes: &[&str],
    extra_scopes: Option<&str>,
    sink: &StreamSink,
) -> Result<(TokenBundle, sikemux_loopback::Landed), String> {
    let callback = Callback::bind_any(
        CALLBACK_PATH,
        Finish::Page(Endings::sign_in("Sikemux", SIKEMUX_MARK)),
    )
    .await
    .map_err(|error| error.0)?;
    let redirect_uri = callback.redirect_uri().to_owned();

    let (client_id, client_secret) =
        resolve_client_identity(http, &discovery.auth_server, byo, &redirect_uri).await?;

    let verifier = random_urlsafe(32)?;
    let challenge = pkce_s256(&verifier);
    let state = random_urlsafe(24)?;

    let google_mode = is_google_oauth(&discovery.auth_server.authorization_endpoint, oauth_broker);
    let scopes = resolve_oauth_scopes(
        discovery,
        google_mode,
        request_offline_access,
        preset_scopes,
        extra_scopes,
    );
    let auth_url = build_authorize_url(
        discovery,
        &client_id,
        &redirect_uri,
        &challenge,
        &state,
        &scopes,
        google_mode,
    )?;

    if sink.send(json!({ "url": auth_url.as_str() })).is_err() {
        return Err("sign-in was cancelled".into());
    }

    let landed = tokio::time::timeout(SIGN_IN_TIMEOUT, callback.code(&state))
        .await
        .map_err(|_| format!("{server_name} sign-in timed out in the browser"))?
        .map_err(|error| error.0)?;

    if discovery
        .auth_server
        .authorization_response_iss_parameter_supported
        == Some(true)
    {
        match landed.issuer() {
            Some(iss) if issuer_matches(&discovery.auth_server.issuer, iss) => {}
            Some(iss) => {
                let reason = format!(
                    "OAuth callback issuer mismatch: expected {}, got {iss}",
                    discovery.auth_server.issuer
                );
                landed.answer(Err(reason.clone())).await;
                return Err(reason);
            }
            None => {
                let reason = "OAuth callback omitted required `iss` parameter".to_owned();
                landed.answer(Err(reason.clone())).await;
                return Err(reason);
            }
        }
    }

    let token_url = validate_endpoint_url(&discovery.auth_server.token_endpoint)?;
    let form = build_token_exchange_form(
        landed.code(),
        &redirect_uri,
        &client_id,
        client_secret.as_deref(),
        &verifier,
        &discovery.resource,
        google_mode,
    );

    let tokens = match exchange_token_form(http, &token_url, &form).await {
        Ok(tokens) => tokens,
        Err(error) => {
            landed.answer(Err(error.clone())).await;
            return Err(error);
        }
    };

    let expires_at_unix = tokens
        .expires_in
        .map(|secs| now_unix().saturating_add(secs));
    let bundle = TokenBundle {
        access_token: tokens.access_token,
        refresh_token: tokens.refresh_token,
        expires_at_unix,
        scope: tokens.scope,
        token_endpoint: Some(discovery.auth_server.token_endpoint.clone()),
        revocation_endpoint: discovery.auth_server.revocation_endpoint.clone(),
        client_id: Some(client_id),
        client_secret,
        resource: (!google_mode).then(|| discovery.resource.clone()),
        issuer: Some(discovery.auth_server.issuer.clone()),
        broker_provider: None,
        broker_origin: None,
        mode: TokenMode::OAuth,
    };
    Ok((bundle, landed))
}

#[allow(clippy::too_many_arguments)]
pub async fn run_brokered_oauth(
    http: &Client,
    server_name: &str,
    provider: &str,
    mcp_url: &Url,
    preset_scopes: &[&str],
    extra_scopes: Option<&str>,
    signer: Option<&dyn HostApiSigner>,
    sink: &StreamSink,
) -> Result<(TokenBundle, sikemux_loopback::Landed), String> {
    let origin = broker_origin(signer);
    let config_url = validate_endpoint_url(&format!("{origin}/v1/oauth/broker/{provider}/config"))?;
    let config: BrokerConfigResponse =
        fetch_broker_json(http, Method::GET, &config_url, None, signer).await?;

    let callback = Callback::bind_any(
        CALLBACK_PATH,
        Finish::Page(Endings::sign_in("Sikemux", SIKEMUX_MARK)),
    )
    .await
    .map_err(|error| error.0)?;
    let loopback_url = Url::parse(callback.redirect_uri())
        .map_err(|error| format!("invalid loopback callback URL: {error}"))?;
    let loopback_port = loopback_url
        .port()
        .ok_or_else(|| "loopback callback is missing a port".to_owned())?;

    let verifier = random_urlsafe(32)?;
    let challenge = pkce_s256(&verifier);
    let csrf = random_urlsafe(24)?;
    let broker_state = format!("smx1.{loopback_port}.{csrf}");
    let resource = canonical_resource_uri(mcp_url);

    let mut scopes = BTreeSet::new();
    if preset_scopes.is_empty() {
        for scope in &config.default_scopes {
            if !scope.is_empty() {
                scopes.insert(scope.clone());
            }
        }
    } else {
        for scope in preset_scopes {
            if !scope.is_empty() {
                scopes.insert((*scope).to_owned());
            }
        }
    }
    if let Some(extra) = extra_scopes {
        for scope in extra.split_whitespace() {
            if !scope.is_empty() {
                scopes.insert(scope.to_owned());
            }
        }
    }

    let mut auth_url = validate_endpoint_url(&config.authorization_endpoint)?;
    {
        let mut query = auth_url.query_pairs_mut();
        query.append_pair("response_type", "code");
        query.append_pair("client_id", &config.client_id);
        query.append_pair("redirect_uri", &config.redirect_uri);
        query.append_pair("code_challenge", &challenge);
        query.append_pair("code_challenge_method", "S256");
        query.append_pair("state", &broker_state);
        if config.send_resource {
            query.append_pair("resource", &resource);
        }
        if !scopes.is_empty() {
            let joined = scopes.into_iter().collect::<Vec<_>>().join(" ");
            query.append_pair("scope", &joined);
        }
        for param in &config.extra_auth_params {
            query.append_pair(&param.key, &param.value);
        }
    }

    if sink.send(json!({ "url": auth_url.as_str() })).is_err() {
        return Err("sign-in was cancelled".into());
    }

    let landed = tokio::time::timeout(SIGN_IN_TIMEOUT, callback.code(&csrf))
        .await
        .map_err(|_| format!("{server_name} sign-in timed out in the browser"))?
        .map_err(|error| error.0)?;

    if config.iss_parameter_supported {
        if let Some(expected_issuer) = config.issuer.as_deref() {
            match landed.issuer() {
                Some(iss) if issuer_matches(expected_issuer, iss) => {}
                Some(iss) => {
                    let reason = format!(
                        "OAuth callback issuer mismatch: expected {expected_issuer}, got {iss}"
                    );
                    landed.answer(Err(reason.clone())).await;
                    return Err(reason);
                }
                None => {
                    let reason = "OAuth callback omitted required `iss` parameter".to_owned();
                    landed.answer(Err(reason.clone())).await;
                    return Err(reason);
                }
            }
        }
    }

    let exchange_url =
        validate_endpoint_url(&format!("{origin}/v1/oauth/broker/{provider}/exchange"))?;
    let mut payload = serde_json::Map::new();
    payload.insert("code".into(), json!(landed.code()));
    payload.insert("codeVerifier".into(), json!(verifier));
    payload.insert("redirectUri".into(), json!(config.redirect_uri));
    if config.send_resource {
        payload.insert("resource".into(), json!(resource));
    }
    let body = serde_json::to_vec(&payload).map_err(|error| error.to_string())?;
    let tokens: BrokerTokensResponse =
        match fetch_broker_json(http, Method::POST, &exchange_url, Some(body), signer).await {
            Ok(tokens) => tokens,
            Err(error) => {
                landed.answer(Err(error.clone())).await;
                return Err(error);
            }
        };

    let expires_at_unix = tokens
        .expires_in
        .map(|secs| now_unix().saturating_add(secs));
    let bundle = TokenBundle {
        access_token: tokens.access_token,
        refresh_token: tokens.refresh_token,
        expires_at_unix,
        scope: tokens.scope,
        token_endpoint: None,
        revocation_endpoint: None,
        client_id: Some(config.client_id),
        client_secret: None,
        resource: config.send_resource.then_some(resource),
        issuer: config.issuer,
        broker_provider: Some(provider.to_owned()),
        broker_origin: Some(origin),
        mode: TokenMode::OAuth,
    };
    Ok((bundle, landed))
}

fn collect_broker_scopes(
    default_scopes: &[String],
    preset_scopes: &[&str],
    extra_scopes: Option<&str>,
) -> Vec<String> {
    let mut scopes = BTreeSet::new();
    if preset_scopes.is_empty() {
        for scope in default_scopes {
            if !scope.is_empty() {
                scopes.insert(scope.clone());
            }
        }
    } else {
        for scope in preset_scopes {
            if !scope.is_empty() {
                scopes.insert((*scope).to_owned());
            }
        }
    }
    if let Some(extra) = extra_scopes {
        for scope in extra.split_whitespace() {
            if !scope.is_empty() {
                scopes.insert(scope.to_owned());
            }
        }
    }
    scopes.into_iter().collect()
}

/// Starts a broker-assisted OAuth handoff that does not bind a local loopback port, allowing
/// mobile (iOS/Android) and web clients to sign in directly via the broker callback URL.
pub async fn start_brokered_handoff(
    http: &Client,
    provider: &str,
    mcp_url: &Url,
    preset_scopes: &[&str],
    extra_scopes: Option<&str>,
    mode: HandoffMode,
    signer: Option<&dyn HostApiSigner>,
) -> Result<BrokerHandoffSession, String> {
    let origin = broker_origin(signer);
    let config_url = validate_endpoint_url(&format!("{origin}/v1/oauth/broker/{provider}/config"))?;
    let config: BrokerConfigResponse =
        fetch_broker_json(http, Method::GET, &config_url, None, signer).await?;

    let handoff_url =
        validate_endpoint_url(&format!("{origin}/v1/oauth/broker/{provider}/handoff"))?;
    let handoff_body =
        serde_json::to_vec(&json!({ "mode": mode.as_str() })).map_err(|error| error.to_string())?;
    let handoff: BrokerHandoffResponse =
        fetch_broker_json(http, Method::POST, &handoff_url, Some(handoff_body), signer).await?;

    let verifier = random_urlsafe(32)?;
    let challenge = pkce_s256(&verifier);
    let resource = canonical_resource_uri(mcp_url);
    let scopes = collect_broker_scopes(&config.default_scopes, preset_scopes, extra_scopes);

    let mut auth_url = validate_endpoint_url(&config.authorization_endpoint)?;
    {
        let mut query = auth_url.query_pairs_mut();
        query.append_pair("response_type", "code");
        query.append_pair("client_id", &config.client_id);
        query.append_pair("redirect_uri", &config.redirect_uri);
        query.append_pair("code_challenge", &challenge);
        query.append_pair("code_challenge_method", "S256");
        query.append_pair("state", &handoff.state);
        if config.send_resource {
            query.append_pair("resource", &resource);
        }
        if !scopes.is_empty() {
            let joined = scopes.join(" ");
            query.append_pair("scope", &joined);
        }
        for param in &config.extra_auth_params {
            query.append_pair(&param.key, &param.value);
        }
    }

    Ok(BrokerHandoffSession {
        provider: provider.to_owned(),
        broker_origin: origin,
        handoff_id: handoff.handoff_id,
        state: handoff.state,
        poll_token: handoff.poll_token,
        code_verifier: verifier,
        redirect_uri: config.redirect_uri,
        resource,
        client_id: config.client_id,
        issuer: config.issuer,
        iss_parameter_supported: config.iss_parameter_supported,
        send_resource: config.send_resource,
        expires_at_unix: now_unix().saturating_add(handoff.expires_in),
        auth_url: auth_url.to_string(),
        mode,
    })
}

/// Polls the OAuth broker once for completion of a mobile/web handoff session.
pub async fn poll_brokered_handoff(
    http: &Client,
    session: &BrokerHandoffSession,
    signer: Option<&dyn HostApiSigner>,
) -> Result<HandoffPollOutcome, String> {
    if now_unix() >= session.expires_at_unix {
        return Ok(HandoffPollOutcome::Expired);
    }
    let poll_url = validate_endpoint_url(&format!(
        "{}/v1/oauth/broker/{}/handoff/{}/poll",
        session.broker_origin, session.provider, session.handoff_id
    ))?;
    let body = serde_json::to_vec(&json!({ "pollToken": session.poll_token }))
        .map_err(|error| error.to_string())?;
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    attach_broker_auth(&mut headers, signer, &Method::POST, &poll_url, &body)?;
    let (_, mut response) =
        send_pinned(http, Method::POST, &poll_url, &headers, &[], Some(body)).await?;
    let status = response.status();
    const MAX_POLL_BODY_BYTES: usize = 64 * 1024;
    if let Some(cl) = response.content_length() {
        if cl > MAX_POLL_BODY_BYTES as u64 {
            return Err(format!(
                "OAuth broker poll response exceeds maximum size ({cl} > {MAX_POLL_BODY_BYTES} bytes)"
            ));
        }
    }
    let mut buf = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| format!("failed reading OAuth broker poll response: {error}"))?
    {
        if buf.len().saturating_add(chunk.len()) > MAX_POLL_BODY_BYTES {
            return Err(format!(
                "OAuth broker poll response exceeds maximum size (>{MAX_POLL_BODY_BYTES} bytes)"
            ));
        }
        buf.extend_from_slice(&chunk);
    }
    let text = String::from_utf8_lossy(&buf).into_owned();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(HandoffPollOutcome::Expired);
    }
    if !status.is_success() {
        if let Ok(err_json) = serde_json::from_str::<Value>(&text) {
            if let Some(msg) = err_json
                .get("error")
                .and_then(|e| e.get("message"))
                .and_then(Value::as_str)
            {
                return Err(msg.to_owned());
            }
        }
        return Err(format!(
            "OAuth broker poll returned HTTP {status}: {}",
            short_body(&text)
        ));
    }
    let polled: BrokerHandoffPollResponse = serde_json::from_str::<Value>(&text)
        .and_then(serde_json::from_value)
        .map_err(|error| format!("invalid OAuth broker poll response: {error}"))?;
    match polled.status.as_str() {
        "pending" => Ok(HandoffPollOutcome::Pending),
        "ready" => {
            let code = polled
                .code
                .filter(|c| !c.is_empty())
                .ok_or_else(|| "OAuth broker handoff ready response missing code".to_owned())?;
            Ok(HandoffPollOutcome::Ready {
                code,
                iss: polled.iss,
            })
        }
        "error" => Ok(HandoffPollOutcome::Error {
            error: polled.error.unwrap_or_else(|| "oauth_failed".to_owned()),
            error_description: polled.error_description,
        }),
        other => Err(format!("unexpected OAuth broker poll status `{other}`")),
    }
}

/// Validates callback issuer (when supported) and exchanges a handoff authorization code with PKCE.
pub async fn exchange_brokered_handoff_code(
    http: &Client,
    session: &BrokerHandoffSession,
    code: &str,
    iss: Option<&str>,
    signer: Option<&dyn HostApiSigner>,
) -> Result<TokenBundle, String> {
    if session.iss_parameter_supported {
        if let Some(expected_issuer) = session.issuer.as_deref() {
            match iss {
                Some(actual) if issuer_matches(expected_issuer, actual) => {}
                Some(actual) => {
                    return Err(format!(
                        "OAuth callback issuer mismatch: expected {expected_issuer}, got {actual}"
                    ));
                }
                None => {
                    return Err("OAuth callback omitted required `iss` parameter".to_owned());
                }
            }
        }
    }
    let exchange_url = validate_endpoint_url(&format!(
        "{}/v1/oauth/broker/{}/exchange",
        session.broker_origin, session.provider
    ))?;
    let mut payload = serde_json::Map::new();
    payload.insert("code".into(), json!(code));
    payload.insert("codeVerifier".into(), json!(session.code_verifier));
    payload.insert("redirectUri".into(), json!(session.redirect_uri));
    if session.send_resource {
        payload.insert("resource".into(), json!(session.resource));
    }
    let body = serde_json::to_vec(&payload).map_err(|error| error.to_string())?;
    let tokens: BrokerTokensResponse =
        fetch_broker_json(http, Method::POST, &exchange_url, Some(body), signer).await?;
    let expires_at_unix = tokens
        .expires_in
        .map(|secs| now_unix().saturating_add(secs));
    Ok(TokenBundle {
        access_token: tokens.access_token,
        refresh_token: tokens.refresh_token,
        expires_at_unix,
        scope: tokens.scope,
        token_endpoint: None,
        revocation_endpoint: None,
        client_id: Some(session.client_id.clone()),
        client_secret: None,
        resource: session.send_resource.then(|| session.resource.clone()),
        issuer: session.issuer.clone(),
        broker_provider: Some(session.provider.clone()),
        broker_origin: Some(session.broker_origin.clone()),
        mode: TokenMode::OAuth,
    })
}

/// Runs a broker-assisted mobile/web OAuth flow over a `StreamSink` without opening any local
/// loopback listener.
#[allow(clippy::too_many_arguments)]
pub async fn run_brokered_handoff_oauth(
    http: &Client,
    server_name: &str,
    provider: &str,
    mcp_url: &Url,
    preset_scopes: &[&str],
    extra_scopes: Option<&str>,
    mode: HandoffMode,
    signer: Option<&dyn HostApiSigner>,
    sink: &StreamSink,
) -> Result<TokenBundle, String> {
    let session = start_brokered_handoff(
        http,
        provider,
        mcp_url,
        preset_scopes,
        extra_scopes,
        mode,
        signer,
    )
    .await?;

    if sink
        .send(json!({
            "url": session.auth_url,
            "mode": mode.as_str(),
            "handoffId": session.handoff_id,
            "expiresAtUnix": session.expires_at_unix,
        }))
        .is_err()
    {
        return Err("sign-in was cancelled".into());
    }

    let deadline = tokio::time::Instant::now() + SIGN_IN_TIMEOUT;
    loop {
        if tokio::time::Instant::now() >= deadline {
            return Err(format!("{server_name} sign-in timed out"));
        }
        match poll_brokered_handoff(http, &session, signer).await? {
            HandoffPollOutcome::Pending => {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            HandoffPollOutcome::Ready { code, iss } => {
                return exchange_brokered_handoff_code(
                    http,
                    &session,
                    &code,
                    iss.as_deref(),
                    signer,
                )
                .await;
            }
            HandoffPollOutcome::Error {
                error,
                error_description,
            } => {
                let detail = error_description
                    .as_deref()
                    .filter(|d| !d.is_empty())
                    .map(|d| format!("{error}: {d}"))
                    .unwrap_or(error);
                return Err(format!("{server_name} OAuth failed ({detail})"));
            }
            HandoffPollOutcome::Expired => {
                return Err(format!(
                    "{server_name} sign-in session expired; start sign-in again"
                ));
            }
        }
    }
}

/// Extracts OAuth callback parameters from either a full callback URL (`callbackUrl`) or direct
/// JSON fields (`code`, `state`, `iss`, `error`, `errorDescription`).
pub fn parse_direct_callback_params(params: &Value) -> Result<DirectCallbackParams, String> {
    if let Some(raw_url) = params
        .get("callbackUrl")
        .or_else(|| params.get("target"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if raw_url.len() > 8192 {
            return Err("callback URL is too long".into());
        }
        let parsed = Url::parse(raw_url)
            .or_else(|_| Url::parse(&format!("https://callback.local{raw_url}")))
            .map_err(|error| format!("invalid OAuth callback URL: {error}"))?;
        let mut out = DirectCallbackParams {
            code: None,
            state: None,
            iss: None,
            error: None,
            error_description: None,
        };
        for (k, v) in parsed.query_pairs() {
            let val = v.trim();
            if val.is_empty() {
                continue;
            }
            match k.as_ref() {
                "code" => out.code = Some(val.to_owned()),
                "state" => out.state = Some(val.to_owned()),
                "iss" => out.iss = Some(val.to_owned()),
                "error" => out.error = Some(val.to_owned()),
                "error_description" => out.error_description = Some(val.to_owned()),
                _ => {}
            }
        }
        return Ok(out);
    }

    let get = |key: &str| {
        params
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    Ok(DirectCallbackParams {
        code: get("code"),
        state: get("state"),
        iss: get("iss"),
        error: get("error"),
        error_description: get("errorDescription").or_else(|| get("error_description")),
    })
}

async fn resolve_client_identity(
    http: &Client,
    auth_server: &AuthServerMetadata,
    byo: Option<&ByoClient>,
    redirect_uri: &str,
) -> Result<(String, Option<String>), String> {
    if let Some(byo) = byo.filter(|c| !c.client_id.trim().is_empty()) {
        return Ok((byo.client_id.trim().to_owned(), byo.client_secret.clone()));
    }
    if auth_server.client_id_metadata_document_supported == Some(true) {
        return Ok((CIMD_CLIENT_ID.to_owned(), None));
    }
    if let Some(reg_endpoint) = &auth_server.registration_endpoint {
        let reg_url = validate_endpoint_url(reg_endpoint)?;
        let body = serde_json::to_vec(&json!({
            "client_name": "Sikemux",
            "client_uri": "https://sikemux.com",
            "redirect_uris": [redirect_uri],
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none",
            "application_type": "native"
        }))
        .map_err(|error| error.to_string())?;
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        let (_, response) =
            send_pinned(http, Method::POST, &reg_url, &headers, &[], Some(body)).await?;
        if !response.status().is_success() {
            let status = response.status();
            let text = response.text().await.unwrap_or_default();
            return Err(format!(
                "OAuth Dynamic Client Registration failed (HTTP {status}): {}",
                short_body(&text)
            ));
        }
        let dcr: DcrResponse = response
            .json()
            .await
            .map_err(|error| format!("invalid DCR response: {error}"))?;
        return Ok((dcr.client_id, dcr.client_secret));
    }
    Err("this server supports neither OAuth Client ID Metadata Document (CIMD) nor Dynamic Client Registration; sign in with a Bearer token instead".into())
}

pub async fn refresh_tokens(
    http: &Client,
    current: &TokenBundle,
    signer: Option<&dyn HostApiSigner>,
) -> Result<TokenBundle, String> {
    refresh_tokens_with_secret(http, current, signer, None).await
}

pub async fn refresh_tokens_with_secret(
    http: &Client,
    current: &TokenBundle,
    signer: Option<&dyn HostApiSigner>,
    fallback_client_secret: Option<&str>,
) -> Result<TokenBundle, String> {
    let refresh_token = current
        .refresh_token
        .as_deref()
        .filter(|t| !t.is_empty())
        .ok_or_else(|| "no refresh token available; sign in again".to_owned())?;
    if let Some(provider) = current.broker_provider.as_deref() {
        let origin = current
            .broker_origin
            .clone()
            .unwrap_or_else(|| broker_origin(signer));
        let refresh_url =
            validate_endpoint_url(&format!("{origin}/v1/oauth/broker/{provider}/refresh"))?;
        let mut payload = serde_json::Map::new();
        payload.insert("refreshToken".into(), json!(refresh_token));
        if let Some(resource) = &current.resource {
            payload.insert("resource".into(), json!(resource));
        }
        if provider.eq_ignore_ascii_case("microsoft") {
            if let Some(scope) = current
                .scope
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let has_offline = scope
                    .split_whitespace()
                    .any(|token| token.eq_ignore_ascii_case("offline_access"));
                let forwarded = if has_offline {
                    scope.to_owned()
                } else {
                    format!("offline_access {scope}")
                };
                payload.insert("scope".into(), json!(forwarded));
            }
        }
        let body = serde_json::to_vec(&payload).map_err(|error| error.to_string())?;
        let refreshed: BrokerTokensResponse =
            fetch_broker_json(http, Method::POST, &refresh_url, Some(body), signer).await?;
        let mut next = current.clone();
        next.access_token = refreshed.access_token;
        if let Some(new_refresh) = refreshed.refresh_token.filter(|t| !t.is_empty()) {
            next.refresh_token = Some(new_refresh);
        }
        next.expires_at_unix = refreshed
            .expires_in
            .map(|secs| now_unix().saturating_add(secs));
        if let Some(scope) = refreshed.scope {
            next.scope = Some(scope);
        }
        return Ok(next);
    }
    let token_endpoint = current
        .token_endpoint
        .as_deref()
        .ok_or_else(|| "missing token endpoint for refresh; sign in again".to_owned())?;
    let token_url = validate_endpoint_url(token_endpoint)?;
    let form = build_refresh_form(current, refresh_token, fallback_client_secret);
    let refreshed = exchange_token_form(http, &token_url, &form).await?;
    let mut next = current.clone();
    next.access_token = refreshed.access_token;
    if let Some(new_refresh) = refreshed.refresh_token.filter(|t| !t.is_empty()) {
        next.refresh_token = Some(new_refresh);
    }
    if next.client_secret.is_none() {
        if let Some(secret) = fallback_client_secret
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            next.client_secret = Some(secret.to_owned());
        }
    }
    if is_google_token_endpoint(token_endpoint) {
        next.resource = None;
    }
    next.expires_at_unix = refreshed
        .expires_in
        .map(|secs| now_unix().saturating_add(secs));
    if let Some(scope) = refreshed.scope {
        next.scope = Some(scope);
    }
    Ok(next)
}

pub async fn revoke_tokens(
    http: &Client,
    bundle: &TokenBundle,
    signer: Option<&dyn HostApiSigner>,
) {
    let mut tokens_to_revoke = Vec::new();
    if let Some(refresh) = bundle.refresh_token.as_deref().filter(|t| !t.is_empty()) {
        tokens_to_revoke.push(("refresh_token", refresh));
    }
    if !bundle.access_token.is_empty() {
        tokens_to_revoke.push(("access_token", bundle.access_token.as_str()));
    }
    if let Some(provider) = bundle.broker_provider.as_deref() {
        let origin = bundle
            .broker_origin
            .clone()
            .unwrap_or_else(|| broker_origin(signer));
        let Ok(url) = validate_endpoint_url(&format!("{origin}/v1/oauth/broker/{provider}/revoke"))
        else {
            return;
        };
        for (hint, token) in tokens_to_revoke {
            let Ok(body) = serde_json::to_vec(&json!({
                "token": token,
                "tokenTypeHint": hint,
            })) else {
                continue;
            };
            let mut headers = HeaderMap::new();
            headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
            headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
            if attach_broker_auth(&mut headers, signer, &Method::POST, &url, &body).is_err() {
                return;
            }
            let _ = send_pinned(http, Method::POST, &url, &headers, &[], Some(body)).await;
        }
        return;
    }
    let Some(endpoint) = bundle.revocation_endpoint.as_deref() else {
        return;
    };
    let Ok(url) = validate_endpoint_url(endpoint) else {
        return;
    };
    for (hint, token) in tokens_to_revoke {
        let mut form = vec![
            ("token", token.to_owned()),
            ("token_type_hint", hint.to_owned()),
        ];
        if let Some(client_id) = &bundle.client_id {
            form.push(("client_id", client_id.clone()));
        }
        if let Some(client_secret) = &bundle.client_secret {
            form.push(("client_secret", client_secret.clone()));
        }
        let encoded = form_encode(&form);
        let mut headers = HeaderMap::new();
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
        let _ = send_pinned(
            http,
            Method::POST,
            &url,
            &headers,
            &[],
            Some(encoded.into_bytes()),
        )
        .await;
    }
}

fn attach_broker_auth(
    headers: &mut HeaderMap,
    signer: Option<&dyn HostApiSigner>,
    method: &Method,
    url: &Url,
    body: &[u8],
) -> Result<(), String> {
    let signer = signer.ok_or_else(|| {
        "Sign in to your Sikemux account to use this OAuth integration.".to_owned()
    })?;
    let signed_origin = signer.api_origin().ok_or_else(|| {
        "Sign in to your Sikemux account to use this OAuth integration.".to_owned()
    })?;
    if origin_url(url) != signed_origin.trim_end_matches('/') {
        return Err(format!(
            "Refusing to send Sikemux host credentials to OAuth broker origin {} (signed in to {})",
            origin_url(url),
            signed_origin.trim_end_matches('/')
        ));
    }
    let mut path = url.path().to_owned();
    if let Some(query) = url.query() {
        path.push('?');
        path.push_str(query);
    }
    let (authorization, body_sha256) = signer
        .sign(method.as_str(), &path, body)
        .map_err(|error| format!("Could not sign OAuth broker request: {error}"))?;
    let auth_value = HeaderValue::from_str(&authorization)
        .map_err(|error| format!("invalid OAuth broker authorization header: {error}"))?;
    headers.insert(AUTHORIZATION, auth_value);
    if !body.is_empty() {
        let sha_value = HeaderValue::from_str(&body_sha256)
            .map_err(|error| format!("invalid OAuth broker body digest header: {error}"))?;
        headers.insert(HeaderName::from_static("x-body-sha256"), sha_value);
    }
    Ok(())
}

async fn fetch_broker_json<T: serde::de::DeserializeOwned>(
    http: &Client,
    method: Method,
    url: &Url,
    body: Option<Vec<u8>>,
    signer: Option<&dyn HostApiSigner>,
) -> Result<T, String> {
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
    if body.is_some() {
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    }
    attach_broker_auth(
        &mut headers,
        signer,
        &method,
        url,
        body.as_deref().unwrap_or(&[]),
    )?;
    let (_, response) = send_pinned(http, method, url, &headers, &[], body).await?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
        if let Ok(err_json) = serde_json::from_str::<Value>(&text) {
            if let Some(msg) = err_json
                .get("error")
                .and_then(|e| e.get("message"))
                .and_then(Value::as_str)
            {
                return Err(msg.to_owned());
            }
        }
        return Err(format!(
            "OAuth broker returned HTTP {status}: {}",
            short_body(&text)
        ));
    }
    serde_json::from_str::<Value>(&text)
        .and_then(serde_json::from_value::<T>)
        .map_err(|error| format!("invalid OAuth broker response: {error}"))
}

async fn exchange_token_form(
    http: &Client,
    token_url: &Url,
    form: &[(&str, String)],
) -> Result<TokenResponse, String> {
    let encoded = form_encode(form);
    let mut headers = HeaderMap::new();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/x-www-form-urlencoded"),
    );
    headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
    let (_, response) = send_pinned(
        http,
        Method::POST,
        token_url,
        &headers,
        &[],
        Some(encoded.into_bytes()),
    )
    .await?;
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        if let Ok(err_json) = serde_json::from_str::<Value>(&body) {
            if let Some(desc) = err_json
                .get("error_description")
                .or_else(|| err_json.get("error"))
                .and_then(Value::as_str)
            {
                return Err(format!("OAuth token error ({status}): {desc}"));
            }
        }
        return Err(format!(
            "OAuth token endpoint returned HTTP {status}: {}",
            short_body(&body)
        ));
    }
    serde_json::from_str::<Value>(&body)
        .and_then(serde_json::from_value::<TokenResponse>)
        .map_err(|error| format!("invalid OAuth token response: {error}"))
}

fn form_encode(pairs: &[(&str, String)]) -> String {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        serializer.append_pair(k, v);
    }
    serializer.finish()
}

fn canonical_resource_uri(url: &Url) -> String {
    let mut canonical = url.clone();
    canonical.set_fragment(None);
    canonical.set_query(None);
    canonical.to_string()
}

fn origin_url(url: &Url) -> String {
    let mut origin = format!("{}://{}", url.scheme(), url.host_str().unwrap_or_default());
    if let Some(port) = url.port() {
        origin.push(':');
        origin.push_str(&port.to_string());
    }
    origin
}

fn random_urlsafe(bytes: usize) -> Result<String, String> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf)
        .map_err(|error| format!("failed to generate random bytes: {error}"))?;
    Ok(URL_SAFE_NO_PAD.encode(buf))
}

fn pkce_s256(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn short_body(body: &str) -> String {
    body.trim().chars().take(200).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rfc9728_www_authenticate_header() {
        let header = r#"Bearer realm="mcp", resource_metadata="https://mcp.notion.com/.well-known/oauth-protected-resource", scope="read write", error="insufficient_scope""#;
        let parsed = parse_www_authenticate(header);
        assert_eq!(
            parsed.resource_metadata.as_deref(),
            Some("https://mcp.notion.com/.well-known/oauth-protected-resource")
        );
        assert_eq!(parsed.scope.as_deref(), Some("read write"));
        assert_eq!(parsed.error.as_deref(), Some("insufficient_scope"));
    }

    #[test]
    fn forgives_trailing_slash_only_issuer_difference() {
        assert!(issuer_matches(
            "https://auth.notion.com",
            "https://auth.notion.com/"
        ));
        assert!(!issuer_matches(
            "https://auth.notion.com",
            "https://evil.example.com"
        ));
    }

    #[test]
    fn pkce_s256_matches_rfc7636_vector() {
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            pkce_s256(verifier),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn broker_auth_attaches_signed_host_header_and_blocks_origin_mismatch() {
        struct FakeSigner(&'static str);
        impl HostApiSigner for FakeSigner {
            fn api_origin(&self) -> Option<String> {
                Some(self.0.to_owned())
            }
            fn sign(
                &self,
                method: &str,
                path: &str,
                body: &[u8],
            ) -> Result<(String, String), String> {
                let sha = hex::encode(Sha256::digest(body));
                Ok((format!("SikemuxHost key.123.{method}:{path}:{sha}"), sha))
            }
        }

        let signer = FakeSigner("https://api.sikemux.com");
        let url = Url::parse("https://api.sikemux.com/v1/oauth/broker/figma/exchange").unwrap();
        let mut headers = HeaderMap::new();
        attach_broker_auth(&mut headers, Some(&signer), &Method::POST, &url, b"{}").unwrap();
        assert!(headers
            .get(AUTHORIZATION)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("SikemuxHost key.123.POST:/v1/oauth/broker/figma/exchange:"));
        assert!(headers.contains_key("x-body-sha256"));

        let evil = Url::parse("https://evil.example/v1/oauth/broker/figma/exchange").unwrap();
        let mut evil_headers = HeaderMap::new();
        let err = attach_broker_auth(
            &mut evil_headers,
            Some(&signer),
            &Method::POST,
            &evil,
            b"{}",
        )
        .unwrap_err();
        assert!(err.contains("Refusing to send Sikemux host credentials"));
        assert!(!evil_headers.contains_key(AUTHORIZATION));

        let mut no_signer_headers = HeaderMap::new();
        assert!(attach_broker_auth(&mut no_signer_headers, None, &Method::GET, &url, b"").is_err());
    }

    #[test]
    fn google_oauth_authorize_and_token_forms_omit_resource_and_offline_access() {
        let mcp_url = Url::parse("https://gmailmcp.googleapis.com/mcp/v1").unwrap();
        let preset_scopes = [
            "https://www.googleapis.com/auth/gmail.readonly",
            "https://www.googleapis.com/auth/gmail.compose",
            "https://www.googleapis.com/auth/userinfo.email",
        ];
        let discovery = google_fallback_discovery(&mcp_url, &preset_scopes);
        assert!(is_google_oauth(
            &discovery.auth_server.authorization_endpoint,
            Some("google")
        ));
        assert!(is_google_oauth(
            &discovery.auth_server.authorization_endpoint,
            None
        ));

        let scopes = resolve_oauth_scopes(&discovery, true, true, &preset_scopes, None);
        assert!(!scopes.iter().any(|s| s == "offline_access"));
        assert!(scopes
            .iter()
            .any(|s| s == "https://www.googleapis.com/auth/gmail.readonly"));

        let auth_url = build_authorize_url(
            &discovery,
            "byo-google-client-id",
            "http://127.0.0.1:43210/oauth/mcp/callback",
            "pkce-challenge",
            "state-123",
            &scopes,
            true,
        )
        .unwrap();
        let params: std::collections::HashMap<String, String> = auth_url
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert_eq!(
            params.get("access_type").map(String::as_str),
            Some("offline")
        );
        assert_eq!(params.get("prompt").map(String::as_str), Some("consent"));
        assert_eq!(
            params.get("include_granted_scopes").map(String::as_str),
            Some("true")
        );
        assert!(!params.contains_key("resource"));

        let exchange = build_token_exchange_form(
            "auth-code",
            "http://127.0.0.1:43210/oauth/mcp/callback",
            "byo-google-client-id",
            Some("byo-google-client-secret"),
            "pkce-verifier",
            &discovery.resource,
            true,
        );
        assert!(exchange
            .iter()
            .any(|(k, v)| *k == "client_secret" && v == "byo-google-client-secret"));
        assert!(!exchange.iter().any(|(k, _)| *k == "resource"));

        let bundle = TokenBundle {
            access_token: "old-access".into(),
            refresh_token: Some("refresh-tok".into()),
            expires_at_unix: Some(1),
            scope: None,
            token_endpoint: Some("https://oauth2.googleapis.com/token".into()),
            revocation_endpoint: Some("https://oauth2.googleapis.com/revoke".into()),
            client_id: Some("byo-google-client-id".into()),
            client_secret: None,
            resource: Some("https://gmailmcp.googleapis.com/mcp/v1".into()),
            issuer: Some("https://accounts.google.com".into()),
            broker_provider: None,
            broker_origin: None,
            mode: TokenMode::OAuth,
        };
        let refresh_form =
            build_refresh_form(&bundle, "refresh-tok", Some("byo-google-client-secret"));
        assert!(refresh_form
            .iter()
            .any(|(k, v)| *k == "client_secret" && v == "byo-google-client-secret"));
        assert!(!refresh_form.iter().any(|(k, _)| *k == "resource"));
    }

    #[test]
    fn non_google_rfc8707_oauth_preserves_resource_and_offline_access() {
        let discovery = Discovery {
            resource: "https://mcp.notion.com/mcp".into(),
            auth_server: AuthServerMetadata {
                issuer: "https://auth.notion.com".into(),
                authorization_endpoint: "https://auth.notion.com/authorize".into(),
                token_endpoint: "https://auth.notion.com/token".into(),
                registration_endpoint: None,
                revocation_endpoint: None,
                scopes_supported: vec!["read".into(), "offline_access".into()],
                code_challenge_methods_supported: vec!["S256".into()],
                client_id_metadata_document_supported: Some(true),
                authorization_response_iss_parameter_supported: Some(true),
            },
            suggested_scopes: vec!["read".into()],
        };
        assert!(!is_google_oauth(
            &discovery.auth_server.authorization_endpoint,
            None
        ));

        let scopes = resolve_oauth_scopes(&discovery, false, true, &[], None);
        assert!(scopes.iter().any(|s| s == "offline_access"));
        assert!(scopes.iter().any(|s| s == "read"));

        let auth_url = build_authorize_url(
            &discovery,
            "notion-client",
            "http://127.0.0.1:43210/oauth/mcp/callback",
            "pkce-challenge",
            "state-456",
            &scopes,
            false,
        )
        .unwrap();
        let params: std::collections::HashMap<String, String> = auth_url
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert_eq!(
            params.get("resource").map(String::as_str),
            Some("https://mcp.notion.com/mcp")
        );
        assert!(!params.contains_key("access_type"));
        assert!(!params.contains_key("prompt"));
        assert!(!params.contains_key("include_granted_scopes"));

        let exchange = build_token_exchange_form(
            "auth-code",
            "http://127.0.0.1:43210/oauth/mcp/callback",
            "notion-client",
            None,
            "pkce-verifier",
            &discovery.resource,
            false,
        );
        assert!(exchange
            .iter()
            .any(|(k, v)| *k == "resource" && v == "https://mcp.notion.com/mcp"));

        let bundle = TokenBundle {
            access_token: "old-access".into(),
            refresh_token: Some("refresh-tok".into()),
            expires_at_unix: Some(1),
            scope: None,
            token_endpoint: Some("https://auth.notion.com/token".into()),
            revocation_endpoint: None,
            client_id: Some("notion-client".into()),
            client_secret: None,
            resource: Some("https://mcp.notion.com/mcp".into()),
            issuer: Some("https://auth.notion.com".into()),
            broker_provider: None,
            broker_origin: None,
            mode: TokenMode::OAuth,
        };
        let refresh_form = build_refresh_form(&bundle, "refresh-tok", None);
        assert!(refresh_form
            .iter()
            .any(|(k, v)| *k == "resource" && v == "https://mcp.notion.com/mcp"));
    }

    #[test]
    fn byo_client_secret_round_trips_in_keychain() {
        let server_id = format!("mcp.gmail:test_byo_{}", uuid::Uuid::new_v4().simple());
        assert_eq!(load_byo_client_secret(&server_id).unwrap(), None);
        save_byo_client_secret(&server_id, "secret-value-123").unwrap();
        assert_eq!(
            load_byo_client_secret(&server_id).unwrap().as_deref(),
            Some("secret-value-123")
        );
        delete_byo_client_secret(&server_id).unwrap();
        assert_eq!(load_byo_client_secret(&server_id).unwrap(), None);
    }
}
