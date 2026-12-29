//! Lightweight, bounded native telemetry adapters for local inference servers
//! (`ollama_ps`, `llama_slots`, `lmstudio`, and vendor-neutral `status_json`).

use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::time::Duration;

use reqwest::Client;
use serde::Deserialize;
use sikemux_view::model_providers::{LoadedModelTelemetry, LocalTelemetrySnapshot};

use super::manifest::{is_loopback_host, TelemetryKind};

pub const TELEMETRY_TIMEOUT: Duration = Duration::from_millis(1500);

fn loopback_client() -> Result<&'static Client, String> {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    crate::http::shared(&CLIENT, || {
        crate::http::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_millis(150))
            .timeout(TELEMETRY_TIMEOUT)
    })
    .map_err(|error| format!("no loopback telemetry client: {error}"))
}

fn general_client() -> Result<&'static Client, String> {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    crate::http::shared(&CLIENT, || {
        crate::http::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(TELEMETRY_TIMEOUT)
    })
    .map_err(|error| format!("no telemetry client: {error}"))
}

fn client_for_url(url: &str) -> Result<&'static Client, String> {
    let loopback = url::Url::parse(url)
        .ok()
        .and_then(|parsed| parsed.host_str().map(is_loopback_host))
        .unwrap_or(false);
    if loopback {
        loopback_client()
    } else {
        general_client()
    }
}

