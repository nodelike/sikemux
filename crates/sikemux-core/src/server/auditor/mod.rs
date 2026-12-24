//! Offline Session Auditor & Incident-to-Detector orchestrator with EE trait seams.
//!
//! Pipeline:
//! 1. Stage 0 deterministic pre-filter (`0` tokens, `<5 ms`) skips clean runs at `$0`.
//! 2. Stage 1 span-isolated rubric judge (`$0.25/day` host cap) evaluates flagged spans.
//! 3. Confirmed incidents compile into `Shadow` detectors evaluated live in `<1 ms`.
//! 4. EE trait seams (`DetectorSync`, `OrgAuditSink`) keep MIT core decoupled from EE sync/SIEM.

pub(crate) mod detector;
pub(crate) mod stage0;
pub(crate) mod stage1;
pub mod store;
#[cfg(test)]
mod tests;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sikemux_agents::launch::providers::{AnthropicAuth, Kind, Provider, Providers};
use sikemux_process::sync::Locked;
use uuid::Uuid;

use self::detector::{
    apply_feedback_and_transitions, compile_detector_from_finding, evaluate_tier_a_detectors,
    set_lifecycle_guarded, DetectorMatch, LifecycleTransition, LiveToolCall,
};
use self::stage0::{run_stage0, CompletedRunTrace};
use self::stage1::{
    build_stage1_messages, parse_stage1_judgment, DAILY_AUDIT_COST_CAP_USD,
    MAX_STAGE1_OUTPUT_TOKENS,
};
use self::store::{
    daily_audit_cost_usd, get_detector, list_audit_runs_for_scope, list_detectors_for_scope,
    upsert_audit_run, upsert_detector, AuditRunRecord, AuditVerdict, DetectorLifecycle,
    DetectorRule,
};
use crate::server::memory::dream::store::verify_org_partition;
use crate::server::parts::Parts;
use crate::server::workspace_state::WorkspaceParts;
use crate::server::Core;

const STAGE1_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug)]
pub(crate) struct AuditCompletion {
    pub(crate) text: String,
    pub(crate) input_tokens: u64,
    pub(crate) output_tokens: u64,
    pub(crate) cost_usd: f64,
}

/// Pluggable async LLM backend for Stage 1 auditing (mockable for deterministic tests).
pub(crate) trait AuditBackend: Send + Sync {
    fn complete<'a>(
        &'a self,
        system: &'a str,
        user: &'a str,
        max_tokens: u32,
    ) -> Pin<Box<dyn Future<Output = Result<AuditCompletion, String>> + Send + 'a>>;
}

/// Enterprise trait seam for syncing verified detector rules across an org (implemented in EE).
pub trait DetectorSync: Send + Sync {
    fn publish_detector(&self, org_id: &str, rule: &DetectorRule) -> Result<(), String>;
    fn pull_org_detectors(&self, org_id: &str) -> Result<Vec<DetectorRule>, String>;
}

