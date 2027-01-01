//! Vendor-neutral `local-models.d/*.json` drop-in manifest loader and validator.
//!
//! External runners and fleet routers write atomic JSON manifests (`<name>.json.tmp`
//! renamed to `<name>.json`) into Sikemux's `local-models.d` directory. Sikemux loads
//! them safely without inline secrets, verifies optional PID liveness, and lets live
//! manifests suppress duplicate auto-probing on the same `(host, port)`.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;
use sikemux_view::model_providers::{
    AnthropicApi, AnthropicAuth, KeySpec, Kind, LocalModelBenchmarks, LocalModelCapabilities,
    ORG_ROUTE,
};

use crate::launch::providers::{catalogue, DiscoveredModelFacts, Provider, CUSTOM_KEY_ENV};

pub const SCHEMA_VERSION: u32 = 1;
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
const MAX_TOKEN_FILE_BYTES: u64 = 16 * 1024;
const MAX_ID_LEN: usize = 64;
const MAX_LABEL_LEN: usize = 128;

fn default_source() -> String {
    "manifest".to_owned()
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub schema_version: u32,
    pub id: String,
    pub label: String,
    #[serde(default = "default_source")]
    pub source: String,
    #[serde(default)]
    pub pid: Option<u32>,
    pub endpoints: ManifestEndpoints,
    #[serde(default)]
    pub auth: Option<ManifestAuth>,
    #[serde(default)]
    pub telemetry: Option<ManifestTelemetry>,
    #[serde(default)]
    pub limits: Option<ManifestLimits>,
    #[serde(default)]
    pub models: Vec<ManifestModel>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManifestEndpoints {
    pub openai: String,
    #[serde(default)]
    pub anthropic: Option<String>,
    #[serde(default)]
    pub responses: Option<String>,
}

/// Auth configuration for a manifest. Strictly forbids inline secrets via `deny_unknown_fields`.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManifestAuth {
    #[serde(default)]
    pub env_var: Option<String>,
    #[serde(default)]
    pub token_file: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TelemetryKind {
    #[default]
    None,
    LlamaSlots,
    OllamaPs,
    StatusJson,
    Lmstudio,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestTelemetry {
    #[serde(default)]
    pub kind: TelemetryKind,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub poll_seconds: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestLimits {
    #[serde(default)]
    pub max_concurrent_requests: Option<u32>,
    #[serde(default)]
    pub max_concurrent_by_tier: BTreeMap<String, u32>,
    #[serde(default)]
    pub memory_budget_bytes: Option<u64>,
    #[serde(default)]
    pub allow_remote_peers: Option<bool>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestModel {
    pub id: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub fingerprint: Option<String>,
    #[serde(default)]
    pub context_window: Option<u64>,
    #[serde(default)]
    pub max_output_tokens: Option<u64>,
    #[serde(default)]
    pub estimated_memory_bytes: Option<u64>,
    #[serde(default)]
    pub apis: Vec<String>,
    #[serde(default)]
    pub capabilities: LocalModelCapabilities,
    #[serde(default)]
    pub tiers: Vec<String>,
    #[serde(default)]
    pub benchmarks: Option<LocalModelBenchmarks>,
}

/// Canonical `(host, port)` key used to deduplicate drop-in manifests against auto-probes.
/// Loopback aliases (`localhost`, `127.0.0.1`, `::1`, `[::1]`) normalize to `"loopback"`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HostPort {
    pub host: String,
    pub port: u16,
}

impl HostPort {
    pub fn loopback(port: u16) -> Self {
        Self {
            host: "loopback".to_owned(),
            port,
        }
    }

    pub fn from_url(raw: &str) -> Option<Self> {
        let parsed = url::Url::parse(raw).ok()?;
        let host = parsed.host_str()?;
        let port = parsed.port_or_known_default()?;
        let normalized = if is_loopback_host(host) {
            "loopback".to_owned()
        } else {
            host.to_ascii_lowercase()
        };
        Some(Self {
            host: normalized,
            port,
        })
    }
}

pub fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']');
    if trimmed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    trimmed.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

#[derive(Clone, Debug)]
pub struct LoadedManifest {
    pub path: PathBuf,
    pub manifest: Manifest,
    pub alive: bool,
}

impl LoadedManifest {
    pub fn claimed_host_ports(&self) -> Vec<HostPort> {
        if !self.alive {
            return Vec::new();
        }
        let mut ports = Vec::new();
        for raw in [
            Some(self.manifest.endpoints.openai.as_str()),
            self.manifest.endpoints.anthropic.as_deref(),
            self.manifest.endpoints.responses.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            if let Some(hp) = HostPort::from_url(raw) {
                if !ports.contains(&hp) {
                    ports.push(hp);
                }
            }
        }
        ports
    }

    pub fn resolve_auth_token(&self) -> Option<String> {
        let auth = self.manifest.auth.as_ref()?;
        resolve_auth_token(auth)
    }

    pub fn to_provider(&self) -> Provider {
        let openai = self
            .manifest
            .endpoints
            .openai
            .trim()
            .trim_end_matches('/')
            .to_owned();
        let anthropic = self
            .manifest
            .endpoints
            .anthropic
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .map(|url| AnthropicApi {
                url: url.trim_end_matches('/').to_owned(),
                auth: AnthropicAuth::Bearer,
            });
        let responses = self
            .manifest
            .endpoints
            .responses
            .as_deref()
            .is_some_and(|url| !url.trim().is_empty())
            || self.manifest.models.iter().any(|model| {
                model
                    .apis
                    .iter()
                    .any(|api| api.eq_ignore_ascii_case("responses"))
            });
        let sign_up_url = url::Url::parse(&openai)
            .map(|url| url.origin().ascii_serialization())
            .unwrap_or_else(|_| openai.clone());
        let key = self.manifest.auth.as_ref().map(|_| KeySpec {
            env: vec![CUSTOM_KEY_ENV.to_owned()],
            check: format!("{openai}/models"),
        });
        Provider {
            id: self.manifest.id.clone(),
            label: self.manifest.label.clone(),
            kind: Kind::Local,
            sign_up_url,
            key,
            openai,
            responses,
            anthropic,
            gemini: None,
            models_dev: None,
            model: None,
            agent_models: BTreeMap::new(),
            custom: false,
            org: None,
        }
    }

    pub fn model_facts(&self) -> BTreeMap<String, DiscoveredModelFacts> {
        self.manifest
            .models
            .iter()
            .filter(|model| !model.id.trim().is_empty())
            .map(|model| {
                (
                    model.id.clone(),
                    DiscoveredModelFacts {
                        display_name: model.display_name.clone(),
                        fingerprint: model.fingerprint.clone(),
                        context_window: model.context_window,
                        max_output_tokens: model.max_output_tokens,
                        tools: model.capabilities.tools,
                        vision: model.capabilities.vision,
                        reasoning: model.capabilities.reasoning,
                    },
                )
            })
            .collect()
    }
}

/// Standard drop-in directories for `local-models.d/*.json`, ordered by precedence:
/// 1. `<data_dir>/local-models.d` (Sikemux app data/config dir on macOS/Linux/Windows)
/// 2. `<config_dir>/local-models.d` (XDG `~/.config/sikemux/local-models.d` on macOS/Linux)
pub fn manifest_dirs(data_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut push_unique = |path: PathBuf| {
        if !dirs.iter().any(|existing| existing == &path) {
            dirs.push(path);
        }
    };
    if let Some(dir) = data_dir {
        push_unique(dir.join("local-models.d"));
    }
    if let Some(config_dir) = sikemux_process::paths::config_dir() {
        push_unique(config_dir.join("local-models.d"));
    }
    #[cfg(not(windows))]
    if let Some(xdg) = sikemux_process::paths::env_path("XDG_CONFIG_HOME") {
        push_unique(xdg.join("sikemux").join("local-models.d"));
    }
    dirs
}

pub fn load_manifests(data_dir: Option<&Path>) -> Vec<LoadedManifest> {
    let dirs = manifest_dirs(data_dir);
    load_manifests_from_dirs(&dirs)
}

pub fn load_manifests_from_dirs(dirs: &[PathBuf]) -> Vec<LoadedManifest> {
    let mut loaded = Vec::new();
    let mut seen_ids = BTreeSet::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        let mut files: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| is_manifest_file(path))
            .collect();
        files.sort();
        for path in files {
            match parse_manifest_file(&path) {
                Ok(manifest) => {
                    if !seen_ids.insert(manifest.id.clone()) {
                        eprintln!(
                            "sikemux core: skipping duplicate local-models.d manifest '{}' at {}",
                            manifest.id,
                            path.display()
                        );
                        continue;
                    }
                    let alive = manifest.pid.is_none_or(sikemux_process::procs::is_alive);
                    loaded.push(LoadedManifest {
                        path,
                        manifest,
                        alive,
                    });
                }
                Err(error) => {
                    eprintln!(
                        "sikemux core: ignoring invalid local-models.d manifest {}: {error}",
                        path.display()
                    );
                }
            }
        }
    }
    loaded
}