pub async fn fetch(
    kind: TelemetryKind,
    base_origin: &str,
    url_override: Option<&str>,
    auth_token: Option<&str>,
    fallback_model: Option<&str>,
) -> Option<LocalTelemetrySnapshot> {
    let url = match kind {
        TelemetryKind::None => return None,
        TelemetryKind::OllamaPs => url_override
            .filter(|url| !url.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{}/api/ps", base_origin.trim_end_matches('/'))),
        TelemetryKind::LlamaSlots => url_override
            .filter(|url| !url.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{}/slots", base_origin.trim_end_matches('/'))),
        TelemetryKind::Lmstudio => url_override
            .filter(|url| !url.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{}/api/v0/models", base_origin.trim_end_matches('/'))),
        TelemetryKind::StatusJson => url_override
            .filter(|url| !url.trim().is_empty())?
            .to_owned(),
    };
    let mut request = client_for_url(&url)
        .ok()?
        .get(&url)
        .timeout(TELEMETRY_TIMEOUT);
    if let Some(token) = auth_token {
        request = request.bearer_auth(token);
    }
    let response = request.send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let bytes = response.bytes().await.ok()?;
    match kind {
        TelemetryKind::None => None,
        TelemetryKind::OllamaPs => parse_ollama_ps(&bytes),
        TelemetryKind::LlamaSlots => parse_llama_slots(&bytes, fallback_model),
        TelemetryKind::Lmstudio => parse_lmstudio_models(&bytes),
        TelemetryKind::StatusJson => parse_status_json(&bytes),
    }
}

#[derive(Deserialize)]
struct OllamaPsResponse {
    #[serde(default)]
    models: Vec<OllamaPsModel>,
}

#[derive(Deserialize)]
struct OllamaPsModel {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    digest: Option<String>,
    #[serde(default)]
    size: Option<u64>,
    #[serde(default)]
    size_vram: Option<u64>,
}

pub fn parse_ollama_ps(bytes: &[u8]) -> Option<LocalTelemetrySnapshot> {
    let parsed: OllamaPsResponse = sikemux_base::json::from_slice(bytes).ok()?;
    let loaded_models = parsed
        .models
        .into_iter()
        .filter_map(|model| {
            let id = model.model.or(model.name)?;
            if id.trim().is_empty() {
                return None;
            }
            Some(LoadedModelTelemetry {
                id,
                fingerprint: model.digest,
                memory_bytes: model.size_vram.or(model.size),
                kv_cache_bytes: None,
                kv_cache_utilization: None,
                slots_total: None,
                slots_busy: None,
                queue_depth: None,
            })
        })
        .collect();
    Some(LocalTelemetrySnapshot {
        ready: true,
        loaded_models,
    })
}

#[derive(Deserialize)]
struct LlamaSlot {
    #[serde(default)]
    is_processing: bool,
    #[serde(default)]
    state: Option<i64>,
    #[serde(default)]
    model: Option<String>,
}

pub fn parse_llama_slots(
    bytes: &[u8],
    fallback_model: Option<&str>,
) -> Option<LocalTelemetrySnapshot> {
    let slots: Vec<LlamaSlot> = sikemux_base::json::from_slice(bytes).ok()?;
    if slots.is_empty() {
        return Some(LocalTelemetrySnapshot {
            ready: true,
            loaded_models: Vec::new(),
        });
    }
    let mut grouped: BTreeMap<String, (u32, u32)> = BTreeMap::new();
    for slot in slots {
        let model_id = slot
            .model
            .filter(|name| !name.trim().is_empty())
            .or_else(|| fallback_model.map(str::to_owned))
            .unwrap_or_else(|| "default".to_owned());
        let busy = slot.is_processing || slot.state.is_some_and(|state| state != 0);
        let counts = grouped.entry(model_id).or_insert((0, 0));
        counts.0 = counts.0.saturating_add(1);
        if busy {
            counts.1 = counts.1.saturating_add(1);
        }
    }
    let loaded_models = grouped
        .into_iter()
        .map(|(id, (total, busy))| LoadedModelTelemetry {
            id,
            fingerprint: None,
            memory_bytes: None,
            kv_cache_bytes: None,
            kv_cache_utilization: None,
            slots_total: Some(total),
            slots_busy: Some(busy),
            queue_depth: None,
        })
        .collect();
    Some(LocalTelemetrySnapshot {
        ready: true,
        loaded_models,
    })
}

#[derive(Deserialize)]
struct LmStudioModelsResponse {
    #[serde(default)]
    data: Vec<LmStudioModel>,
}

#[derive(Deserialize)]
struct LmStudioModel {
    id: String,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    quantization: Option<String>,
}

pub fn parse_lmstudio_models(bytes: &[u8]) -> Option<LocalTelemetrySnapshot> {
    let parsed: LmStudioModelsResponse = sikemux_base::json::from_slice(bytes).ok()?;
    let loaded_models = parsed
        .data
        .into_iter()
        .filter(|model| {
            model
                .state
                .as_deref()
                .is_some_and(|state| state.eq_ignore_ascii_case("loaded"))
        })
        .map(|model| LoadedModelTelemetry {
            id: model.id,
            fingerprint: model.quantization,
            memory_bytes: None,
            kv_cache_bytes: None,
            kv_cache_utilization: None,
            slots_total: None,
            slots_busy: None,
            queue_depth: None,
        })
        .collect();
    Some(LocalTelemetrySnapshot {
        ready: true,
        loaded_models,
    })
}

pub fn parse_status_json(bytes: &[u8]) -> Option<LocalTelemetrySnapshot> {
    sikemux_base::json::from_slice(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ollama_ps_llama_slots_lmstudio_and_status_json() {
        let ollama = parse_ollama_ps(
            br#"{
                "models": [
                    {
                        "name": "qwen3:14b",
                        "model": "qwen3:14b",
                        "digest": "sha256:abc123",
                        "size": 9000000000,
                        "size_vram": 8500000000
                    }
                ]
            }"#,
        )
        .expect("ollama_ps");
        assert!(ollama.ready);
        assert_eq!(ollama.loaded_models.len(), 1);
        assert_eq!(ollama.loaded_models[0].id, "qwen3:14b");
        assert_eq!(
            ollama.loaded_models[0].fingerprint.as_deref(),
            Some("sha256:abc123")
        );
        assert_eq!(ollama.loaded_models[0].memory_bytes, Some(8_500_000_000));

        let slots = parse_llama_slots(
            br#"[
                { "id": 0, "is_processing": true },
                { "id": 1, "is_processing": false },
                { "id": 2, "state": 1 }
            ]"#,
            Some("qwen3-coder.gguf"),
        )
        .expect("llama_slots");
        assert!(slots.ready);
        assert_eq!(slots.loaded_models.len(), 1);
        assert_eq!(slots.loaded_models[0].id, "qwen3-coder.gguf");
        assert_eq!(slots.loaded_models[0].slots_total, Some(3));
        assert_eq!(slots.loaded_models[0].slots_busy, Some(2));

        let lms = parse_lmstudio_models(
            br#"{
                "data": [
                    { "id": "qwen2.5-coder-14b", "state": "loaded", "quantization": "Q4_K_M" },
                    { "id": "phi-4", "state": "not-loaded", "quantization": "Q8_0" }
                ]
            }"#,
        )
        .expect("lmstudio");
        assert!(lms.ready);
        assert_eq!(lms.loaded_models.len(), 1);
        assert_eq!(lms.loaded_models[0].id, "qwen2.5-coder-14b");
        assert_eq!(lms.loaded_models[0].fingerprint.as_deref(), Some("Q4_K_M"));

        let status = parse_status_json(
            br#"{
                "ready": true,
                "loadedModels": [
                    {
                        "id": "qwen3-coder-30b-a3b-4bit",
                        "fingerprint": "sha256:9f82c1a4",
                        "memoryBytes": 18253611008,
                        "kvCacheBytes": 2147483648,
                        "kvCacheUtilization": 0.42,
                        "slotsTotal": 2,
                        "slotsBusy": 1,
                        "queueDepth": 0
                    }
                ]
            }"#,
        )
        .expect("status_json");
        assert!(status.ready);
        assert_eq!(status.loaded_models.len(), 1);
        assert_eq!(status.loaded_models[0].slots_total, Some(2));
        assert_eq!(status.loaded_models[0].slots_busy, Some(1));
        assert_eq!(status.loaded_models[0].queue_depth, Some(0));
        assert_eq!(status.loaded_models[0].kv_cache_utilization, Some(0.42));
    }
}