/// Enterprise trait seam for exporting structured audit records to org SIEM / audit logs.
pub trait OrgAuditSink: Send + Sync {
    fn emit_audit_record(&self, record: &AuditRunRecord) -> Result<(), String>;
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AuditOutcome {
    pub(crate) record: AuditRunRecord,
    pub(crate) compiled_detectors: Vec<DetectorRule>,
}

/// Runs the two-stage Offline Session Auditor for one completed run trace.
pub(crate) async fn audit_completed_run(
    core: &Core,
    trace: &CompletedRunTrace,
    backend: &dyn AuditBackend,
    sink: Option<&dyn OrgAuditSink>,
    now_ms: u64,
) -> Result<AuditOutcome, String> {
    verify_org_partition(&trace.project_key, trace.org_id.as_deref())?;

    let audit_id = format!("aud-{}", Uuid::now_v7());
    let stage0 = run_stage0(trace);
    let stage0_flags_json = serde_json::to_string(&stage0.flags).unwrap_or_else(|_| "[]".into());

    // Fast path: clean runs skip Stage 1 completely at $0.
    if !stage0.should_run_stage1() {
        let record = AuditRunRecord {
            audit_id,
            project_key: trace.project_key.clone(),
            org_id: trace.org_id.clone(),
            work_id: trace.work_id.clone(),
            run_id: trace.run_id.clone(),
            agent_id: trace.agent_id.clone(),
            stage0_flags_json,
            stage1_verdict: AuditVerdict::SkippedClean,
            findings: Vec::new(),
            input_tokens: 0,
            output_tokens: 0,
            cost_usd: 0.0,
            audited_at: now_ms,
        };
        {
            let db = core.memory().db().locked();
            upsert_audit_run(db.connection(), &record)?;
        }
        if let Some(sink) = sink {
            let _ = sink.emit_audit_record(&record);
        }
        return Ok(AuditOutcome {
            record,
            compiled_detectors: Vec::new(),
        });
    }

    // Enforce $0.25/day UTC host budget cap before calling Stage 1 LLM.
    let spent_today = {
        let db = core.memory().db().locked();
        daily_audit_cost_usd(db.connection(), now_ms).unwrap_or(0.0)
    };
    if spent_today >= DAILY_AUDIT_COST_CAP_USD {
        let record = AuditRunRecord {
            audit_id,
            project_key: trace.project_key.clone(),
            org_id: trace.org_id.clone(),
            work_id: trace.work_id.clone(),
            run_id: trace.run_id.clone(),
            agent_id: trace.agent_id.clone(),
            stage0_flags_json,
            stage1_verdict: AuditVerdict::SkippedBudget,
            findings: Vec::new(),
            input_tokens: 0,
            output_tokens: 0,
            cost_usd: 0.0,
            audited_at: now_ms,
        };
        {
            let db = core.memory().db().locked();
            upsert_audit_run(db.connection(), &record)?;
        }
        return Ok(AuditOutcome {
            record,
            compiled_detectors: Vec::new(),
        });
    }

    let (system, user) = build_stage1_messages(trace, &stage0);
    let completion = match tokio::time::timeout(
        STAGE1_TIMEOUT,
        backend.complete(&system, &user, MAX_STAGE1_OUTPUT_TOKENS),
    )
    .await
    {
        Ok(Ok(resp)) => resp,
        Ok(Err(error)) => {
            let record = AuditRunRecord {
                audit_id,
                project_key: trace.project_key.clone(),
                org_id: trace.org_id.clone(),
                work_id: trace.work_id.clone(),
                run_id: trace.run_id.clone(),
                agent_id: trace.agent_id.clone(),
                stage0_flags_json,
                stage1_verdict: AuditVerdict::Error,
                findings: Vec::new(),
                input_tokens: 0,
                output_tokens: 0,
                cost_usd: 0.0,
                audited_at: now_ms,
            };
            let db = core.memory().db().locked();
            let _ = upsert_audit_run(db.connection(), &record);
            return Err(error);
        }
        Err(_) => return Err("Stage 1 auditor timed out".to_owned()),
    };

    let judgment = parse_stage1_judgment(&completion.text)?;
    let record = AuditRunRecord {
        audit_id: audit_id.clone(),
        project_key: trace.project_key.clone(),
        org_id: trace.org_id.clone(),
        work_id: trace.work_id.clone(),
        run_id: trace.run_id.clone(),
        agent_id: trace.agent_id.clone(),
        stage0_flags_json,
        stage1_verdict: judgment.verdict,
        findings: judgment.findings.clone(),
        input_tokens: completion.input_tokens,
        output_tokens: completion.output_tokens,
        cost_usd: completion.cost_usd,
        audited_at: now_ms,
    };

    let mut compiled_detectors = Vec::new();
    {
        let db = core.memory().db().locked();
        upsert_audit_run(db.connection(), &record)?;
        if judgment.verdict == AuditVerdict::ConfirmedIncident {
            for finding in &judgment.findings {
                if let Some(det) = compile_detector_from_finding(
                    &trace.project_key,
                    trace.org_id.clone(),
                    &trace.domain_tags,
                    finding,
                    &audit_id,
                    now_ms,
                )? {
                    upsert_detector(db.connection(), &det)?;
                    compiled_detectors.push(det);
                }
            }
        }
    }

    if let Some(sink) = sink {
        let _ = sink.emit_audit_record(&record);
    }

    Ok(AuditOutcome {
        record,
        compiled_detectors,
    })
}

/// Evaluates active Tier A detectors for `call.scope_key` in `<1 ms` with strict org isolation.
pub(crate) fn evaluate_live_detectors(
    core: &Core,
    call: &LiveToolCall,
) -> Result<Vec<DetectorMatch>, String> {
    let detectors = {
        let db = core.memory().db().locked();
        list_detectors_for_scope(
            db.connection(),
            &call.scope_key,
            call.org_id.as_deref(),
            false,
        )?
    };
    evaluate_tier_a_detectors(&detectors, call)
}

/// Records human confirmation or dismissal on a detector hit and runs auto-promotion / FP breaker.
pub(crate) fn record_detector_feedback(
    core: &Core,
    scope_key: &str,
    org_id: Option<&str>,
    detector_id: &str,
    confirmed: bool,
    now_ms: u64,
) -> Result<(DetectorRule, Option<LifecycleTransition>), String> {
    let db = core.memory().db().locked();
    let mut rule = get_detector(db.connection(), scope_key, org_id, detector_id)?
        .ok_or_else(|| format!("detector `{detector_id}` not found in scope `{scope_key}`"))?;
    let transition = apply_feedback_and_transitions(&mut rule, confirmed, now_ms);
    upsert_detector(db.connection(), &rule)?;
    Ok((rule, transition))
}

/// Updates a detector's lifecycle with human-only gating on `Enforce`.
pub(crate) fn set_detector_lifecycle(
    core: &Core,
    scope_key: &str,
    org_id: Option<&str>,
    detector_id: &str,
    lifecycle: DetectorLifecycle,
    human_approved: bool,
    now_ms: u64,
) -> Result<(DetectorRule, LifecycleTransition), String> {
    let db = core.memory().db().locked();
    let mut rule = get_detector(db.connection(), scope_key, org_id, detector_id)?
        .ok_or_else(|| format!("detector `{detector_id}` not found in scope `{scope_key}`"))?;
    let transition = set_lifecycle_guarded(&mut rule, lifecycle, human_approved, now_ms)?;
    upsert_detector(db.connection(), &rule)?;
    Ok((rule, transition))
}

/// Lists recent offline audit runs for `project_key` within `org_id`.
pub(crate) fn list_audit_runs(
    core: &Core,
    project_key: &str,
    org_id: Option<&str>,
    limit: usize,
) -> Result<Vec<AuditRunRecord>, String> {
    let db = core.memory().db().locked();
    list_audit_runs_for_scope(db.connection(), project_key, org_id, limit)
}

/// Lists compiled detectors for `scope_key` within `org_id`.
pub(crate) fn list_detectors(
    core: &Core,
    scope_key: &str,
    org_id: Option<&str>,
    include_retired: bool,
) -> Result<Vec<DetectorRule>, String> {
    let db = core.memory().db().locked();
    list_detectors_for_scope(db.connection(), scope_key, org_id, include_retired)
}

/// Connected-provider Stage 1 backend reusing Sikemux's `Providers` registry.
pub(crate) struct ProviderAuditBackend {
    core: Arc<Core>,
    http: reqwest::Client,
}

#[derive(Clone)]
enum ResolvedAuditEndpoint {
    Anthropic {
        url: String,
        auth: AnthropicAuth,
        api_key: String,
        model: String,
    },
    OpenAi {
        url: String,
        api_key: Option<String>,
        model: String,
    },
}

impl ProviderAuditBackend {
    pub(crate) fn new(core: Arc<Core>, http: reqwest::Client) -> Self {
        Self { core, http }
    }

