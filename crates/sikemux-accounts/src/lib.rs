//! What the core shares with the accounts server at api.sikemux.com. The types
//! in [`protocol`], [`share`], [`host`], [`hooks`], [`vault`] and [`orgvault`] are generated from `server/protocol/schema`.

pub mod ask_inbox;
pub mod auth_config;
pub mod discovery;
#[allow(clippy::large_enum_variant)]
pub mod hooks;
pub mod host;
pub mod live;
pub mod org_id;
pub mod orgvault;
pub mod peer;
pub mod share;
pub mod shed;
pub mod socket;
pub mod triggers;
pub mod vault;
pub mod work_ledger;

pub mod protocol;

pub use org_id::{CanonicalOrgId, RawOrgId};
pub use sikemux_client::accounts::config::{
    canonical_origin, OrgRef, ServerId, ServerIdError, CLOUD_API_ORIGIN, CLOUD_SERVER_ID,
};
pub use tokio_rustls::rustls::ClientConfig as TlsClientConfig;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, RwLock};

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use tokio_rustls::rustls;
use tokio_rustls::rustls::pki_types::CertificateDer;

const EXTRA_CA_ENV_PRIMARY: &str = "SIKEMUX_EXTRA_CA_CERTS";
const EXTRA_CA_ENV_FALLBACK: &str = "SIKEMUX_CA_CERT";

#[derive(Default)]
struct RuntimeServerConfig {
    api_base: Option<String>,
    app_base: Option<String>,
    extra_ca_certs: Option<PathBuf>,
}

static RUNTIME_CONFIG: LazyLock<RwLock<RuntimeServerConfig>> =
    LazyLock::new(|| RwLock::new(RuntimeServerConfig::default()));
static TLS_GENERATION: AtomicU64 = AtomicU64::new(1);

fn bump_tls_generation() {
    TLS_GENERATION.fetch_add(1, Ordering::AcqRel);
}

pub(crate) fn tls_generation() -> u64 {
    TLS_GENERATION.load(Ordering::Acquire)
}

impl From<sikemux_wire::protocol::BuildChannel> for protocol::Channel {
    fn from(build: sikemux_wire::protocol::BuildChannel) -> Self {
        match build {
            sikemux_wire::protocol::BuildChannel::Dev => Self::Dev,
            sikemux_wire::protocol::BuildChannel::Nightly => Self::Nightly,
            sikemux_wire::protocol::BuildChannel::Stable => Self::Stable,
        }
    }
}

/// The name the accounts server gives `feature`, which clients are sent.
pub fn feature_name(feature: protocol::PlanFeature) -> String {
    serde_json::to_value(feature)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// The orgs the signed-in account holds a seat in, each with its own role there and whether the
/// org's Team plan is paid. None while signed out or before the account has said.
pub fn orgs(
    account: Option<&sikemux_view::device::AccountInfo>,
) -> &[sikemux_view::device::AccountOrg] {
    account.map_or(&[], |account| &account.orgs)
}

/// The orgs this host shows its person: all but those of an account whose Team preview stays shut
/// on the releases this host follows.
pub fn shown_orgs(
    account: Option<&sikemux_view::device::AccountInfo>,
) -> impl Iterator<Item = &sikemux_view::device::AccountOrg> {
    orgs(account).iter().filter(|org| !org.hidden)
}

/// Default web app origin when no env var or server discovery overrides it.
pub fn default_app_base() -> &'static str {
    if cfg!(debug_assertions) {
        "http://localhost:5173"
    } else {
        "https://app.sikemux.com"
    }
}

/// Default accounts API origin when no env var or persisted server URL overrides it.
pub fn default_api_base() -> &'static str {
    if cfg!(debug_assertions) {
        "http://127.0.0.1:4000"
    } else {
        "https://api.sikemux.com"
    }
}

/// Custom API URL pinned via `SIKEMUX_API_URL` (works in both debug and release builds).
pub fn env_api_base() -> Option<String> {
    let raw = std::env::var(sikemux_process::vars::API_URL).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    match auth_config::validate_api_url(trimmed) {
        Ok(valid) => Some(valid),
        Err(error) => {
            eprintln!("sikemux accounts: ignoring invalid SIKEMUX_API_URL: {error}");
            None
        }
    }
}

/// Custom enterprise CA bundle path pinned via `SIKEMUX_EXTRA_CA_CERTS` (or `SIKEMUX_CA_CERT`).
pub fn env_extra_ca_certs() -> Option<PathBuf> {
    [EXTRA_CA_ENV_PRIMARY, EXTRA_CA_ENV_FALLBACK]
        .into_iter()
        .find_map(|key| {
            std::env::var(key)
                .ok()
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        })
}