fn is_manifest_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(OsStr::to_str) else {
        return false;
    };
    if name.starts_with('.') || name.ends_with(".tmp") || name.contains(".tmp.") {
        return false;
    }
    path.extension() == Some(OsStr::new("json")) && path.is_file()
}

pub fn parse_manifest_file(path: &Path) -> Result<Manifest, String> {
    let meta = std::fs::metadata(path).map_err(|error| format!("unreadable: {error}"))?;
    if meta.len() > MAX_MANIFEST_BYTES {
        return Err(format!("exceeds {MAX_MANIFEST_BYTES} bytes"));
    }
    let bytes = std::fs::read(path).map_err(|error| format!("read failed: {error}"))?;
    parse_manifest_bytes(&bytes)
}

pub fn parse_manifest_bytes(bytes: &[u8]) -> Result<Manifest, String> {
    let mut manifest: Manifest =
        sikemux_base::json::from_slice(bytes).map_err(|error| format!("invalid JSON: {error}"))?;
    validate_manifest(&mut manifest)?;
    Ok(manifest)
}

fn validate_manifest(manifest: &mut Manifest) -> Result<(), String> {
    if manifest.schema_version != SCHEMA_VERSION {
        return Err(format!(
            "unsupported schemaVersion {} (expected {SCHEMA_VERSION})",
            manifest.schema_version
        ));
    }
    manifest.id = manifest.id.trim().to_owned();
    if manifest.id.is_empty() || manifest.id.len() > MAX_ID_LEN {
        return Err("id must be 1..=64 characters".to_owned());
    }
    if manifest.id.starts_with(ORG_ROUTE) {
        return Err(format!("id must not start with '{ORG_ROUTE}'"));
    }
    if !manifest
        .id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("id may only contain ASCII letters, digits, '-' and '_'".to_owned());
    }
    if catalogue()
        .iter()
        .any(|provider| provider.id == manifest.id && provider.kind != Kind::Local)
    {
        return Err(format!(
            "id '{}' conflicts with a built-in cloud provider",
            manifest.id
        ));
    }
    manifest.label = manifest.label.trim().to_owned();
    if manifest.label.is_empty() || manifest.label.len() > MAX_LABEL_LEN {
        return Err("label must be 1..=128 characters".to_owned());
    }
    if manifest.source.trim().is_empty() {
        manifest.source = default_source();
    }
    validate_http_url(&manifest.endpoints.openai, "endpoints.openai")?;
    if let Some(anthropic) = manifest.endpoints.anthropic.as_deref() {
        if !anthropic.trim().is_empty() {
            validate_http_url(anthropic, "endpoints.anthropic")?;
        }
    }
    if let Some(responses) = manifest.endpoints.responses.as_deref() {
        if !responses.trim().is_empty() {
            validate_http_url(responses, "endpoints.responses")?;
        }
    }
    if let Some(auth) = &manifest.auth {
        validate_auth(auth)?;
    }
    if let Some(telemetry) = &manifest.telemetry {
        if telemetry.kind == TelemetryKind::StatusJson {
            let Some(url) = telemetry.url.as_deref() else {
                return Err(
                    "telemetry.url is required when telemetry.kind is 'status_json'".into(),
                );
            };
            validate_http_url(url, "telemetry.url")?;
        } else if let Some(url) = telemetry.url.as_deref() {
            if !url.trim().is_empty() {
                validate_http_url(url, "telemetry.url")?;
            }
        }
    }
    manifest.models.retain(|model| !model.id.trim().is_empty());
    Ok(())
}

