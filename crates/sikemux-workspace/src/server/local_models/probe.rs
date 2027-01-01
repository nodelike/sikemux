//! Bounded, deduplicated loopback-only probing for well-known local inference ports
//! (`11434`, `1234`, `8080`, `8000`, `11435`) and drop-in manifest reachability checks.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::OnceLock;
use std::time::Duration;

use reqwest::Client;
use serde::Deserialize;
use sikemux_view::model_providers::{
    AnthropicApi, AnthropicAuth, Kind, LocalRunnerMeta, LocalTelemetrySnapshot,
};
use tokio::net::TcpStream;

use crate::launch::providers::{DiscoveredModelFacts, Provider};

use super::manifest::{is_loopback_host, HostPort, LoadedManifest, TelemetryKind};
use super::telemetry;

pub const TCP_CONNECT_TIMEOUT: Duration = Duration::from_millis(150);
pub const HTTP_READ_TIMEOUT: Duration = Duration::from_millis(1500);

/// Well-known localhost default ports probed at most once per unique `(host, port)`:
/// - `11434`: Ollama
/// - `1234`: LM Studio
/// - `8080`: llama.cpp (`llama-server`) / `mlx-lm`
/// - `8000`: oMLX / vLLM / `mlx-lm`
/// - `11435`: oMLX
pub const WELL_KNOWN_PORTS: &[u16] = &[11434, 1234, 8080, 8000, 11435];

fn loopback_client() -> Result<&'static Client, String> {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    crate::http::shared(&CLIENT, || {
        crate::http::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(TCP_CONNECT_TIMEOUT)
            .timeout(HTTP_READ_TIMEOUT)
    })
    .map_err(|error| format!("no loopback probe client: {error}"))
}

fn manifest_client() -> Result<&'static Client, String> {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    crate::http::shared(&CLIENT, || {
        crate::http::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(HTTP_READ_TIMEOUT)
    })
    .map_err(|error| format!("no manifest probe client: {error}"))
}

fn client_for_url(url: &str) -> Result<&'static Client, String> {
    let loopback = url::Url::parse(url)
        .ok()
        .and_then(|parsed| parsed.host_str().map(is_loopback_host))
        .unwrap_or(false);
    if loopback {
        loopback_client()
    } else {
        manifest_client()
    }
}

pub fn origin_of(raw: &str) -> Option<String> {
    let parsed = url::Url::parse(raw).ok()?;
    Some(parsed.origin().ascii_serialization())
}

async fn tcp_connect_addr(addr: SocketAddr) -> bool {
    matches!(
        tokio::time::timeout(TCP_CONNECT_TIMEOUT, TcpStream::connect(addr)).await,
        Ok(Ok(_))
    )
}

/// Connects strictly to loopback (`127.0.0.1` then `[::1]`) within `TCP_CONNECT_TIMEOUT`.
async fn connect_loopback_port(port: u16) -> Option<SocketAddr> {
    let v4 = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    if tcp_connect_addr(v4).await {
        return Some(v4);
    }
    let v6 = SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port);
    if tcp_connect_addr(v6).await {
        return Some(v6);
    }
    None
}

async fn tcp_reachable_url_if_loopback(raw: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return true;
    };
    if !is_loopback_host(host) {
        return true;
    }
    let Some(port) = parsed.port_or_known_default() else {
        return false;
    };
    connect_loopback_port(port).await.is_some()
}

#[derive(Deserialize)]
struct OpenAiModelsResponse {
    #[serde(default)]
    data: Vec<OpenAiModelEntry>,
}

#[derive(Deserialize)]
struct OpenAiModelEntry {
    id: String,
    #[serde(default)]
    owned_by: Option<String>,
}

struct ModelsProbe {
    status: reqwest::StatusCode,
    server_header: Option<String>,
    models: Vec<String>,
    owned_by: Vec<String>,
}

