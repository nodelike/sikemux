//! Stateless Hybrid Two-Stage Thought Router & Compound Splitter (Option C).
//!
//! - Stage 0 (<5 ms, zero LLM): deterministic prefix/token/focus-lock resolution.
//! - Stage 1: compound splitter & classifier over the cached metadata-only directory using
//!   local `oMLX` / local providers first, personal cloud fallback second, and strictly NEVER
//!   employer org-paid keys.
//! - Mandatory per-org segment scrubbing and structural security/trust guards (`space/taint.rs`
//!   cross-org single-intent hard-block, `read_untrusted` restriction, and `Production` Ask/Work
//!   confirmation hard-block even at confidence 1.00).

use std::collections::BTreeSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{json, Value};
use sikemux_agents::launch::providers::{self, AnthropicAuth, Kind, Provider, Providers};
use sikemux_view::intake::{
    DisambiguationChip, RoutedPartView, ThoughtAction, ThoughtDelivery, ThoughtDispatchState,
    ThoughtDumpRequest, ThoughtScopeLock, ThoughtSource, ThoughtTrustTier, ThoughtWorkKindHint,
};

use super::directory::{normalize_slug, DirectoryAsk, RoutingDirectory};
use super::receipts::{GRACE_HOLD_MS, RETRACT_WINDOW_MS};
use crate::server::parts::Parts;
use crate::server::pii_scrub::scrub_pii;
use crate::server::space::taint::{TaintRegistry, WriteTarget};
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

pub(crate) const AUTO_ROUTE_CONFIDENCE: f32 = 0.85;
pub(crate) const DISAMBIGUATE_CONFIDENCE: f32 = 0.55;
pub(crate) const STAGE1_MAX_TOKENS: u32 = 768;
pub(crate) const LOCAL_CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
pub(crate) const LOCAL_STAGE1_TIMEOUT: Duration = Duration::from_secs(2);
pub(crate) const CLOUD_STAGE1_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug)]
pub(crate) struct ThoughtEnvelope {
    pub(crate) dump_id: String,
    pub(crate) raw_text: String,
    pub(crate) source: ThoughtSource,
    pub(crate) attachments: Vec<String>,
    pub(crate) active_space_id: Option<String>,
    pub(crate) active_project: Option<String>,
    pub(crate) active_work_id: Option<String>,
    pub(crate) focus_locked: bool,
    pub(crate) scope_lock: ThoughtScopeLock,
    pub(crate) offline_captured_at: Option<u64>,
    pub(crate) read_untrusted: bool,
    pub(crate) delivery: ThoughtDelivery,
    pub(crate) now_ms: u64,
}