/// Sets or clears the runtime persisted API base URL (used unless `SIKEMUX_API_URL` overrides it).
pub fn set_runtime_api_base(url: Option<String>) -> Result<(), String> {
    let normalized = url
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(auth_config::validate_api_url)
        .transpose()?;
    if let Ok(mut config) = RUNTIME_CONFIG.write() {
        config.api_base = normalized;
    }
    Ok(())
}

/// Sets or clears the runtime discovered web app origin (from `GET /v1/auth/config`).
pub fn set_runtime_app_base(url: Option<String>) {
    let normalized = url
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .and_then(|value| auth_config::validate_api_url(value).ok());
    if let Ok(mut config) = RUNTIME_CONFIG.write() {
        config.app_base = normalized;
    }
}

/// Active extra CA bundle path (`SIKEMUX_EXTRA_CA_CERTS` env var takes precedence over runtime config).
pub fn extra_ca_certs_path() -> Option<PathBuf> {
    env_extra_ca_certs().or_else(|| {
        RUNTIME_CONFIG
            .read()
            .ok()
            .and_then(|config| config.extra_ca_certs.clone())
    })
}

/// Validates and sets (or clears) the runtime extra CA PEM bundle path, triggering TLS reload.
pub fn set_runtime_extra_ca_certs(path: Option<PathBuf>) -> Result<(), String> {
    let path = path.filter(|p| !p.as_os_str().is_empty());
    if let Some(ref pem_path) = path {
        validate_ca_bundle_file(pem_path)?;
    }
    if let Ok(mut config) = RUNTIME_CONFIG.write() {
        config.extra_ca_certs = path;
    }
    bump_tls_generation();
    Ok(())
}

/// Validates that `path` is readable and contains at least one valid PEM X.509 certificate.
pub fn validate_ca_bundle_file(path: &Path) -> Result<usize, String> {
    let bytes = std::fs::read(path).map_err(|error| {
        format!(
            "Could not read CA certificate file {}: {error}",
            path.display()
        )
    })?;
    let certs = parse_pem_certificates(&bytes)?;
    let _ = build_tls_config(Some(&bytes))?;
    Ok(certs.len())
}

/// Extracts DER-encoded certificates from a PEM bundle (`-----BEGIN CERTIFICATE-----`).
pub fn parse_pem_certificates(pem: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    let text = std::str::from_utf8(pem)
        .map_err(|_| "CA certificate bundle must be UTF-8 PEM text.".to_owned())?;
    let mut certs = Vec::new();
    let mut inside = false;
    let mut current = String::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed == "-----BEGIN CERTIFICATE-----" {
            inside = true;
            current.clear();
            continue;
        }
        if trimmed == "-----END CERTIFICATE-----" {
            if inside {
                let der = BASE64_STANDARD
                    .decode(current.as_bytes())
                    .map_err(|error| format!("Invalid base64 in PEM certificate: {error}"))?;
                certs.push(der);
                current.clear();
                inside = false;
            }
            continue;
        }
        if inside {
            current.push_str(trimmed);
        }
    }
    if certs.is_empty() {
        return Err("No PEM CERTIFICATE blocks found in CA bundle.".to_owned());
    }
    Ok(certs)
}

/// Builds a rustls client config trusting the OS platform verifier roots plus any extra enterprise
/// PEM CA certificates. Never disables certificate verification.
pub fn build_tls_config(extra_pem: Option<&[u8]>) -> Result<Arc<rustls::ClientConfig>, String> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = if let Some(pem) = extra_pem {
        let certs: Vec<CertificateDer<'static>> = parse_pem_certificates(pem)?
            .into_iter()
            .map(CertificateDer::from)
            .collect();
        if certs.is_empty() {
            return Err("No valid X.509 certificates loaded from CA bundle.".to_owned());
        }
        rustls_platform_verifier::Verifier::new_with_extra_roots(certs, provider.clone())
            .map_err(|error| format!("Invalid X.509 certificate in CA bundle: {error}"))?
    } else {
        rustls_platform_verifier::Verifier::new(provider.clone())
            .map_err(|error| format!("Could not initialize platform TLS verifier: {error}"))?
    };
    let builder = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|error| format!("Could not initialize TLS protocol versions: {error}"))?;
    Ok(Arc::new(
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(verifier))
            .with_no_client_auth(),
    ))
}

struct CachedTlsConfig {
    generation: u64,
    config: Arc<rustls::ClientConfig>,
}