async fn fetch_openai_models(base_url: &str, auth_token: Option<&str>) -> Option<ModelsProbe> {
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let mut request = client_for_url(&url)
        .ok()?
        .get(&url)
        .timeout(HTTP_READ_TIMEOUT);
    if let Some(token) = auth_token {
        request = request.bearer_auth(token);
    }
    let response = request.send().await.ok()?;
    let status = response.status();
    let server_header = response
        .headers()
        .get(reqwest::header::SERVER)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    if !status.is_success() {
        return Some(ModelsProbe {
            status,
            server_header,
            models: Vec::new(),
            owned_by: Vec::new(),
        });
    }
    let parsed: OpenAiModelsResponse = sikemux_base::json::response_json(response).await.ok()?;
    let mut models = Vec::with_capacity(parsed.data.len());
    let mut owned_by = Vec::new();
    for entry in parsed.data {
        let id = entry
            .id
            .strip_prefix("models/")
            .unwrap_or(&entry.id)
            .to_owned();
        if !id.trim().is_empty() && !models.contains(&id) {
            models.push(id);
        }
        if let Some(owner) = entry.owned_by {
            owned_by.push(owner);
        }
    }
    Some(ModelsProbe {
        status,
        server_header,
        models,
        owned_by,
    })
}

async fn endpoint_returns_json(url: &str) -> bool {
    let Ok(client) = client_for_url(url) else {
        return false;
    };
    let Ok(response) = client.get(url).timeout(HTTP_READ_TIMEOUT).send().await else {
        return false;
    };
    response.status().is_success() && response.json::<serde_json::Value>().await.is_ok()
}

pub struct DiscoveredRunner {
    pub provider: Provider,
    pub auth_token: Option<String>,
    pub models: Vec<String>,
    pub model_facts: BTreeMap<String, DiscoveredModelFacts>,
    pub meta: LocalRunnerMeta,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AutoKind {
    Ollama,
    LmStudio,
    LlamaServer,
    Omlx,
    MlxLm,
    Vllm,
}

impl AutoKind {
    fn id(self) -> &'static str {
        match self {
            Self::Ollama => "ollama",
            Self::LmStudio => "lmstudio",
            Self::LlamaServer => "llama-server",
            Self::Omlx => "omlx",
            Self::MlxLm => "mlx-lm",
            Self::Vllm => "vllm",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Ollama => "Ollama",
            Self::LmStudio => "LM Studio",
            Self::LlamaServer => "llama.cpp",
            Self::Omlx => "oMLX",
            Self::MlxLm => "mlx-lm",
            Self::Vllm => "vLLM",
        }
    }

    fn sign_up_url(self) -> &'static str {
        match self {
            Self::Ollama => "https://ollama.com/download",
            Self::LmStudio => "https://lmstudio.ai/download",
            Self::LlamaServer => "https://github.com/ggml-org/llama.cpp",
            Self::Omlx => "https://github.com/jundot/omlx",
            Self::MlxLm => "https://github.com/ml-explore/mlx-lm",
            Self::Vllm => "https://docs.vllm.ai",
        }
    }

    fn supports_responses(self) -> bool {
        matches!(self, Self::Ollama | Self::LmStudio | Self::Omlx)
    }

    fn anthropic_url(self, origin: &str) -> Option<AnthropicApi> {
        match self {
            Self::Ollama | Self::LmStudio | Self::Omlx => Some(AnthropicApi {
                url: origin.to_owned(),
                auth: AnthropicAuth::Bearer,
            }),
            Self::LlamaServer | Self::MlxLm | Self::Vllm => None,
        }
    }
}