fn validate_http_url(raw: &str, field: &str) -> Result<(), String> {
    let trimmed = raw.trim();
    let parsed =
        url::Url::parse(trimmed).map_err(|error| format!("{field} invalid URL: {error}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!("{field} must use http or https"));
    }
    if parsed.host_str().is_none() {
        return Err(format!("{field} must include a host"));
    }
    Ok(())
}

fn validate_auth(auth: &ManifestAuth) -> Result<(), String> {
    if auth.env_var.is_none() && auth.token_file.is_none() {
        return Err("auth must set envVar or tokenFile".to_owned());
    }
    if let Some(env_var) = auth.env_var.as_deref() {
        if !is_valid_env_var_name(env_var) {
            return Err(format!(
                "auth.envVar '{env_var}' is not a valid environment variable name (inline secrets are forbidden)"
            ));
        }
    }
    if let Some(token_file) = auth.token_file.as_deref() {
        if token_file.as_os_str().is_empty() {
            return Err("auth.tokenFile must not be empty".to_owned());
        }
        if token_file
            .components()
            .any(|component| matches!(component, Component::ParentDir))
        {
            return Err("auth.tokenFile must not contain '..'".to_owned());
        }
    }
    Ok(())
}

fn is_valid_env_var_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return false;
    }
    bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