impl ThoughtEnvelope {
    pub(crate) fn from_request(req: ThoughtDumpRequest, now_ms: u64) -> Self {
        let dump_id = req
            .dump_id
            .map(|id| id.trim().to_owned())
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| format!("dump-{}", uuid::Uuid::new_v4().simple()));
        Self {
            dump_id,
            raw_text: req.raw_text.trim().to_owned(),
            source: req.source,
            attachments: req.attachments,
            active_space_id: req.active_space_id,
            active_project: req.active_project,
            active_work_id: req.active_work_id,
            focus_locked: req.focus_locked,
            scope_lock: req.scope_lock,
            offline_captured_at: req.offline_captured_at,
            read_untrusted: req.read_untrusted,
            delivery: req.delivery,
            now_ms,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RouterMessage {
    pub(crate) role: &'static str,
    pub(crate) content: String,
    pub(crate) cache_ephemeral: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct RouterCompletion {
    pub(crate) text: String,
    pub(crate) provider_label: String,
}

pub(crate) trait RouterLlmBackend: Send + Sync {
    fn complete<'a>(
        &'a self,
        messages: &'a [RouterMessage],
        max_tokens: u32,
    ) -> Pin<Box<dyn Future<Output = Result<RouterCompletion, String>> + Send + 'a>>;
}

/// Returns true when a model provider belongs to an employer organization (forbidden for
/// cross-org global thought routing).
pub(crate) fn is_org_paid_provider(provider: &Provider) -> bool {
    providers::org_route(&provider.id) || provider.id.starts_with("org:") || provider.org.is_some()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ResolvedRouterEndpoint {
    Anthropic {
        provider_id: String,
        url: String,
        use_bearer: bool,
        api_key: String,
        model: String,
    },
    OpenAi {
        provider_id: String,
        url: String,
        api_key: Option<String>,
        model: String,
        is_local: bool,
    },
}

impl ResolvedRouterEndpoint {
    pub(crate) fn label(&self) -> String {
        match self {
            Self::Anthropic {
                provider_id, model, ..
            } => format!("personal:{provider_id}/{model}"),
            Self::OpenAi {
                provider_id,
                model,
                is_local,
                ..
            } => {
                if *is_local {
                    format!("local:{provider_id}/{model}")
                } else {
                    format!("personal:{provider_id}/{model}")
                }
            }
        }
    }

    pub(crate) fn is_local(&self) -> bool {
        matches!(self, Self::OpenAi { is_local: true, .. })
    }
}

/// Pure ordered provider selector prioritizing:
/// 1. Explicit non-org helper model (if configured in `providers.helper()`),
/// 2. Remaining local `oMLX` providers,
/// 3. Remaining local providers (e.g. Ollama, LM Studio),
/// 4. Remaining personal cloud providers.
///
/// Employer org-paid keys are strictly rejected in every slot, even if configured as helper.
#[cfg(test)]
pub(crate) fn select_non_org_providers_from(
    candidates: &[&Provider],
    helper_provider_id: Option<&str>,
    helper_model: Option<&str>,
    key_lookup: impl FnMut(&str) -> Option<String>,
) -> Result<Vec<ResolvedRouterEndpoint>, String> {
    select_non_org_providers_with(
        candidates,
        helper_provider_id,
        helper_model,
        key_lookup,
        |_| None,
    )
}

fn select_non_org_providers_with(
    candidates: &[&Provider],
    helper_provider_id: Option<&str>,
    helper_model: Option<&str>,
    mut key_lookup: impl FnMut(&str) -> Option<String>,
    mut model_lookup: impl FnMut(&str) -> Option<String>,
) -> Result<Vec<ResolvedRouterEndpoint>, String> {
    let mut saw_org_only = false;
    let mut helper_provider: Option<&Provider> = None;
    let mut local_omlx: Vec<&Provider> = Vec::new();
    let mut local_other: Vec<&Provider> = Vec::new();
    let mut personal_api: Vec<&Provider> = Vec::new();

    for &provider in candidates {
        if is_org_paid_provider(provider) {
            saw_org_only = true;
            continue;
        }
        if helper_provider_id == Some(provider.id.as_str()) {
            helper_provider = Some(provider);
        }
        if provider.kind == Kind::Local {
            let lower_id = provider.id.to_ascii_lowercase();
            let lower_label = provider.label.to_ascii_lowercase();
            if lower_id.contains("omlx") || lower_label.contains("omlx") {
                local_omlx.push(provider);
            } else {
                local_other.push(provider);
            }
        } else {
            personal_api.push(provider);
        }
    }

    let mut ordered = Vec::new();
    let mut seen_ids = BTreeSet::new();

    // 1. Explicit non-org helper endpoint comes first when configured.
    if let Some(provider) = helper_provider {
        if let Some(endpoint) =
            build_router_endpoint(provider, helper_model, &mut key_lookup, &mut model_lookup)
        {
            seen_ids.insert(provider.id.clone());
            ordered.push(endpoint);
        }
    }

    // 2. Remaining local oMLX, then other local providers.
    for provider in local_omlx.into_iter().chain(local_other) {
        if seen_ids.contains(&provider.id) {
            continue;
        }
        if let Some(endpoint) =
            build_router_endpoint(provider, None, &mut key_lookup, &mut model_lookup)
        {
            seen_ids.insert(provider.id.clone());
            ordered.push(endpoint);
        }
    }

    // 3. Remaining personal cloud providers.
    const PERSONAL_ORDER: &[&str] = &[
        "anthropic",
        "openai",
        "gemini",
        "google",
        "openrouter",
        "groq",
        "fireworks",
        "together",
        "deepseek",
        "mistral",
    ];
    for preferred in PERSONAL_ORDER {
        if let Some(provider) = personal_api.iter().find(|p| p.id == *preferred) {
            if seen_ids.contains(&provider.id) {
                continue;
            }
            if let Some(endpoint) =
                build_router_endpoint(provider, None, &mut key_lookup, &mut model_lookup)
            {
                seen_ids.insert(provider.id.clone());
                ordered.push(endpoint);
            }
        }
    }
    for provider in personal_api {
        if seen_ids.contains(&provider.id) {
            continue;
        }
        if let Some(endpoint) =
            build_router_endpoint(provider, None, &mut key_lookup, &mut model_lookup)
        {
            seen_ids.insert(provider.id.clone());
            ordered.push(endpoint);
        }
    }

    if !ordered.is_empty() {
        return Ok(ordered);
    }

    if saw_org_only {
        Err("employer org-paid keys are forbidden for cross-org thought routing; configure local oMLX or a personal provider".to_owned())
    } else {
        Err("no local oMLX or personal model provider available for thought routing".to_owned())
    }
}

fn build_router_endpoint(
    provider: &Provider,
    explicit_model: Option<&str>,
    key_lookup: &mut impl FnMut(&str) -> Option<String>,
    model_lookup: &mut impl FnMut(&str) -> Option<String>,
) -> Option<ResolvedRouterEndpoint> {
    if is_org_paid_provider(provider) {
        return None;
    }
    let api_key = if provider.key.is_some() {
        Some(key_lookup(&provider.id)?)
    } else if provider.kind == Kind::Local {
        None
    } else {
        return None;
    };
    let explicit_model = explicit_model
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(str::to_owned);

    if provider.kind != Kind::Local {
        if let (Some(anthropic), Some(key)) = (&provider.anthropic, api_key.as_ref()) {
            let model = explicit_model
                .or_else(|| provider.agent_models.get("claude").cloned())
                .or_else(|| provider.model.clone())
                .unwrap_or_else(|| "claude-haiku-4-5".to_owned());
            return Some(ResolvedRouterEndpoint::Anthropic {
                provider_id: provider.id.clone(),
                url: anthropic.url.clone(),
                use_bearer: matches!(anthropic.auth, AnthropicAuth::Bearer),
                api_key: key.clone(),
                model,
            });
        }
    }

    if !provider.openai.trim().is_empty() {
        let model = explicit_model
            .or_else(|| provider.model.clone())
            .or_else(|| model_lookup(&provider.id))
            .or_else(|| {
                if provider.kind == Kind::Local {
                    Some("default".to_owned())
                } else {
                    None
                }
            })?;
        return Some(ResolvedRouterEndpoint::OpenAi {
            provider_id: provider.id.clone(),
            url: provider.openai.clone(),
            api_key,
            model,
            is_local: provider.kind == Kind::Local,
        });
    }

    None
}

pub(crate) fn select_non_org_providers(
    providers: &Providers,
) -> Result<Vec<ResolvedRouterEndpoint>, String> {
    let connected = providers.connected();
    let local_models = providers.all_local_models();
    let helper = providers.helper();
    let helper_id = helper.as_ref().and_then(|h| h.provider.as_deref());
    // Include healthy discovered local runners (oMLX, Ollama, LM Studio, manifests), custom
    // personal/local endpoints, connected personal keys, and explicit helpers; org entries stay
    // only so `select_non_org_providers_with` reports the privacy-boundary error when no non-org
    // provider exists.
    let candidates: Vec<Arc<Provider>> = providers
        .all()
        .into_iter()
        .filter(|provider| {
            is_org_paid_provider(provider)
                || connected.contains(&provider.id)
                || provider.custom
                || helper_id == Some(provider.id.as_str())
                || (provider.kind == Kind::Local
                    && local_models
                        .get(&provider.id)
                        .is_some_and(|models| !models.is_empty()))
        })
        .collect();
    let refs: Vec<&Provider> = candidates.iter().map(Arc::as_ref).collect();
    select_non_org_providers_with(
        &refs,
        helper_id,
        helper.as_ref().and_then(|h| h.model.as_deref()),
        |id| providers.key(id),
        |id| providers.coding_model(id, "opencode"),
    )
}

pub(crate) struct NonOrgProviderBackend {
    core: Arc<Core>,
}

impl NonOrgProviderBackend {
    pub(crate) fn new(core: Arc<Core>) -> Self {
        Self { core }
    }

    async fn resolve(&self) -> Result<Vec<ResolvedRouterEndpoint>, String> {
        let core = self.core.clone();
        tokio::task::spawn_blocking(move || {
            core.workspaces().local_models.trigger_if_stale();
            let Some(providers) = core.workspaces().providers() else {
                return Err("no model provider registry available".to_owned());
            };
            select_non_org_providers(providers)
        })
        .await
        .map_err(|e| format!("provider resolution join error: {e}"))?
    }
}

/// Tries each resolved non-org endpoint in priority order, falling through on transport,
/// timeout, non-2xx HTTP, decode, or empty-response errors, and recording the winning provider.
pub(crate) async fn complete_with_endpoints(
    endpoints: &[ResolvedRouterEndpoint],
    http_local: &reqwest::Client,
    http_cloud: &reqwest::Client,
    messages: &[RouterMessage],
    max_tokens: u32,
) -> Result<RouterCompletion, String> {
    if endpoints.is_empty() {
        return Err("no router endpoints available".to_owned());
    }
    let mut errors = Vec::new();
    for endpoint in endpoints {
        let provider_label = endpoint.label();
        let timeout = if endpoint.is_local() {
            LOCAL_STAGE1_TIMEOUT
        } else {
            CLOUD_STAGE1_TIMEOUT
        };
        let result = match endpoint {
            ResolvedRouterEndpoint::Anthropic {
                url,
                use_bearer,
                api_key,
                model,
                ..
            } => {
                call_anthropic(
                    http_cloud,
                    AnthropicTarget {
                        base_url: url,
                        use_bearer: *use_bearer,
                        api_key,
                        model,
                    },
                    messages,
                    max_tokens,
                    timeout,
                )
                .await
            }
            ResolvedRouterEndpoint::OpenAi {
                url,
                api_key,
                model,
                is_local,
                ..
            } => {
                let http = if *is_local { http_local } else { http_cloud };
                call_openai(
                    http,
                    url,
                    api_key.as_deref(),
                    model,
                    messages,
                    max_tokens,
                    timeout,
                )
                .await
            }
        };
        match result {
            Ok(text) => {
                return Ok(RouterCompletion {
                    text,
                    provider_label,
                });
            }
            Err(err) => {
                errors.push(format!("{provider_label}: {err}"));
            }
        }
    }
    Err(format!(
        "all router providers failed: {}",
        errors.join("; ")
    ))
}

impl RouterLlmBackend for NonOrgProviderBackend {
    fn complete<'a>(
        &'a self,
        messages: &'a [RouterMessage],
        max_tokens: u32,
    ) -> Pin<Box<dyn Future<Output = Result<RouterCompletion, String>> + Send + 'a>> {
        Box::pin(async move {
            let endpoints = self.resolve().await?;
            let http_local = self.core.intake().http_local();
            let http_cloud = self.core.intake().http_cloud();
            complete_with_endpoints(&endpoints, http_local, http_cloud, messages, max_tokens).await
        })
    }
}

struct AnthropicTarget<'a> {
    base_url: &'a str,
    use_bearer: bool,
    api_key: &'a str,
    model: &'a str,
}