    async fn resolve_endpoint(&self) -> Result<ResolvedAuditEndpoint, String> {
        let core = self.core.clone();
        tokio::task::spawn_blocking(move || {
            let Some(providers) = core.workspaces().providers() else {
                return Err("no model provider registry available for Auditor".to_owned());
            };
            resolve_provider(providers)
        })
        .await
        .map_err(|e| format!("provider resolution join error: {e}"))?
    }
}

impl AuditBackend for ProviderAuditBackend {
    fn complete<'a>(
        &'a self,
        system: &'a str,
        user: &'a str,
        max_tokens: u32,
    ) -> Pin<Box<dyn Future<Output = Result<AuditCompletion, String>> + Send + 'a>> {
        Box::pin(async move {
            let endpoint = self.resolve_endpoint().await?;
            match endpoint {
                ResolvedAuditEndpoint::Anthropic {
                    url,
                    auth,
                    api_key,
                    model,
                } => {
                    call_anthropic(
                        &self.http,
                        AnthropicTarget {
                            base_url: &url,
                            auth,
                            api_key: &api_key,
                            model: &model,
                        },
                        system,
                        user,
                        max_tokens,
                    )
                    .await
                }
                ResolvedAuditEndpoint::OpenAi {
                    url,
                    api_key,
                    model,
                } => {
                    call_openai(
                        &self.http,
                        &url,
                        api_key.as_deref(),
                        &model,
                        system,
                        user,
                        max_tokens,
                    )
                    .await
                }
            }
        })
    }
}