async fn identify_port(
    port: u16,
    origin: &str,
    probe: &ModelsProbe,
) -> (AutoKind, Option<LocalTelemetrySnapshot>) {
    let server = probe
        .server_header
        .as_deref()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let owners: Vec<String> = probe
        .owned_by
        .iter()
        .map(|owner| owner.to_ascii_lowercase())
        .collect();
    let first_model = probe.models.first().map(String::as_str);

    match port {
        11434 => {
            let snap =
                telemetry::fetch(TelemetryKind::OllamaPs, origin, None, None, first_model).await;
            (AutoKind::Ollama, snap)
        }
        1234 => {
            let snap =
                telemetry::fetch(TelemetryKind::Lmstudio, origin, None, None, first_model).await;
            (AutoKind::LmStudio, snap)
        }
        11435 => (AutoKind::Omlx, None),
        8080 => {
            if server.contains("llama.cpp") || server.contains("llamacpp") {
                let snap =
                    telemetry::fetch(TelemetryKind::LlamaSlots, origin, None, None, first_model)
                        .await;
                return (AutoKind::LlamaServer, snap);
            }
            if let Some(snap) =
                telemetry::fetch(TelemetryKind::LlamaSlots, origin, None, None, first_model).await
            {
                return (AutoKind::LlamaServer, Some(snap));
            }
            (AutoKind::MlxLm, None)
        }
        8000 => {
            if server.contains("llama.cpp") || server.contains("llamacpp") {
                let snap =
                    telemetry::fetch(TelemetryKind::LlamaSlots, origin, None, None, first_model)
                        .await;
                return (AutoKind::LlamaServer, snap);
            }
            if server.contains("omlx") || owners.iter().any(|owner| owner.contains("omlx")) {
                return (AutoKind::Omlx, None);
            }
            if owners.iter().any(|owner| owner.contains("vllm"))
                || endpoint_returns_json(&format!("{origin}/version")).await
            {
                return (AutoKind::Vllm, None);
            }
            if owners.iter().any(|owner| owner.contains("mlx")) {
                return (AutoKind::MlxLm, None);
            }
            (AutoKind::Omlx, None)
        }
        _ => (AutoKind::Omlx, None),
    }
}

fn auto_provider(kind: AutoKind, origin: &str) -> Provider {
    Provider {
        id: kind.id().to_owned(),
        label: kind.label().to_owned(),
        kind: Kind::Local,
        sign_up_url: kind.sign_up_url().to_owned(),
        key: None,
        openai: format!("{origin}/v1"),
        responses: kind.supports_responses(),
        anthropic: kind.anthropic_url(origin),
        gemini: None,
        models_dev: None,
        model: None,
        agent_models: BTreeMap::new(),
        custom: false,
        org: None,
    }
}

/// Probes a single well-known loopback port strictly on `127.0.0.1` / `[::1]`.
pub async fn probe_loopback_port(port: u16) -> Option<DiscoveredRunner> {
    let addr = connect_loopback_port(port).await?;
    let origin = format!("http://{addr}");
    let openai = format!("{origin}/v1");
    let models_probe = fetch_openai_models(&openai, None).await?;
    if !models_probe.status.is_success() {
        return None;
    }
    let (kind, telemetry) = identify_port(port, &origin, &models_probe).await;
    let provider = auto_provider(kind, &origin);
    let meta = LocalRunnerMeta {
        source: "auto".to_owned(),
        runner: Some(kind.id().to_owned()),
        allow_remote_peers: None,
        max_concurrent_requests: None,
        memory_budget_bytes: None,
        telemetry,
    };
    Some(DiscoveredRunner {
        provider,
        auth_token: None,
        models: models_probe.models,
        model_facts: BTreeMap::new(),
        meta,
    })
}

/// Probes every unclaimed well-known loopback port in parallel, at most once per port.
pub async fn probe_loopback_ports(
    ports: &[u16],
    claimed: &BTreeSet<HostPort>,
) -> Vec<DiscoveredRunner> {
    let unique_ports: BTreeSet<u16> = ports
        .iter()
        .copied()
        .filter(|&port| !claimed.contains(&HostPort::loopback(port)))
        .collect();
    let tasks: Vec<_> = unique_ports
        .into_iter()
        .map(|port| {
            sikemux_base::runtime::spawn_task_value(async move {
                (port, probe_loopback_port(port).await)
            })
        })
        .collect();
    let mut results = Vec::new();
    let mut used_ids = BTreeSet::new();
    for task in tasks {
        let Ok((port, Some(mut runner))) = task.await else {
            continue;
        };
        if !used_ids.insert(runner.provider.id.clone()) {
            runner.provider.id = format!("{}-{port}", runner.provider.id);
            runner.provider.label = format!("{} ({port})", runner.provider.label);
            used_ids.insert(runner.provider.id.clone());
        }
        results.push(runner);
    }
    results
}