async fn call_anthropic(
    http: &reqwest::Client,
    target: AnthropicTarget<'_>,
    messages: &[RouterMessage],
    max_tokens: u32,
    timeout: Duration,
) -> Result<String, String> {
    let endpoint = format!("{}/v1/messages", target.base_url.trim_end_matches('/'));
    let mut system_blocks = Vec::new();
    let mut chat_messages = Vec::new();
    for msg in messages {
        let block = if msg.cache_ephemeral {
            json!({
                "type": "text",
                "text": msg.content,
                "cache_control": { "type": "ephemeral" },
            })
        } else {
            json!({ "type": "text", "text": msg.content })
        };
        if msg.role == "system" {
            system_blocks.push(block);
        } else {
            chat_messages.push(json!({ "role": msg.role, "content": [block] }));
        }
    }
    let body = json!({
        "model": target.model,
        "max_tokens": max_tokens,
        "temperature": 0.0,
        "system": system_blocks,
        "messages": chat_messages,
    });
    let mut req = http
        .post(&endpoint)
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .timeout(timeout);
    req = if target.use_bearer {
        req.bearer_auth(target.api_key)
    } else {
        req.header("x-api-key", target.api_key)
    };
    let resp = req
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("router request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("router HTTP {}", resp.status()));
    }
    let parsed: Value = resp
        .json()
        .await
        .map_err(|e| format!("router JSON decode failed: {e}"))?;
    let text = parsed
        .get("content")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|block| block.get("type").and_then(Value::as_str) == Some("text"))
                .and_then(|block| block.get("text").and_then(Value::as_str))
        })
        .ok_or_else(|| "router response missing text block".to_owned())?;
    if text.trim().is_empty() {
        return Err("router response returned empty text".to_owned());
    }
    Ok(text.to_owned())
}

async fn call_openai(
    http: &reqwest::Client,
    base_url: &str,
    api_key: Option<&str>,
    model: &str,
    messages: &[RouterMessage],
    max_tokens: u32,
    timeout: Duration,
) -> Result<String, String> {
    let base = base_url.trim_end_matches('/');
    let endpoint = if base.ends_with("/chat/completions") {
        base.to_owned()
    } else {
        format!("{base}/chat/completions")
    };
    let msgs: Vec<Value> = messages
        .iter()
        .map(|msg| json!({ "role": msg.role, "content": msg.content }))
        .collect();
    let body = json!({
        "model": model,
        "max_tokens": max_tokens,
        "temperature": 0.0,
        "messages": msgs,
    });
    let mut req = http
        .post(&endpoint)
        .header("content-type", "application/json")
        .timeout(timeout);
    if let Some(key) = api_key {
        req = req.bearer_auth(key);
    }
    let resp = req
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("router request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("router HTTP {}", resp.status()));
    }
    let parsed: Value = resp
        .json()
        .await
        .map_err(|e| format!("router JSON decode failed: {e}"))?;
    let text = parsed
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .ok_or_else(|| "router response missing choice content".to_owned())?;
    if text.trim().is_empty() {
        return Err("router response returned empty content".to_owned());
    }
    Ok(text.to_owned())
}

#[derive(Clone, Debug)]
pub(crate) struct RouteOutcome {
    pub(crate) parts: Vec<RoutedPartView>,
    pub(crate) provider_used: Option<String>,
    pub(crate) routing_ms: u64,
}

#[derive(Clone, Debug)]
struct CandidatePart {
    segment: String,
    action: ThoughtAction,
    org_id: Option<String>,
    space_id: Option<String>,
    project: Option<String>,
    work_id: Option<u64>,
    ask_id: Option<String>,
    trust_tier: ThoughtTrustTier,
    work_kind_hint: Option<ThoughtWorkKindHint>,
    confidence: f32,
    stage: u8,
    rationale: Option<String>,
    source_org_override: Option<String>,
    alternatives: Vec<DisambiguationChip>,
}

/// Executes Stage 0 deterministic fast path and, when needed, Stage 1 compound splitter/classifier,
/// followed by mandatory per-org segment scrubbing and structural security/trust guards.
pub(crate) async fn route_thought(
    envelope: &ThoughtEnvelope,
    directory: &RoutingDirectory,
    taint: &TaintRegistry,
    backend: Option<&dyn RouterLlmBackend>,
) -> RouteOutcome {
    let started = Instant::now();

    if envelope.raw_text.is_empty() {
        return RouteOutcome {
            parts: vec![make_triage_part(
                0,
                String::new(),
                0,
                "Empty thought dump kept as draft",
            )],
            provider_used: Some("stage0".to_owned()),
            routing_ms: started.elapsed().as_millis() as u64,
        };
    }

    let scoped_dir;
    let directory = if envelope.scope_lock.is_all() {
        directory
    } else {
        scoped_dir = directory.filter_by_scope(&envelope.scope_lock);
        &scoped_dir
    };

    if let Some(stage0_part) = try_stage0(envelope, directory) {
        let mut parts = vec![stage0_part];
        scrub_compound_segments(&mut parts, directory);
        let routed = finalize_parts(envelope, directory, taint, parts);
        return RouteOutcome {
            parts: routed,
            provider_used: Some("stage0".to_owned()),
            routing_ms: started.elapsed().as_millis() as u64,
        };
    }

    let (mut candidates, provider_used) = run_stage1(envelope, directory, backend).await;
    if candidates.is_empty() {
        candidates.push(CandidatePart {
            segment: envelope.raw_text.clone(),
            action: ThoughtAction::EscalateDisambiguate,
            org_id: None,
            space_id: envelope.active_space_id.clone(),
            project: envelope.active_project.clone(),
            work_id: None,
            ask_id: None,
            trust_tier: ThoughtTrustTier::Internal,
            work_kind_hint: None,
            confidence: 0.35,
            stage: 1,
            rationale: Some("Could not classify into a clear destination".to_owned()),
            source_org_override: None,
            alternatives: lexical_chips(&envelope.raw_text, directory),
        });
    }

    scrub_compound_segments(&mut candidates, directory);
    let routed = finalize_parts(envelope, directory, taint, candidates);
    RouteOutcome {
        parts: routed,
        provider_used,
        routing_ms: started.elapsed().as_millis() as u64,
    }
}

fn looks_compound(text: &str, directory: &RoutingDirectory) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.contains(" and also ")
        || lower.contains("; also ")
        || lower.contains(" — also ")
        || lower.contains("\n- ")
        || lower.contains("\n• ")
        || lower.contains("\n2. ")
    {
        return true;
    }

    let mut explicit_targets = BTreeSet::new();
    for raw_token in text.split_whitespace() {
        let token =
            raw_token.trim_matches(|c: char| matches!(c, ',' | '.' | ';' | ':' | '!' | '?'));
        if let Some(rest) = token.strip_prefix('@') {
            if !rest.is_empty()
                && (directory.project_by_slug_or_name(rest).is_some()
                    || directory.space_by_slug_or_name(rest).is_some())
            {
                explicit_targets.insert(format!("at:{}", normalize_slug(rest)));
            }
        } else if let Some(rest) = token.strip_prefix('#') {
            if !rest.is_empty()
                && (rest.parse::<u64>().is_ok() || directory.space_by_slug_or_name(rest).is_some())
            {
                explicit_targets.insert(format!("hash:{}", normalize_slug(rest)));
            }
        } else if token.to_ascii_lowercase().starts_with("ask:")
            || token.to_ascii_lowercase().starts_with("ask-")
        {
            if let Some(ask) = directory.ask_by_id_or_nonce(token) {
                explicit_targets.insert(format!("ask:{}", ask.id));
            }
        }
    }
    explicit_targets.len() > 1
}