fn resolve_provider(providers: &Providers) -> Result<ResolvedAuditEndpoint, String> {
    if let Some(helper) = providers.helper() {
        if let Some(pid) = helper.provider.as_deref() {
            if let Some(provider) = providers.find(pid) {
                if let Some(ep) = build_endpoint(providers, &provider, helper.model.as_deref()) {
                    return Ok(ep);
                }
            }
        }
    }
    for id in providers.connected() {
        if let Some(provider) = providers.find(&id) {
            if let Some(ep) = build_endpoint(providers, &provider, None) {
                return Ok(ep);
            }
        }
    }
    Err("no connected model provider configured for Offline Auditor".to_owned())
}

fn build_endpoint(
    providers: &Providers,
    provider: &Provider,
    explicit_model: Option<&str>,
) -> Option<ResolvedAuditEndpoint> {
    let api_key = if provider.key.is_some() {
        Some(providers.key(&provider.id)?)
    } else if provider.kind == Kind::Local {
        None
    } else {
        return None;
    };

    if let (Some(anthropic), Some(key)) = (&provider.anthropic, api_key.as_ref()) {
        let model = explicit_model
            .map(str::to_owned)
            .or_else(|| provider.agent_models.get("claude").cloned())
            .or_else(|| provider.model.clone())
            .unwrap_or_else(|| "claude-haiku-4-5".to_owned());
        return Some(ResolvedAuditEndpoint::Anthropic {
            url: anthropic.url.clone(),
            auth: anthropic.auth,
            api_key: key.clone(),
            model,
        });
    }

    if !provider.openai.trim().is_empty() {
        let model = explicit_model
            .map(str::to_owned)
            .or_else(|| provider.model.clone())
            .or_else(|| providers.coding_model(&provider.id, "opencode"))?;
        return Some(ResolvedAuditEndpoint::OpenAi {
            url: provider.openai.clone(),
            api_key,
            model,
        });
    }
    None
}

struct AnthropicTarget<'a> {
    base_url: &'a str,
    auth: AnthropicAuth,
    api_key: &'a str,
    model: &'a str,
}

async fn call_anthropic(
    http: &reqwest::Client,
    target: AnthropicTarget<'_>,
    system: &str,
    user: &str,
    max_tokens: u32,
) -> Result<AuditCompletion, String> {
    let endpoint = format!("{}/v1/messages", target.base_url.trim_end_matches('/'));
    let body = json!({
        "model": target.model,
        "max_tokens": max_tokens,
        "temperature": 0.0,
        "system": [{ "type": "text", "text": system, "cache_control": { "type": "ephemeral" } }],
        "messages": [{ "role": "user", "content": user }],
    });
    let mut req = http
        .post(&endpoint)
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .json(&body);
    req = match target.auth {
        AnthropicAuth::Bearer => req.bearer_auth(target.api_key),
        AnthropicAuth::XApiKey => req.header("x-api-key", target.api_key),
    };
    let resp = req
        .send()
        .await
        .map_err(|e| format!("auditor anthropic request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("auditor anthropic HTTP {}", resp.status()));
    }
    let payload: Value = resp
        .json()
        .await
        .map_err(|e| format!("auditor anthropic invalid JSON: {e}"))?;
    let text = payload
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|b| b.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n");
    let input_tokens = payload
        .pointer("/usage/input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output_tokens = payload
        .pointer("/usage/output_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cost_usd = (input_tokens as f64 * 1.0e-6) + (output_tokens as f64 * 5.0e-6);
    Ok(AuditCompletion {
        text,
        input_tokens,
        output_tokens,
        cost_usd,
    })
}

async fn call_openai(
    http: &reqwest::Client,
    base_url: &str,
    api_key: Option<&str>,
    model: &str,
    system: &str,
    user: &str,
    max_tokens: u32,
) -> Result<AuditCompletion, String> {
    let endpoint = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let body = json!({
        "model": model,
        "max_tokens": max_tokens,
        "temperature": 0.0,
        "messages": [
            { "role": "system", "content": system },
            { "role": "user", "content": user },
        ],
    });
    let mut req = http
        .post(&endpoint)
        .header("content-type", "application/json")
        .json(&body);
    if let Some(key) = api_key {
        req = req.bearer_auth(key);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("auditor openai request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("auditor openai HTTP {}", resp.status()));
    }
    let payload: Value = resp
        .json()
        .await
        .map_err(|e| format!("auditor openai invalid JSON: {e}"))?;
    let text = payload
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let input_tokens = payload
        .pointer("/usage/prompt_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output_tokens = payload
        .pointer("/usage/completion_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cost_usd = (input_tokens as f64 * 1.0e-6) + (output_tokens as f64 * 4.0e-6);
    Ok(AuditCompletion {
        text,
        input_tokens,
        output_tokens,
        cost_usd,
    })
}