/// Probes a validated `local-models.d` manifest for reachability, dynamic `/v1/models`, and telemetry.
pub async fn probe_manifest(loaded: LoadedManifest) -> Option<DiscoveredRunner> {
    if !loaded.alive {
        return None;
    }
    let auth_token = loaded.resolve_auth_token();
    let provider = loaded.to_provider();
    if !tcp_reachable_url_if_loopback(&provider.openai).await {
        return None;
    }
    let origin = origin_of(&provider.openai).unwrap_or_else(|| provider.openai.clone());
    let first_declared = loaded.manifest.models.first().map(|model| model.id.clone());
    let telemetry_cfg = loaded.manifest.telemetry.clone();
    let (models_probe, telemetry_snap) = tokio::join!(
        fetch_openai_models(&provider.openai, auth_token.as_deref()),
        async {
            let cfg = telemetry_cfg.as_ref()?;
            telemetry::fetch(
                cfg.kind,
                &origin,
                cfg.url.as_deref(),
                auth_token.as_deref(),
                first_declared.as_deref(),
            )
            .await
        }
    );

    if let Some(snap) = &telemetry_snap {
        if !snap.ready {
            return None;
        }
    }

    let mut models = Vec::new();
    let reachable_http = models_probe
        .as_ref()
        .is_some_and(|probe| !probe.status.is_server_error());
    if let Some(probe) = models_probe {
        if probe.status.is_success() {
            models = probe.models;
        }
    }

    if models.is_empty() {
        let telemetry_ready = telemetry_snap.as_ref().is_some_and(|snap| snap.ready);
        if !reachable_http && !telemetry_ready {
            return None;
        }
        for model in &loaded.manifest.models {
            if !models.contains(&model.id) {
                models.push(model.id.clone());
            }
        }
        if let Some(snap) = &telemetry_snap {
            for model in &snap.loaded_models {
                if !models.contains(&model.id) {
                    models.push(model.id.clone());
                }
            }
        }
    } else {
        for model in &loaded.manifest.models {
            if !models.contains(&model.id) {
                models.push(model.id.clone());
            }
        }
    }

    let limits = loaded.manifest.limits.as_ref();
    let meta = LocalRunnerMeta {
        source: loaded.manifest.source.clone(),
        runner: None,
        allow_remote_peers: limits.and_then(|limits| limits.allow_remote_peers),
        max_concurrent_requests: limits.and_then(|limits| limits.max_concurrent_requests),
        memory_budget_bytes: limits.and_then(|limits| limits.memory_budget_bytes),
        telemetry: telemetry_snap,
    };

    Some(DiscoveredRunner {
        provider,
        auth_token,
        models,
        model_facts: loaded.model_facts(),
        meta,
    })
}