/// Deterministic Stage 0 fast path (<5 ms, zero LLM cost).
fn try_stage0(envelope: &ThoughtEnvelope, directory: &RoutingDirectory) -> Option<CandidatePart> {
    if looks_compound(&envelope.raw_text, directory) {
        return None;
    }

    let trimmed = envelope.raw_text.trim();
    let (first_token, remainder) = split_leading_token(trimmed);
    let clean_first = first_token.trim_matches(|c: char| matches!(c, ',' | ':' | ';' | '—' | '-'));

    // 1. Explicit Ask nonce or `ask:<id>` prefix (or anywhere as an unambiguous nonce token).
    if let Some((ask, cleaned)) = match_explicit_ask(trimmed, directory) {
        // Offline VoiceNote stale-Ask guard: never auto-answer an Ask raised after recording.
        if envelope.source == ThoughtSource::VoiceNote
            && envelope
                .offline_captured_at
                .is_some_and(|captured| ask.raised_at > captured)
        {
            return Some(CandidatePart {
                segment: cleaned,
                action: ThoughtAction::EscalateDisambiguate,
                org_id: ask.org_id.clone(),
                space_id: ask.space_id.clone(),
                project: Some(ask.project.clone()),
                work_id: None,
                ask_id: Some(ask.id.clone()),
                trust_tier: ask.trust_tier,
                work_kind_hint: None,
                confidence: 0.65,
                stage: 0,
                rationale: Some(
                    "Voice note was recorded before this Ask was raised; confirm before answering"
                        .to_owned(),
                ),
                source_org_override: None,
                alternatives: vec![chip_from_ask(ask, directory, 0.70)],
            });
        }
        return Some(CandidatePart {
            segment: cleaned,
            action: ThoughtAction::AnswerAsk,
            org_id: ask.org_id.clone(),
            space_id: ask.space_id.clone(),
            project: Some(ask.project.clone()),
            work_id: None,
            ask_id: Some(ask.id.clone()),
            trust_tier: ask.trust_tier,
            work_kind_hint: None,
            confidence: 1.0,
            stage: 0,
            rationale: Some(format!("Matched open Ask {}", ask.nonce)),
            source_org_override: None,
            alternatives: Vec::new(),
        });
    }

    // 2. Explicit `#<work_id>` or `#<space_slug>` leading prefix.
    if let Some(hash_target) = clean_first.strip_prefix('#') {
        if let Ok(work_id) = hash_target.parse::<u64>() {
            let matches = directory.works_by_id(work_id);
            let picked = if matches.len() == 1 {
                matches.first().copied()
            } else if matches.len() > 1 {
                matches.iter().copied().find(|w| {
                    envelope.active_project.as_deref() == Some(w.project.as_str())
                        || (envelope.active_space_id.is_some()
                            && envelope.active_space_id == w.space_id)
                })
            } else {
                None
            };
            if let Some(work) = picked {
                let segment = if remainder.is_empty() {
                    trimmed.to_owned()
                } else {
                    remainder.to_owned()
                };
                return Some(CandidatePart {
                    segment,
                    action: ThoughtAction::AppendWork,
                    org_id: work.org_id.clone(),
                    space_id: work.space_id.clone(),
                    project: Some(work.project.clone()),
                    work_id: Some(work.id),
                    ask_id: None,
                    trust_tier: work.trust_tier,
                    work_kind_hint: None,
                    confidence: 1.0,
                    stage: 0,
                    rationale: Some(format!("Matched explicit work #{}", work.id)),
                    source_org_override: None,
                    alternatives: Vec::new(),
                });
            }
        } else if let Some(space) = directory.space_by_slug_or_name(hash_target) {
            let segment = if remainder.is_empty() {
                trimmed.to_owned()
            } else {
                remainder.to_owned()
            };
            return Some(CandidatePart {
                segment,
                action: ThoughtAction::RouteSpaceChief,
                org_id: space.org_id.clone(),
                space_id: Some(space.id.clone()),
                project: None,
                work_id: None,
                ask_id: None,
                trust_tier: ThoughtTrustTier::Internal,
                work_kind_hint: None,
                confidence: 1.0,
                stage: 0,
                rationale: Some(format!("Matched explicit space #{}", space.slug)),
                source_org_override: None,
                alternatives: Vec::new(),
            });
        }
    }

    // 3. Explicit `@<project|space>` or `chief:<slug>` leading prefix.
    let explicit_slug = clean_first
        .strip_prefix('@')
        .or_else(|| clean_first.strip_prefix("chief:"))
        .or_else(|| clean_first.strip_prefix("CHIEF:"));
    if let Some(slug) = explicit_slug {
        if let Some(project) = directory.project_by_slug_or_name(slug) {
            let segment = if remainder.is_empty() {
                trimmed.to_owned()
            } else {
                remainder.to_owned()
            };
            return Some(CandidatePart {
                segment,
                action: ThoughtAction::RouteProjectChief,
                org_id: project.org_id.clone(),
                space_id: project.space_id.clone(),
                project: Some(project.path.clone()),
                work_id: None,
                ask_id: None,
                trust_tier: ThoughtTrustTier::Internal,
                work_kind_hint: None,
                confidence: 1.0,
                stage: 0,
                rationale: Some(format!("Matched explicit project @{}", project.slug)),
                source_org_override: None,
                alternatives: Vec::new(),
            });
        }
        if let Some(space) = directory.space_by_slug_or_name(slug) {
            let segment = if remainder.is_empty() {
                trimmed.to_owned()
            } else {
                remainder.to_owned()
            };
            return Some(CandidatePart {
                segment,
                action: ThoughtAction::RouteSpaceChief,
                org_id: space.org_id.clone(),
                space_id: Some(space.id.clone()),
                project: None,
                work_id: None,
                ask_id: None,
                trust_tier: ThoughtTrustTier::Internal,
                work_kind_hint: None,
                confidence: 1.0,
                stage: 0,
                rationale: Some(format!("Matched explicit space @{}", space.slug)),
                source_org_override: None,
                alternatives: Vec::new(),
            });
        }
    }

    // 4. Active Focus-Lock deterministic fast path.
    if envelope.focus_locked {
        if let Some(work_id_str) = envelope.active_work_id.as_deref() {
            if let Ok(work_id) = work_id_str.trim().trim_start_matches('#').parse::<u64>() {
                if let Some(work) = directory.works.iter().find(|w| {
                    w.id == work_id
                        && (envelope.active_project.is_none()
                            || envelope.active_project.as_deref() == Some(w.project.as_str()))
                }) {
                    return Some(CandidatePart {
                        segment: trimmed.to_owned(),
                        action: ThoughtAction::AppendWork,
                        org_id: work.org_id.clone(),
                        space_id: work.space_id.clone(),
                        project: Some(work.project.clone()),
                        work_id: Some(work.id),
                        ask_id: None,
                        trust_tier: work.trust_tier,
                        work_kind_hint: None,
                        confidence: 1.0,
                        stage: 0,
                        rationale: Some(format!("Focus-locked to work #{}", work.id)),
                        source_org_override: None,
                        alternatives: Vec::new(),
                    });
                }
            }
        }
        if let Some(project_path) = envelope.active_project.as_deref() {
            if let Some(project) = directory.project_by_path(project_path) {
                return Some(CandidatePart {
                    segment: trimmed.to_owned(),
                    action: ThoughtAction::RouteProjectChief,
                    org_id: project.org_id.clone(),
                    space_id: project.space_id.clone(),
                    project: Some(project.path.clone()),
                    work_id: None,
                    ask_id: None,
                    trust_tier: ThoughtTrustTier::Internal,
                    work_kind_hint: None,
                    confidence: 1.0,
                    stage: 0,
                    rationale: Some(format!("Focus-locked to project {}", project.name)),
                    source_org_override: None,
                    alternatives: Vec::new(),
                });
            }
        }
        if let Some(space_id) = envelope.active_space_id.as_deref() {
            if let Some(space) = directory.space_by_id(space_id) {
                return Some(CandidatePart {
                    segment: trimmed.to_owned(),
                    action: ThoughtAction::RouteSpaceChief,
                    org_id: space.org_id.clone(),
                    space_id: Some(space.id.clone()),
                    project: None,
                    work_id: None,
                    ask_id: None,
                    trust_tier: ThoughtTrustTier::Internal,
                    work_kind_hint: None,
                    confidence: 1.0,
                    stage: 0,
                    rationale: Some(format!("Focus-locked to space {}", space.name)),
                    source_org_override: None,
                    alternatives: Vec::new(),
                });
            }
        }
    }

    None
}

fn split_leading_token(text: &str) -> (&str, &str) {
    match text
        .find(char::is_whitespace)
        .and_then(|idx| text.split_at_checked(idx))
    {
        Some((head, tail)) => (head, tail.trim()),
        None => (text, ""),
    }
}

fn match_explicit_ask<'a>(
    trimmed: &str,
    directory: &'a RoutingDirectory,
) -> Option<(&'a DirectoryAsk, String)> {
    let (first, rest) = split_leading_token(trimmed);
    let clean_first = first.trim_matches(|c: char| matches!(c, ',' | ':' | ';' | '—' | '-'));
    if clean_first.to_ascii_lowercase().starts_with("ask:")
        || clean_first.to_ascii_lowercase().starts_with("ask-")
    {
        if let Some(ask) = directory.ask_by_id_or_nonce(clean_first) {
            let cleaned = if rest.is_empty() {
                trimmed.to_owned()
            } else {
                rest.to_owned()
            };
            return Some((ask, cleaned));
        }
    }
    None
}