/// Active rustls client config for the accounts server (automatically rebuilt when custom CA changes).
pub fn tls_config() -> Result<Arc<rustls::ClientConfig>, String> {
    static CACHE: LazyLock<Mutex<Option<CachedTlsConfig>>> = LazyLock::new(|| Mutex::new(None));
    let generation = tls_generation();
    if let Ok(guard) = CACHE.lock() {
        if let Some(cached) = guard.as_ref() {
            if cached.generation == generation {
                return Ok(cached.config.clone());
            }
        }
    }
    let extra_pem = match extra_ca_certs_path() {
        Some(path) => Some(std::fs::read(&path).map_err(|error| {
            format!(
                "Could not read enterprise CA bundle {}: {error}",
                path.display()
            )
        })?),
        None => None,
    };
    let config = build_tls_config(extra_pem.as_deref())?;
    if let Ok(mut guard) = CACHE.lock() {
        *guard = Some(CachedTlsConfig {
            generation,
            config: config.clone(),
        });
    }
    Ok(config)
}

/// Builds a per-server rustls client config trusting standard roots (or OS platform
/// roots when no extra PEM file is specified) plus an optional enterprise CA bundle
/// without mutating global runtime TLS state.
pub fn tls_config_for(extra_ca_certs: Option<&Path>) -> Result<Arc<rustls::ClientConfig>, String> {
    match extra_ca_certs.filter(|p| !p.as_os_str().is_empty()) {
        Some(path) => {
            let pem = std::fs::read(path).map_err(|error| {
                format!(
                    "Could not read enterprise CA bundle {}: {error}",
                    path.display()
                )
            })?;
            build_tls_config(Some(&pem))
        }
        None => match env_extra_ca_certs() {
            Some(path) => {
                let pem = std::fs::read(&path).map_err(|error| {
                    format!(
                        "Could not read enterprise CA bundle {}: {error}",
                        path.display()
                    )
                })?;
                build_tls_config(Some(&pem))
            }
            None => sikemux_client::accounts::tls_config()
                .ok_or_else(|| "Could not initialize platform TLS verifier.".to_owned())
                .or_else(|_| build_tls_config(None)),
        },
    }
}

/// Builds a per-server HTTP client with optional custom CA bundle and custom redirect policy.
pub fn client_for_with_redirect(
    extra_ca_certs: Option<&Path>,
    redirect: reqwest::redirect::Policy,
    timeout: std::time::Duration,
) -> Result<reqwest::Client, String> {
    let tls = tls_config_for(extra_ca_certs)?;
    sikemux_base::http::builder()
        .tls_backend_preconfigured((*tls).clone())
        .redirect(redirect)
        .timeout(timeout)
        .build()
        .map_err(|error| format!("this host cannot reach the accounts server: {error}"))
}

/// Builds a per-server HTTP client with optional custom CA bundle and default 20s timeout.
pub fn client_for(extra_ca_certs: Option<&Path>) -> Result<reqwest::Client, String> {
    let tls = tls_config_for(extra_ca_certs)?;
    sikemux_base::http::builder()
        .tls_backend_preconfigured((*tls).clone())
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|error| format!("this host cannot reach the accounts server: {error}"))
}

/// Where the web app is. A shared chat's link opens there, and it hands the
/// link on to the Mac or phone app when one is installed.
pub fn app_base() -> String {
    if let Ok(env) = std::env::var("SIKEMUX_APP_URL") {
        let trimmed = env.trim();
        if !trimmed.is_empty() {
            return trimmed.trim_end_matches('/').to_owned();
        }
    }
    if let Ok(config) = RUNTIME_CONFIG.read() {
        if let Some(app_base) = &config.app_base {
            return app_base.clone();
        }
    }
    default_app_base().to_owned()
}

/// One request a host makes to the accounts API as itself, signed in its
/// `Authorization: SikemuxHost <key>.<time>.<signature>` header.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostRequest {
    pub method: String,
    /// The path and query exactly as sent, such as `/v1/devices?role=client`.
    pub path: String,
    /// Unix seconds.
    pub time: u64,
    /// The lowercase hex SHA-256 of the body; an empty body hashes the empty string.
    pub body_sha256: String,
}

const HOST_REQUEST_METHODS: [&str; 5] = ["GET", "POST", "PUT", "PATCH", "DELETE"];
const HOST_REQUEST_PATH_PREFIXES: [&str; 2] = ["/v1/", "/ee/v1/"];
const MAX_HOST_REQUEST_PATH: usize = 2048;

fn is_dot_segment(segment: &str) -> bool {
    let lower = segment.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "." | ".." | "%2e" | "%2e%2e" | ".%2e" | "%2e."
    )
}