/// Bounded probe for a user-added custom `Kind::Local` provider.
pub async fn probe_custom_local(provider: &Provider) -> Option<Vec<String>> {
    if !tcp_reachable_url_if_loopback(&provider.openai).await {
        return None;
    }
    let probe = fetch_openai_models(&provider.openai, None).await?;
    probe.status.is_success().then_some(probe.models)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn manifest_port_claim_suppresses_auto_probe_without_connecting() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind loopback");
        let port = listener.local_addr().expect("local addr").port();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = hits.clone();
        let accept_task = tokio::spawn(async move {
            if listener.accept().await.is_ok() {
                hits_clone.fetch_add(1, Ordering::SeqCst);
            }
        });

        let claimed = BTreeSet::from([HostPort::loopback(port)]);
        let suppressed = probe_loopback_ports(&[port, port], &claimed).await;
        assert!(
            suppressed.is_empty(),
            "manifest claiming (loopback, port) must suppress auto-probe"
        );
        accept_task.abort();
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "claimed port must never be TCP-probed"
        );
    }

    #[test]
    fn loopback_host_check_accepts_only_loopback_addresses() {
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("localhost"));
        assert!(is_loopback_host("::1"));
        assert!(is_loopback_host("[::1]"));
        assert!(!is_loopback_host("192.168.1.50"));
        assert!(!is_loopback_host("api.openai.com"));
    }

    #[test]
    fn omlx_exposes_native_anthropic_and_responses_capabilities() {
        assert!(AutoKind::Omlx.supports_responses());
        let anthropic = AutoKind::Omlx
            .anthropic_url("http://127.0.0.1:8000")
            .expect("omlx anthropic url");
        assert_eq!(anthropic.url, "http://127.0.0.1:8000");
        assert!(matches!(anthropic.auth, AnthropicAuth::Bearer));
        for other in [AutoKind::LlamaServer, AutoKind::MlxLm, AutoKind::Vllm] {
            assert!(!other.supports_responses());
            assert!(other.anthropic_url("http://127.0.0.1:8000").is_none());
        }
    }

    #[test]
    fn omlx_provider_routes_claude_and_codex_via_model_proxy() {
        use std::collections::HashMap;

        use crate::launch::providers::{
            LocalDiscoveryUpdate, Providers, MODEL_PROXY_SLOT, MODEL_TOKEN_SLOT,
        };

        let model = "Huihui-Qwen4-35B-A3B-abliterated-oQ3e-mtp";
        let expected_origin = "http://127.0.0.1:8000";
        let provider = auto_provider(AutoKind::Omlx, expected_origin);

        assert_eq!(provider.id, "omlx");
        assert_eq!(provider.openai, format!("{expected_origin}/v1"));
        assert!(provider.responses);
        let anthropic = provider.anthropic.as_ref().expect("omlx anthropic api");
        assert_eq!(anthropic.url, expected_origin);
        assert!(matches!(anthropic.auth, AnthropicAuth::Bearer));
        assert!(provider.routes("claude"));
        assert!(provider.routes("codex"));
        assert_eq!(provider.speaks(), vec!["chat", "responses", "anthropic"]);

        let dir = tempfile::tempdir().expect("tempdir");
        let store = Providers::new(dir.path());
        store.apply_local_discovery(LocalDiscoveryUpdate {
            providers: vec![Arc::new(provider)],
            keys: HashMap::new(),
            models: BTreeMap::from([("omlx".to_owned(), vec![model.to_owned()])]),
            model_facts: BTreeMap::new(),
        });

        let claude = store
            .wiring("claude", Some("omlx"), Some(model))
            .expect("claude wiring for omlx");
        assert_eq!(
            claude.env.get("ANTHROPIC_BASE_URL").map(String::as_str),
            Some(format!("{MODEL_PROXY_SLOT}/omlx/anthropic").as_str())
        );
        assert_eq!(
            claude.env.get("ANTHROPIC_AUTH_TOKEN").map(String::as_str),
            Some(MODEL_TOKEN_SLOT)
        );
        assert_eq!(
            claude.env.get("ANTHROPIC_API_KEY").map(String::as_str),
            Some("")
        );
        for tier in ["FABLE", "OPUS", "SONNET", "HAIKU"] {
            assert_eq!(
                claude
                    .env
                    .get(&format!("ANTHROPIC_DEFAULT_{tier}_MODEL"))
                    .map(String::as_str),
                Some(model)
            );
        }

        let codex = store
            .wiring("codex", Some("omlx"), Some(model))
            .expect("codex wiring for omlx");
        assert_eq!(
            codex.env.get("SIKEMUX_MODEL_TOKEN").map(String::as_str),
            Some(MODEL_TOKEN_SLOT)
        );
        assert!(codex.args.contains(&format!(
            "model_providers.omlx.base_url=\"{MODEL_PROXY_SLOT}/omlx/openai\""
        )));
        assert!(codex
            .args
            .contains(&"model_providers.omlx.env_key=\"SIKEMUX_MODEL_TOKEN\"".to_owned()));
        assert!(codex.args.contains(&"model_provider=\"omlx\"".to_owned()));
        assert!(codex.args.contains(&format!("model=\"{model}\"")));
    }

    #[tokio::test]
    async fn identify_port_8000_prefers_omlx_owner_over_vllm_version_probe() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind loopback");
        let port = listener.local_addr().expect("local addr").port();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = hits.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                hits_clone.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                let body = r#"{"version":"0.1"}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });

        let probe = ModelsProbe {
            status: reqwest::StatusCode::OK,
            server_header: None,
            models: vec!["qwen".to_owned()],
            owned_by: vec!["omlx".to_owned()],
        };
        let (kind, _) = identify_port(8000, &format!("http://127.0.0.1:{port}"), &probe).await;
        task.abort();
        assert!(kind == AutoKind::Omlx);
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }
}