/// Builds Stage 1 prompt messages with a cached metadata-only directory prefix and zero
/// engineering/department assumptions (Rule #134).
pub(crate) fn build_stage1_messages(
    envelope: &ThoughtEnvelope,
    directory: &RoutingDirectory,
) -> Vec<RouterMessage> {
    let system_prompt = format!(
        "You are Sikemux's stateless Global Thought Router.\n\
         Route human thoughts across ANY organizational domain (operations, finance, legal, sales, \
         leadership, research, support, engineering, personal). Never assume fixed departments, \
         stages, or software workflows.\n\
         Rules:\n\
         1. If the thought contains multiple independent topics or targets, split it into atomic \
         parts. Each part's `segment` MUST contain ONLY the words relevant to that target — NEVER \
         copy another organization's or personal topic's words into that part.\n\
         2. If a single intent tries to transfer, copy, or send content from one organization into \
         a different organization, set `sourceOrgId` to the origin org and `orgId` to the target \
         org so core security guards enforce the boundary.\n\
         3. Only classify `trustTier` as \"internal\" or \"production\". Mark any external publish, \
         payment, customer communication, irreversible change, or production Ask as \"production\".\n\
         4. Respond with ONLY valid JSON (no markdown):\n\
         {{\"parts\":[{{\"segment\":\"...\",\"action\":\"answerAsk\"|\"appendWork\"|\"routeProjectChief\"|\"routeSpaceChief\"|\"spawnWork\"|\"escalateDisambiguate\",\
         \"orgId\":null|\"...\",\"sourceOrgId\":null|\"...\",\"spaceId\":null|\"...\",\"project\":null|\"slug_or_path\",\
         \"workId\":null|123,\"askId\":null|\"...\",\"trustTier\":\"internal\"|\"production\",\
         \"workKindHint\":null|\"finite\"|\"standing\",\"confidence\":0.0..1.0,\"rationale\":\"<=16 words\"}}]}}\n\n\
         {}",
        directory.rendered_prompt
    );

    let scrubbed_text = scrub_pii(&envelope.raw_text).text;
    let user_prompt = format!(
        "source={:?} activeSpace={} activeProject={} activeWork={} readUntrusted={}\n\
         THOUGHT:\n{}",
        envelope.source,
        envelope.active_space_id.as_deref().unwrap_or("-"),
        envelope.active_project.as_deref().unwrap_or("-"),
        envelope.active_work_id.as_deref().unwrap_or("-"),
        envelope.read_untrusted,
        scrubbed_text
    );

    vec![
        RouterMessage {
            role: "system",
            content: system_prompt,
            cache_ephemeral: true,
        },
        RouterMessage {
            role: "user",
            content: user_prompt,
            cache_ephemeral: false,
        },
    ]
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LlmRouterResponse {
    #[serde(default)]
    parts: Vec<LlmRoutedPart>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LlmRoutedPart {
    segment: String,
    action: ThoughtAction,
    #[serde(default)]
    org_id: Option<String>,
    #[serde(default)]
    source_org_id: Option<String>,
    #[serde(default)]
    space_id: Option<String>,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    work_id: Option<u64>,
    #[serde(default)]
    ask_id: Option<String>,
    #[serde(default)]
    trust_tier: ThoughtTrustTier,
    #[serde(default)]
    work_kind_hint: Option<ThoughtWorkKindHint>,
    #[serde(default)]
    confidence: f32,
    #[serde(default)]
    rationale: Option<String>,
}

async fn run_stage1(
    envelope: &ThoughtEnvelope,
    directory: &RoutingDirectory,
    backend: Option<&dyn RouterLlmBackend>,
) -> (Vec<CandidatePart>, Option<String>) {
    if let Some(backend) = backend {
        let messages = build_stage1_messages(envelope, directory);
        if let Ok(completion) = backend.complete(&messages, STAGE1_MAX_TOKENS).await {
            if let Ok(parts) = parse_stage1_response(&completion.text, directory) {
                if !parts.is_empty() {
                    return (parts, Some(completion.provider_label));
                }
            }
        }
    }

    // Safe local deterministic fallback when no non-org LLM is available or LLM returns invalid JSON.
    let chips = lexical_chips(&envelope.raw_text, directory);
    let confidence = if chips.is_empty() { 0.30 } else { 0.60 };
    (
        vec![CandidatePart {
            segment: envelope.raw_text.clone(),
            action: ThoughtAction::EscalateDisambiguate,
            org_id: None,
            space_id: envelope.active_space_id.clone(),
            project: envelope.active_project.clone(),
            work_id: None,
            ask_id: None,
            trust_tier: ThoughtTrustTier::Internal,
            work_kind_hint: None,
            confidence,
            stage: 1,
            rationale: Some(
                "No non-org LLM classifier response; pick a destination or keep as draft"
                    .to_owned(),
            ),
            source_org_override: None,
            alternatives: chips,
        }],
        None,
    )
}

fn parse_stage1_response(
    raw: &str,
    directory: &RoutingDirectory,
) -> Result<Vec<CandidatePart>, String> {
    let trimmed = raw.trim();
    let json_slice = extract_json_object(trimmed).unwrap_or(trimmed);
    let parsed: LlmRouterResponse = sikemux_base::json::from_str(json_slice)
        .map_err(|e| format!("invalid router JSON: {e}"))?;

    let mut out = Vec::with_capacity(parsed.parts.len());
    for part in parsed.parts {
        let resolved_ask = part
            .ask_id
            .as_deref()
            .and_then(|id| directory.ask_by_id_or_nonce(id));
        let resolved_project = part
            .project
            .as_deref()
            .and_then(|p| directory.project_by_slug_or_name(p));
        let resolved_space = part
            .space_id
            .as_deref()
            .and_then(|s| directory.space_by_slug_or_name(s))
            .or_else(|| {
                resolved_project
                    .and_then(|p| p.space_id.as_deref())
                    .and_then(|sid| directory.space_by_id(sid))
            });
        let resolved_work = part.work_id.and_then(|wid| {
            directory.works.iter().find(|w| {
                w.id == wid
                    && (resolved_project.is_none()
                        || resolved_project.is_some_and(|p| p.path == w.project))
                    && (resolved_space.is_none()
                        || resolved_space.is_some_and(|s| w.space_id.as_deref() == Some(&s.id)))
            })
        });

        let project_path = resolved_project
            .map(|p| p.path.clone())
            .or_else(|| resolved_work.map(|w| w.project.clone()))
            .or_else(|| resolved_ask.map(|a| a.project.clone()))
            .or(part.project);
        let space_id = resolved_space
            .map(|s| s.id.clone())
            .or_else(|| resolved_work.and_then(|w| w.space_id.clone()))
            .or_else(|| resolved_ask.and_then(|a| a.space_id.clone()))
            .or(part.space_id);
        let org_id = resolved_ask
            .and_then(|a| a.org_id.clone())
            .or_else(|| resolved_work.and_then(|w| w.org_id.clone()))
            .or_else(|| resolved_project.and_then(|p| p.org_id.clone()))
            .or_else(|| resolved_space.and_then(|s| s.org_id.clone()))
            .or(part.org_id);
        let trust_tier = if part.trust_tier.is_production()
            || resolved_ask.is_some_and(|a| a.trust_tier.is_production())
            || resolved_work.is_some_and(|w| w.trust_tier.is_production())
        {
            ThoughtTrustTier::Production
        } else {
            ThoughtTrustTier::Internal
        };

        out.push(CandidatePart {
            segment: part.segment.trim().to_owned(),
            action: part.action,
            org_id,
            space_id,
            project: project_path,
            work_id: resolved_work.map(|w| w.id).or(part.work_id),
            ask_id: resolved_ask.map(|a| a.id.clone()).or(part.ask_id),
            trust_tier,
            work_kind_hint: part.work_kind_hint,
            confidence: part.confidence.clamp(0.0, 1.0),
            stage: 1,
            rationale: part.rationale,
            source_org_override: part.source_org_id,
            alternatives: Vec::new(),
        });
    }
    Ok(out)
}

fn extract_json_object(raw: &str) -> Option<&str> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    raw.get(start..=end)
}

/// Mandatory per-org segment scrubber: removes PII/secrets from every part, and in compound
/// multi-scope dumps strips any leaked foreign-part clauses or foreign org/space/project markers
/// so Org A never receives Org B's or personal text.
fn scrub_compound_segments(parts: &mut [CandidatePart], directory: &RoutingDirectory) {
    let original_segments: Vec<(Option<String>, Option<String>, String)> = parts
        .iter()
        .map(|p| (p.org_id.clone(), p.space_id.clone(), p.segment.clone()))
        .collect();

    for (idx, part) in parts.iter_mut().enumerate() {
        let mut cleaned = scrub_pii(&part.segment).text;

        if original_segments.len() > 1 {
            // Strip exact foreign segments that differ in org/space scope if the splitter leaked them.
            for (other_idx, (other_org, other_space, other_seg)) in
                original_segments.iter().enumerate()
            {
                if other_idx == idx {
                    continue;
                }
                let different_scope = other_org != &part.org_id || other_space != &part.space_id;
                if different_scope && other_seg.len() >= 12 {
                    cleaned = remove_case_insensitive(&cleaned, other_seg);
                }
            }

            // Strip foreign org labels/ids and foreign org space/project tags when targeting a different scope.
            for other_org in directory.org_ids() {
                if part.org_id.as_deref() == Some(other_org.as_str()) {
                    continue;
                }
                if let Some(label) = directory.org_label_for(&other_org) {
                    if label.len() >= 3 {
                        cleaned = remove_case_insensitive_phrase(&cleaned, label);
                    }
                }
                if other_org.len() >= 3 {
                    cleaned = remove_case_insensitive_phrase(&cleaned, &other_org);
                }
                for space in &directory.spaces {
                    if space.org_id.as_deref() == Some(other_org.as_str()) {
                        cleaned = strip_foreign_mention(&cleaned, &format!("@{}", space.slug));
                        cleaned = strip_foreign_mention(&cleaned, &format!("#{}", space.slug));
                        if space.name.len() >= 3 {
                            cleaned = remove_case_insensitive_phrase(&cleaned, &space.name);
                        }
                    }
                }
                for project in &directory.projects {
                    if project.org_id.as_deref() == Some(other_org.as_str()) {
                        cleaned = strip_foreign_mention(&cleaned, &format!("@{}", project.slug));
                    }
                }
            }
        }

        part.segment = cleaned
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .trim_matches(|c: char| matches!(c, ';' | ',' | '-' | '—'))
            .trim()
            .to_owned();
    }
}

fn remove_case_insensitive(haystack: &str, needle: &str) -> String {
    let lower_h = haystack.to_ascii_lowercase();
    let lower_n = needle.to_ascii_lowercase();
    if lower_n.is_empty() {
        return haystack.to_owned();
    }
    let Some(pos) = lower_h.find(&lower_n) else {
        return haystack.to_owned();
    };
    let end = pos + needle.len();
    match (haystack.get(..pos), haystack.get(end..)) {
        (Some(before), Some(after)) => format!("{before}{after}"),
        _ => haystack.to_owned(),
    }
}

fn remove_case_insensitive_phrase(haystack: &str, phrase: &str) -> String {
    let lower_n = phrase.to_ascii_lowercase();
    if lower_n.len() < 3 {
        return haystack.to_owned();
    }
    let mut current = haystack.to_owned();
    loop {
        let lower_h = current.to_ascii_lowercase();
        let found = lower_h.match_indices(&lower_n).find(|(idx, _)| {
            let before_ok = *idx == 0
                || lower_h
                    .get(..*idx)
                    .and_then(|s| s.chars().next_back())
                    .is_none_or(|c| !c.is_alphanumeric());
            let after_idx = *idx + lower_n.len();
            let after_ok = after_idx >= lower_h.len()
                || lower_h
                    .get(after_idx..)
                    .and_then(|s| s.chars().next())
                    .is_none_or(|c| !c.is_alphanumeric());
            before_ok && after_ok
        });
        let Some((pos, _)) = found else {
            break;
        };
        let end = pos + phrase.len();
        match (current.get(..pos), current.get(end..)) {
            (Some(before), Some(after)) => {
                current = format!("{before}{after}");
            }
            _ => break,
        }
    }
    current
}

fn strip_foreign_mention(text: &str, token: &str) -> String {
    let lower_tok = token.to_ascii_lowercase();
    text.split_whitespace()
        .filter(|word| {
            let trimmed = word
                .trim_matches(|c: char| matches!(c, ',' | '.' | ';' | ':' | '(' | ')' | '"' | '\''))
                .to_ascii_lowercase();
            trimmed != lower_tok
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Detects distinct organizations explicitly referenced inside a single atomic segment.
fn referenced_orgs_in_text(text: &str, directory: &RoutingDirectory) -> BTreeSet<String> {
    let lower = text.to_ascii_lowercase();
    let mut found = BTreeSet::new();
    for space in &directory.spaces {
        let Some(org_id) = &space.org_id else {
            continue;
        };
        if mentions_word(&lower, &space.name.to_ascii_lowercase())
            || mentions_word(&lower, &space.slug)
            || mentions_word(&lower, &org_id.to_ascii_lowercase())
            || space
                .org_label
                .as_deref()
                .is_some_and(|label| mentions_word(&lower, &label.to_ascii_lowercase()))
        {
            found.insert(org_id.clone());
        }
    }
    for project in &directory.projects {
        let Some(org_id) = &project.org_id else {
            continue;
        };
        if mentions_word(&lower, &project.slug)
            || mentions_word(&lower, &project.name.to_ascii_lowercase())
        {
            found.insert(org_id.clone());
        }
    }
    found
}

fn mentions_word(haystack_lower: &str, needle_lower: &str) -> bool {
    if needle_lower.len() < 3 {
        return false;
    }
    for (idx, _) in haystack_lower.match_indices(needle_lower) {
        let before_ok = idx == 0
            || haystack_lower
                .get(..idx)
                .and_then(|s| s.chars().next_back())
                .is_none_or(|c| !c.is_alphanumeric());
        let after_idx = idx + needle_lower.len();
        let after_ok = after_idx >= haystack_lower.len()
            || haystack_lower
                .get(after_idx..)
                .and_then(|s| s.chars().next())
                .is_none_or(|c| !c.is_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
    }
    false
}

/// Enforces `space/taint.rs` cross-org hard blocks, `read_untrusted` restrictions, structural
/// `Production` trust gates, and confidence/ambiguity thresholds per part (partial execution).
fn finalize_parts(
    envelope: &ThoughtEnvelope,
    directory: &RoutingDirectory,
    taint: &TaintRegistry,
    candidates: Vec<CandidatePart>,
) -> Vec<RoutedPartView> {
    let is_single_intent = candidates.len() == 1;
    let mut out = Vec::with_capacity(candidates.len());

    for (idx, part) in candidates.into_iter().enumerate() {
        let part_idx = idx as u16;
        let eval_agent_id = format!("thought-router:{}:{part_idx}", envelope.dump_id);

        if envelope.read_untrusted {
            taint.mark_untrusted(&eval_agent_id, "untrusted thought dump input");
        }

        // Determine source org taint for single-intent cross-org bridging checks.
        let mut source_orgs = BTreeSet::new();
        if let Some(src_org) = &part.source_org_override {
            source_orgs.insert(src_org.clone());
        }
        if is_single_intent {
            for org in referenced_orgs_in_text(&part.segment, directory) {
                if part.org_id.as_deref() != Some(org.as_str()) {
                    source_orgs.insert(org);
                }
            }
        }
        for src_org in &source_orgs {
            taint.mark_org(&eval_agent_id, src_org);
        }

        let target_write = match (&part.org_id, &part.space_id) {
            (Some(org_id), Some(space_id)) => WriteTarget::Space {
                space_id: space_id.as_str(),
                org_id: Some(org_id.as_str()),
            },
            (Some(org_id), None) => WriteTarget::Org {
                org_id: org_id.as_str(),
            },
            (None, Some(space_id)) => WriteTarget::Space {
                space_id: space_id.as_str(),
                org_id: None,
            },
            (None, None) => WriteTarget::Personal,
        };

        let caller_org = part
            .source_org_override
            .as_deref()
            .or_else(|| source_orgs.iter().next().map(String::as_str));
        let boundary_check = taint.check_space_boundary_write(
            Some(&eval_agent_id),
            None,
            caller_org,
            target_write,
            directory.is_multi_org(),
        );
        taint.clear(&eval_agent_id);

        let org_label = part
            .org_id
            .as_deref()
            .and_then(|oid| directory.org_label_for(oid))
            .map(str::to_owned);
        let space_label = part
            .space_id
            .as_deref()
            .and_then(|sid| directory.space_by_id(sid))
            .map(|s| s.name.clone());
        let project_label = part
            .project
            .as_deref()
            .and_then(|path| directory.project_by_path(path))
            .map(|p| p.name.clone());
        let (target_agent_cli, target_chief_name, target_work_title) = resolve_target_meta(
            directory,
            part.project.as_deref(),
            part.space_id.as_deref(),
            part.work_id,
        );

        // Guard 1: Cross-org boundary hard-block via space/taint.rs.
        if let Err(reason) = boundary_check {
            out.push(RoutedPartView {
                part_idx,
                cleaned_segment: part.segment,
                action: part.action,
                state: ThoughtDispatchState::BlockedBoundary,
                trust_tier: part.trust_tier,
                work_kind_hint: part.work_kind_hint,
                org_id: part.org_id,
                org_label,
                space_id: part.space_id,
                space_label,
                project: part.project,
                project_label,
                target_agent_id: None,
                target_agent_cli,
                target_chief_name,
                target_work_id: part.work_id,
                target_work_title,
                target_ask_id: part.ask_id,
                prefilled_answer: None,
                confidence: part.confidence,
                stage: part.stage,
                rationale: part.rationale,
                blocked_reason: Some(reason),
                chips: Vec::new(),
                grace_until_ms: None,
                retract_until_ms: None,
                queued_message_id: None,
            });
            continue;
        }

        // Guard 2: Production trust tier structurally blocks auto-execution even at confidence 1.00.
        let is_production = part.trust_tier.is_production()
            || part.ask_id.as_deref().is_some_and(|id| {
                directory
                    .ask_by_id_or_nonce(id)
                    .is_some_and(|ask| ask.trust_tier.is_production())
            })
            || part.work_id.is_some_and(|wid| {
                directory.works.iter().any(|w| {
                    w.id == wid
                        && part.project.as_deref() == Some(w.project.as_str())
                        && w.trust_tier.is_production()
                })
            });

        if is_production {
            out.push(RoutedPartView {
                part_idx,
                cleaned_segment: part.segment.clone(),
                action: part.action,
                state: ThoughtDispatchState::AwaitingConfirmation,
                trust_tier: ThoughtTrustTier::Production,
                work_kind_hint: part.work_kind_hint,
                org_id: part.org_id,
                org_label,
                space_id: part.space_id,
                space_label,
                project: part.project,
                project_label,
                target_agent_id: None,
                target_agent_cli,
                target_chief_name,
                target_work_id: part.work_id,
                target_work_title,
                target_ask_id: part.ask_id,
                prefilled_answer: Some(part.segment),
                confidence: part.confidence,
                stage: part.stage,
                rationale: Some(part.rationale.unwrap_or_else(|| {
                    "Production trust tier requires explicit human confirmation".to_owned()
                })),
                blocked_reason: Some(
                    "Production-tagged actions and Asks never auto-execute; confirm explicitly"
                        .to_owned(),
                ),
                chips: Vec::new(),
                grace_until_ms: None,
                retract_until_ms: None,
                queued_message_id: None,
            });
            continue;
        }

        // Guard 3: Untrusted input cannot auto-answer Asks.
        if envelope.read_untrusted && part.action == ThoughtAction::AnswerAsk {
            out.push(RoutedPartView {
                part_idx,
                cleaned_segment: part.segment.clone(),
                action: part.action,
                state: ThoughtDispatchState::AwaitingConfirmation,
                trust_tier: part.trust_tier,
                work_kind_hint: part.work_kind_hint,
                org_id: part.org_id,
                org_label,
                space_id: part.space_id,
                space_label,
                project: part.project,
                project_label,
                target_agent_id: None,
                target_agent_cli,
                target_chief_name,
                target_work_id: part.work_id,
                target_work_title,
                target_ask_id: part.ask_id,
                prefilled_answer: Some(part.segment),
                confidence: part.confidence,
                stage: part.stage,
                rationale: part.rationale,
                blocked_reason: Some(
                    "Untrusted input cannot auto-answer an Ask without human confirmation"
                        .to_owned(),
                ),
                chips: Vec::new(),
                grace_until_ms: None,
                retract_until_ms: None,
                queued_message_id: None,
            });
            continue;
        }

        // Guard 4: Confidence & ambiguity thresholds.
        let has_concrete_target = part.ask_id.is_some()
            || part.work_id.is_some()
            || part.project.is_some()
            || part.space_id.is_some();

        if part.action != ThoughtAction::EscalateDisambiguate
            && has_concrete_target
            && part.confidence >= AUTO_ROUTE_CONFIDENCE
        {
            out.push(RoutedPartView {
                part_idx,
                cleaned_segment: part.segment,
                action: part.action,
                state: ThoughtDispatchState::GraceHold,
                trust_tier: ThoughtTrustTier::Internal,
                work_kind_hint: part.work_kind_hint,
                org_id: part.org_id,
                org_label,
                space_id: part.space_id,
                space_label,
                project: part.project,
                project_label,
                target_agent_id: None,
                target_agent_cli,
                target_chief_name,
                target_work_id: part.work_id,
                target_work_title,
                target_ask_id: part.ask_id,
                prefilled_answer: None,
                confidence: part.confidence,
                stage: part.stage,
                rationale: part.rationale,
                blocked_reason: None,
                chips: Vec::new(),
                grace_until_ms: Some(envelope.now_ms.saturating_add(GRACE_HOLD_MS)),
                retract_until_ms: Some(
                    envelope
                        .now_ms
                        .saturating_add(GRACE_HOLD_MS)
                        .saturating_add(RETRACT_WINDOW_MS),
                ),
                queued_message_id: None,
            });
        } else if part.confidence >= DISAMBIGUATE_CONFIDENCE {
            let mut chips = if part.alternatives.is_empty() {
                build_disambiguation_chips(&part, directory)
            } else {
                part.alternatives
            };
            if chips.is_empty() {
                chips = lexical_chips(&part.segment, directory);
            }
            let state = if chips.is_empty() {
                ThoughtDispatchState::TriageDraft
            } else {
                ThoughtDispatchState::Disambiguate
            };
            out.push(RoutedPartView {
                part_idx,
                cleaned_segment: part.segment,
                action: if state == ThoughtDispatchState::Disambiguate {
                    ThoughtAction::EscalateDisambiguate
                } else {
                    part.action
                },
                state,
                trust_tier: ThoughtTrustTier::Internal,
                work_kind_hint: part.work_kind_hint,
                org_id: part.org_id,
                org_label,
                space_id: part.space_id,
                space_label,
                project: part.project,
                project_label,
                target_agent_id: None,
                target_agent_cli,
                target_chief_name,
                target_work_id: part.work_id,
                target_work_title,
                target_ask_id: part.ask_id,
                prefilled_answer: None,
                confidence: part.confidence,
                stage: part.stage,
                rationale: part.rationale,
                blocked_reason: None,
                chips,
                grace_until_ms: None,
                retract_until_ms: None,
                queued_message_id: None,
            });
        } else {
            out.push(RoutedPartView {
                part_idx,
                cleaned_segment: part.segment,
                action: ThoughtAction::EscalateDisambiguate,
                state: ThoughtDispatchState::TriageDraft,
                trust_tier: ThoughtTrustTier::Internal,
                work_kind_hint: part.work_kind_hint,
                org_id: part.org_id,
                org_label,
                space_id: part.space_id,
                space_label,
                project: part.project,
                project_label,
                target_agent_id: None,
                target_agent_cli,
                target_chief_name,
                target_work_id: part.work_id,
                target_work_title,
                target_ask_id: part.ask_id,
                prefilled_answer: None,
                confidence: part.confidence,
                stage: part.stage,
                rationale: part.rationale,
                blocked_reason: None,
                chips: part.alternatives,
                grace_until_ms: None,
                retract_until_ms: None,
                queued_message_id: None,
            });
        }
    }

    out
}

fn resolve_target_meta(
    directory: &RoutingDirectory,
    project: Option<&str>,
    space_id: Option<&str>,
    work_id: Option<u64>,
) -> (Option<String>, Option<String>, Option<String>) {
    let resolved_project = project.and_then(|path| directory.project_by_path(path));
    let resolved_space = space_id
        .and_then(|sid| directory.space_by_id(sid))
        .or_else(|| {
            resolved_project
                .and_then(|p| p.space_id.as_deref())
                .and_then(|sid| directory.space_by_id(sid))
        });
    let agent_cli = resolved_project
        .and_then(|p| p.chief_cli.clone())
        .or_else(|| resolved_space.and_then(|s| s.chief_cli.clone()));
    let chief_name = resolved_project
        .and_then(|p| p.chief_name.clone())
        .or_else(|| resolved_space.and_then(|s| s.chief_name.clone()));
    let work_title = work_id.and_then(|wid| {
        directory
            .work_by_id_and_project(wid, project)
            .map(|w| w.title.clone())
    });
    (agent_cli, chief_name, work_title)
}

fn chip_from_ask(
    ask: &DirectoryAsk,
    directory: &RoutingDirectory,
    confidence: f32,
) -> DisambiguationChip {
    let space_label = ask
        .space_id
        .as_deref()
        .and_then(|sid| directory.space_by_id(sid))
        .map(|s| s.name.clone());
    let org_label = ask
        .org_id
        .as_deref()
        .and_then(|oid| directory.org_label_for(oid))
        .map(str::to_owned);
    let project_entry = directory.project_by_path(&ask.project);
    DisambiguationChip {
        chip_id: format!("chip-ask-{}", ask.id),
        label: format!("Answer Ask {}: {}", ask.nonce, ask.title),
        org_id: ask.org_id.clone(),
        org_label,
        space_id: ask.space_id.clone(),
        space_label,
        project: Some(ask.project.clone()),
        project_label: project_entry.map(|p| p.name.clone()),
        work_id: None,
        target_work_title: None,
        target_agent_cli: project_entry.and_then(|p| p.chief_cli.clone()),
        ask_id: Some(ask.id.clone()),
        action: ThoughtAction::AnswerAsk,
        trust_tier: ask.trust_tier,
        confidence,
    }
}

fn build_disambiguation_chips(
    part: &CandidatePart,
    directory: &RoutingDirectory,
) -> Vec<DisambiguationChip> {
    let mut chips = Vec::new();
    if let Some(project_path) = part.project.as_deref() {
        if let Some(project) = directory.project_by_path(project_path) {
            let work_title = part.work_id.and_then(|wid| {
                directory
                    .work_by_id_and_project(wid, Some(project_path))
                    .map(|w| w.title.clone())
            });
            chips.push(DisambiguationChip {
                chip_id: format!("chip-proj-{}", project.slug),
                label: project.name.clone(),
                org_id: project.org_id.clone(),
                org_label: project.org_label.clone(),
                space_id: project.space_id.clone(),
                space_label: project
                    .space_id
                    .as_deref()
                    .and_then(|sid| directory.space_by_id(sid))
                    .map(|s| s.name.clone()),
                project: Some(project.path.clone()),
                project_label: Some(project.name.clone()),
                work_id: part.work_id,
                target_work_title: work_title,
                target_agent_cli: project.chief_cli.clone(),
                ask_id: part.ask_id.clone(),
                action: if part.action == ThoughtAction::EscalateDisambiguate {
                    ThoughtAction::RouteProjectChief
                } else {
                    part.action
                },
                trust_tier: part.trust_tier,
                confidence: part.confidence,
            });
        }
    } else if let Some(space_id) = part.space_id.as_deref() {
        if let Some(space) = directory.space_by_id(space_id) {
            chips.push(DisambiguationChip {
                chip_id: format!("chip-space-{}", space.slug),
                label: space.name.clone(),
                org_id: space.org_id.clone(),
                org_label: space.org_label.clone(),
                space_id: Some(space.id.clone()),
                space_label: Some(space.name.clone()),
                project: None,
                project_label: None,
                work_id: part.work_id,
                target_work_title: None,
                target_agent_cli: space.chief_cli.clone(),
                ask_id: part.ask_id.clone(),
                action: ThoughtAction::RouteSpaceChief,
                trust_tier: part.trust_tier,
                confidence: part.confidence,
            });
        }
    }
    for extra in lexical_chips(&part.segment, directory) {
        if chips.len() >= 3 {
            break;
        }
        if !chips.iter().any(|c| c.chip_id == extra.chip_id) {
            chips.push(extra);
        }
    }
    chips.truncate(3);
    chips
}

fn lexical_chips(text: &str, directory: &RoutingDirectory) -> Vec<DisambiguationChip> {
    let lower = text.to_ascii_lowercase();
    let mut scored: Vec<(usize, DisambiguationChip)> = Vec::new();

    for project in &directory.projects {
        let mut score = 0usize;
        if mentions_word(&lower, &project.slug)
            || mentions_word(&lower, &project.name.to_ascii_lowercase())
        {
            score += 3;
        }
        for owned in &project.owns {
            if mentions_word(&lower, &owned.to_ascii_lowercase()) {
                score += 2;
            }
        }
        if score > 0 {
            scored.push((
                score,
                DisambiguationChip {
                    chip_id: format!("chip-proj-{}", project.slug),
                    label: project.name.clone(),
                    org_id: project.org_id.clone(),
                    org_label: project.org_label.clone(),
                    space_id: project.space_id.clone(),
                    space_label: project
                        .space_id
                        .as_deref()
                        .and_then(|sid| directory.space_by_id(sid))
                        .map(|s| s.name.clone()),
                    project: Some(project.path.clone()),
                    project_label: Some(project.name.clone()),
                    work_id: None,
                    target_work_title: None,
                    target_agent_cli: project.chief_cli.clone(),
                    ask_id: None,
                    action: ThoughtAction::RouteProjectChief,
                    trust_tier: ThoughtTrustTier::Internal,
                    confidence: 0.65,
                },
            ));
        }
    }

    for space in &directory.spaces {
        if mentions_word(&lower, &space.slug)
            || mentions_word(&lower, &space.name.to_ascii_lowercase())
        {
            scored.push((
                2,
                DisambiguationChip {
                    chip_id: format!("chip-space-{}", space.slug),
                    label: space.name.clone(),
                    org_id: space.org_id.clone(),
                    org_label: space.org_label.clone(),
                    space_id: Some(space.id.clone()),
                    space_label: Some(space.name.clone()),
                    project: None,
                    project_label: None,
                    work_id: None,
                    target_work_title: None,
                    target_agent_cli: space.chief_cli.clone(),
                    ask_id: None,
                    action: ThoughtAction::RouteSpaceChief,
                    trust_tier: ThoughtTrustTier::Internal,
                    confidence: 0.62,
                },
            ));
        }
    }

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.chip_id.cmp(&b.1.chip_id)));
    scored.into_iter().take(3).map(|(_, chip)| chip).collect()
}

fn make_triage_part(part_idx: u16, segment: String, stage: u8, rationale: &str) -> RoutedPartView {
    RoutedPartView {
        part_idx,
        cleaned_segment: segment,
        action: ThoughtAction::EscalateDisambiguate,
        state: ThoughtDispatchState::TriageDraft,
        trust_tier: ThoughtTrustTier::Internal,
        work_kind_hint: None,
        org_id: None,
        org_label: None,
        space_id: None,
        space_label: None,
        project: None,
        project_label: None,
        target_agent_id: None,
        target_agent_cli: None,
        target_chief_name: None,
        target_work_id: None,
        target_work_title: None,
        target_ask_id: None,
        prefilled_answer: None,
        confidence: 0.0,
        stage,
        rationale: Some(rationale.to_owned()),
        blocked_reason: None,
        chips: Vec::new(),
        grace_until_ms: None,
        retract_until_ms: None,
        queued_message_id: None,
    }
}