fn has_encoded_separator(path_only: &str) -> bool {
    path_only
        .as_bytes()
        .windows(3)
        .any(|w| matches!(w, [b'%', b'2', b'f' | b'F'] | [b'%', b'5', b'c' | b'C']))
}

fn is_accounts_api_path(path: &str) -> bool {
    if path.len() > MAX_HOST_REQUEST_PATH
        || !path
            .bytes()
            .all(|b| b.is_ascii_graphic() && b != b'|' && b != b'\\' && b != b'#')
    {
        return false;
    }
    let path_only = path.split_once('?').map_or(path, |(p, _)| p);
    let Some(rest) = HOST_REQUEST_PATH_PREFIXES
        .iter()
        .find_map(|prefix| path_only.strip_prefix(prefix))
    else {
        return false;
    };
    if rest.is_empty() || path_only.contains("//") || has_encoded_separator(path_only) {
        return false;
    }
    !rest.split('/').any(is_dot_segment)
}

impl HostRequest {
    pub fn message(&self) -> String {
        format!(
            "sikemux-host-request|{}|{}|{}|{}",
            self.method, self.path, self.time, self.body_sha256
        )
    }

    /// Accepts only an HTTP request to the API, so a request to sign one
    /// cannot make the core sign any other text.
    pub fn check(&self) -> Result<(), &'static str> {
        if !HOST_REQUEST_METHODS.contains(&self.method.as_str()) {
            return Err("the method is not one the accounts API takes");
        }
        if !is_accounts_api_path(&self.path) {
            return Err("the path is not an accounts API path");
        }
        let is_sha256 = self.body_sha256.len() == 64
            && self
                .body_sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if !is_sha256 {
            return Err("the body's hash is 64 lowercase hex characters");
        }
        Ok(())
    }
}

struct CachedHttpClient {
    generation: u64,
    client: reqwest::Client,
}

/// The client for the accounts server and the sign-in it relies on. A request waits up to
/// 20 seconds unless it sets its own deadline. Rebuilds automatically if the enterprise CA changes.
pub fn client() -> Result<reqwest::Client, String> {
    static CLIENT: LazyLock<Mutex<Option<CachedHttpClient>>> = LazyLock::new(|| Mutex::new(None));
    let generation = tls_generation();
    if let Ok(guard) = CLIENT.lock() {
        if let Some(cached) = guard.as_ref() {
            if cached.generation == generation {
                return Ok(cached.client.clone());
            }
        }
    }
    let tls = tls_config()?;
    let built = sikemux_base::http::builder()
        .tls_backend_preconfigured((*tls).clone())
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|error| format!("this host cannot reach the accounts server: {error}"))?;
    if let Ok(mut guard) = CLIENT.lock() {
        *guard = Some(CachedHttpClient {
            generation,
            client: built.clone(),
        });
    }
    Ok(built)
}

/// Where the accounts API is. Precedence: `SIKEMUX_API_URL` env var -> persisted custom server
/// URL -> built-in default (`https://api.sikemux.com` in release, `http://127.0.0.1:4000` in dev).
pub fn api_base() -> String {
    if let Some(env) = env_api_base() {
        return env;
    }
    if let Ok(config) = RUNTIME_CONFIG.read() {
        if let Some(api_base) = &config.api_base {
            return api_base.clone();
        }
    }
    default_api_base().to_owned()
}

#[cfg(test)]
type RoundTrip = serde_json::Result<serde_json::Value>;

#[cfg(test)]
fn through<T: serde::de::DeserializeOwned + serde::Serialize>(json: &str) -> RoundTrip {
    serde_json::to_value(serde_json::from_str::<T>(json)?)
}