pub fn resolve_auth_token(auth: &ManifestAuth) -> Option<String> {
    if let Some(env_var) = auth.env_var.as_deref() {
        if let Some(value) = std::env::var(env_var)
            .ok()
            .or_else(|| sikemux_process::user_environment::shell_var(env_var))
        {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    if let Some(token_file) = auth.token_file.as_deref() {
        return read_token_file(token_file);
    }
    None
}

fn read_token_file(path: &Path) -> Option<String> {
    let expanded = expand_tilde(path)?;
    let meta = std::fs::metadata(&expanded).ok()?;
    if !meta.is_file() || meta.len() > MAX_TOKEN_FILE_BYTES {
        return None;
    }
    let text = std::fs::read_to_string(&expanded).ok()?;
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn expand_tilde(path: &Path) -> Option<PathBuf> {
    let text = path.to_str()?;
    if let Some(rest) = text.strip_prefix("~/") {
        let home = std::env::var_os("HOME")?;
        return Some(PathBuf::from(home).join(rest));
    }
    Some(path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_schema_v1_manifest_and_extracts_loopback_claims() {
        let raw = r#"{
            "schemaVersion": 1,
            "id": "fleet-router",
            "label": "Local Fleet Router",
            "source": "managed",
            "endpoints": {
                "openai": "http://localhost:8000/v1",
                "anthropic": "http://127.0.0.1:8000",
                "responses": null
            },
            "telemetry": {
                "kind": "status_json",
                "url": "http://127.0.0.1:8000/v1/sikemux/status",
                "pollSeconds": 10
            },
            "limits": {
                "maxConcurrentRequests": 2,
                "maxConcurrentByTier": { "fast": 2, "deep": 1 },
                "memoryBudgetBytes": 21474836480,
                "allowRemotePeers": true
            },
            "models": [
                {
                    "id": "qwen3-coder-30b-a3b-4bit",
                    "displayName": "Qwen3 Coder 30B-A3B",
                    "fingerprint": "sha256:9f82c1a4",
                    "contextWindow": 65536,
                    "maxOutputTokens": 16384,
                    "estimatedMemoryBytes": 18253611008,
                    "apis": ["chat_completions", "anthropic_messages"],
                    "capabilities": {
                        "tools": true,
                        "vision": false,
                        "reasoning": true,
                        "promptCache": true
                    },
                    "tiers": ["fast", "verify", "deep"],
                    "benchmarks": {
                        "verifiedAt": "2026-12-22T18:00:00Z",
                        "toolCallPassRate": 0.96,
                        "tokensPerSec": 74.2,
                        "timeToFirstTokenMs": 280
                    }
                }
            ]
        }"#;
        let manifest = parse_manifest_bytes(raw.as_bytes()).expect("valid manifest");
        assert_eq!(manifest.id, "fleet-router");
        assert_eq!(manifest.models.len(), 1);
        let loaded = LoadedManifest {
            path: PathBuf::from("/tmp/fleet.json"),
            manifest,
            alive: true,
        };
        assert_eq!(loaded.claimed_host_ports(), vec![HostPort::loopback(8000)]);
        let provider = loaded.to_provider();
        assert_eq!(provider.kind, Kind::Local);
        assert!(provider.key.is_none());
        assert!(!provider.responses);
        assert_eq!(
            provider.anthropic.as_ref().map(|a| a.url.as_str()),
            Some("http://127.0.0.1:8000")
        );
    }

    #[test]
    fn strictly_rejects_inline_secrets_and_reads_token_file() {
        let inline_secret = r#"{
            "schemaVersion": 1,
            "id": "bad-secret",
            "label": "Bad Secret",
            "endpoints": { "openai": "http://127.0.0.1:8000/v1" },
            "auth": { "token": "sk-plaintext-secret" }
        }"#;
        assert!(parse_manifest_bytes(inline_secret.as_bytes()).is_err());

        let secret_in_env_var = r#"{
            "schemaVersion": 1,
            "id": "bad-env",
            "label": "Bad Env",
            "endpoints": { "openai": "http://127.0.0.1:8000/v1" },
            "auth": { "envVar": "sk-not-an-env-var" }
        }"#;
        assert!(parse_manifest_bytes(secret_in_env_var.as_bytes()).is_err());

        let dir = tempfile::tempdir().expect("tempdir");
        let token_path = dir.path().join("runner.token");
        std::fs::write(&token_path, "local-secret-token\n").expect("write token");
        let valid = serde_json::json!({
            "schemaVersion": 1,
            "id": "authed-local",
            "label": "Authed Local",
            "endpoints": { "openai": "http://127.0.0.1:8001/v1" },
            "auth": { "tokenFile": token_path }
        });
        let manifest =
            parse_manifest_bytes(valid.to_string().as_bytes()).expect("tokenFile manifest valid");
        let loaded = LoadedManifest {
            path: dir.path().join("authed.json"),
            manifest,
            alive: true,
        };
        assert_eq!(
            loaded.resolve_auth_token().as_deref(),
            Some("local-secret-token")
        );
        assert!(loaded.to_provider().key.is_some());
    }

    #[test]
    fn loads_multiple_dirs_dedupes_id_ignores_tmp_and_bad_json_and_checks_pid() {
        let dir1 = tempfile::tempdir().expect("dir1");
        let dir2 = tempfile::tempdir().expect("dir2");

        // Ignored temp file and invalid JSON
        std::fs::write(dir1.path().join("writer.json.tmp"), "{").expect("write tmp");
        std::fs::write(dir1.path().join("broken.json"), "not json").expect("write broken");
        std::fs::write(
            dir1.path().join("wrong-version.json"),
            r#"{"schemaVersion":2,"id":"v2","label":"V2","endpoints":{"openai":"http://127.0.0.1:9000/v1"}}"#,
        )
        .expect("write v2");

        // Primary manifest wins over dir2 duplicate id
        std::fs::write(
            dir1.path().join("a.json"),
            format!(
                r#"{{"schemaVersion":1,"id":"shared","label":"From Dir 1","pid":{},"endpoints":{{"openai":"http://127.0.0.1:8000/v1"}}}}"#,
                std::process::id()
            ),
        )
        .expect("write dir1 shared");
        std::fs::write(
            dir2.path().join("a.json"),
            r#"{"schemaVersion":1,"id":"shared","label":"From Dir 2","endpoints":{"openai":"http://127.0.0.1:8001/v1"}}"#,
        )
        .expect("write dir2 shared");

        // Dead PID manifest (u32::MAX / 999_999_999 cannot exist)
        std::fs::write(
            dir2.path().join("dead.json"),
            r#"{"schemaVersion":1,"id":"crashed","label":"Crashed","pid":999999999,"endpoints":{"openai":"http://127.0.0.1:8002/v1"}}"#,
        )
        .expect("write dead");

        let loaded =
            load_manifests_from_dirs(&[dir1.path().to_path_buf(), dir2.path().to_path_buf()]);
        assert_eq!(loaded.len(), 2);
        let shared = loaded
            .iter()
            .find(|m| m.manifest.id == "shared")
            .expect("shared");
        assert_eq!(shared.manifest.label, "From Dir 1");
        assert!(shared.alive);
        assert_eq!(shared.claimed_host_ports(), vec![HostPort::loopback(8000)]);

        let crashed = loaded
            .iter()
            .find(|m| m.manifest.id == "crashed")
            .expect("crashed");
        assert!(!crashed.alive);
        assert!(crashed.claimed_host_ports().is_empty());
    }
}
