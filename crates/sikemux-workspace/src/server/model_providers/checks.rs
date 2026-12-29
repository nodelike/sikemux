//! Whether a model on a provider calls tools the way agents need: one short
//! request offering a single tool, tracked per API (OpenAI vs Anthropic) and
//! fingerprinted by endpoint identity with a TTL for local runners so restarts
//! with different weights never stick stale verdicts.

use crate::agent_catalog::{self, RoutedApi};
use crate::launch::claude_model;
use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::model_providers::Check;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::{RequestBuilder, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

use crate::launch::providers::{AnthropicAuth, Kind, Provider};
use crate::server::Core;

const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_KEPT: usize = 200;
/// Local runners can restart on the same port with a different GGUF or quant,
/// so expire cached verdicts for `Kind::Local` providers after 10 minutes.
pub(crate) const LOCAL_TTL_MS: u64 = 10 * 60 * 1000;
/// Room for a model that thinks before it calls, and still a tiny request.
const MAX_TOKENS: u32 = 1024;
const TOOL: &str = "get_weather";
const ASK: &str = "What is the weather in Paris right now? Use the tool.";
const X_SIKEMUX_PURPOSE: &str = "x-sikemux-purpose";
const X_OMLX_CACHE_STORE: &str = "x-omlx-cache-store";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckApi {
    OpenAi,
    Anthropic,
}

impl CheckApi {
    pub fn for_agent(agent: &str) -> Option<Self> {
        let routed = agent_catalog::agent(agent)?.routed.as_ref()?;
        Some(match routed.api {
            RoutedApi::Anthropic => Self::Anthropic,
            RoutedApi::Chat | RoutedApi::Responses | RoutedApi::Gemini => Self::OpenAi,
        })
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct StoredEntry {
    fingerprint: String,
    #[serde(default)]
    local: bool,
    #[serde(default)]
    apis: BTreeMap<CheckApi, Check>,
}

impl StoredEntry {
    fn latest_at(&self) -> u64 {
        self.apis.values().map(|check| check.at).max().unwrap_or(0)
    }
}

/// Checks by provider, then model, with per-API verdicts and endpoint fingerprint.
type Kept = BTreeMap<String, BTreeMap<String, StoredEntry>>;

pub fn fingerprint(provider: &Provider) -> String {
    let openai = provider.openai.trim_end_matches('/');
    let anthropic = provider
        .anthropic
        .as_ref()
        .map(|api| api.url.trim_end_matches('/'))
        .unwrap_or("");
    let kind = match provider.kind {
        Kind::Local => "local",
        Kind::Api => "api",
        Kind::Plan => "plan",
    };
    format!("{kind}|{}|{openai}|{anthropic}", provider.id)
}

fn is_fresh(entry: &StoredEntry, check: &Check, expected_fp: &str, now_ms: u64) -> bool {
    if entry.fingerprint != expected_fp {
        return false;
    }
    if entry.local && now_ms.saturating_sub(check.at) > LOCAL_TTL_MS {
        return false;
    }
    true
}

fn summarize(apis: &BTreeMap<CheckApi, Check>, extra_errors: &[String]) -> Check {
    let works = apis.values().any(|check| check.works);
    let at = apis
        .values()
        .map(|check| check.at)
        .max()
        .unwrap_or_else(epoch_ms);
    let mut details: Vec<String> = apis
        .values()
        .filter(|check| !check.works)
        .filter_map(|check| check.detail.clone())
        .collect();
    details.extend(extra_errors.iter().cloned());
    Check {
        works,
        at,
        detail: (!details.is_empty()).then(|| details.join("; ")),
    }
}

pub struct Checks {
    path: Option<PathBuf>,
    kept: Mutex<Kept>,
    running: Mutex<HashSet<(String, String, Option<CheckApi>)>>,
}

impl Checks {
    pub fn new(data_dir: Option<&Path>) -> Self {
        let path = data_dir.map(|dir| dir.join("model-checks.json"));
        let kept = path
            .as_deref()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| sikemux_base::json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            path,
            kept: Mutex::new(kept),
            running: Mutex::default(),
        }
    }

    pub fn of(&self, provider: &Provider) -> BTreeMap<String, Check> {
        self.of_at(provider, epoch_ms())
    }

    pub(crate) fn of_at(&self, provider: &Provider, now_ms: u64) -> BTreeMap<String, Check> {
        let fp = fingerprint(provider);
        let kept = self.kept.locked();
        let Some(models) = kept.get(&provider.id) else {
            return BTreeMap::new();
        };
        models
            .iter()
            .filter_map(|(model, entry)| {
                let fresh: BTreeMap<CheckApi, Check> = entry
                    .apis
                    .iter()
                    .filter(|(_, check)| is_fresh(entry, check, &fp, now_ms))
                    .map(|(&api, check)| (api, check.clone()))
                    .collect();
                if fresh.is_empty() {
                    return None;
                }
                Some((model.clone(), summarize(&fresh, &[])))
            })
            .collect()
    }

    pub fn of_api(&self, provider: &Provider, api: CheckApi) -> BTreeMap<String, Check> {
        self.of_api_at(provider, api, epoch_ms())
    }

    pub(crate) fn of_api_at(
        &self,
        provider: &Provider,
        api: CheckApi,
        now_ms: u64,
    ) -> BTreeMap<String, Check> {
        let fp = fingerprint(provider);
        let kept = self.kept.locked();
        let Some(models) = kept.get(&provider.id) else {
            return BTreeMap::new();
        };
        models
            .iter()
            .filter_map(|(model, entry)| {
                let check = entry.apis.get(&api)?;
                if !is_fresh(entry, check, &fp, now_ms) {
                    return None;
                }
                Some((model.clone(), check.clone()))
            })
            .collect()
    }

    pub fn of_for_agent(&self, provider: &Provider, agent: &str) -> BTreeMap<String, Check> {
        match CheckApi::for_agent(agent) {
            Some(api) => self.of_api(provider, api),
            None => self.of(provider),
        }
    }

    pub fn has_fresh(&self, provider: &Provider, model: &str, api: Option<CheckApi>) -> bool {
        self.has_fresh_at(provider, model, api, epoch_ms())
    }

    pub(crate) fn has_fresh_at(
        &self,
        provider: &Provider,
        model: &str,
        api: Option<CheckApi>,
        now_ms: u64,
    ) -> bool {
        let fp = fingerprint(provider);
        let kept = self.kept.locked();
        let Some(entry) = kept.get(&provider.id).and_then(|models| models.get(model)) else {
            return false;
        };
        match api {
            Some(api) => entry
                .apis
                .get(&api)
                .is_some_and(|check| is_fresh(entry, check, &fp, now_ms)),
            None => entry
                .apis
                .values()
                .any(|check| is_fresh(entry, check, &fp, now_ms)),
        }
    }

    /// Drops what was checked of `provider`, so one added again under its id starts afresh.
    pub fn forget(&self, provider: &str) {
        let mut kept = self.kept.locked();
        if kept.remove(provider).is_some() {
            self.write(&kept);
        }
    }

    /// Drops cached verdicts for a single `model` on `provider` (e.g. when its local weight
    /// fingerprint changes).
    pub fn forget_model(&self, provider: &str, model: &str) {
        let mut kept = self.kept.locked();
        let removed = if let Some(models) = kept.get_mut(provider) {
            let removed = models.remove(model).is_some();
            if models.is_empty() {
                kept.remove(provider);
            }
            removed
        } else {
            false
        };
        if removed {
            self.write(&kept);
        }
    }

    fn keep_apis(&self, provider: &Provider, model: &str, updates: BTreeMap<CheckApi, Check>) {
        if updates.is_empty() {
            return;
        }
        let fp = fingerprint(provider);
        let local = provider.kind == Kind::Local;
        let mut kept = self.kept.locked();
        let entry = kept
            .entry(provider.id.clone())
            .or_default()
            .entry(model.to_owned())
            .or_default();
        if entry.fingerprint != fp || entry.local != local {
            entry.apis.clear();
            entry.fingerprint = fp;
            entry.local = local;
        }
        entry.apis.extend(updates);
        while kept.values().map(BTreeMap::len).sum::<usize>() > MAX_KEPT {
            let oldest = kept
                .iter()
                .flat_map(|(provider, models)| {
                    models
                        .iter()
                        .map(move |(model, entry)| (entry.latest_at(), provider, model))
                })
                .min()
                .map(|(_, provider, model)| (provider.clone(), model.clone()));
            let Some((provider, model)) = oldest else {
                break;
            };
            if let Some(models) = kept.get_mut(&provider) {
                models.remove(&model);
                if models.is_empty() {
                    kept.remove(&provider);
                }
            }
        }
        self.write(&kept);
    }

    fn write(&self, kept: &Kept) {
        let Some(path) = &self.path else {
            return;
        };
        let written = serde_json::to_vec(kept)
            .map_err(std::io::Error::from)
            .and_then(|bytes| sikemux_process::files::write_atomic(path, &bytes, false));
        if let Err(error) = written {
            eprintln!("sikemux core: the tool-call checks were not kept: {error}");
        }
    }

    /// Asks the provider now on every API it serves, keeping each API's verdict independently.
    pub async fn run(
        &self,
        provider: &Provider,
        key: Option<&str>,
        model: &str,
    ) -> Result<Check, String> {
        let model = claude_model::api_name(model);
        let (openai_result, anthropic_result) = tokio::join!(
            openai(provider, key, model),
            anthropic(provider, key, model)
        );
        self.record_run(provider, model, openai_result, anthropic_result)
    }

    fn record_run(
        &self,
        provider: &Provider,
        model: &str,
        openai_result: Result<Answer, String>,
        anthropic_result: Option<Result<Answer, String>>,
    ) -> Result<Check, String> {
        let at = epoch_ms();
        let mut recorded = BTreeMap::new();
        let mut errors = Vec::new();
        match openai_result {
            Ok(answer) => {
                recorded.insert(CheckApi::OpenAi, answer.into_check(at));
            }
            Err(error) => errors.push(error),
        }
        if let Some(result) = anthropic_result {
            match result {
                Ok(answer) => {
                    recorded.insert(CheckApi::Anthropic, answer.into_check(at));
                }
                Err(error) => errors.push(error),
            }
        }
        if recorded.is_empty() {
            return Err(errors
                .into_iter()
                .next()
                .unwrap_or_else(|| "could not check tool calls".to_owned()));
        }
        self.keep_apis(provider, model, recorded.clone());
        Ok(summarize(&recorded, &errors))
    }

    /// Asks the provider now on a single API, merging its verdict without clobbering the other.
    pub async fn run_api(
        &self,
        provider: &Provider,
        key: Option<&str>,
        model: &str,
        api: CheckApi,
    ) -> Result<Check, String> {
        let model = claude_model::api_name(model);
        let answer = match api {
            CheckApi::OpenAi => openai(provider, key, model).await?,
            CheckApi::Anthropic => match anthropic(provider, key, model).await {
                Some(result) => result?,
                None => Answer::Fails("Anthropic-compatible API is not served".to_owned()),
            },
        };
        let check = answer.into_check(epoch_ms());
        let mut recorded = BTreeMap::new();
        recorded.insert(api, check.clone());
        self.keep_apis(provider, model, recorded);
        Ok(check)
    }
}

/// Checks a model the first time a chat runs on it, in the background, only on the API
/// that agent uses so single-slot local servers are not double-probed.
pub fn first_use(core: &Arc<Core>, provider: Arc<Provider>, model: &str, agent: &str) {
    let model = claude_model::api_name(model).to_owned();
    let api = CheckApi::for_agent(agent);
    let checks = &core.workspaces().model_checks;
    if checks.has_fresh(&provider, &model, api)
        || !checks
            .running
            .locked()
            .insert((provider.id.clone(), model.clone(), api))
    {
        return;
    }
    let core = core.clone();
    sikemux_base::runtime::spawn_task(async move {
        let key = match provider.key {
            Some(_) => super::key(&core, &provider.id).await,
            None => None,
        };
        let checks = &core.workspaces().model_checks;
        if provider.key.is_none() || key.is_some() {
            let outcome = match api {
                Some(api) => checks.run_api(&provider, key.as_deref(), &model, api).await,
                None => checks.run(&provider, key.as_deref(), &model).await,
            };
            if let Err(error) = outcome {
                eprintln!(
                    "sikemux core: could not check tool calls on {} {model}: {error}",
                    provider.label
                );
            }
        }
        checks
            .running
            .locked()
            .remove(&(provider.id.clone(), model, api));
    });
}

/// What one API answered: a verdict on the model, or a failure that says
/// nothing about it, such as a key it refused or a provider that was down.
enum Answer {
    Works,
    Fails(String),
}

impl Answer {
    fn into_check(self, at: u64) -> Check {
        match self {
            Answer::Works => Check {
                works: true,
                at,
                detail: None,
            },
            Answer::Fails(detail) => Check {
                works: false,
                at,
                detail: Some(detail),
            },
        }
    }
}

fn verdict(
    api: &str,
    status: StatusCode,
    body: &Value,
    called: Option<&Value>,
) -> Result<Answer, String> {
    if status.is_success() {
        let arguments = match called {
            None => {
                return Ok(Answer::Fails(format!(
                    "{api}: answered without calling the tool"
                )))
            }
            Some(Value::String(text)) => sikemux_base::json::from_str(text).unwrap_or(Value::Null),
            Some(arguments) => arguments.clone(),
        };
        return Ok(match arguments.get("city").and_then(Value::as_str) {
            Some(city) if !city.trim().is_empty() => Answer::Works,
            _ => Answer::Fails(format!(
                "{api}: called the tool with arguments that are not the JSON it asks for"
            )),
        });
    }
    let said = (body.pointer("/error/message").and_then(Value::as_str))
        .or_else(|| body.get("error").and_then(Value::as_str))
        .or_else(|| body.get("message").and_then(Value::as_str))
        .unwrap_or_default();
    let said: String = said.chars().take(200).collect();
    match status {
        StatusCode::BAD_REQUEST
        | StatusCode::NOT_FOUND
        | StatusCode::METHOD_NOT_ALLOWED
        | StatusCode::UNPROCESSABLE_ENTITY
        | StatusCode::NOT_IMPLEMENTED => Ok(Answer::Fails(
            format!("{api} refused it ({status}) {said}")
                .trim()
                .to_owned(),
        )),
        _ => Err(format!("{api} could not be checked right now ({status})")),
    }
}

async fn ask(
    request: RequestBuilder,
    api: &str,
    body: Value,
    called: fn(&Value) -> Option<&Value>,
) -> Result<Answer, String> {
    let response = request
        .timeout(TIMEOUT)
        .json(&body)
        .send()
        .await
        .map_err(|error| {
            if error.is_timeout() {
                format!("{api} did not answer within {} seconds", TIMEOUT.as_secs())
            } else {
                format!("Could not reach {api}")
            }
        })?;
    let status = response.status();
    let answer: Value = response.json().await.unwrap_or(Value::Null);
    verdict(api, status, &answer, called(&answer))
}

fn tool_parameters() -> Value {
    json!({ "type": "object", "properties": { "city": { "type": "string" } }, "required": ["city"] })
}

fn is_local_or_custom(provider: &Provider) -> bool {
    provider.kind == Kind::Local || provider.custom
}

fn probe_isolation_headers(provider: &Provider) -> &'static [(&'static str, &'static str)] {
    if is_local_or_custom(provider) {
        &[(X_SIKEMUX_PURPOSE, "check"), (X_OMLX_CACHE_STORE, "off")]
    } else {
        &[]
    }
}

fn apply_probe_isolation_headers(
    mut request: RequestBuilder,
    provider: &Provider,
) -> RequestBuilder {
    for &(name, value) in probe_isolation_headers(provider) {
        request = request.header(name, value);
    }
    request
}

async fn openai(provider: &Provider, key: Option<&str>, model: &str) -> Result<Answer, String> {
    let mut request =
        super::client_for(provider.kind)?.post(format!("{}/chat/completions", provider.openai));
    request = apply_probe_isolation_headers(request, provider);
    if let Some(key) = key {
        request = request.bearer_auth(key);
    }
    let body = json!({
        "model": model,
        "max_tokens": MAX_TOKENS,
        "messages": [{ "role": "user", "content": ASK }],
        "tools": [{ "type": "function", "function": { "name": TOOL, "description": "The weather in a city now", "parameters": tool_parameters() } }],
    });
    ask(request, "OpenAI-compatible API", body, |answer| {
        answer
            .pointer("/choices/0/message/tool_calls")?
            .as_array()?
            .iter()
            .find(|call| call.pointer("/function/name").and_then(Value::as_str) == Some(TOOL))
            .map(|call| call.pointer("/function/arguments").unwrap_or(&Value::Null))
    })
    .await
}

async fn anthropic(
    provider: &Provider,
    key: Option<&str>,
    model: &str,
) -> Option<Result<Answer, String>> {
    let api = provider.anthropic.as_ref()?;
    let request = match super::client_for(provider.kind) {
        Ok(client) => client,
        Err(error) => return Some(Err(error)),
    }
    .post(format!("{}/v1/messages", api.url))
    .header("anthropic-version", "2023-06-01");
    let request = apply_probe_isolation_headers(request, provider);
    let request = match (key, api.auth) {
        (Some(key), AnthropicAuth::Bearer) => request.bearer_auth(key),
        (Some(key), AnthropicAuth::XApiKey) => request.header("x-api-key", key),
        (None, _) => request,
    };
    let body = json!({
        "model": model,
        "max_tokens": MAX_TOKENS,
        "messages": [{ "role": "user", "content": ASK }],
        "tools": [{ "name": TOOL, "description": "The weather in a city now", "input_schema": tool_parameters() }],
    });
    Some(
        ask(request, "Anthropic-compatible API", body, |answer| {
            answer["content"]
                .as_array()?
                .iter()
                .find(|block| block["type"] == "tool_use" && block["name"] == TOOL)
                .map(|block| &block["input"])
        })
        .await,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::providers::{AnthropicApi, Custom};

    fn local_provider(id: &str, port: u16, with_anthropic: bool) -> Provider {
        let mut provider = Custom {
            id: id.to_owned(),
            label: "Local Test".to_owned(),
            base_url: format!("http://127.0.0.1:{port}/v1"),
            keyed: false,
            responses: true,
            anthropic: with_anthropic.then(|| format!("http://127.0.0.1:{port}")),
        }
        .provider();
        if with_anthropic {
            provider.anthropic = Some(AnthropicApi {
                url: format!("http://127.0.0.1:{port}"),
                auth: AnthropicAuth::Bearer,
            });
        }
        provider
    }

    #[test]
    fn per_api_checks_isolate_openai_from_missing_anthropic() {
        let dir = tempfile::tempdir().expect("tempdir");
        let checks = Checks::new(Some(dir.path()));
        let provider = local_provider("local-test", 11434, true);

        let openai_body = json!({
            "choices": [{
                "message": {
                    "tool_calls": [{
                        "function": { "name": "get_weather", "arguments": "{\"city\":\"Paris\"}" }
                    }]
                }
            }]
        });
        let openai_verdict = verdict(
            "OpenAI-compatible API",
            StatusCode::OK,
            &openai_body,
            openai_body.pointer("/choices/0/message/tool_calls/0/function/arguments"),
        );
        let anthropic_verdict = verdict(
            "Anthropic-compatible API",
            StatusCode::METHOD_NOT_ALLOWED,
            &json!({"error": "not supported"}),
            None,
        );

        let summary = checks
            .record_run(
                &provider,
                "qwen3-coder:30b",
                openai_verdict,
                Some(anthropic_verdict),
            )
            .expect("record run");
        assert!(summary.works, "OpenAI passed so summary should work");
        assert!(
            summary
                .detail
                .as_deref()
                .is_some_and(|detail| detail.contains("405")),
            "summary preserves failing API detail"
        );

        for agent in ["pi", "omp", "opencode", "codex"] {
            let for_agent = checks.of_for_agent(&provider, agent);
            assert_eq!(
                for_agent.get("qwen3-coder:30b").map(|c| c.works),
                Some(true),
                "{agent} should see OpenAI pass"
            );
        }
        let for_claude = checks.of_for_agent(&provider, "claude");
        assert_eq!(
            for_claude.get("qwen3-coder:30b").map(|c| c.works),
            Some(false),
            "claude should see Anthropic fail"
        );

        // Even a transient Anthropic error must not discard a passing OpenAI verdict.
        let persisted = Checks::new(Some(dir.path()));
        let resilient = persisted
            .record_run(
                &provider,
                "qwen3:14b",
                Ok(Answer::Works),
                Some(Err("Could not reach Anthropic-compatible API".to_owned())),
            )
            .expect("OpenAI verdict still saved");
        assert!(resilient.works);
        assert_eq!(
            persisted
                .of_for_agent(&provider, "pi")
                .get("qwen3:14b")
                .map(|c| c.works),
            Some(true)
        );
        assert!(!persisted
            .of_for_agent(&provider, "claude")
            .contains_key("qwen3:14b"));
    }

    #[test]
    fn fingerprint_change_and_local_ttl_invalidate_cached_verdicts() {
        let checks = Checks::new(None);
        let local = local_provider("ollama", 11434, false);
        let now = 1_700_000_000_000u64;
        checks.keep_apis(
            &local,
            "qwen3:14b",
            BTreeMap::from([(
                CheckApi::OpenAi,
                Check {
                    works: true,
                    at: now,
                    detail: None,
                },
            )]),
        );

        assert!(checks.has_fresh_at(&local, "qwen3:14b", Some(CheckApi::OpenAi), now + 1000));
        assert_eq!(
            checks
                .of_api_at(&local, CheckApi::OpenAi, now + LOCAL_TTL_MS)
                .get("qwen3:14b")
                .map(|c| c.works),
            Some(true)
        );
        assert!(
            !checks.has_fresh_at(
                &local,
                "qwen3:14b",
                Some(CheckApi::OpenAi),
                now + LOCAL_TTL_MS + 1
            ),
            "local verdict must expire after LOCAL_TTL_MS"
        );
        assert!(checks.of_at(&local, now + LOCAL_TTL_MS + 1).is_empty());

        let moved_port = local_provider("ollama", 11435, false);
        assert!(
            !checks.has_fresh_at(&moved_port, "qwen3:14b", Some(CheckApi::OpenAi), now + 1000),
            "endpoint fingerprint change must invalidate immediately"
        );

        let mut cloud = local_provider("groq", 443, false);
        cloud.kind = Kind::Api;
        cloud.openai = "https://api.groq.com/openai/v1".to_owned();
        checks.keep_apis(
            &cloud,
            "llama-3.3-70b",
            BTreeMap::from([(
                CheckApi::OpenAi,
                Check {
                    works: true,
                    at: now,
                    detail: None,
                },
            )]),
        );
        assert!(
            checks.has_fresh_at(
                &cloud,
                "llama-3.3-70b",
                Some(CheckApi::OpenAi),
                now + LOCAL_TTL_MS * 10
            ),
            "cloud verdict should not expire on local TTL"
        );
    }

    #[test]
    fn probe_isolation_headers_apply_only_to_local_and_custom_providers() {
        let local = local_provider("local-test", 11434, true);
        assert_eq!(
            probe_isolation_headers(&local),
            &[(X_SIKEMUX_PURPOSE, "check"), (X_OMLX_CACHE_STORE, "off")]
        );

        let mut custom_remote = local_provider("fleet-router", 8080, false);
        custom_remote.kind = Kind::Api;
        custom_remote.custom = true;
        assert_eq!(
            probe_isolation_headers(&custom_remote),
            &[(X_SIKEMUX_PURPOSE, "check"), (X_OMLX_CACHE_STORE, "off")]
        );

        let mut builtin_cloud = local_provider("groq", 443, false);
        builtin_cloud.kind = Kind::Api;
        builtin_cloud.custom = false;
        assert!(probe_isolation_headers(&builtin_cloud).is_empty());

        let checks = Checks::new(None);
        checks.keep_apis(
            &local,
            "qwen3:14b",
            BTreeMap::from([(
                CheckApi::OpenAi,
                Check {
                    works: true,
                    at: epoch_ms(),
                    detail: None,
                },
            )]),
        );
        checks.keep_apis(
            &local,
            "qwen3:32b",
            BTreeMap::from([(
                CheckApi::OpenAi,
                Check {
                    works: true,
                    at: epoch_ms(),
                    detail: None,
                },
            )]),
        );
        checks.forget_model(&local.id, "qwen3:14b");
        let remaining = checks.of(&local);
        assert!(!remaining.contains_key("qwen3:14b"));
        assert!(remaining.contains_key("qwen3:32b"));
    }
}