/// Why the accounts server turned a request down, in words for the person.
pub async fn refusal(response: reqwest::Response) -> String {
    let status = response.status();
    match sikemux_base::json::response_json::<protocol::ApiError>(response).await {
        Ok(body) => format!("the account server refused: {}", body.error.message),
        Err(_) => format!("the account server answered {status}"),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    /// Every example in `server/protocol/fixtures-core` reads as its Rust type
    /// and writes back unchanged, as sikemux-wire checks the rest.
    #[test]
    fn core_fixtures_round_trip() -> Result<(), Box<dyn std::error::Error>> {
        let fixtures =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../server/protocol/fixtures-core");
        let mut checked = 0;
        for kind in std::fs::read_dir(&fixtures)? {
            let kind = kind?;
            let name = kind.file_name().to_string_lossy().into_owned();
            for example in std::fs::read_dir(kind.path())? {
                let path = example?.path();
                let json = std::fs::read_to_string(&path)?;
                let written = super::protocol::round_trip(&name, &json)
                    .or_else(|| super::share::round_trip(&name, &json))
                    .or_else(|| super::host::round_trip(&name, &json))
                    .or_else(|| super::hooks::round_trip(&name, &json))
                    .or_else(|| super::triggers::round_trip(&name, &json))
                    .or_else(|| super::vault::round_trip(&name, &json))
                    .or_else(|| super::orgvault::round_trip(&name, &json))
                    .or_else(|| super::work_ledger::round_trip(&name, &json))
                    .ok_or_else(|| format!("{name} has fixtures but no Rust type"))?
                    .map_err(|error| format!("{}: {error}", path.display()))?;
                let read: serde_json::Value = serde_json::from_str(&json)?;
                assert_eq!(
                    written,
                    read,
                    "{} changed on the way through Rust",
                    path.display()
                );
                checked += 1;
            }
        }
        assert!(checked > 0, "no fixtures under {}", fixtures.display());
        Ok(())
    }

    #[test]
    fn unknown_enum_values_still_read() -> serde_json::Result<()> {
        let code: super::protocol::ErrorCode = serde_json::from_str("\"added_later\"")?;
        assert_eq!(code, super::protocol::ErrorCode::Unknown);
        Ok(())
    }

    #[test]
    fn pem_parser_extracts_blocks_and_rejects_empty_or_invalid_input() {
        assert!(super::parse_pem_certificates(b"not a cert").is_err());
        assert!(super::parse_pem_certificates(
            b"-----BEGIN CERTIFICATE-----\n!!!invalid!!!\n-----END CERTIFICATE-----\n"
        )
        .is_err());
        let valid = b"-----BEGIN CERTIFICATE-----\nAQID\n-----END CERTIFICATE-----\n";
        let certs = super::parse_pem_certificates(valid).expect("parses valid PEM block");
        assert_eq!(certs, vec![vec![1, 2, 3]]);
    }

    #[test]
    fn tls_config_builds_with_default_roots_and_rejects_garbage_ca() {
        assert!(super::build_tls_config(None).is_ok());
        let bogus = b"-----BEGIN CERTIFICATE-----\nAQID\n-----END CERTIFICATE-----\n";
        assert!(super::build_tls_config(Some(bogus)).is_err());
    }

    #[test]
    fn runtime_api_base_overrides_default_and_resets_cleanly() {
        if super::env_api_base().is_some() {
            return;
        }
        let default = super::default_api_base().to_owned();
        super::set_runtime_api_base(Some("https://sikemux.internal.example/".to_owned()))
            .expect("set custom url");
        assert_eq!(super::api_base(), "https://sikemux.internal.example");
        super::set_runtime_api_base(None).expect("reset url");
        assert_eq!(super::api_base(), default);
    }

    #[test]
    fn host_request_allows_v1_and_ee_v1_and_rejects_unsafe_paths() {
        let request = |path: &str| super::HostRequest {
            method: "GET".to_owned(),
            path: path.to_owned(),
            time: 1_760_000_000,
            body_sha256: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
                .to_owned(),
        };

        for valid in [
            "/v1/devices?role=client",
            "/v1/vault/personal",
            "/ee/v1/orgs/org_123/catalog",
            "/ee/v1/orgs/org_123/projects/proj.1/git-token?scope=read",
            "/ee/v1/orgs/org_123/rbac/settings",
        ] {
            assert!(
                request(valid).check().is_ok(),
                "expected valid accounts path: {valid}"
            );
        }

        for invalid in [
            "",
            "/",
            "/v1",
            "/v1/",
            "/ee/v1",
            "/ee/v1/",
            "/ee/v2/orgs/org_123/catalog",
            "/admin/v1/devices",
            "https://api.sikemux.com/v1/devices",
            "https://api.sikemux.com/ee/v1/orgs/org_123/catalog",
            "//evil.example/v1/devices",
            "/v1//devices",
            "/ee/v1//orgs/org_123",
            "/v1/../admin",
            "/ee/v1/../../admin",
            "/ee/v1/orgs/org_123/..",
            "/ee/v1/orgs/./catalog",
            "/ee/v1/orgs/%2e%2e/admin",
            "/ee/v1/orgs/%2E%2E/admin",
            "/ee/v1/orgs/..%2fadmin",
            "/ee/v1/orgs/..%5Cadmin",
            "/ee/v1/orgs\\..\\admin",
            "/ee/v1/orgs/org_123#frag",
            "/ee/v1/orgs/org_123|smuggle",
            "/ee/v1/orgs/org 123",
        ] {
            assert_eq!(
                request(invalid).check(),
                Err("the path is not an accounts API path"),
                "expected rejected path: {invalid}"
            );
        }
    }
}
